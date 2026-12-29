// SPDX-License-Identifier: Apache-2.0

//! The SSE relay of the MCP proxy (SMA-756 §§ 5.4.3-5.4.6).
//!
//! The upstream body is split with the splitter of the LLM path (`paigasus_gateway_core::sse`), so
//! an event with no `data` (the priming event of a 2025-11-25 server, O7) is not a message and is
//! skipped. Each other event is parsed strictly and classified (§ 5.4.2):
//! - an allowed notification goes to the client at once, re-framed as a plain `data:` event, so no
//!   `id:`, `retry:` or `event:` field reaches the client and the client does not try to resume;
//! - a server `ping` is answered by the gateway with `{"result":{}}`, and every other server request
//!   with `-32601`. The answer is a separate `POST` to the route URL with the same
//!   `Mcp-Session-Id` and the same credential. The client never sees the request;
//! - the response with the id of the forwarded request is held until the result decision of the
//!   [`PendingCall`] is done, then goes to the client, and the relay ends;
//! - a response with another id (compared as JSON values, P-4), any other notification and a
//!   response on a `GET` stream are dropped and counted.
//!
//! The relay ends at the end of the upstream body, after `sse_idle_timeout_ms` with no byte, after
//! `sse_max_stream_secs` (a hard bound, checked before each event and on each answer `POST`), at
//! an event over `max_event_bytes`, at the server request after [`MAX_SERVER_REQUESTS`], and (on a
//! call stream) at a message that does not parse. When a call is still open then, the client gets
//! the answer of the [`PendingCall`] for the [`Failure`] (the result decision gives the notice for
//! an oversized event, and for a malformed message in enforce mode), else a JSON-RPC error with the
//! reason `mcp-upstream-unavailable`. A stream slot
//! ([`StreamGuard`]) in the context is held until the client body reaches its last event or the
//! client goes away.
//!
//! These limits hold for the upstream also when the client does not read (SMA-1104). While the client
//! takes no event, the relay does not read the upstream, so only `sse_max_stream_secs` runs. One
//! event that passed the checks before the limit can still wait for the client.
//!
//! On a 2026-07-28 stream (`RelayCtx.era`, SMA-934 § 5.6, § 5.11, § 5.14) the relay parses with the
//! modern key set and uses the modern server table: only `notifications/progress` reaches the
//! client, and a server request is not answered and ends the call as [`Failure::Malformed`].

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::future::BoxFuture;
use futures::{Stream, StreamExt, stream};
use paigasus_gateway_core::mcp::{Class, Direction, Era, JsonRpcError, Kind, Message, Route, classify_in, error_response, parse_message, parse_modern_message, ping_result};
use paigasus_gateway_core::sse::{SseItem, SseSplitter, frame};
use paigasus_net_guard::redact_url;
use reqwest::header::HeaderValue;
use reqwest::{Method, Url};
use secrecy::SecretString;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use uuid::Uuid;

use super::proxy::{APPLICATION_JSON, MALFORMED, UPSTREAM_UNAVAILABLE, count, is_upstream_unavailable, request_id};
use super::streams::StreamGuard;
use crate::adapters::mcp::client::McpParamHeaders;
use crate::adapters::mcp::{McpClients, UpstreamRequest};

/// The longest wait for the gateway's own answer to a server request. The relay waits for it, so
/// it is short.
const SERVER_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// The `Accept` of the gateway's own `POST`: both answer types, as the transport requires.
const ANSWER_ACCEPT: &str = "application/json, text/event-stream";
/// The SSE event type of an MCP message. An event with another type is not a message.
const MESSAGE_EVENT: &str = "message";
/// The most server requests that one stream may carry. The next one ends the stream: each answer
/// is a `POST` that the relay waits for, so a flood would hold the stream.
pub(crate) const MAX_SERVER_REQUESTS: u32 = 32;

/// The result decision on a held response.
#[derive(Debug, Clone, PartialEq)]
pub enum ResultDecision {
    /// Send the server's message unchanged.
    Pass,
    /// Send this message instead.
    Replace(Value),
    /// The server's message is dropped (it cannot be decided); send this answer instead. The
    /// relay counts it once, as a dropped response (SMA-934 § 5.7).
    Dropped(Value),
}

