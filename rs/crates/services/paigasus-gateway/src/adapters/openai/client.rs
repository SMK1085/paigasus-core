// SPDX-License-Identifier: Apache-2.0

//! The outbound OpenAI egress client.
//!
//! [`OpenAiClient`] forwards a caller's chat-completion request to the OpenAI upstream and returns
//! the upstream's status plus either the full body (non-stream) or an UNBUFFERED byte stream
//! (stream). It is the sole holder of the real OpenAI API key.
//!
//! ## Split timeouts (D6 / §5)
//! A single global `.timeout()` would cap a legitimately long stream, so the client instead
//! splits the budget across the three phases the caller configures:
//! - **connect** — [`reqwest::ClientBuilder::connect_timeout`]: bounds the TCP+TLS handshake.
//! - **idle (between bytes)** — [`reqwest::ClientBuilder::read_timeout`]: the maximum gap between
//!   successive reads. It bounds a *stalled* stream without killing a long *active* one, and
//!   applies to both paths.
//! - **first byte** — applied as a per-request `.timeout()` on the NON-stream request only (a
//!   non-stream completion should return within it). The stream path deliberately sets NO overall
//!   `.timeout()`, relying on connect + idle instead.
//!
//! ## Header & secret hygiene (§5) — load-bearing
//! Every upstream request is built FRESH from a curated header set (`Authorization`,
//! `Content-Type`, `Accept`) — the caller's inbound headers are never forwarded (the client is
//! only ever handed the request `body`, never the caller's headers). The real key is exposed via
//! [`ExposeSecret::expose_secret`] ONLY at the instant the `Authorization` value is built, is held
//! as a [`SecretString`] otherwise, and never appears in `Debug`/log renders.
//!
//! ## Cancel-on-drop
//! reqwest cancels the in-flight upstream request when the [`reqwest::Response`] (and the byte
//! stream borrowed from it) is dropped. The stream path returns that stream boxed but otherwise
//! un-held, so when axum drops the response body on client disconnect (G7/G8) the upstream request
//! is cancelled — do not stash the response anywhere that outlives the returned stream.

use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use secrecy::{ExposeSecret, SecretString};

use crate::adapters::upstream::{Provider, Read, ResponseHead, StreamReadError, UpstreamError, UpstreamResponse, build_client, classify, read_capped};
use crate::config::OpenAiConfig;

/// The upstream routes the client can call (SMA-769 D7). A closed set: a caller never passes a
/// free path string, so no request value can steer the upstream URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamRoute {
    ChatCompletions,
    Responses,
}

impl UpstreamRoute {
    /// The path appended to the configured base URL.
    pub fn path(self) -> &'static str {
        match self {
            UpstreamRoute::ChatCompletions => "/v1/chat/completions",
            UpstreamRoute::Responses => "/v1/responses",
        }
    }
}

/// The outbound OpenAI client: a shared `reqwest::Client` (connection-pooled; cheap to clone),
/// the upstream base URL, the real API key, and the first-byte budget applied per non-stream
/// request.
///
/// `Debug` is derived: `SecretString`'s own `Debug` redacts the key, so the derived output never
/// contains it (locked in by [`tests::debug_never_leaks_the_api_key`]).
#[derive(Clone, Debug)]
pub struct OpenAiClient {
    http: reqwest::Client,
    base_url: String,
    api_key: SecretString,
    /// Overall deadline for a NON-stream completion (not applied to the stream path).
    first_byte_timeout: Duration,
}

impl OpenAiClient {
    /// Build the client from the OpenAI config and the three timeout budgets (threaded in
    /// explicitly by G7 from `GatewayConfig`, since [`OpenAiConfig`] alone does not carry them).
    ///
    /// `connect_timeout` and `stream_idle_timeout` (the read/between-bytes gap) are baked into the
    /// underlying `reqwest::Client`; `first_byte_timeout` is stored and applied per non-stream
    /// request. NO global client `.timeout()` is set (it would cap a legitimate long stream).
    pub fn new(cfg: &OpenAiConfig, connect_timeout: Duration, first_byte_timeout: Duration, stream_idle_timeout: Duration) -> Result<Self, UpstreamError> {
        let http = build_client(Provider::OpenAi, cfg.extra_ca_bundle_path.as_deref(), connect_timeout, stream_idle_timeout)?;
        Ok(Self {
            http,
            // Trim a trailing slash so `{base_url}/v1/chat/completions` never doubles up.
            base_url: cfg.base_url.trim_end_matches('/').to_owned(),
            api_key: cfg.api_key.clone(),
            first_byte_timeout,
        })
    }

