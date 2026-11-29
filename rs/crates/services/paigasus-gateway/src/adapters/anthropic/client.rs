// SPDX-License-Identifier: Apache-2.0

//! The outbound Anthropic egress client (SMA-750 § 5).
//!
//! Every upstream request is built fresh. The operator key goes in `x-api-key`. Of the caller's
//! headers, only the `anthropic-*` ones go upstream (I2). The URL is `base_url + route path`, so
//! no request value can change the host or the path (I3). The query is appended as raw text.
//! A `3xx` answer is an error and `location` is never followed (D16).

use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode};
use secrecy::ExposeSecret;

use crate::adapters::upstream::{Provider, ResponseHead, StreamReadError, UpstreamByteStream, UpstreamError, UpstreamResponse, build_client, classify};
use crate::config::AnthropicConfig;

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
    /// The `anthropic-beta` values joined with `,`, or `None` when there is none.
    pub fn beta_values(&self) -> Option<String> {
        let values: Vec<&str> = self.headers.iter().filter(|(n, _)| n.as_str() == "anthropic-beta").filter_map(|(_, v)| v.to_str().ok()).collect();
        if values.is_empty() { None } else { Some(values.join(",")) }
    }
}

/// The outbound Anthropic client. `Debug` is derived: `SecretString` redacts the key.
#[derive(Clone, Debug)]
pub struct AnthropicClient {
    http: reqwest::Client,
    base_url: String,
    /// The `x-api-key` value, checked in `new` and marked sensitive.
    api_key: HeaderValue,
    default_version: HeaderValue,
    non_stream_timeout: Duration,
    /// The longest wait for the next chunk of a stream body (§ 5).
    stream_idle_timeout: Duration,
}

impl AnthropicClient {
    /// Build the client. The read timeout is the larger of the stream idle timeout and the
    /// non-stream timeout, so a slow non-stream head does not hit the idle limit (§ 5). That
    /// timeout covers the response head. A per-chunk timer in `send` applies the stream idle
    /// timeout to a stream body.
    pub fn new(cfg: &AnthropicConfig, connect_timeout: Duration, stream_idle_timeout: Duration) -> Result<Self, UpstreamError> {
        let non_stream_timeout = Duration::from_secs(cfg.non_stream_timeout_secs);
        let http = build_client(Provider::Anthropic, cfg.extra_ca_bundle_path.as_deref(), connect_timeout, stream_idle_timeout.max(non_stream_timeout))?;
        // `AnthropicConfig::validate` checks both values at boot. A direct caller gets an error too.
        let default_version = HeaderValue::from_str(&cfg.default_version).map_err(|_| UpstreamError::InvalidHeaderValue {
            provider: Provider::Anthropic,
            setting: "default_version",
        })?;
        // The real key is exposed only to build this header value.
        let mut api_key = HeaderValue::from_str(cfg.api_key.expose_secret()).map_err(|_| UpstreamError::InvalidHeaderValue {
            provider: Provider::Anthropic,
            setting: "api_key",
        })?;
        api_key.set_sensitive(true);
        Ok(Self {
            http,
            base_url: cfg.base_url.trim_end_matches('/').to_owned(),
            api_key,
            default_version,
            non_stream_timeout,
            stream_idle_timeout,
        })
    }

    /// Pick what to forward from the caller's headers: every `anthropic-*` value in order, plus
    /// `default_version` when the caller sent no `anthropic-version`.
    pub fn forward(&self, headers: &HeaderMap, query: Option<&str>) -> Forward {
        let mut out: Vec<(HeaderName, HeaderValue)> = Vec::new();
        for name in headers.keys().filter(|n| n.as_str().starts_with("anthropic-")) {
            for value in headers.get_all(name) {
                out.push((name.clone(), value.clone()));
            }
        }
        if !out.iter().any(|(n, _)| n.as_str() == "anthropic-version") {
            out.push((HeaderName::from_static("anthropic-version"), self.default_version.clone()));
        }
        Forward {
            query: query.map(str::to_owned),
            headers: out,
        }
    }

    /// Send one request upstream. `body` is the caller's raw body. `stream` picks the SSE path
    /// (no total timeout) or the buffered path (`non_stream_timeout`).
    pub async fn send(&self, route: AnthropicRoute, method: Method, body: Bytes, stream: bool, fwd: &Forward) -> Result<UpstreamResponse, UpstreamError> {
        let mut url = format!("{}{}", self.base_url, route.path());
        if let Some(q) = fwd.query.as_deref().filter(|q| !q.is_empty()) {
            url.push('?');
            url.push_str(q);
        }
        let is_get = method == Method::GET;
        let accept = if stream { "text/event-stream" } else { "application/json" };

        let mut request = self.http.request(method, url).header("x-api-key", self.api_key.clone()).header(ACCEPT, accept);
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

        if stream {
            Ok(UpstreamResponse::Stream {
                status,
                head,
                stream: idle_limited(response.bytes_stream().map(|r| r.map_err(StreamReadError::from)).boxed(), self.stream_idle_timeout),
            })
        } else {
            let body = response.bytes().await.map_err(|e| classify(Provider::Anthropic, e))?;
            Ok(UpstreamResponse::Full { status, head, body })
        }
    }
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
    use secrecy::SecretString;

    /// SMA-760: the Debug output shows the query length and the header names, never the values.
    #[test]
    fn debug_hides_forward_values() {
        let cfg = AnthropicConfig {
            base_url: "http://localhost".to_string(),
            api_key: SecretString::from("test-operator-key".to_string()),
            extra_ca_bundle_path: None,
            default_version: "2023-06-01".to_string(),
            non_stream_timeout_secs: 60,
        };
        let client = AnthropicClient::new(&cfg, Duration::from_secs(1), Duration::from_secs(1)).expect("client builds");
        let mut headers = HeaderMap::new();
        headers.insert("anthropic-beta", HeaderValue::from_static("CANARY-ARGS-7f3a"));
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        let fwd = client.forward(&headers, Some("k=CANARY-ARGS-7f3a"));
        assert_eq!(format!("{fwd:?}"), "Forward { query_len: Some(18), headers: [\"anthropic-beta\", \"anthropic-version\"], .. }");
        assert!(!format!("{fwd:#?}").contains("CANARY"));
    }
}