/// The decision on the response of a call. It gets the parsed response and may wait (for example
/// for a screen); the response is held until it is done.
pub type ResultDecider = Box<dyn FnOnce(&Message) -> BoxFuture<'static, ResultDecision> + Send>;

/// Why a call stream ended before the response of its call came (§§ 5.4.1, 5.4.5, 5.5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// A message that does not parse. It can be the response, so the call fails closed.
    Malformed,
    /// An event over `max_event_bytes`. It can be the response, which the gateway cannot scan.
    TooLarge,
    /// The upstream ended, broke, went idle, ran over its stream time or over the server-request cap.
    Unavailable,
}

/// The answer to the client when a call stream ends with `Failure` before its response.
pub type FailureAnswer = Box<dyn FnOnce(Failure) -> Value + Send>;

/// The call that a `POST` stream answers: the id of the forwarded request, the decision on its
/// response and the answer when the stream fails first.
pub struct PendingCall {
    id: Value,
    decide: ResultDecider,
    /// `None`: every failure gives `mcp-upstream-unavailable`.
    fail: Option<FailureAnswer>,
}

impl PendingCall {
    /// A call whose response passes unchanged.
    #[must_use]
    pub fn pass(id: Value) -> Self {
        Self::with_decider(id, Box::new(|_| Box::pin(async { ResultDecision::Pass })))
    }

    /// A call whose response waits for `decide`.
    #[must_use]
    pub fn with_decider(id: Value, decide: ResultDecider) -> Self {
        PendingCall { id, decide, fail: None }
    }

    /// The same call, with `fail` as the answer when the stream fails before the response.
    #[must_use]
    pub fn with_failure(mut self, fail: FailureAnswer) -> Self {
        self.fail = Some(fail);
        self
    }

    /// The client's answer for `failure`.
    fn failed(self, failure: Failure) -> Value {
        match self.fail {
            Some(fail) => fail(failure),
            None => error_response(&self.id, &JsonRpcError::UPSTREAM_UNAVAILABLE),
        }
    }
}

impl std::fmt::Debug for PendingCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCall").field("id", &self.id).finish_non_exhaustive()
    }
}

/// What the relay needs besides the body: the route for the gateway's own answers, the limits and
/// the stream slot.
pub(crate) struct RelayCtx {
    pub clients: Arc<McpClients>,
    pub org: Uuid,
    pub url: Url,
    /// The `Mcp-Session-Id` of the gateway's answers to server requests.
    pub session: Option<HeaderValue>,
    pub version: Option<HeaderValue>,
    /// Goes to the route URL only.
    pub authorization: Option<SecretString>,
    pub idle_timeout: Duration,
    pub max_stream: Duration,
    pub max_event_bytes: usize,
    /// The era of the request: it selects the parse and the server table (SMA-934 § 5.6, § 5.11).
    pub era: Era,
    /// The open-stream slot of the stream. [`relay_stream`] moves it into the client body.
    pub guard: Option<StreamGuard>,
}

/// One result of the reader.
enum Step {
    /// An allowed message for the client, re-framed.
    Client(Bytes),
    /// The response to the pending call, with its `data` bytes.
    Response(Message, Vec<u8>),
    /// The relay ends, for this reason.
    End(Failure),
}

struct Relay<S> {
    upstream: Pin<Box<S>>,
    splitter: SseSplitter,
    items: VecDeque<SseItem>,
    ended: bool,
    deadline: Instant,
    /// The server requests answered so far.
    server_requests: u32,
    /// `false` when no client stream exists (`first_response`): an allowed notification is dropped.
    forward: bool,
    ctx: RelayCtx,
}

impl<S> Relay<S>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send,
{
    fn new(upstream: S, ctx: RelayCtx, forward: bool) -> Self {
        Relay {
            upstream: Box::pin(upstream),
            splitter: SseSplitter::new(ctx.max_event_bytes),
            items: VecDeque::new(),
            ended: false,
            deadline: Instant::now() + ctx.max_stream,
            server_requests: 0,
            forward,
            ctx,
        }
    }

