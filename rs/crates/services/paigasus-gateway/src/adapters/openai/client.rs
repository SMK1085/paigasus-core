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
//! only ever handed the request `body`, never the caller's headers). The client holds NO key
//! (SMA-986): each request brings its [`UpstreamKey`]. The key is copied only into the
//! `Authorization` value, through a buffer that is zeroed on drop, and that value is marked
//! sensitive. It never appears in `Debug` output, a log or an error.
//!
//! ## Cancel-on-drop
//! reqwest cancels the in-flight upstream request when the [`reqwest::Response`] (and the byte
//! stream borrowed from it) is dropped. The stream path returns that stream boxed but otherwise
//! un-held, so when axum drops the response body on client disconnect (G7/G8) the upstream request
//! is cancelled — do not stash the response anywhere that outlives the returned stream.

use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use zeroize::Zeroizing;

use crate::adapters::upstream::{Provider, Read, ResponseHead, StreamReadError, UpstreamError, UpstreamResponse, classify, read_capped};
use crate::application::model_routes::UpstreamKey;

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

/// The path of the model list. It is not an [`UpstreamRoute`]: only the probe asks for it, with
/// `GET`.
const MODELS_PATH: &str = "/v1/models";

/// The outbound OpenAI client: a shared `reqwest::Client` (connection-pooled; cheap to clone),
/// the upstream base URL and the first-byte budget applied per non-stream request. It holds no
/// key. `Debug` shows the base URL through `redact_url` (scheme, host and port only), so a base
/// URL with user info or a query does not reach a log.
#[derive(Clone)]
pub struct OpenAiClient {
    http: reqwest::Client,
    base_url: String,
    /// Overall deadline for a NON-stream completion (not applied to the stream path).
    first_byte_timeout: Duration,
}

impl std::fmt::Debug for OpenAiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiClient")
            .field("base_url", &paigasus_net_guard::redact_url(&self.base_url))
            .field("first_byte_timeout", &self.first_byte_timeout)
            .finish_non_exhaustive()
    }
}

impl OpenAiClient {
    /// Wrap `http` for `base_url`. The caller builds `http` with the connect timeout and the idle
    /// read timeout (the client pool, [`crate::adapters::upstream_pool`]). `first_byte_timeout` is
    /// applied per non-stream request. NO global client `.timeout()` is set (it would cap a
    /// legitimate long stream).
    pub fn new(base_url: &str, http: reqwest::Client, first_byte_timeout: Duration) -> Self {
        Self {
            http,
            // Trim a trailing slash so `{base_url}/v1/chat/completions` never doubles up.
            base_url: base_url.trim_end_matches('/').to_owned(),
            first_byte_timeout,
        }
    }

    /// The `reqwest` client, for the tests of the client pool.
    #[cfg(test)]
    pub(crate) fn http_for_tests(&self) -> &reqwest::Client {
        &self.http
    }