    /// Forward a chat-completion request upstream. `body` is the caller's ORIGINAL raw request
    /// bytes (byte-lossless passthrough); `read` selects the path (G7 reads `stream` off the parsed
    /// [`ChatCompletionRequest`](crate::adapters::http::dto::ChatCompletionRequest)). A
    /// [`Read::Full`] read stops when the body passes its cap (SMA-759).
    ///
    /// The request is built FRESH with only the curated headers below — the caller's inbound
    /// headers are never present here to forward. The real key is exposed solely to build the
    /// `Authorization` value.
    pub async fn chat_completion(&self, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError> {
        self.send(UpstreamRoute::ChatCompletions, body, read).await
    }

    /// Forward a request to `route` (SMA-769 D7). Same headers, timeouts and cancel-on-drop for
    /// every route; see [`Self::chat_completion`] for the hygiene rules.
    pub async fn send(&self, route: UpstreamRoute, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError> {
        let stream = matches!(read, Read::Stream);
        let url = format!("{}{}", self.base_url, route.path());
        // `Accept` advertises the path: SSE for stream, JSON otherwise.
        let accept = if stream { "text/event-stream" } else { "application/json" };

        let mut request = self
            .http
            .post(url)
            // Real key exposed ONLY here, to build the header value; dropped immediately after.
            .header(AUTHORIZATION, format!("Bearer {}", self.api_key.expose_secret()))
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, accept)
            .body(body);

        // First-byte budget bounds a non-stream completion; the stream path relies on
        // connect + idle timeouts only (a global timeout would kill a long active stream).
        if !stream {
            request = request.timeout(self.first_byte_timeout);
        }

        let response = request.send().await.map_err(|e| classify(Provider::OpenAi, e))?;
        let status = response.status();
        // D16: the client never follows a redirect, and `Location` is never forwarded.
        if status.is_redirection() {
            return Err(UpstreamError::Redirect { provider: Provider::OpenAi, status });
        }

        match read {
            Read::Stream => {
                // UNBUFFERED: hand back the raw chunk stream as-is — no `.collect()`, no line-buffering.
                // Boxing erases the opaque `bytes_stream()` type but does not buffer; dropping the
                // boxed stream drops the response and cancels the upstream request (cancel-on-drop).
                Ok(UpstreamResponse::Stream {
                    status,
                    head: ResponseHead::default(),
                    stream: response.bytes_stream().map(|r| r.map_err(StreamReadError::from)).boxed(),
                })
            }
            Read::Full { max_bytes } => {
                // SMA-759: the read stops when the body passes the cap; it never buffers more.
                let content_length = response.content_length();
                let body = read_capped(Provider::OpenAi, status, ResponseHead::default(), content_length, response.bytes_stream(), max_bytes).await?;
                Ok(UpstreamResponse::Full {
                    status,
                    head: ResponseHead::default(),
                    body,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

    fn test_client(api_key: &str) -> OpenAiClient {
        client_with_bundle(api_key, None).expect("client builds")
    }

    fn client_with_bundle(api_key: &str, extra_ca_bundle_path: Option<String>) -> Result<OpenAiClient, UpstreamError> {
        let cfg = OpenAiConfig {
            base_url: "https://api.openai.com/".to_string(),
            api_key: SecretString::from(api_key.to_string()),
            extra_ca_bundle_path,
        };
        OpenAiClient::new(&cfg, Duration::from_secs(10), Duration::from_secs(30), Duration::from_secs(300))
    }

    #[test]
    fn debug_never_leaks_the_api_key() {
        // Secret hygiene (§5): the real key must never surface in a `Debug`/log render. The field
        // is a `SecretString`, whose own `Debug` redacts — this locks that in against a future
        // refactor that might swap the field type.
        let secret = "sk-super-secret-real-key-abc123";
        let client = test_client(secret);
        let rendered = format!("{client:?}");
        assert!(!rendered.contains(secret), "the API key must never appear in Debug output: {rendered}");
    }

    #[test]
    fn base_url_trailing_slash_is_normalized() {
        // A configured trailing slash must not produce `//v1/...`.
        let client = test_client("sk-x");
        assert_eq!(client.base_url, "https://api.openai.com");
    }

    #[tokio::test]
    async fn an_openai_redirect_is_a_502_error() {
        use axum::Router;
        use axum::http::{HeaderMap, HeaderValue, StatusCode as AxStatus};
        use axum::routing::any;

        let app = Router::new().fallback(any(|| async {
            let mut h = HeaderMap::new();
            h.insert("location", HeaderValue::from_static("http://127.0.0.1:1/elsewhere"));
            (AxStatus::TEMPORARY_REDIRECT, h)
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let cfg = OpenAiConfig {
            base_url: format!("http://{addr}"),
            api_key: SecretString::from("sk-x".to_string()),
            extra_ca_bundle_path: None,
        };
        let client = OpenAiClient::new(&cfg, Duration::from_secs(10), Duration::from_secs(30), Duration::from_secs(300)).unwrap();
        for read in [Read::Full { max_bytes: usize::MAX }, Read::Stream] {
            let err = client.send(UpstreamRoute::ChatCompletions, Bytes::from_static(b"{}"), read).await.expect_err("a 3xx is an error");
            assert!(
                matches!(err, UpstreamError::Redirect { provider: Provider::OpenAi, status } if status == StatusCode::TEMPORARY_REDIRECT),
                "{err:?}"
            );
        }
    }

    // ---- the capped non-stream read (SMA-759 T1b) ---------------------------------------------

    /// A raw HTTP/1 upstream that declares `Content-Length: 2001`, sends no body and keeps the
    /// socket open. A client that waits for the body would hang.
    async fn declared_over_cap_upstream() -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2001\r\nContent-Type: application/json\r\n\r\n").await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    drop(socket);
                });
            }
        });
        addr
    }

    /// An axum upstream with a chunked 2xx body of 3 x 1000 bytes (no `Content-Length`).
    async fn chunked_upstream() -> std::net::SocketAddr {
        use axum::Router;
        use axum::body::Body;
        use axum::routing::any;
        let app = Router::new().fallback(any(|| async {
            let chunks = (0..3).map(|_| Ok::<_, std::convert::Infallible>(Bytes::from(vec![b'a'; 1000])));
            Body::from_stream(futures::stream::iter(chunks))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    fn local_client(addr: std::net::SocketAddr) -> OpenAiClient {
        let cfg = OpenAiConfig {
            base_url: format!("http://{addr}"),
            api_key: SecretString::from("sk-x".to_string()),
            extra_ca_bundle_path: None,
        };
        OpenAiClient::new(&cfg, Duration::from_secs(10), Duration::from_secs(30), Duration::from_secs(300)).unwrap()
    }

    #[tokio::test]
    async fn a_content_length_over_the_cap_is_refused_before_any_body() {
        let client = local_client(declared_over_cap_upstream().await);
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            client.send(UpstreamRoute::ChatCompletions, Bytes::from_static(b"{}"), Read::Full { max_bytes: 2000 }),
        )
        .await;
        assert!(
            matches!(
                out,
                Ok(Err(UpstreamError::BodyTooLarge {
                    provider: Provider::OpenAi,
                    status: StatusCode::OK,
                    read: 0,
                    limit: 2000,
                    ..
                }))
            ),
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn a_chunked_body_over_the_cap_is_refused() {
        let client = local_client(chunked_upstream().await);
        let out = client.send(UpstreamRoute::ChatCompletions, Bytes::from_static(b"{}"), Read::Full { max_bytes: 2000 }).await;
        assert!(matches!(out, Err(UpstreamError::BodyTooLarge { read: 2000, limit: 2000, .. })), "{out:?}");
    }
}