    /// The next SSE item, or `None` at the end, the idle timeout, the stream time or a read error.
    async fn next_item(&mut self) -> Option<SseItem> {
        loop {
            // A hard bound: the time is checked before each item, also when the items come from
            // one chunk and the upstream is never polled again.
            if Instant::now() >= self.deadline {
                if !self.ended {
                    tracing::warn!(target_url = %redact_url(self.ctx.url.as_str()), "MCP SSE stream over sse_max_stream_secs; ended");
                    self.ended = true;
                }
                self.items.clear();
                return None;
            }
            if let Some(item) = self.items.pop_front() {
                return Some(item);
            }
            if self.ended {
                return None;
            }
            let wait = (Instant::now() + self.ctx.idle_timeout).min(self.deadline);
            match tokio::time::timeout_at(wait, self.upstream.next()).await {
                Err(_) => {
                    tracing::warn!(target_url = %redact_url(self.ctx.url.as_str()), "MCP SSE stream idle or over its time; ended");
                    self.ended = true;
                }
                Ok(Some(Ok(chunk))) => self.items.extend(self.splitter.push(&chunk)),
                Ok(Some(Err(_))) => {
                    tracing::warn!(target_url = %redact_url(self.ctx.url.as_str()), "MCP SSE stream broke");
                    self.ended = true;
                }
                Ok(None) => {
                    self.ended = true;
                    self.items.extend(self.splitter.finish());
                }
            }
        }
    }

    /// Read until a message for the client, the response with the id `expected`, or the end.
    async fn step(&mut self, expected: Option<&Value>) -> Step {
        let era = self.ctx.era;
        while let Some(item) = self.next_item().await {
            let SseItem::Record(record) = item else {
                count(era, Direction::ToClient, MALFORMED, "dropped");
                tracing::warn!(target_url = %redact_url(self.ctx.url.as_str()), "MCP SSE event over max_event_bytes; stream ended");
                return Step::End(Failure::TooLarge);
            };
            if record.event.as_deref().is_some_and(|e| e != MESSAGE_EVENT) {
                count(era, Direction::ToClient, MALFORMED, "dropped");
                continue;
            }
            let parsed = match era {
                Era::Legacy => parse_message(&record.data),
                Era::Modern => parse_modern_message(&record.data),
            };
            let Ok(message) = parsed else {
                count(era, Direction::ToClient, MALFORMED, "dropped");
                // On a call stream the bad message may be the response: fail closed (§ 5.4.1).
                if expected.is_some() {
                    return Step::End(Failure::Malformed);
                }
                continue;
            };
            let (class, route) = classify_in(era, Direction::ToClient, &message, false);
            let id = message.id.clone().unwrap_or(Value::Null);
            match (route, message.kind) {
                (Route::Forward, Kind::Response) => {
                    // P-4: the ids are compared as JSON values, so `1` and `"1"` differ.
                    if expected.is_some_and(|id| message.id.as_ref() == Some(id)) {
                        return Step::Response(message, record.data);
                    }
                    count(era, Direction::ToClient, class.as_str(), "dropped");
                }
                (Route::Forward, _) if self.forward => {
                    count(era, Direction::ToClient, class.as_str(), "forwarded");
                    return Step::Client(frame(None, &record.data));
                }
                (Route::AnswerPingToServer | Route::AnswerMethodNotFoundToServer, _) => {
                    if self.server_requests >= MAX_SERVER_REQUESTS {
                        count(era, Direction::ToClient, class.as_str(), "dropped");
                        tracing::warn!(target_url = %redact_url(self.ctx.url.as_str()), "MCP SSE stream over {MAX_SERVER_REQUESTS} server requests; ended");
                        return Step::End(Failure::Unavailable);
                    }
                    self.server_requests += 1;
                    let answer = if route == Route::AnswerPingToServer {
                        ping_result(&id)
                    } else {
                        error_response(&id, &JsonRpcError::METHOD_NOT_FOUND)
                    };
                    answer_server(&self.ctx, &answer, self.deadline).await;
                    count(era, Direction::ToClient, class.as_str(), "answered");
                }
                // SMA-934 § 5.14: a server request on a modern stream is not answered and not
                // forwarded. It ends the call as a malformed upstream result.
                (Route::EndCall, _) => {
                    count(era, Direction::ToClient, class.as_str(), "dropped");
                    tracing::warn!(target_url = %redact_url(self.ctx.url.as_str()), "MCP server request on a 2026-07-28 stream; call ended");
                    return Step::End(Failure::Malformed);
                }
                _ => count(era, Direction::ToClient, class.as_str(), "dropped"),
            }
        }
        Step::End(Failure::Unavailable)
    }
}

