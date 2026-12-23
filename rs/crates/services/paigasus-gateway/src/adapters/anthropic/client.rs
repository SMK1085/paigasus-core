// SPDX-License-Identifier: Apache-2.0

//! The outbound Anthropic egress client (SMA-750 § 5).
//!
//! Every upstream request is built fresh. The key of the request goes in `x-api-key`, as a
//! sensitive header value; the client holds no key (SMA-986). Of the caller's
//! headers, only the `anthropic-*` ones go upstream (I2). The URL is `base_url + route path`, so
//! no request value can change the host or the path (I3). The query is appended as raw text.
//! A `3xx` answer is an error and `location` is never followed (D16).

use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode};

use crate::adapters::upstream::{Provider, Read, ResponseHead, StreamReadError, UpstreamByteStream, UpstreamError, UpstreamResponse, classify, read_capped};
use crate::application::model_routes::UpstreamKey;

/// The upstream routes the client can call. A closed set, so a caller never picks a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicRoute {
    Messages,
    CountTokens,
    Models,
}

impl AnthropicRoute {
    /// The path appended to the configured base URL.
    pub fn path(self) -> &'static str {
        match self {
            AnthropicRoute::Messages => "/v1/messages",
            AnthropicRoute::CountTokens => "/v1/messages/count_tokens",
            AnthropicRoute::Models => "/v1/models",
        }
    }
}

/// What the gateway forwards of one caller request: the raw query and the `anthropic-*` headers.
#[derive(Clone, Default)]
pub struct Forward {
    query: Option<String>,
    headers: Vec<(HeaderName, HeaderValue)>,
}

/// SMA-760: shows the query length and the header names, never the query or a header value.
impl std::fmt::Debug for Forward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { query, headers } = self;
        let names: Vec<&str> = headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Forward")
            .field("query_len", &query.as_ref().map(String::len))
            .field("headers", &names)
            .finish_non_exhaustive()
    }
}

impl Forward {
    /// Pick what to forward from the caller's headers: every `anthropic-*` value in order, plus
    /// `default_version` when the caller sent no `anthropic-version`.
    pub fn pick(headers: &HeaderMap, query: Option<&str>, default_version: &HeaderValue) -> Self {
        let mut out: Vec<(HeaderName, HeaderValue)> = Vec::new();
        for name in headers.keys().filter(|n| n.as_str().starts_with("anthropic-")) {
            for value in headers.get_all(name) {
                out.push((name.clone(), value.clone()));
            }
        }
        if !out.iter().any(|(n, _)| n.as_str() == "anthropic-version") {
            out.push((HeaderName::from_static("anthropic-version"), default_version.clone()));
        }
        Forward {
            query: query.map(str::to_owned),
            headers: out,
        }
    }

    /// The `anthropic-beta` values joined with `,`, or `None` when there is none.
    pub fn beta_values(&self) -> Option<String> {
        let values: Vec<&str> = self.headers.iter().filter(|(n, _)| n.as_str() == "anthropic-beta").filter_map(|(_, v)| v.to_str().ok()).collect();
        if values.is_empty() { None } else { Some(values.join(",")) }
    }
}

/// The outbound Anthropic client. It holds no key. `Debug` shows the base URL through
/// `redact_url` (scheme, host and port only).
#[derive(Clone)]
pub struct AnthropicClient {
    http: reqwest::Client,
    base_url: String,
    default_version: HeaderValue,
    non_stream_timeout: Duration,
    /// The longest wait for the next chunk of a stream body (§ 5).
    stream_idle_timeout: Duration,
}

impl std::fmt::Debug for AnthropicClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicClient")
            .field("base_url", &paigasus_net_guard::redact_url(&self.base_url))
            .field("default_version", &self.default_version)
            .field("non_stream_timeout", &self.non_stream_timeout)
            .field("stream_idle_timeout", &self.stream_idle_timeout)
            .finish_non_exhaustive()
    }
}

