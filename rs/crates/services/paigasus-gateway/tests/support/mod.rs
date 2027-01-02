// SPDX-License-Identifier: Apache-2.0

//! Reusable in-process mock OpenAI upstream for the gateway's egress tests (G6 here; G7 reuses
//! it). It binds an ephemeral `127.0.0.1` port, serves `POST /v1/chat/completions`, RECORDS the
//! request headers + body it received (so a test can assert the caller's key never arrived and the
//! injected real key did), and returns either a canned JSON body (non-stream) or an SSE stream of
//! ordered `data:` frames. Model: the ephemeral-listener pattern from `paigasus-iam`'s
//! `tests/support::start_mock_idp` / `tests/grpc_health.rs`.

// Not every test binary that includes this module uses every helper; silence the per-binary
// dead-code lint rather than sprinkle `#[allow]` on each item.
#![allow(dead_code)]

pub mod agent_calls;
pub mod agent_host;
pub mod agent_proxy;
pub mod gateway_process;
pub mod history_contract;
pub mod judge_mock;
pub mod lane;
pub mod limits;
pub mod limits_contract;
pub mod mcp_mock;
pub mod model_iam;
pub mod tcp_freeze;
pub mod tcp_gate;
pub mod usage;
pub mod usage_export_iam;
pub mod usage_pg;
pub mod usage_seed;
pub mod usage_service;
pub mod usage_world;
pub mod webhook_mock;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

/// What a request the mock received looked like (captured before any response is produced).
#[derive(Clone)]
pub struct RecordedRequest {
    /// The exact headers reqwest sent upstream — asserted against for header hygiene.
    pub headers: HeaderMap,
    /// The raw request body bytes (proves byte-lossless passthrough).
    pub body: Bytes,
    /// The request path the mock saw (SMA-769: which upstream route the gateway called).
    pub path: String,
    /// The HTTP method the mock saw.
    pub method: String,
    /// The raw query string, if any.
    pub query: Option<String>,
}