/// § 5.4.3: the gateway's answer to a server request, as a `POST` to the route URL with the
/// session id. A failure is logged only; the server's answer is not read. The wait ends at
/// [`SERVER_ANSWER_TIMEOUT`] or at the stream `deadline`, whichever comes first.
async fn answer_server(ctx: &RelayCtx, answer: &Value, deadline: Instant) {
    let request = UpstreamRequest {
        method: Method::POST,
        body: Some(Bytes::from(answer.to_string())),
        accept: Some(HeaderValue::from_static(ANSWER_ACCEPT)),
        content_type: Some(HeaderValue::from_static(APPLICATION_JSON)),
        session: ctx.session.clone(),
        version: ctx.version.clone(),
        authorization: ctx.authorization.clone(),
        mcp_method: None,
        mcp_name: None,
        mcp_params: McpParamHeaders::default(),
        request_id: request_id(),
    };
    let until = (Instant::now() + SERVER_ANSWER_TIMEOUT).min(deadline);
    match tokio::time::timeout_at(until, ctx.clients.send(ctx.org, &ctx.url, request)).await {
        Ok(Ok(_)) => {}
        Ok(Err(refusal)) => tracing::debug!(target_url = %redact_url(ctx.url.as_str()), refusal = ?refusal, "MCP answer to a server request failed"),
        Err(_) => tracing::debug!(target_url = %redact_url(ctx.url.as_str()), "MCP answer to a server request timed out"),
    }
}

/// The client body of an SSE answer. With a `call` (a `POST`), the stream ends after the response
/// of the call, or with a `mcp-upstream-unavailable` error when the upstream ends first. Without a
/// call (a `GET`), every response is dropped and the stream ends with the upstream.
///
/// The relay runs in a task of its own (SMA-1104), because the server polls the body only while the
/// client reads: a limit in the body does not hold for a client that does not read. The task ends
/// with the upstream, at a limit, after the answer to the call, or when the body is dropped.
pub(crate) fn relay_stream<S>(upstream: S, call: Option<PendingCall>, mut ctx: RelayCtx) -> impl Stream<Item = Bytes> + Send + 'static
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    // The body holds the slot, not the task. So a dropped body frees it at once, and a client that
    // does not read keeps it, because its last events still use memory.
    let guard = ctx.guard.take();
    let era = ctx.era;
    // The answer when the task is lost, and whether the call is a decided `tools/call`.
    let lost = call.as_ref().map(|c| (error_frame(&c.id), c.fail.is_some()));
    let relay = Relay::new(upstream, ctx, true);
    let (events, mut body) = mpsc::channel(1);
    // The last event goes around the channel, so the task never waits for the client after the end.
    let (last_tx, last) = oneshot::channel();
    tokio::spawn(async move {
        let last = tokio::select! {
            last = run(relay, call, &events) => last,
            () = events.closed() => return,
        };
        let _ = last_tx.send(last);
    });
    let last = async move {
        // The body is still here, so an error means that the task panicked.
        let last = last.await.unwrap_or_else(|_| {
            tracing::error!("MCP SSE relay task lost; stream ended");
            lost.map(|(answer, decided)| {
                if decided {
                    count(era, Direction::ToClient, Class::ToolsCall.as_str(), UPSTREAM_UNAVAILABLE);
                }
                answer
            })
        });
        drop(guard);
        last
    };
    stream::poll_fn(move |cx| body.poll_recv(cx)).chain(stream::once(last).flat_map(stream::iter))
}