impl AnthropicClient {
    /// Wrap `http` for `base_url`. The caller builds `http` with the connect timeout and a read
    /// timeout that is the larger of the stream idle timeout and the non-stream timeout, so a slow
    /// non-stream head does not hit the idle limit (§ 5). That timeout covers the response head. A
    /// per-chunk timer in `send` applies `stream_idle_timeout` to a stream body.
    pub fn new(base_url: &str, http: reqwest::Client, default_version: HeaderValue, non_stream_timeout: Duration, stream_idle_timeout: Duration) -> Self {
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            default_version,
            non_stream_timeout,
            stream_idle_timeout,
        }
    }

    /// Pick what to forward from the caller's headers: every `anthropic-*` value in order, plus
    /// `default_version` when the caller sent no `anthropic-version`.
    pub fn forward(&self, headers: &HeaderMap, query: Option<&str>) -> Forward {
        Forward::pick(headers, query, &self.default_version)
    }

    /// The configured base URL, with no trailing slash. It can hold user info: do not log it.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Ask for the model list with `key` and give the status only (SMA-995). The answer body is
    /// not read, and a `3xx` is a status like each other one: the client follows no redirect.
    /// `anthropic-version` is the default version of the model calls.
    ///
    /// # Errors
    /// [`UpstreamError::InvalidHeaderValue`] when the key is not a valid header value, or a
    /// transport or timeout error.
    pub async fn probe_models(&self, key: &UpstreamKey, timeout: Duration) -> Result<StatusCode, UpstreamError> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, AnthropicRoute::Models.path()))
            .header("x-api-key", api_key_value(key)?)
            .header(ACCEPT, "application/json")
            .header("anthropic-version", self.default_version.clone())
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| classify(Provider::Anthropic, e))?;
        // The drop of `response` here cancels the body.
        Ok(response.status())
    }

    /// Send one request upstream. `body` is the caller's raw body. `read` picks the SSE path
    /// (no total timeout) or the buffered path (`non_stream_timeout`). A [`Read::Full`] read stops
    /// when the body passes its cap (SMA-759). `key` goes in `x-api-key`, marked sensitive.
    ///
    /// # Errors
    /// [`UpstreamError::InvalidHeaderValue`] when the key is not a valid header value (the error
    /// never holds the key), or a transport, timeout, redirect or cap error.
    pub async fn send(&self, route: AnthropicRoute, key: &UpstreamKey, method: Method, body: Bytes, read: Read, fwd: &Forward) -> Result<UpstreamResponse, UpstreamError> {
        let api_key = api_key_value(key)?;
        let stream = matches!(read, Read::Stream);
        let mut url = format!("{}{}", self.base_url, route.path());
        if let Some(q) = fwd.query.as_deref().filter(|q| !q.is_empty()) {
            url.push('?');
            url.push_str(q);
        }
        let is_get = method == Method::GET;
        let accept = if stream { "text/event-stream" } else { "application/json" };

        let mut request = self.http.request(method, url).header("x-api-key", api_key).header(ACCEPT, accept);
        if !is_get {
            request = request.header(CONTENT_TYPE, "application/json").body(body);
        }
        for (name, value) in &fwd.headers {
            request = request.header(name.clone(), value.clone());
        }
        if !stream {
            request = request.timeout(self.non_stream_timeout);
        }

        let response = request.send().await.map_err(|e| classify(Provider::Anthropic, e))?;
        let status: StatusCode = response.status();
        // D16: a redirect is never followed and `location` is never kept.
        if status.is_redirection() {
            return Err(UpstreamError::Redirect {
                provider: Provider::Anthropic,
                status,
            });
        }
        let head = ResponseHead::from_headers(response.headers());

        match read {
            Read::Stream => Ok(UpstreamResponse::Stream {
                status,
                head,
                stream: idle_limited(response.bytes_stream().map(|r| r.map_err(StreamReadError::from)).boxed(), self.stream_idle_timeout),
            }),
            Read::Full { max_bytes } => {
                // SMA-759: the read stops when the body passes the cap; it never buffers more.
                let content_length = response.content_length();
                let body = read_capped(Provider::Anthropic, status, head.clone(), content_length, response.bytes_stream(), max_bytes).await?;
                Ok(UpstreamResponse::Full { status, head, body })
            }
        }
    }
}

/// The `x-api-key` value for `key`, marked sensitive. It is the only copy of the key that a call
/// makes (ruling F10).
fn api_key_value(key: &UpstreamKey) -> Result<HeaderValue, UpstreamError> {
    let mut value = HeaderValue::from_str(key.expose()).map_err(|_| UpstreamError::InvalidHeaderValue {
        provider: Provider::Anthropic,
        setting: "api_key",
    })?;
    value.set_sensitive(true);
    Ok(value)
}

