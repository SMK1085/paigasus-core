// SPDX-License-Identifier: Apache-2.0
//! SMA-756: a fake MCP server. axum on `[::1]` with an ephemeral port. It records every request
//! with its method, path, all headers and the body, and answers each one with a [`Reply`] that the
//! test chooses from the request.
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use futures::StreamExt;
use serde_json::Value;

/// One request that the fake server received.
#[derive(Clone, Debug)]
pub struct McpRecorded {
    pub method: String,
    pub path: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl McpRecorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The body as JSON, or `Null` for an empty or non-JSON body.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// The JSON-RPC `method` of the body, if any.
    pub fn rpc_method(&self) -> Option<String> {
        self.json().get("method").and_then(Value::as_str).map(str::to_owned)
    }
}

/// The answer to one request.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub delay: Duration,
    /// After the body, more chunks, each after its pause.
    pub parts: Vec<(Duration, String)>,
    /// After the body and the parts, keep the connection open this long (an open SSE stream).
    pub hold_open: Duration,
    /// When set, the parts wait for this signal after the body (`notify_one` from the test).
    pub gate: Option<Arc<tokio::sync::Notify>>,
    /// Send the body again and again, until the peer closes the connection. The parts are not sent.
    pub endless: bool,
}

impl Reply {
    /// 200 `application/json` with `body`.
    pub fn json(body: impl Into<String>) -> Self {
        Reply {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.into(),
            delay: Duration::ZERO,
            parts: Vec::new(),
            hold_open: Duration::ZERO,
            gate: None,
            endless: false,
        }
    }

    /// `status` with no body.
    pub fn status(status: u16) -> Self {
        Reply {
            status,
            headers: Vec::new(),
            body: String::new(),
            delay: Duration::ZERO,
            parts: Vec::new(),
            hold_open: Duration::ZERO,
            gate: None,
            endless: false,
        }
    }

    /// `status` with `body` as `content_type`.
    pub fn with_body(status: u16, content_type: &str, body: impl Into<String>) -> Self {
        Reply {
            status,
            headers: vec![("content-type".into(), content_type.into())],
            body: body.into(),
            delay: Duration::ZERO,
            parts: Vec::new(),
            hold_open: Duration::ZERO,
            gate: None,
            endless: false,
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// 200 `text/event-stream` with `body`.
    pub fn sse(body: impl Into<String>) -> Self {
        Self::with_body(200, "text/event-stream", body)
    }

    /// After a pause of `pause`, send `chunk`.
    pub fn then(mut self, pause: Duration, chunk: impl Into<String>) -> Self {
        self.parts.push((pause, chunk.into()));
        self
    }

    /// Send the parts only after the test signals `gate`.
    pub fn gated(mut self, gate: Arc<tokio::sync::Notify>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Send the body again and again, until the peer closes the connection.
    pub fn endless(mut self) -> Self {
        self.endless = true;
        self
    }

    pub fn held_open(mut self, hold_open: Duration) -> Self {
        self.hold_open = hold_open;
        self
    }
}

type Script = Arc<dyn Fn(&McpRecorded) -> Reply + Send + Sync>;

#[derive(Clone)]
struct Shared {
    recorded: Arc<Mutex<Vec<McpRecorded>>>,
    script: Arc<Mutex<Script>>,
    /// The answers that ended because the peer closed the connection first.
    closed: Arc<AtomicUsize>,
}

/// Counts an answer as closed when it is dropped before its last part was sent: the handler or
/// its body stream was dropped because the peer closed the connection.
struct CloseGuard {
    closed: Arc<AtomicUsize>,
    done: bool,
}

impl CloseGuard {
    /// The last part was sent.
    fn disarm(&mut self) {
        self.done = true;
    }
}

impl Drop for CloseGuard {
    fn drop(&mut self) {
        if !self.done {
            self.closed.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The running fake server.
pub struct McpMock {
    pub port: u16,
    shared: Shared,
}

impl McpMock {
    /// Start the server with an answer for each request.
    pub async fn start(script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) -> Self {
        let shared = Shared {
            recorded: Arc::new(Mutex::new(Vec::new())),
            script: Arc::new(Mutex::new(Arc::new(script))),
            closed: Arc::new(AtomicUsize::new(0)),
        };
        let app = Router::new().fallback(handle).with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("[::1]:0").await.expect("bind [::1]");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        McpMock { port, shared }
    }

    /// The URL of the MCP endpoint.
    pub fn url(&self) -> String {
        format!("http://[::1]:{}/mcp", self.port)
    }

    /// Change the answers.
    pub fn script(&self, script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) {
        *self.shared.script.lock().unwrap() = Arc::new(script);
    }

    /// Every request so far, in order.
    pub fn recorded(&self) -> Vec<McpRecorded> {
        self.shared.recorded.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.shared.recorded.lock().unwrap().len()
    }

    /// The answers that ended because the peer closed the connection before the last part (a
    /// wait in `delayed`, the parts, or `held_open`).
    pub fn closed(&self) -> usize {
        self.shared.closed.load(Ordering::SeqCst)
    }
}

async fn handle(State(shared): State<Shared>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
    let recorded = McpRecorded {
        method: parts.method.to_string(),
        path: parts.uri.path().to_owned(),
        headers: parts.headers,
        body,
    };
    shared.recorded.lock().unwrap().push(recorded.clone());
    let script = shared.script.lock().unwrap().clone();
    let reply = script(&recorded);
    let mut guard = CloseGuard {
        closed: Arc::clone(&shared.closed),
        done: false,
    };
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }
    let body = if reply.endless {
        let chunk = Bytes::from(reply.body);
        // The body owns the guard, so a close of the peer counts.
        Body::from_stream(futures::stream::repeat_with(move || {
            let _open = &guard;
            Ok::<_, std::convert::Infallible>(chunk.clone())
        }))
    } else if reply.hold_open.is_zero() && reply.parts.is_empty() {
        guard.disarm();
        Body::from(reply.body)
    } else {
        let hold = reply.hold_open;
        let first = futures::stream::once(async move { Ok::<_, std::convert::Infallible>(Bytes::from(reply.body)) });
        let gate = reply.gate;
        let wait = futures::stream::once(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            Ok::<_, std::convert::Infallible>(Bytes::new())
        });
        let parts = futures::stream::iter(reply.parts).then(|(pause, chunk)| async move {
            tokio::time::sleep(pause).await;
            Ok::<_, std::convert::Infallible>(Bytes::from(chunk))
        });
        let tail = futures::stream::once(async move {
            tokio::time::sleep(hold).await;
            guard.disarm();
            Ok::<_, std::convert::Infallible>(Bytes::new())
        });
        Body::from_stream(first.chain(wait).chain(parts).chain(tail))
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(reply.status).expect("a valid status");
    for (name, value) in reply.headers {
        response
            .headers_mut()
            .insert(HeaderName::try_from(name).expect("a header name"), HeaderValue::try_from(value).expect("a header value"));
    }
    response
}