/// Relay until the end of the stream. The result is the last event for the client: the answer to `call`.
async fn run<S>(mut relay: Relay<S>, call: Option<PendingCall>, events: &mpsc::Sender<Bytes>) -> Option<Bytes>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send,
{
    let era = relay.ctx.era;
    loop {
        // The place comes before the read. So the relay reads and counts at most one event ahead of
        // the client. With no place at the deadline, `step` finds the stream time over and ends.
        let place = match tokio::time::timeout_at(relay.deadline, events.reserve()).await {
            Ok(Ok(place)) => Some(place),
            // The client went away.
            Ok(Err(_)) => return None,
            Err(_) => None,
        };
        match relay.step(call.as_ref().map(|c| &c.id)).await {
            Step::Client(bytes) => {
                if let Some(place) = place {
                    place.send(bytes);
                }
            }
            Step::Response(message, raw) => {
                // The decision can wait past the deadline. The upstream is not needed for it.
                drop(relay);
                // `step` returns a response only for a call.
                let call = call?;
                return Some(match (call.decide)(&message).await {
                    ResultDecision::Pass => {
                        count(era, Direction::ToClient, Class::Response.as_str(), "forwarded");
                        frame(None, &raw)
                    }
                    ResultDecision::Replace(value) => {
                        count(era, Direction::ToClient, Class::Response.as_str(), "rewritten");
                        frame(None, value.to_string().as_bytes())
                    }
                    ResultDecision::Dropped(value) => {
                        count(era, Direction::ToClient, Class::Response.as_str(), "dropped");
                        frame(None, value.to_string().as_bytes())
                    }
                });
            }
            Step::End(failure) => {
                let call = call?;
                // Only a decided `tools/call` has a failure answer of its own (`with_failure`).
                let decided = call.fail.is_some();
                let answer = call.failed(failure);
                if decided && is_upstream_unavailable(&answer) {
                    count(era, Direction::ToClient, Class::ToolsCall.as_str(), UPSTREAM_UNAVAILABLE);
                }
                return Some(frame(None, answer.to_string().as_bytes()));
            }
        }
    }
}

/// The `mcp-upstream-unavailable` error for the call `id`, as an event.
fn error_frame(id: &Value) -> Bytes {
    frame(None, error_response(id, &JsonRpcError::UPSTREAM_UNAVAILABLE).to_string().as_bytes())
}

