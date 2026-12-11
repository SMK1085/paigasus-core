// SPDX-License-Identifier: Apache-2.0

//! The HTTP client of the OTLP exporter: an async `reqwest::Client` on the service's tokio runtime.
//!
//! The OTel batch processor calls `send_bytes` from its own OS thread with no tokio runtime. So
//! the adapter spawns each request on the runtime handle that it holds.

use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use opentelemetry_http::{HttpClient, HttpError};
use reqwest::redirect::Policy;

use crate::config::SecretHeaders;
use crate::error::InitError;

/// The adapter reads at most this many bytes of a response body and discards the rest.
pub(crate) const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024;

/// The connect timeout is the smaller of 5 s and the request timeout.
pub(crate) fn connect_timeout(timeout: Duration) -> Duration {
    timeout.min(Duration::from_secs(5))
}

/// Read extra trust roots from a PEM bundle. They add to the trust store.
pub fn read_extra_roots(path: &Path) -> Result<Vec<reqwest::Certificate>, InitError> {
    let pem = std::fs::read(path).map_err(|source| InitError::CaRead { path: path.to_path_buf(), source })?;
    let roots = reqwest::Certificate::from_pem_bundle(&pem).map_err(|source| InitError::CaParse { path: path.to_path_buf(), source })?;
    if roots.is_empty() {
        return Err(InitError::CaEmpty { path: path.to_path_buf() });
    }
    Ok(roots)
}

/// Stops the spawned request task when the caller drops the export future.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An `opentelemetry_http::HttpClient` over an async `reqwest::Client`.
#[derive(Debug)]
pub struct TokioHttpClient {
    client: reqwest::Client,
    endpoint: url::Url,
    headers: SecretHeaders,
    timeout: Duration,
    runtime: tokio::runtime::Handle,
}

impl TokioHttpClient {
    /// Build the client. `extra_roots` add to the trust store. `timeout` bounds the whole request.
    pub fn new(endpoint: url::Url, headers: SecretHeaders, extra_roots: Vec<reqwest::Certificate>, timeout: Duration, runtime: tokio::runtime::Handle, exporter: &str) -> Result<Self, InitError> {
        let mut builder = reqwest::Client::builder()
            .redirect(Policy::none())
            .connect_timeout(connect_timeout(timeout))
            // No proxy variable may move trace data.
            .no_proxy();
        if !extra_roots.is_empty() {
            builder = builder.tls_certs_merge(extra_roots);
        }
        let client = builder.build().map_err(|source| InitError::Client {
            exporter: exporter.to_string(),
            source,
        })?;
        Ok(Self {
            client,
            endpoint,
            headers,
            timeout,
            runtime,
        })
    }
}

/// Send the request and read at most `MAX_RESPONSE_BODY_BYTES` of the response.
async fn execute(request: reqwest::RequestBuilder) -> Result<http::Response<Bytes>, HttpError> {
    let mut response = request.send().await.map_err(|e| e.without_url())?;
    let status = response.status();
    // The OTLP retry code reads `Retry-After` from the response. Keep only that header.
    let retry_after = response.headers().get(http::header::RETRY_AFTER).cloned();
    let mut body = Vec::new();
    while body.len() < MAX_RESPONSE_BODY_BYTES {
        match response.chunk().await.map_err(|e| e.without_url())? {
            Some(chunk) => body.extend_from_slice(&chunk),
            None => break,
        }
    }
    body.truncate(MAX_RESPONSE_BODY_BYTES);
    // Dropping the response closes the connection and discards the rest.
    drop(response);
    let mut builder = http::Response::builder().status(status);
    if let Some(value) = retry_after {
        builder = builder.header(http::header::RETRY_AFTER, value);
    }
    Ok(builder.body(Bytes::from(body))?)
}