    /// The configured base URL, with no trailing slash. It can hold user info: do not log it.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Ask for the model list with `key` and give the status only (SMA-995). The answer body is
    /// not read, and a `3xx` is a status like each other one: the client follows no redirect.
    ///
    /// # Errors
    /// [`UpstreamError::InvalidHeaderValue`] when the key is not a valid header value, or a
    /// transport or timeout error.
    pub async fn probe_models(&self, key: &UpstreamKey, timeout: Duration) -> Result<StatusCode, UpstreamError> {
        let response = self
            .http
            .get(format!("{}{MODELS_PATH}", self.base_url))
            .header(AUTHORIZATION, bearer(key)?)
            .header(ACCEPT, "application/json")
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| classify(Provider::OpenAi, e))?;
        // The drop of `response` here cancels the body.
        Ok(response.status())
    }

    /// Forward a request to `route` (SMA-769 D7) with `key`. `body` is the caller's ORIGINAL raw
    /// request bytes (byte-lossless passthrough). A [`Read::Full`] read stops when the body passes
    /// its cap (SMA-759). Same headers, timeouts and cancel-on-drop for every route.
    ///
    /// The request is built FRESH with only the curated headers below — the caller's inbound
    /// headers are never present here to forward.
    ///
    /// # Errors
    /// [`UpstreamError::InvalidHeaderValue`] when the key is not a valid header value (the error
    /// never holds the key), or a transport, timeout, redirect or cap error.
    pub async fn send(&self, route: UpstreamRoute, key: &UpstreamKey, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError> {
        let stream = matches!(read, Read::Stream);
        let authorization = bearer(key)?;
        let url = format!("{}{}", self.base_url, route.path());
        // `Accept` advertises the path: SSE for stream, JSON otherwise.
        let accept = if stream { "text/event-stream" } else { "application/json" };

        let mut request = self
            .http
            .post(url)
            .header(AUTHORIZATION, authorization)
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

/// The `Authorization` value for `key`, marked sensitive. The text `Bearer <key>` is put together
/// in a buffer that is zeroed on drop; the header value holds the only other copy (ruling F10).
fn bearer(key: &UpstreamKey) -> Result<HeaderValue, UpstreamError> {
    const PREFIX: &[u8] = b"Bearer ";
    let secret = key.expose().as_bytes();
    let mut buf = Zeroizing::new(Vec::with_capacity(PREFIX.len() + secret.len()));
    buf.extend_from_slice(PREFIX);
    buf.extend_from_slice(secret);
    let mut value = HeaderValue::from_bytes(&buf).map_err(|_| UpstreamError::InvalidHeaderValue {
        provider: Provider::OpenAi,
        setting: "api_key",
    })?;
    value.set_sensitive(true);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::adapters::upstream::build_client;

    fn http() -> reqwest::Client {
        build_client(Provider::OpenAi, None, Duration::from_secs(10), Duration::from_secs(300)).expect("client builds")
    }

    fn key(secret: &str) -> UpstreamKey {
        UpstreamKey::new(Zeroizing::new(secret.to_owned()))
    }

    #[test]
    fn base_url_trailing_slash_is_normalized() {
        // A configured trailing slash must not produce `//v1/...`.
        let client = OpenAiClient::new("https://api.openai.com/", http(), Duration::from_secs(30));
        assert_eq!(client.base_url, "https://api.openai.com");
    }

    #[test]
    fn debug_shows_no_user_info_of_the_base_url() {
        let client = OpenAiClient::new("https://user:pw-SECRET@llm.example:8443/v1?token=q-SECRET", http(), Duration::from_secs(30));
        let rendered = format!("{client:?}");
        assert!(rendered.contains("https://llm.example:8443"), "{rendered}");
        assert!(!rendered.contains("SECRET"), "{rendered}");
    }

    #[test]
    fn the_bearer_value_is_sensitive_and_a_bad_key_is_refused_without_the_key() {
        let value = bearer(&key("sk-x")).expect("a header value");
        assert!(value.is_sensitive());
        assert_eq!(value.as_bytes(), b"Bearer sk-x");
        let err = bearer(&key("sk-\r\nx-SECRET")).expect_err("a CR LF is not a header value");
        assert!(!format!("{err} {err:?}").contains("SECRET"));
    }

    /// An upstream that answers every path with `200 {}` and records the paths it saw.
    async fn recording_upstream() -> (std::net::SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use axum::Router;
        use axum::extract::Request;
        use axum::routing::any;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = std::sync::Arc::clone(&seen);
        let app = Router::new().fallback(any(move |req: Request| {
            let log = std::sync::Arc::clone(&log);
            async move {
                log.lock().unwrap().push(req.uri().path().to_owned());
                ([("content-type", "application/json")], "{}")
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (addr, seen)
    }

    /// The base URL of a credential is an origin and an optional path prefix, with no `/v1`: the
    /// request path is the prefix plus `/v1/chat/completions` (review I1).
    #[tokio::test]
    async fn the_upstream_path_is_the_prefix_plus_v1_chat_completions() {
        let (addr, seen) = recording_upstream().await;
        for (suffix, want) in [
            ("", "/v1/chat/completions"),
            ("/", "/v1/chat/completions"),
            ("/gw", "/gw/v1/chat/completions"),
            ("/gw/", "/gw/v1/chat/completions"),
        ] {
            let client = OpenAiClient::new(&format!("http://{addr}{suffix}"), http(), Duration::from_secs(30));
            client
                .send(UpstreamRoute::ChatCompletions, &key("sk-x"), Bytes::from_static(b"{}"), Read::Full { max_bytes: usize::MAX })
                .await
                .expect("the upstream answers");
            assert_eq!(seen.lock().unwrap().last().map(String::as_str), Some(want), "base URL suffix {suffix:?}");
        }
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

        let client = OpenAiClient::new(&format!("http://{addr}"), http(), Duration::from_secs(30));
        for read in [Read::Full { max_bytes: usize::MAX }, Read::Stream] {
            let err = client
                .send(UpstreamRoute::ChatCompletions, &key("sk-x"), Bytes::from_static(b"{}"), read)
                .await
                .expect_err("a 3xx is an error");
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
        OpenAiClient::new(&format!("http://{addr}"), http(), Duration::from_secs(30))
    }

    #[tokio::test]
    async fn a_content_length_over_the_cap_is_refused_before_any_body() {
        let client = local_client(declared_over_cap_upstream().await);
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            client.send(UpstreamRoute::ChatCompletions, &key("sk-x"), Bytes::from_static(b"{}"), Read::Full { max_bytes: 2000 }),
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
        let out = client
            .send(UpstreamRoute::ChatCompletions, &key("sk-x"), Bytes::from_static(b"{}"), Read::Full { max_bytes: 2000 })
            .await;
        assert!(matches!(out, Err(UpstreamError::BodyTooLarge { read: 2000, limit: 2000, .. })), "{out:?}");
    }
}