/// The response to `id` from an SSE answer, for an answer that the gateway re-serialises as JSON
/// (`initialize`, and a 2026-07-28 `server/discover`). Server requests are answered as in a relay; every other message is dropped, as
/// there is no client stream. `None` when the stream ends first. The caller sets
/// `ctx.max_stream` to the time left until the `json_timeout_ms` deadline of the request.
pub(crate) async fn first_response<S>(upstream: S, id: Value, ctx: RelayCtx) -> Option<Bytes>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send,
{
    let mut relay = Relay::new(upstream, ctx, false);
    loop {
        match relay.step(Some(&id)).await {
            // Not returned when `forward` is off: `step` counts and drops the message itself.
            Step::Client(_) => {}
            Step::Response(_, raw) => return Some(Bytes::from(raw)),
            Step::End(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::McpConfig;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Poll;

    fn ctx(max_event_bytes: usize) -> RelayCtx {
        let clients = McpClients::build(&McpConfig::default(), Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("clients");
        RelayCtx {
            clients: Arc::new(clients),
            org: Uuid::nil(),
            // Never reached: the tests send no server request.
            url: Url::parse("https://mcp.invalid/mcp").unwrap(),
            session: None,
            version: None,
            authorization: None,
            idle_timeout: Duration::from_secs(5),
            max_stream: Duration::from_secs(60),
            max_event_bytes,
            era: Era::Legacy,
            guard: None,
        }
    }

    fn body(text: &'static str) -> impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static {
        stream::iter([Ok(Bytes::from_static(text.as_bytes()))])
    }

    const PROGRESS: &str = r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"t","progress":1}}"#;
    const RESULT: &str = r#"{"jsonrpc":"2.0","id":7,"result":{"content":[]}}"#;

    /// Review Focus 2: the response is held until the decision is done, and the decision's
    /// message replaces it. The progress before it is not held.
    #[tokio::test]
    async fn a_held_response_waits_for_the_decision() {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let call = PendingCall::with_decider(
            Value::from(7),
            Box::new(move |_| {
                Box::pin(async move {
                    let _ = rx.await;
                    ResultDecision::Replace(serde_json::json!({"jsonrpc":"2.0","id":7,"result":{"replaced":true}}))
                })
            }),
        );
        let text = format!("data: {PROGRESS}\n\ndata: {RESULT}\n\ndata: {PROGRESS}\n\n");
        let upstream = stream::iter([Ok(Bytes::from(text))]);
        let mut out = Box::pin(relay_stream(upstream, Some(call), ctx(4096)));
        assert_eq!(out.next().await, Some(frame(None, PROGRESS.as_bytes())), "progress passes at once");
        let held = tokio::time::timeout(Duration::from_millis(200), out.next()).await;
        assert!(held.is_err(), "the response waits for the decision: {held:?}");
        tx.send(()).unwrap();
        let got = out.next().await.expect("the decided response");
        assert_eq!(got, frame(None, br#"{"jsonrpc":"2.0","id":7,"result":{"replaced":true}}"#));
        assert_eq!(out.next().await, None, "the call is answered: nothing after the response");
    }

    /// `sse_max_stream_secs` is a hard bound: events that came in one chunk before the bound are
    /// not sent after it. The clock is paused, so a slow runner cannot pass the bound early.
    #[tokio::test(start_paused = true)]
    async fn the_stream_time_is_checked_before_each_event() {
        let text = format!("data: {PROGRESS}\n\ndata: {PROGRESS}\n\ndata: {PROGRESS}\n\n");
        let mut short = ctx(4096);
        short.max_stream = Duration::from_millis(100);
        let mut out = Box::pin(relay_stream(stream::iter([Ok(Bytes::from(text))]), Some(PendingCall::pass(Value::from(7))), short));
        assert_eq!(out.next().await, Some(frame(None, PROGRESS.as_bytes())));
        tokio::time::advance(Duration::from_millis(150)).await;
        let unavailable = error_frame(&Value::from(7));
        assert_eq!(out.next().await, Some(unavailable), "no event after the bound");
        assert_eq!(out.next().await, None);
    }

    /// Each end of a call stream reaches the failure answer with its own cause.
    #[tokio::test]
    async fn each_failure_reaches_the_failure_answer() {
        let cases: [(&'static str, Failure); 3] = [
            ("data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"a\":1,\"a\":2}}\n\n", Failure::Malformed),
            (
                "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"text\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}}\n\n",
                Failure::TooLarge,
            ),
            ("", Failure::Unavailable),
        ];
        for (text, want) in cases {
            let call = PendingCall::pass(Value::from(7)).with_failure(Box::new(|f| serde_json::json!({"failure": format!("{f:?}")})));
            let got: Vec<Bytes> = relay_stream(body(text), Some(call), ctx(64)).collect().await;
            assert_eq!(got, vec![frame(None, serde_json::json!({"failure": format!("{want:?}")}).to_string().as_bytes())], "{want:?}");
        }
    }

    #[tokio::test]
    async fn a_pass_sends_the_server_bytes() {
        let upstream = body("id: 1\nretry: 10\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n");
        let got: Vec<Bytes> = relay_stream(upstream, Some(PendingCall::pass(Value::from(7))), ctx(4096)).collect().await;
        assert_eq!(got, vec![Bytes::from_static(b"data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n")]);
    }

    #[tokio::test]
    async fn another_event_type_is_not_a_message() {
        let upstream = body("event: other\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n");
        let got: Vec<Bytes> = relay_stream(upstream, Some(PendingCall::pass(Value::from(7))), ctx(4096)).collect().await;
        assert_eq!(got.len(), 1);
        assert_eq!(got, vec![error_frame(&Value::from(7))]);
    }

    #[tokio::test]
    async fn a_get_stream_ends_with_the_upstream_and_drops_responses() {
        let upstream = body("data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n");
        let got: Vec<Bytes> = relay_stream(upstream, None, ctx(4096)).collect().await;
        assert_eq!(got, vec![frame(None, br#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#)]);
    }

    #[tokio::test]
    async fn first_response_skips_other_messages() {
        let text = format!("data: {PROGRESS}\n\ndata: {RESULT}\n\n");
        let got = first_response(stream::iter([Ok(Bytes::from(text))]), Value::from(7), ctx(4096)).await;
        assert_eq!(got.as_deref(), Some(RESULT.as_bytes()));
        assert_eq!(first_response(body(""), Value::from(7), ctx(4096)).await, None);
    }

    /// An upstream that never ends. `polls` counts its reads, and `open` is alone when it was dropped.
    fn upstream(item: Option<String>, polls: &Arc<AtomicUsize>, open: &Arc<()>) -> impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static {
        let (polls, open) = (Arc::clone(polls), Arc::clone(open));
        stream::poll_fn(move |_| {
            let _open = &open;
            polls.fetch_add(1, Ordering::SeqCst);
            match &item {
                Some(text) => Poll::Ready(Some(Ok(Bytes::from(text.clone())))),
                None => Poll::Pending,
            }
        })
    }

    /// SMA-1104: nobody polls the client body, as for a client that does not read. The stream time
    /// ends the upstream, the memory has a limit, and the client that reads again gets the error.
    #[tokio::test(start_paused = true)]
    async fn the_stream_time_ends_the_upstream_of_a_body_that_nobody_polls() {
        let (polls, open) = (Arc::new(AtomicUsize::new(0)), Arc::new(()));
        let relay = relay_stream(upstream(Some(format!("data: {PROGRESS}\n\n")), &polls, &open), Some(PendingCall::pass(Value::from(7))), ctx(4096));
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert_eq!(Arc::strong_count(&open), 2, "before the limit the upstream is open");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(Arc::strong_count(&open), 1, "the limit dropped the upstream");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "no read ahead of the client");
        let unavailable = error_frame(&Value::from(7));
        assert_eq!(relay.collect::<Vec<_>>().await, vec![frame(None, PROGRESS.as_bytes()), unavailable]);
    }

    /// SMA-1104: the idle limit also holds with nobody at the client body.
    #[tokio::test(start_paused = true)]
    async fn the_idle_limit_ends_the_upstream_of_a_body_that_nobody_polls() {
        let (polls, open) = (Arc::new(AtomicUsize::new(0)), Arc::new(()));
        let _relay = relay_stream(upstream(None, &polls, &open), None, ctx(4096));
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(Arc::strong_count(&open), 1, "the idle limit is 5 s");
    }

    /// The client goes away while the relay waits: for the server, for the client or for a decision.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_body_ends_the_relay() {
        // The owners of `open`: the test, the decision and the upstream, which ends before a decision.
        for (item, owners) in [(None, 3), (Some(format!("data: {PROGRESS}\n\n")), 3), (Some(format!("data: {RESULT}\n\n")), 2)] {
            let (polls, open) = (Arc::new(AtomicUsize::new(0)), Arc::new(()));
            let held = Arc::clone(&open);
            let decide = move |_: &Message| -> BoxFuture<'static, ResultDecision> {
                Box::pin(async move {
                    let _held = held;
                    std::future::pending().await
                })
            };
            let call = PendingCall::with_decider(Value::from(7), Box::new(decide));
            let relay = relay_stream(upstream(item.clone(), &polls, &open), Some(call), ctx(4096));
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(Arc::strong_count(&open), owners, "{item:?}");
            drop(relay);
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(Arc::strong_count(&open), 1, "{item:?}");
        }
    }

    /// A decision that panics ends the call with an error answer, one log line and one count.
    #[tokio::test]
    async fn a_lost_relay_answers_the_call() {
        for decided in [true, false] {
            let (logs, _logs) = paigasus_logging::test_support::capture_logs();
            let recorder = metrics_util::debugging::DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            let _recorder = metrics::set_default_local_recorder(&recorder);
            let mut call = PendingCall::with_decider(Value::from(7), Box::new(|_| Box::pin(async { panic!("a test panic") })));
            if decided {
                call = call.with_failure(Box::new(|_| Value::Null));
            }
            let upstream = stream::iter([Ok(Bytes::from(format!("data: {RESULT}\n\n")))]);
            let got: Vec<Bytes> = relay_stream(upstream, Some(call), ctx(4096)).collect().await;
            assert_eq!(got, vec![error_frame(&Value::from(7))]);
            assert_eq!(logs.text().matches("MCP SSE relay task lost; stream ended").count(), 1, "{}", logs.text());
            let failures = snapshotter
                .snapshot()
                .into_vec()
                .into_iter()
                .filter(|(key, ..)| key.key().labels().any(|l| l.value() == UPSTREAM_UNAVAILABLE))
                .map(|(.., value)| value)
                .collect::<Vec<_>>();
            let want = if decided { vec![metrics_util::debugging::DebugValue::Counter(1)] } else { Vec::new() };
            assert_eq!(failures, want, "decided: {decided}");
        }
    }
}