/// Wrap a stream body so that each next chunk must arrive within `idle` (§ 5).
///
/// The timer applies always. When `idle` is not smaller than the reqwest read timeout, the
/// reqwest timeout fires first or at the same time, and the result is the same. On idle, the
/// stream yields one [`StreamReadError::Idle`] item and then ends. The relays treat that item
/// like a reqwest read error. Ending drops the inner stream, which cancels the upstream request.
fn idle_limited(inner: UpstreamByteStream, idle: Duration) -> UpstreamByteStream {
    futures::stream::unfold(Some(inner), move |state| async move {
        let mut inner = state?;
        match tokio::time::timeout(idle, inner.next()).await {
            Ok(Some(item)) => Some((item, Some(inner))),
            Ok(None) => None,
            Err(_) => Some((Err(StreamReadError::Idle(idle)), None)),
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    use crate::adapters::upstream::build_client;

    fn key() -> UpstreamKey {
        UpstreamKey::new(Zeroizing::new("sk-ant-x".to_owned()))
    }

    #[test]
    fn the_api_key_value_is_sensitive_and_a_bad_key_is_refused_without_the_key() {
        let value = api_key_value(&key()).expect("a header value");
        assert!(value.is_sensitive());
        assert_eq!(value.as_bytes(), b"sk-ant-x");
        let err = api_key_value(&UpstreamKey::new(Zeroizing::new("sk-\r\nx-SECRET".to_owned()))).expect_err("a CR LF is not a header value");
        assert!(!format!("{err} {err:?}").contains("SECRET"));
    }

    fn client_at(base_url: &str, idle: Duration) -> AnthropicClient {
        let http = build_client(Provider::Anthropic, None, Duration::from_secs(10), idle.max(Duration::from_secs(600))).expect("client builds");
        AnthropicClient::new(base_url, http, HeaderValue::from_static("2023-06-01"), Duration::from_secs(600), idle)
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

    fn local_client(addr: std::net::SocketAddr) -> AnthropicClient {
        client_at(&format!("http://{addr}"), Duration::from_secs(300))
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
    /// request path is the prefix plus `/v1/messages` (review I1).
    #[tokio::test]
    async fn the_upstream_path_is_the_prefix_plus_v1_messages() {
        let (addr, seen) = recording_upstream().await;
        for (suffix, want) in [("", "/v1/messages"), ("/", "/v1/messages"), ("/gw", "/gw/v1/messages"), ("/gw/", "/gw/v1/messages")] {
            let client = client_at(&format!("http://{addr}{suffix}"), Duration::from_secs(300));
            let fwd = client.forward(&HeaderMap::new(), None);
            client
                .send(AnthropicRoute::Messages, &key(), Method::POST, Bytes::from_static(b"{}"), Read::Full { max_bytes: usize::MAX }, &fwd)
                .await
                .expect("the upstream answers");
            assert_eq!(seen.lock().unwrap().last().map(String::as_str), Some(want), "base URL suffix {suffix:?}");
        }
    }

    #[tokio::test]
    async fn a_content_length_over_the_cap_is_refused_before_any_body() {
        let client = local_client(declared_over_cap_upstream().await);
        let fwd = client.forward(&HeaderMap::new(), None);
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            client.send(AnthropicRoute::Messages, &key(), Method::POST, Bytes::from_static(b"{}"), Read::Full { max_bytes: 2000 }, &fwd),
        )
        .await;
        assert!(
            matches!(
                out,
                Ok(Err(UpstreamError::BodyTooLarge {
                    provider: Provider::Anthropic,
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
        let fwd = client.forward(&HeaderMap::new(), None);
        let out = client
            .send(AnthropicRoute::Messages, &key(), Method::POST, Bytes::from_static(b"{}"), Read::Full { max_bytes: 2000 }, &fwd)
            .await;
        assert!(matches!(out, Err(UpstreamError::BodyTooLarge { read: 2000, limit: 2000, .. })), "{out:?}");
    }

    #[test]
    fn debug_shows_no_user_info_of_the_base_url() {
        let client = client_at("https://user:pw-SECRET@llm.example:8443/v1?token=q-SECRET", Duration::from_secs(1));
        let rendered = format!("{client:?}");
        assert!(rendered.contains("https://llm.example:8443"), "{rendered}");
        assert!(!rendered.contains("SECRET"), "{rendered}");
    }

    /// SMA-760: the Debug output shows the query length and the header names, never the values.
    #[test]
    fn debug_hides_forward_values() {
        let client = client_at("http://localhost", Duration::from_secs(1));
        let mut headers = HeaderMap::new();
        headers.insert("anthropic-beta", HeaderValue::from_static("CANARY-ARGS-7f3a"));
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        let fwd = client.forward(&headers, Some("k=CANARY-ARGS-7f3a"));
        assert_eq!(format!("{fwd:?}"), "Forward { query_len: Some(18), headers: [\"anthropic-beta\", \"anthropic-version\"], .. }");
        assert!(!format!("{fwd:#?}").contains("CANARY"));
    }
}
