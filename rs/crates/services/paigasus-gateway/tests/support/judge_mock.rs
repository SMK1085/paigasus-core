// SPDX-License-Identifier: Apache-2.0
//! SMA-857 § 7.3: a mock OpenAI-compatible judge on a loopback port. It serves
//! `POST /v1/chat/completions`, records every request body, and lets a test script the answer of
//! each request: a verdict, a delay, a status or any raw body.
//!
//! Each request is answered on its own task (axum serves connections at the same time), so a
//! slow answer never holds up another request. A test binary uses only part of the interface, so
//! the dead-code lint is off for the whole file (as in `webhook_mock.rs`, ruling C6).
#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response};
use axum::routing::post;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

/// The longest delay that a reply can have. A test never waits longer on the mock.
const MAX_DELAY: Duration = Duration::from_secs(10);

/// What the mock does with one request.
#[derive(Clone, Debug)]
pub struct JudgeReply {
    pub status: u16,
    pub body: String,
    /// Wait this long before the answer (at most 10 s).
    pub delay: Duration,
}

impl JudgeReply {
    /// A 200 chat-completions answer with a valid verdict. An allow uses the category `legit`
    /// when `category` is empty. The usage has `total_tokens = total_tokens`.
    pub fn verdict(block: bool, category: &str, total_tokens: u64) -> Self {
        let category = if category.is_empty() { "legit" } else { category };
        let score = if block { 0.9 } else { 0.1 };
        let answer = json!({"block": block, "score": score, "category": category, "reason": "mock verdict"}).to_string();
        let completion = total_tokens.min(10);
        let body = json!({
            "id": "chatcmpl-judge",
            "object": "chat.completion",
            "created": 1_790_942_400,
            "model": "mock-judge",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": answer, "refusal": null}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": total_tokens - completion, "completion_tokens": completion, "total_tokens": total_tokens}
        })
        .to_string();
        Self {
            status: 200,
            body,
            delay: Duration::ZERO,
        }
    }

    /// A 200 answer with `body` as it is.
    pub fn raw(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    /// The same answer after `delay`.
    pub fn after(mut self, delay: Duration) -> Self {
        self.delay = delay.min(MAX_DELAY);
        self
    }

    /// The same answer with another status.
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
}

type Script = dyn Fn(usize, &Value) -> JudgeReply + Send + Sync;

struct Shared {
    script: Box<Script>,
    seen: Mutex<Vec<(Value, Vec<u8>)>>,
}

/// A running mock judge. Dropping it stops the server.
pub struct JudgeMock {
    /// The server root. The judge table names `<url>/v1` as its `base_url`.
    pub url: String,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Drop for JudgeMock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl JudgeMock {
    /// Start a judge that answers each request with `script(index, body)`. The index counts
    /// requests from 0, in the order in which the mock finished reading their bodies. That is not
    /// always the order in which the requests came in, so a test of parallel requests chooses a
    /// reply by the body (for example by [`tool_of`]), not by the index. Call it inside a Tokio
    /// runtime.
    pub fn spawn(script: impl Fn(usize, &Value) -> JudgeReply + Send + Sync + 'static) -> JudgeMock {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        std_listener.set_nonblocking(true).expect("nonblocking");
        let port = std_listener.local_addr().expect("addr").port();
        let listener = tokio::net::TcpListener::from_std(std_listener).expect("listener");
        let shared = Arc::new(Shared {
            script: Box::new(script),
            seen: Mutex::new(Vec::new()),
        });
        let app = Router::new().route("/v1/chat/completions", post(handle)).with_state(Arc::clone(&shared));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        JudgeMock {
            url: format!("http://127.0.0.1:{port}"),
            shared,
            task,
        }
    }

    /// The `base_url` of a judge table for this mock.
    pub fn base_url(&self) -> String {
        format!("{}/v1", self.url)
    }

    /// The request bodies that the mock received, in body-read order, as the script index
    /// (`Null` for a body that is not JSON or that the mock could not read).
    pub fn requests(&self) -> Vec<Value> {
        self.shared.seen.lock().unwrap().iter().map(|(v, _)| v.clone()).collect()
    }

    /// The raw request bodies, in body-read order, as the script index (empty for a body that the
    /// mock could not read).
    pub fn raw_requests(&self) -> Vec<Vec<u8>> {
        self.shared.seen.lock().unwrap().iter().map(|(_, r)| r.clone()).collect()
    }
}

/// The user message of a judge request, parsed: the JSON object of prompt `p1`.
pub fn user_message(request: &Value) -> Value {
    let content = request["messages"][1]["content"].as_str().expect("a user message");
    serde_json::from_str(content).expect("the user message is JSON")
}

/// The tool of a judge request.
pub fn tool_of(request: &Value) -> String {
    user_message(request)["tool"].as_str().expect("a tool").to_owned()
}

async fn handle(State(shared): State<Arc<Shared>>, req: Request<Body>) -> Response<Body> {
    let raw = match axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024).await {
        Ok(b) => b.to_vec(),
        // A body over the cap or a read error: record it, and answer with an error, never with the
        // script, so a test does not see a normal reply for a body that the mock did not read.
        Err(e) => {
            shared.seen.lock().unwrap().push((Value::Null, Vec::new()));
            return Response::builder()
                .status(500)
                .header("content-type", "application/json")
                .body(Body::from(json!({"error": format!("judge mock: the body was not read: {e}")}).to_string()))
                .expect("response");
        }
    };
    let value: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let index = {
        let mut seen = shared.seen.lock().unwrap();
        seen.push((value.clone(), raw));
        seen.len() - 1
    };
    let reply = (shared.script)(index, &value);
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay.min(MAX_DELAY)).await;
    }
    Response::builder()
        .status(reply.status)
        .header("content-type", "application/json")
        .body(Body::from(reply.body))
        .expect("response")
}