impl RecordedRequest {
    /// The value of a request header as a `&str`, or `None` if absent / non-ASCII.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// How the mock should answer `POST /v1/chat/completions`.
#[derive(Clone)]
enum MockResponse {
    /// Non-stream: return `status` with the given JSON body.
    Json { status: StatusCode, body: String },
    /// Stream: return `200 text/event-stream`, emitting each element as a `data: <event>\n\n`
    /// frame IN ORDER, streamed (never buffered into one blob server-side).
    Sse { events: Vec<String> },
    /// Stream: emit ONE `data:` frame, then hold the connection open FOREVER, carrying a
    /// [`CancelGuard`] that flips `cancelled` when the response body future is dropped — i.e. when
    /// the upstream request is cancelled on client disconnect. The client-abort proof (G8).
    AbortableStream { cancelled: Arc<AtomicBool> },
    /// Non-stream, after `delay`: drives the first-byte timeout (SMA-677 A4).
    DelayedJson { delay: Duration, status: StatusCode, body: String },
    /// Stream: emit each element VERBATIM as one frame — no `data:` prefix and no terminator are
    /// added, so a test controls line endings and record shape exactly (SMA-677).
    RawSse { chunks: Vec<String> },
    /// Non-stream with extra response headers and a chosen content type.
    JsonWithHeaders {
        status: StatusCode,
        content_type: String,
        headers: Vec<(String, String)>,
        body: String,
    },
    /// A `3xx` with a `location` header.
    Redirect { status: StatusCode, location: String },
    /// Chunked transfer with no `content-length`: `count` copies of `chunk` (`None` = endless).
    Chunked { status: StatusCode, chunk: Bytes, count: Option<usize> },
    /// A JSON answer with `status`, sent as the given chunks with a pause between them, so the
    /// gateway reads each chunk on its own (SMA-986: a key split across two chunks).
    SplitJson { status: StatusCode, chunks: Vec<String> },
}

/// A Drop guard carried inside the abortable-stream response body: dropping it (which hyper does
/// when the body future is dropped on client/upstream disconnect) flips the shared cancel flag.
struct CancelGuard(Arc<AtomicBool>);

impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct MockState {
    response: MockResponse,
    recorded: Mutex<Option<RecordedRequest>>,
    /// Every request, oldest first (SMA-986: a test of two orgs reads each header).
    history: Mutex<Vec<RecordedRequest>>,
    requests: AtomicUsize,
    /// Body bytes the chunked mode yielded into the response body stream.
    written: Arc<AtomicUsize>,
}

/// A running mock OpenAI server. Its `base_url` is what you feed into [`OpenAiConfig`]; the server
/// task is aborted on drop.
pub struct MockOpenAi {
    /// `http://127.0.0.1:<port>` — pass straight to `OpenAiConfig::base_url`.
    pub base_url: String,
    state: Arc<MockState>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockOpenAi {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl MockOpenAi {
    /// Start a mock that returns a canned JSON body with the given status (the non-stream path).
    pub async fn spawn_json(status: StatusCode, body: impl Into<String>) -> Self {
        Self::spawn(MockResponse::Json { status, body: body.into() }).await
    }

    /// Start a mock that streams the given events IN ORDER as SSE `data:` frames (the stream path).
    pub async fn spawn_sse(events: Vec<String>) -> Self {
        Self::spawn(MockResponse::Sse { events }).await
    }

    /// Start a mock whose stream yields ONE `data:` frame then holds the connection open forever,
    /// carrying a Drop guard that flips the returned `Arc<AtomicBool>` when the response body
    /// future is dropped. Use it to prove client-abort → cancel-on-drop propagates end-to-end: the
    /// flag can flip ONLY as a consequence of the upstream request being cancelled.
    pub async fn spawn_abortable_stream() -> (Self, Arc<AtomicBool>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mock = Self::spawn(MockResponse::AbortableStream { cancelled: Arc::clone(&cancelled) }).await;
        (mock, cancelled)
    }

    /// Start a mock that answers after `delay` (the non-stream path).
    pub async fn spawn_delayed_json(delay: Duration, status: StatusCode, body: impl Into<String>) -> Self {
        Self::spawn(MockResponse::DelayedJson { delay, status, body: body.into() }).await
    }

    /// Start a mock that streams each chunk verbatim (the stream path).
    pub async fn spawn_raw_sse(chunks: Vec<String>) -> Self {
        Self::spawn(MockResponse::RawSse { chunks }).await
    }

    /// Start a mock that answers with `status`, the content type (empty: none), the extra headers and the body.
    pub async fn spawn_json_with_headers(status: StatusCode, content_type: &str, headers: Vec<(String, String)>, body: impl Into<String>) -> Self {
        Self::spawn(MockResponse::JsonWithHeaders {
            status,
            content_type: content_type.to_owned(),
            headers,
            body: body.into(),
        })
        .await
    }

    /// Start a mock that answers every request with a redirect.
    pub async fn spawn_redirect(status: StatusCode, location: String) -> Self {
        Self::spawn(MockResponse::Redirect { status, location }).await
    }

    /// Start a mock that answers every path with a chunked body and no `content-length`: `count`
    /// copies of `chunk`, or an endless stream when `count` is `None` (SMA-759).
    pub async fn spawn_chunked(status: StatusCode, chunk: Bytes, count: Option<usize>) -> Self {
        Self::spawn(MockResponse::Chunked { status, chunk, count }).await
    }

    /// Start a mock that answers with `status` and a JSON body sent as `chunks`, with a pause of
    /// 50 ms between two chunks.
    pub async fn spawn_split_json(status: StatusCode, chunks: Vec<String>) -> Self {
        Self::spawn(MockResponse::SplitJson { status, chunks }).await
    }

    /// Body bytes the chunked mock has yielded into its response body so far.
    pub fn bytes_written(&self) -> usize {
        self.state.written.load(Ordering::SeqCst)
    }

    /// How many requests reached the upstream (SMA-677: a refused request makes none).
    pub fn request_count(&self) -> usize {
        self.state.requests.load(Ordering::SeqCst)
    }

    async fn spawn(response: MockResponse) -> Self {
        let state = Arc::new(MockState {
            response,
            recorded: Mutex::new(None),
            history: Mutex::new(Vec::new()),
            requests: AtomicUsize::new(0),
            written: Arc::new(AtomicUsize::new(0)),
        });
        let chunked = matches!(state.response, MockResponse::Chunked { .. });
        let mut router = Router::new()
            .route("/v1/chat/completions", post(handle))
            .route("/v1/responses", post(handle))
            .route("/v1/messages", post(handle))
            .route("/v1/messages/count_tokens", post(handle))
            .route("/v1/models", get(handle));
        if chunked {
            // The chunked mock answers every path, like a catch-all upstream.
            router = router.fallback(handle);
        }
        let router = router.with_state(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");

        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("mock openai server");
        });

        MockOpenAi { base_url, state, handle }
    }

    /// The request the mock last recorded (headers + body), or `None` if none arrived yet.
    pub fn recorded(&self) -> Option<RecordedRequest> {
        self.state.recorded.lock().expect("recorded lock not poisoned").clone()
    }

    /// Every request the mock recorded, oldest first.
    pub fn all_recorded(&self) -> Vec<RecordedRequest> {
        self.state.history.lock().expect("history lock not poisoned").clone()
    }
}

/// Records the inbound request, then answers per the configured [`MockResponse`]. `Bytes` is the
/// body-consuming extractor, so it comes last.
async fn handle(State(state): State<Arc<MockState>>, method: axum::http::Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    let rec = RecordedRequest {
        headers: headers.clone(),
        body: body.clone(),
        path: uri.path().to_owned(),
        method: method.to_string(),
        query: uri.query().map(str::to_owned),
    };
    state.history.lock().expect("history lock not poisoned").push(rec.clone());
    *state.recorded.lock().expect("recorded lock not poisoned") = Some(rec);

    match &state.response {
        MockResponse::JsonWithHeaders { status, content_type, headers, body } => {
            let mut b = Response::builder().status(*status);
            // An empty content type means: send none.
            if !content_type.is_empty() {
                b = b.header(axum::http::header::CONTENT_TYPE, content_type.as_str());
            }
            for (k, v) in headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.body(Body::from(body.clone())).expect("build response")
        }
        MockResponse::Redirect { status, location } => Response::builder()
            .status(*status)
            .header(axum::http::header::LOCATION, location.as_str())
            .body(Body::empty())
            .expect("build redirect"),
        MockResponse::DelayedJson { delay, status, body } => {
            tokio::time::sleep(*delay).await;
            (*status, [(axum::http::header::CONTENT_TYPE, "application/json")], body.clone()).into_response()
        }
        MockResponse::RawSse { chunks } => {
            let stream = futures::stream::iter(chunks.clone().into_iter().map(|c| Ok::<Bytes, std::convert::Infallible>(Bytes::from(c))));
            Response::builder()
                .status(StatusCode::OK)
                .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build sse response")
        }
        MockResponse::Chunked { status, chunk, count } => {
            use futures::StreamExt;
            let written = Arc::clone(&state.written);
            let chunk = chunk.clone();
            let len = chunk.len();
            // `map` runs when the body polls the stream, so the counter tracks bytes yielded.
            let counted = futures::stream::repeat(chunk).map(move |c| {
                written.fetch_add(len, Ordering::SeqCst);
                Ok::<Bytes, std::convert::Infallible>(c)
            });
            let body = match count {
                Some(n) => Body::from_stream(counted.take(*n)),
                None => Body::from_stream(counted),
            };
            Response::builder().status(*status).body(body).expect("build chunked response")
        }
        MockResponse::SplitJson { status, chunks } => {
            use futures::StreamExt;
            let stream = futures::stream::iter(chunks.clone().into_iter().enumerate()).then(|(i, c)| async move {
                if i > 0 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Ok::<Bytes, std::convert::Infallible>(Bytes::from(c))
            });
            Response::builder()
                .status(*status)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(stream))
                .expect("build split response")
        }
        MockResponse::Json { status, body } => (*status, [(axum::http::header::CONTENT_TYPE, "application/json")], body.clone()).into_response(),
        MockResponse::Sse { events } => {
            // Stream each event as its own frame via `Body::from_stream` — genuinely streamed
            // (frame by frame) rather than concatenated into a single buffered body, so the client
            // side exercises real incremental delivery.
            let frames = events.clone();
            let stream = futures::stream::iter(frames.into_iter().map(|e| Ok::<Bytes, std::convert::Infallible>(Bytes::from(format!("data: {e}\n\n")))));
            Response::builder()
                .status(StatusCode::OK)
                .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build sse response")
        }
        MockResponse::AbortableStream { cancelled } => {
            // A Drop guard that flips the cancel flag when the response body future is dropped.
            let guard = CancelGuard(Arc::clone(cancelled));
            let mut sent_first = false;
            // Yield ONE frame, then hold the connection open forever (`Poll::Pending`). The `move`
            // closure captures + OWNS `guard` (the `let _hold = &guard;` reference is load-bearing:
            // a `move` closure only captures what it uses), so `guard` drops exactly when this
            // stream — and hence the body future — is dropped on client/upstream disconnect,
            // flipping the flag. `Poll::Pending` with no waker registered is fine: the stream is
            // only ever advanced by the drop, never re-polled to completion.
            let stream = futures::stream::poll_fn(move |_cx| {
                if !sent_first {
                    sent_first = true;
                    return std::task::Poll::Ready(Some(Ok::<Bytes, std::convert::Infallible>(Bytes::from_static(b"data: hold\n\n"))));
                }
                let _hold = &guard;
                std::task::Poll::Pending
            });
            Response::builder()
                .status(StatusCode::OK)
                .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build sse response")
        }
    }
}

/// Bind an ephemeral port and serve ONE connection with a chunked `text/event-stream` response that
/// sends two `data:` frames then CLOSES the socket WITHOUT the terminating `0\r\n\r\n` chunk. reqwest
/// yields the two frames and then errors on the premature EOF — exactly the mid-stream failure the
/// handler's terminal-SSE-error adapter must handle. Returns the `http://…` base URL.
pub async fn spawn_truncated_sse() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            // Best-effort drain of the (small) request head+body so the client finishes sending.
            let mut buf = [0u8; 8192];
            let _ = sock.read(&mut buf).await;

            let frame1 = "data: first\n\n";
            let frame2 = "data: second\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{l1:x}\r\n{frame1}\r\n{l2:x}\r\n{frame2}\r\n",
                l1 = frame1.len(),
                l2 = frame2.len(),
            );
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.flush().await;
            // Drop `sock` here -> the connection closes mid-stream (no terminating chunk).
        }
    });
    format!("http://{addr}")
}