#[async_trait::async_trait]
impl HttpClient for TokioHttpClient {
    async fn send_bytes(&self, request: http::Request<Bytes>) -> Result<http::Response<Bytes>, HttpError> {
        // The wire format is fixed: protobuf, with no compression. The SDK adds the headers of
        // `OTEL_EXPORTER_OTLP_*_HEADERS` to `request`, so no header of `request` is sent.
        let mut headers = http::HeaderMap::new();
        headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/x-protobuf"));
        for (name, value) in self.headers.iter() {
            headers.append(name.clone(), value.clone());
        }
        let builder = self.client.post(self.endpoint.clone()).headers(headers).body(request.into_body());
        let timeout = self.timeout;
        let mut guard = AbortOnDrop(self.runtime.spawn(async move {
            match tokio::time::timeout(timeout, execute(builder)).await {
                Ok(result) => result,
                Err(_) => Err(HttpError::from("the export request timed out")),
            }
        }));
        match (&mut guard.0).await {
            Ok(result) => result,
            Err(_) => Err(HttpError::from("the export task did not finish")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::read_headers_file;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    fn headers_of(text: &str) -> SecretHeaders {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("h");
        std::fs::write(&path, text).expect("write");
        read_headers_file(&path).expect("headers")
    }

    fn client(endpoint: &str, headers: SecretHeaders, timeout: Duration) -> Arc<TokioHttpClient> {
        Arc::new(TokioHttpClient::new(endpoint.parse().expect("url"), headers, Vec::new(), timeout, tokio::runtime::Handle::current(), "t").expect("client"))
    }

    fn ca_file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ca.pem");
        std::fs::write(&path, text).expect("write");
        (dir, path)
    }

    #[test]
    fn a_missing_ca_file_is_a_read_error_with_its_cause() {
        let (dir, _) = ca_file("");
        let missing = dir.path().join("missing.pem");
        let err = read_extra_roots(&missing).expect_err("missing");
        assert!(matches!(&err, InitError::CaRead { path, .. } if *path == missing), "{err:?}");
        let source = std::error::Error::source(&err).and_then(|s| s.downcast_ref::<std::io::Error>()).expect("an io source");
        assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn a_ca_file_without_a_pem_block_is_empty() {
        let (_dir, path) = ca_file("no pem block here\n");
        let err = read_extra_roots(&path).expect_err("empty");
        assert!(matches!(&err, InitError::CaEmpty { path: p } if *p == path), "{err:?}");
    }

    #[test]
    fn a_ca_file_with_a_broken_pem_block_is_a_parse_error_with_its_cause() {
        let (_dir, path) = ca_file("-----BEGIN CERTIFICATE-----\nnot base64 !!!\n-----END CERTIFICATE-----\n");
        let err = read_extra_roots(&path).expect_err("broken");
        assert!(matches!(&err, InitError::CaParse { path: p, .. } if *p == path), "{err:?}");
        assert!(std::error::Error::source(&err).is_some(), "{err:?}");
    }

    fn sdk_request(uri: &str) -> http::Request<Bytes> {
        http::Request::builder()
            .method("POST")
            .uri(uri)
            // An `OTEL_EXPORTER_OTLP_TRACES_HEADERS` variable can set these two in the SDK.
            .header("content-type", "text/plain")
            .header("content-encoding", "gzip")
            .header("x-sdk-extra", "1")
            .header("authorization", "Basic env")
            .body(Bytes::from_static(b"body"))
            .expect("request")
    }

    /// Call `send_bytes` as the batch thread does: from a blocking thread, with `block_on`.
    async fn send_from_batch_thread(c: Arc<TokioHttpClient>, req: http::Request<Bytes>) -> Result<http::Response<Bytes>, HttpError> {
        tokio::task::spawn_blocking(move || futures::executor::block_on(c.send_bytes(req))).await.expect("join")
    }

    #[derive(Clone, Default)]
    struct Seen {
        path: Arc<Mutex<Option<String>>>,
        method: Arc<Mutex<Option<String>>>,
        names: Arc<Mutex<BTreeSet<String>>>,
        auth: Arc<Mutex<Option<String>>>,
        content_type: Arc<Mutex<Option<String>>>,
    }

    async fn record_server() -> (String, Seen) {
        let seen = Seen::default();
        let s = seen.clone();
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let s = s.clone();
            async move {
                *s.path.lock().unwrap() = Some(req.uri().path().to_string());
                *s.method.lock().unwrap() = Some(req.method().to_string());
                *s.names.lock().unwrap() = req.headers().keys().map(|k| k.as_str().to_string()).collect();
                *s.auth.lock().unwrap() = req.headers().get("authorization").map(|v| v.to_str().unwrap().to_string());
                *s.content_type.lock().unwrap() = req.headers().get("content-type").map(|v| v.to_str().unwrap().to_string());
                "ok"
            }
        });
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = l.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(l, app).await });
        (format!("http://{addr}"), seen)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_request_goes_to_the_configured_endpoint_as_given() {
        let (base, seen) = record_server().await;
        let c = client(&format!("{base}/api/public/otel/v1/traces"), headers_of(""), Duration::from_secs(5));
        let resp = send_from_batch_thread(c, sdk_request("http://other/x")).await.expect("send");
        assert_eq!(resp.status(), 200);
        assert_eq!(seen.path.lock().unwrap().as_deref(), Some("/api/public/otel/v1/traces"));
        assert_eq!(seen.method.lock().unwrap().as_deref(), Some("POST"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_header_set_is_exact() {
        let (base, seen) = record_server().await;
        let h = headers_of("Authorization: Bearer sk-lf-1\nlangfuse-project-id: p1\nx-langfuse-ingestion-version: 4\n");
        let c = client(&format!("{base}/t"), h, Duration::from_secs(5));
        send_from_batch_thread(c, sdk_request("http://other/x")).await.expect("send");
        let expected: BTreeSet<String> = [
            "host",
            "content-length",
            "accept",
            "content-type",
            "authorization",
            "langfuse-project-id",
            "x-langfuse-ingestion-version",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(*seen.names.lock().unwrap(), expected);
        assert_eq!(seen.auth.lock().unwrap().as_deref(), Some("Bearer sk-lf-1"));
        assert_eq!(seen.content_type.lock().unwrap().as_deref(), Some("application/x-protobuf"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_429_keeps_its_retry_after_header() {
        let app = axum::Router::new().fallback(|| async { (http::StatusCode::TOO_MANY_REQUESTS, [("retry-after", "7"), ("x-other", "1")], "slow down") });
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = l.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(l, app).await });
        let c = client(&format!("http://{addr}/t"), headers_of(""), Duration::from_secs(5));
        let resp = send_from_batch_thread(c, sdk_request("http://other/x")).await.expect("send");
        assert_eq!(resp.status(), 429);
        assert_eq!(resp.headers().get("retry-after").map(|v| v.to_str().unwrap()), Some("7"));
        assert!(resp.headers().get("x-other").is_none(), "only Retry-After is kept");
    }

    /// A listener that accepts, never answers and reports when the socket reaches EOF.
    async fn silent_server() -> (String, tokio::sync::mpsc::UnboundedReceiver<Instant>) {
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = l.local_addr().expect("addr");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else { return };
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match s.read(&mut buf).await {
                            Ok(0) | Err(_) => {
                                let _ = tx.send(Instant::now());
                                return;
                            }
                            Ok(_) => {}
                        }
                    }
                });
            }
        });
        (format!("http://{addr}/t"), rx)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_that_never_answers_fails_within_the_timeout() {
        let (url, mut eof) = silent_server().await;
        let c = client(&url, headers_of(""), Duration::from_secs(1));
        let start = Instant::now();
        let result = send_from_batch_thread(c, sdk_request("http://other/x")).await;
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(2), "took {:?}", start.elapsed());
        // The task ended, so the socket closes (ruling P8).
        let closed = tokio::time::timeout(Duration::from_secs(1), eof.recv()).await;
        assert!(matches!(closed, Ok(Some(_))), "the server did not see the socket close");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dropped_export_aborts_the_request_task() {
        let (url, mut eof) = silent_server().await;
        // A long timeout, so that only the abort can close the socket.
        let c = client(&url, headers_of(""), Duration::from_secs(30));
        let fut = c.send_bytes(sdk_request("http://other/x"));
        let _ = tokio::time::timeout(Duration::from_millis(100), fut).await;
        let closed = tokio::time::timeout(Duration::from_secs(1), eof.recv()).await;
        assert!(matches!(closed, Ok(Some(_))), "the server did not see the socket close");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_response_body_is_capped_at_64_kib() {
        let app = axum::Router::new().fallback(|| async { vec![b'x'; 1024 * 1024] });
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = l.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(l, app).await });
        let c = client(&format!("http://{addr}/t"), headers_of(""), Duration::from_secs(5));
        let resp = send_from_batch_thread(c, sdk_request("http://other/x")).await.expect("send");
        assert_eq!(resp.body().len(), 65536);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_redirect_is_not_followed() {
        let hits = Arc::new(Mutex::new(0u32));
        let h = hits.clone();
        let second = axum::Router::new().fallback(move || {
            let h = h.clone();
            async move {
                *h.lock().unwrap() += 1;
                "second"
            }
        });
        let l2 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr2 = l2.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(l2, second).await });
        let target = format!("http://{addr2}/landing");
        let first = axum::Router::new().fallback(move || {
            let target = target.clone();
            async move { (axum::http::StatusCode::TEMPORARY_REDIRECT, [("location", target)]) }
        });
        let l1 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr1 = l1.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(l1, first).await });
        let c = client(&format!("http://{addr1}/t"), headers_of(""), Duration::from_secs(5));
        let resp = send_from_batch_thread(c, sdk_request("http://other/x")).await.expect("send");
        assert_eq!(resp.status(), 307);
        assert_eq!(*hits.lock().unwrap(), 0);
    }

    #[test]
    fn a_spawn_after_the_runtime_stopped_is_an_error() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let handle = rt.handle().clone();
        let c = TokioHttpClient::new("http://127.0.0.1:9/t".parse().expect("url"), headers_of_sync(), Vec::new(), Duration::from_secs(1), handle, "t").expect("client");
        drop(rt);
        let result = futures::executor::block_on(c.send_bytes(sdk_request("http://other/x")));
        assert!(result.is_err());
    }

    fn headers_of_sync() -> SecretHeaders {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("h");
        std::fs::write(&path, "").expect("write");
        read_headers_file(&path).expect("headers")
    }

    #[test]
    fn the_connect_timeout_is_the_smaller_of_5_s_and_the_timeout() {
        assert_eq!(connect_timeout(Duration::from_secs(10)), Duration::from_secs(5));
        assert_eq!(connect_timeout(Duration::from_secs(3)), Duration::from_secs(3));
    }
}
