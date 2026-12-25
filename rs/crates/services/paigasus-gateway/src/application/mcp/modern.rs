// SPDX-License-Identifier: Apache-2.0

//! The MCP 2026-07-28 request path (SMA-934 spec § 5.2 to § 5.11, § 5.18): the checks of a modern
//! request, the answer to a later unknown version (D15), the forward of `server/discover` and
//! `tools/list`, and the decided `tools/call` with its multi round-trip results. The checks and the
//! result rules are in the core; this module sends, counts and answers.
//!
//! - The upstream request is the checked value (`ModernRequest.upstream`), never the client bytes.
//!   It carries the checked `Mcp-Method`, the fixed version `2026-07-28`, the client `Accept`,
//!   `Content-Type` and `Mcp-Param-*` headers, and no session or `Last-Event-ID`. Only a
//!   `tools/call` carries `Mcp-Name`, with the name from the body, never the client header.
//! - The answer is read with [`upstream_era`] (§ 5.10). A legacy signal gets the phase 1 400
//!   envelope (D16). A status that is not era evidence gets the phase 1 answer. A `server/discover`
//!   or `tools/list` result is always re-serialised through the core rewrite, on a JSON and on an
//!   SSE answer: the server's bytes of such a result never reach the client. A `tools/call` result
//!   that passes the screen, and an `input_required` result, go to the client as the server sent
//!   them.
//! - A `tools/list` SSE answer is relayed. A `server/discover` SSE answer is read up to its response
//!   and answered as JSON, so that a legacy signal in it still gets the 400 envelope.
//! - The client never gets a server `Mcp-Session-Id` (§ 5.3).
//! - `tools/call` (§ 5.8): each request, a retry with `requestState` too, gets its own Cedar
//!   decision, decision record and pending history `call` event before any byte goes upstream. The
//!   upstream `Mcp-Name` is the body name. A `complete` result (or one with no `resultType`, D10) is
//!   screened; an `input_required` result passes with no screen and no result event; any other
//!   result is malformed. An error answer gets the phase 1 error screen on every status, and then a
//!   `-32021` gets `data.reason`. Every result that the gateway makes carries `resultType`
//!   `complete`. A client that goes away drops the upstream request (§ 5.11, O2).

use std::sync::Arc;

use bytes::Bytes;
use paigasus_gateway_core::mcp::{
    ALL_VERSIONS, CallResultKind, Class, Direction, DiscoverOutcome, Era, EraSignal, JsonRpcError, Kind, MODERN_VERSION, Message, ModernHeaders, ModernMethod, ModernRequest, Route, call_result_kind,
    check_modern_request, classify_in, encode_header_value, error_response, filter_list, parse_modern_message, parse_null_id_error, rewrite_discover_result, rewrite_list_result,
    unsupported_version_response, upstream_era, with_capability_removed,
};
use paigasus_net_guard::redact_url;
use reqwest::Method;
use reqwest::header::HeaderValue;
use serde_json::{Value, json};

use super::decisions::{CallOutcome, HeldCall, McpCtx, McpDecisions};
use super::proxy::{
    APPLICATION_JSON, ClientHeaders, LEGACY_UPSTREAM, MALFORMED, McpAnswer, McpCall, McpProxy, UPSTREAM_UNAVAILABLE, count, is_event_stream, is_json, is_upstream_unavailable, refusal_error,
    request_id,
};
use super::sse::{Failure, PendingCall, ResultDecision, first_response, relay_stream};
use crate::adapters::http::error::GatewayError;
use crate::adapters::mcp::{UpstreamRequest, UpstreamResponse};
use crate::domain::mcp::{Refusal, StatusOutcome};

/// The upstream error code of a missing client capability (§ 5.5).
const MISSING_CAPABILITY: i64 = -32021;

/// The answer to a `POST` with a version after the newest one the gateway supports (D15).
/// `message` is `None` for a body that does not parse.
pub(super) fn later_unknown(message: Option<&Message>, requested: &str) -> McpAnswer {
    let id = message.filter(|m| m.kind == Kind::Request).and_then(|m| m.id.clone()).unwrap_or(Value::Null);
    count(Era::Modern, Direction::ToServer, Class::ModernRefused.as_str(), "refused");
    McpAnswer::json_rpc(400, &unsupported_version_response(&id, &ALL_VERSIONS, requested))
}

/// What the client gets for the response to a `server/discover` or `tools/list` request.
#[derive(Debug, Clone, PartialEq)]
enum Listing {
    /// The rewritten response.
    Answer(Value),
    /// A JSON-RPC error of the server: its bytes pass (the phase 1 answer).
    PassError,
    /// A legacy server (§ 5.10, D16).
    Legacy,
    /// A result that the core rewrite refuses, or an answer that is not the response.
    Unavailable,
}

/// The answer to the response `reply` of a `method` request whose era signal is `signal` (§ 5.6.1,
/// § 5.7, § 5.10). `reply` is a response with the request id. `list` is the decision context of a
/// `tools/list` request. A result always goes through the core rewrite, also when the list
/// decision hides nothing: the `cacheScope` and `ttlMs` of the server never pass.
fn listing(decisions: &McpDecisions, list: Option<&McpCtx>, method: ModernMethod, ttl_max_ms: u64, signal: &EraSignal, reply: &Message) -> Listing {
    match signal {
        EraSignal::Modern => {}
        EraSignal::Legacy => return Listing::Legacy,
        EraSignal::NotEvidence | EraSignal::Malformed => return Listing::Unavailable,
    }
    if reply.value.get("error").is_some() {
        return if is_missing_capability(reply) {
            Listing::Answer(with_capability_removed(&reply.value))
        } else {
            Listing::PassError
        };
    }
    let Some(result) = reply.value.get("result") else {
        return Listing::Unavailable;
    };
    let rewritten = match method {
        ModernMethod::Discover => match rewrite_discover_result(result, ttl_max_ms) {
            DiscoverOutcome::Modern(value) => value,
            DiscoverOutcome::Legacy(_) => return Listing::Legacy,
            DiscoverOutcome::Malformed => return Listing::Unavailable,
        },
        ModernMethod::ToolsList => {
            // The page is checked before the list decision, so a refused page records nothing.
            let (Some(ctx), Some(page)) = (list, rewrite_list_result(result, ttl_max_ms)) else {
                return Listing::Unavailable;
            };
            let hidden = decisions.decide_list(ctx, &page).hidden;
            if hidden.is_empty() { page } else { filter_list(&page, &hidden) }
        }
        // `tools/call` does not come here.
        ModernMethod::ToolsCall => return Listing::Unavailable,
    };
    Listing::Answer(json!({"jsonrpc": "2.0", "id": reply.id, "result": rewritten}))
}

/// The metric class of a `server/discover` or `tools/list` request.
fn class_of(method: ModernMethod) -> Class {
    match method {
        ModernMethod::Discover => Class::Discover,
        ModernMethod::ToolsList => Class::ToolsList,
        ModernMethod::ToolsCall => Class::ToolsCall,
    }
}

/// The `mcp-upstream-unavailable` answer to request `id`.
fn unavailable(id: &Value) -> McpAnswer {
    McpAnswer::json_rpc(200, &error_response(id, &JsonRpcError::UPSTREAM_UNAVAILABLE))
}

/// The answer to a held call whose upstream answer is malformed (§ 5.4.1, § 5.8, § 5.14): the
/// notice in enforce mode, else `mcp-upstream-unavailable`, which is counted.
fn malformed_call(decisions: &McpDecisions, held: &HeldCall) -> Value {
    let answer = decisions.result_failure(held, Failure::Malformed);
    if is_upstream_unavailable(&answer) {
        count(Era::Modern, Direction::ToClient, Class::ToolsCall.as_str(), UPSTREAM_UNAVAILABLE);
    }
    answer
}

/// `true` for a JSON-RPC error with the code `-32021`.
fn is_missing_capability(reply: &Message) -> bool {
    reply.value.pointer("/error/code").and_then(Value::as_i64) == Some(MISSING_CAPABILITY)
}

/// The decision on the response `reply` of a held modern call (§ 5.8), on a JSON and on an SSE
/// answer. `Pass` sends the server's bytes.
/// - An error gets the phase 1 error screen; a `-32021` that passes it gets `data.reason`.
/// - A `complete` result, or one with no `resultType` (D10), is screened (`decide_result`).
/// - An `input_required` result has no content to screen: it passes, with no `observe`, so the
///   history gets no result event. The retry is a new call.
/// - Any other result is malformed.
async fn call_decision(decisions: &McpDecisions, held: &HeldCall, reply: &Message) -> ResultDecision {
    if reply.value.get("error").is_some() {
        return match decisions.decide_result(held, reply).await {
            ResultDecision::Pass if is_missing_capability(reply) => ResultDecision::Replace(with_capability_removed(&reply.value)),
            other => other,
        };
    }
    match reply.value.get("result").map(call_result_kind) {
        Some(CallResultKind::Complete) => decisions.decide_result(held, reply).await,
        Some(CallResultKind::InputRequired) => ResultDecision::Pass,
        Some(CallResultKind::Malformed) | None => ResultDecision::Dropped(malformed_call(decisions, held)),
    }
}

impl McpProxy {
    /// One 2026-07-28 `POST`, after admission.
    ///
    /// # Errors
    ///
    /// 400 `McpProtocolUnsupported` for a legacy upstream server (D16), 429 `RateLimited` when a
    /// stream cap is full, and the 502 errors of phase 1 § 5.2.5 for an upstream failure.
    pub(super) async fn post_modern(&self, call: &McpCall, headers: ClientHeaders, body: Bytes) -> Result<McpAnswer, GatewayError> {
        let checked = ModernHeaders {
            version: headers.version_slot.as_core(),
            method: headers.mcp_method.as_core(),
            name: headers.mcp_name.as_core(),
        };
        let request = match check_modern_request(&checked, &body) {
            Ok(request) => request,
            Err(refusal) => {
                count(Era::Modern, Direction::ToServer, refusal.class.as_str(), "refused");
                return Ok(McpAnswer::json_rpc(refusal.status, &refusal.body()));
            }
        };
        match request.method {
            ModernMethod::Discover | ModernMethod::ToolsList => self.forward_listing(call, headers, request).await,
            ModernMethod::ToolsCall => {
                let result = self.forward_call(call, headers, request).await;
                // A `tools/call` that the gateway answers with `mcp-upstream-unavailable` as an HTTP
                // 502 (the other answers of it are counted where they are made).
                if matches!(result, Err(GatewayError::McpUpstreamUnavailable)) {
                    count(Era::Modern, Direction::ToClient, Class::ToolsCall.as_str(), UPSTREAM_UNAVAILABLE);
                }
                result
            }
        }
    }

    /// Decide a checked `tools/call` request, forward it and answer it (§ 5.8).
    async fn forward_call(&self, call: &McpCall, headers: ClientHeaders, request: ModernRequest) -> Result<McpAnswer, GatewayError> {
        let class = Class::ToolsCall.as_str();
        // `check_modern_request` gives a call for `tools/call`, and a request has an id.
        let id = request.message.id.clone().unwrap_or(Value::Null);
        let Some(checked) = request.call.clone() else {
            return Ok(unavailable(&id));
        };
        // The body name, never the raw client header. The name grammar has no character that needs
        // the base64 form; the encoding guards a later grammar change.
        let Ok(mcp_name) = HeaderValue::from_str(&encode_header_value(&checked.name)) else {
            return Ok(unavailable(&id));
        };
        let ctx = self.decisions.modern_context(call).await;
        if let Some(notice) = self.decisions.refuse_invalid_name(&ctx, &checked) {
            count(Era::Modern, Direction::ToServer, class, "refused");
            return Ok(McpAnswer::json_rpc(200, &notice));
        }
        // The slot comes before the decision, so a 429 never follows a recorded call (phase 1 § 5.10).
        let slot = self.streams.try_open(call.org, &call.principal).ok_or(GatewayError::RateLimited { retry_after_secs: 1 })?;
        // MODERN-DECIDE: every request is decided, a retry with `requestState` too (G4). An earlier
        // approval is never reused, and `requestState` is not read.
        let pending = match self.decisions.decide_call(&ctx, &checked).await {
            CallOutcome::Notice(notice) => {
                count(Era::Modern, Direction::ToServer, class, "refused");
                return Ok(McpAnswer::json_rpc(200, &notice));
            }
            CallOutcome::Forward { pending } => pending,
        };
        let held = HeldCall { ctx, request: checked, pending };
        count(Era::Modern, Direction::ToServer, class, "forwarded");
        let upstream = UpstreamRequest {
            method: Method::POST,
            // The checked value (§ 5.4) that the decision read, never the client bytes.
            body: Some(Bytes::from(request.upstream.to_string())),
            accept: headers.accept.clone(),
            content_type: headers.content_type.clone(),
            session: None,
            version: Some(HeaderValue::from_static(MODERN_VERSION)),
            authorization: headers.authorization.clone(),
            mcp_method: Some(HeaderValue::from_static(ModernMethod::ToolsCall.wire())),
            mcp_name: Some(mcp_name),
            mcp_params: headers.mcp_params,
            request_id: request_id(),
        };
        // A client that goes away drops this future, and with it the upstream request (O2).
        let response = self.send(call, upstream).await?;
        match response.outcome {
            StatusOutcome::Handle => {
                if !is_event_stream(response.head.content_type.as_ref()) {
                    return self.call_json(call, &held, response).await;
                }
                let mut ctx = self.relay_ctx(call, &ClientHeaders::default(), None, Some(HeaderValue::from_static(MODERN_VERSION)), Some(slot));
                ctx.era = Era::Modern;
                let held = Arc::new(held);
                let (decisions, decided) = (Arc::clone(&self.decisions), Arc::clone(&held));
                let failed = Arc::clone(&self.decisions);
                // The relay ends the call on a server request (§ 5.14) as `Failure::Malformed`. A
                // dropped client body drops the relay and the upstream body (§ 5.11).
                let pending = PendingCall::with_decider(
                    id,
                    Box::new(move |reply: &Message| {
                        let reply = reply.clone();
                        Box::pin(async move { call_decision(&decisions, &decided, &reply).await })
                    }),
                )
                .with_failure(Box::new(move |failure| failed.result_failure(&held, failure)));
                Ok(McpAnswer::Stream {
                    session: None,
                    body: Box::pin(relay_stream(response.into_stream(), Some(pending), ctx)),
                })
            }
            StatusOutcome::PassThrough(status) => self.call_refusal(&held, status, response).await,
            // Phase 1 § 5.2.5: not era evidence. The call event gets no result.
            StatusOutcome::Accepted202 => Ok(McpAnswer::Empty { status: 202, session: None }),
            StatusOutcome::TooMany => Ok(McpAnswer::TooMany {
                retry_after: response.head.retry_after.clone(),
            }),
            // `send` returns these as a `Refusal`.
            StatusOutcome::Unauthorized | StatusOutcome::Unavailable => Err(GatewayError::McpUpstreamUnavailable),
        }
    }

    /// The answer to a 200 JSON answer of a held call.
    async fn call_json(&self, call: &McpCall, held: &HeldCall, response: UpstreamResponse) -> Result<McpAnswer, GatewayError> {
        if !is_json(response.head.content_type.as_ref()) {
            tracing::warn!(target_url = %redact_url(call.route.url.as_str()), "MCP answer is neither application/json nor text/event-stream");
            return Err(GatewayError::McpUpstreamUnavailable);
        }
        let bytes = match response.read_capped(self.settings.max_response_bytes).await {
            Ok(bytes) => bytes,
            // § 5.5.4: a call result over the cap cannot be scanned; it gets the notice.
            Err(Refusal::Cap) => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "rewritten");
                return Ok(McpAnswer::json_rpc(200, &self.decisions.result_failure(held, Failure::TooLarge)));
            }
            Err(refusal) => return Err(refusal_error(refusal)),
        };
        let id = &held.request.id;
        // A 200 body that is not JSON-RPC is the malformed row of § 5.10.
        let Ok(reply) = parse_modern_message(&bytes) else {
            count(Era::Modern, Direction::ToClient, MALFORMED, "dropped");
            return Ok(McpAnswer::json_rpc(200, &malformed_call(&self.decisions, held)));
        };
        let (reply_class, route) = classify_in(Era::Modern, Direction::ToClient, &reply, false);
        // § 5.14: a server request is not answered, and it ends the call as a malformed result.
        if route == Route::EndCall {
            count(Era::Modern, Direction::ToClient, reply_class.as_str(), "dropped");
            return Ok(McpAnswer::json_rpc(200, &malformed_call(&self.decisions, held)));
        }
        // A message that is not the response with the request id is not the answer (P-4).
        if reply.kind != Kind::Response || reply.id.as_ref() != Some(id) {
            count(Era::Modern, Direction::ToClient, reply_class.as_str(), "dropped");
            count(Era::Modern, Direction::ToClient, Class::ToolsCall.as_str(), UPSTREAM_UNAVAILABLE);
            return Ok(unavailable(id));
        }
        Ok(match call_decision(&self.decisions, held, &reply).await {
            ResultDecision::Pass => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "forwarded");
                McpAnswer::Body {
                    status: 200,
                    content_type: HeaderValue::from_static(APPLICATION_JSON),
                    body: bytes,
                    session: None,
                }
            }
            ResultDecision::Replace(value) => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "rewritten");
                McpAnswer::json_rpc(200, &value)
            }
            ResultDecision::Dropped(value) => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "dropped");
                McpAnswer::json_rpc(200, &value)
            }
        })
    }

    /// The answer to a 400, 404 or 405 of a held call (§ 5.8, § 5.10). A legacy signal gets the
    /// phase 1 envelope (D16): the call did not run, so its event gets no result. A modern error of
    /// the request gets the phase 1 error screen: a replace is the notice with 200, as in phase 1;
    /// a `-32021` that passes keeps its status and gets `data.reason`.
    async fn call_refusal(&self, held: &HeldCall, status: u16, response: UpstreamResponse) -> Result<McpAnswer, GatewayError> {
        let body = response.read_capped(self.settings.max_response_bytes).await.map_err(refusal_error)?;
        if upstream_era(ModernMethod::ToolsCall, status, &body) != EraSignal::Modern {
            count(Era::Modern, Direction::ToClient, Class::ToolsCall.as_str(), LEGACY_UPSTREAM);
            return Err(GatewayError::McpProtocolUnsupported);
        }
        let Ok(reply) = parse_modern_message(&body).or_else(|_| parse_null_id_error(&body)) else {
            return Ok(McpAnswer::Empty { status, session: None });
        };
        let of_request = reply.kind == Kind::Response
            && reply.value.get("error").is_some()
            && match &reply.id {
                Some(Value::Null) => true,
                other => other.as_ref() == Some(&held.request.id),
            };
        if !of_request {
            count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "dropped");
            return Ok(McpAnswer::Empty { status, session: None });
        }
        Ok(match self.decisions.decide_result(held, &reply).await {
            ResultDecision::Replace(notice) | ResultDecision::Dropped(notice) => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "rewritten");
                McpAnswer::json_rpc(200, &notice)
            }
            ResultDecision::Pass if is_missing_capability(&reply) => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "rewritten");
                McpAnswer::json_rpc(status, &with_capability_removed(&reply.value))
            }
            ResultDecision::Pass => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "forwarded");
                McpAnswer::Body {
                    status,
                    content_type: HeaderValue::from_static(APPLICATION_JSON),
                    body,
                    session: None,
                }
            }
        })
    }

    /// Forward a checked `server/discover` or `tools/list` request and answer it.
    async fn forward_listing(&self, call: &McpCall, headers: ClientHeaders, request: ModernRequest) -> Result<McpAnswer, GatewayError> {
        let method = request.method;
        let class = class_of(method);
        // `check_modern_request` accepts a request only, and a request has an id.
        let id = request.message.id.clone().unwrap_or(Value::Null);
        let list = match method {
            ModernMethod::ToolsList => Some(Arc::new(self.decisions.modern_context(call).await)),
            ModernMethod::Discover | ModernMethod::ToolsCall => None,
        };
        // Phase 1 § 5.10: a request with an id can be answered with a stream, so it takes a stream
        // slot before any byte goes upstream. A JSON answer frees it on return.
        let slot = self.streams.try_open(call.org, &call.principal).ok_or(GatewayError::RateLimited { retry_after_secs: 1 })?;
        count(Era::Modern, Direction::ToServer, class.as_str(), "forwarded");
        let upstream = UpstreamRequest {
            method: Method::POST,
            // The checked value (§ 5.4), never the client bytes.
            body: Some(Bytes::from(request.upstream.to_string())),
            accept: headers.accept.clone(),
            content_type: headers.content_type.clone(),
            // A modern request has no session (§ 5.3).
            session: None,
            version: Some(HeaderValue::from_static(MODERN_VERSION)),
            authorization: headers.authorization.clone(),
            // The checked method: the body method, never the raw client header.
            mcp_method: Some(HeaderValue::from_static(method.wire())),
            // A client `Mcp-Name` is not forwarded on these two methods.
            mcp_name: None,
            mcp_params: headers.mcp_params,
            request_id: request_id(),
        };
        let response = self.send(call, upstream).await?;
        match response.outcome {
            StatusOutcome::Handle => {
                if !is_event_stream(response.head.content_type.as_ref()) {
                    return self.listing_json(call, method, &id, response, list.as_deref()).await;
                }
                // No session and no credential: the relay never answers a server request on a
                // modern stream (§ 5.14).
                let mut ctx = self.relay_ctx(call, &ClientHeaders::default(), None, Some(HeaderValue::from_static(MODERN_VERSION)), Some(slot));
                ctx.era = Era::Modern;
                if method == ModernMethod::Discover {
                    // A `server/discover` result can be a legacy signal (§ 5.10), and its answer is
                    // the 400 envelope (D16). So the SSE answer is read up to its response and
                    // answered as JSON, as phase 1 does for `initialize`. The read ends at the
                    // `json_timeout_ms` deadline of the request. A progress event on this stream is dropped (controller ruling).
                    ctx.max_stream = response.time_left();
                    return match first_response(response.into_stream(), id.clone(), ctx).await {
                        Some(bytes) => self.listing_bytes(method, &id, &bytes, None),
                        None => Ok(unavailable(&id)),
                    };
                }
                let pending = self.list_decider(id, list);
                Ok(McpAnswer::Stream {
                    session: None,
                    body: Box::pin(relay_stream(response.into_stream(), Some(pending), ctx)),
                })
            }
            StatusOutcome::PassThrough(status) => self.listing_refusal(method, &id, status, response).await,
            // Phase 1 § 5.2.5. These statuses are not era evidence.
            StatusOutcome::Accepted202 => Ok(McpAnswer::Empty { status: 202, session: None }),
            StatusOutcome::TooMany => Ok(McpAnswer::TooMany {
                retry_after: response.head.retry_after.clone(),
            }),
            // `send` returns these as a `Refusal`.
            StatusOutcome::Unauthorized | StatusOutcome::Unavailable => Err(GatewayError::McpUpstreamUnavailable),
        }
    }

    /// The result decision of a `tools/list` response on an SSE answer: the rules of [`listing`].
    /// The relay ends the call on a server request (§ 5.14) and counts each message once.
    fn list_decider(&self, id: Value, list: Option<Arc<McpCtx>>) -> PendingCall {
        let decisions = Arc::clone(&self.decisions);
        let ttl_max_ms = self.modern.list_ttl_max_ms;
        let method = ModernMethod::ToolsList;
        PendingCall::with_decider(
            id.clone(),
            Box::new(move |reply: &Message| {
                // `upstream_era` reads one message: the relay already parsed it, so its value is re-serialised.
                let signal = upstream_era(method, 200, reply.value.to_string().as_bytes());
                let out = match listing(&decisions, list.as_deref(), method, ttl_max_ms, &signal, reply) {
                    Listing::Answer(value) => ResultDecision::Replace(value),
                    Listing::PassError => ResultDecision::Pass,
                    // No 200 `tools/list` answer is a legacy signal (§ 5.10), so `Legacy` does not
                    // come here; it fails closed like a refused result.
                    Listing::Legacy | Listing::Unavailable => ResultDecision::Dropped(error_response(&id, &JsonRpcError::UPSTREAM_UNAVAILABLE)),
                };
                Box::pin(async move { out })
            }),
        )
    }

    /// The answer to a 200 JSON answer of a `server/discover` or `tools/list` request.
    async fn listing_json(&self, call: &McpCall, method: ModernMethod, id: &Value, response: UpstreamResponse, list: Option<&McpCtx>) -> Result<McpAnswer, GatewayError> {
        if !is_json(response.head.content_type.as_ref()) {
            tracing::warn!(target_url = %redact_url(call.route.url.as_str()), "MCP answer is neither application/json nor text/event-stream");
            return Err(GatewayError::McpUpstreamUnavailable);
        }
        let bytes = response.read_capped(self.settings.max_response_bytes).await.map_err(refusal_error)?;
        self.listing_bytes(method, id, &bytes, list)
    }

    /// The answer to the one message `bytes` of a 200 answer (a JSON body, or the response of a
    /// `server/discover` SSE answer).
    fn listing_bytes(&self, method: ModernMethod, id: &Value, bytes: &Bytes, list: Option<&McpCtx>) -> Result<McpAnswer, GatewayError> {
        let Ok(reply) = parse_modern_message(bytes) else {
            count(Era::Modern, Direction::ToClient, MALFORMED, "dropped");
            return Ok(unavailable(id));
        };
        let (reply_class, route) = classify_in(Era::Modern, Direction::ToClient, &reply, false);
        // § 5.14: a server request is not answered and not forwarded, and it ends the call.
        if route == Route::EndCall {
            count(Era::Modern, Direction::ToClient, reply_class.as_str(), "dropped");
            return Ok(unavailable(id));
        }
        // `upstream_era` reads a request or a notification as modern: it is not the answer. A
        // response with another id is not the answer either (P-4: compared as JSON values).
        if reply.kind != Kind::Response || reply.id.as_ref() != Some(id) {
            count(Era::Modern, Direction::ToClient, reply_class.as_str(), "dropped");
            return Ok(unavailable(id));
        }
        let signal = upstream_era(method, 200, bytes);
        let class = class_of(method);
        match listing(&self.decisions, list, method, self.modern.list_ttl_max_ms, &signal, &reply) {
            Listing::Answer(value) => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "rewritten");
                Ok(McpAnswer::json_rpc(200, &value))
            }
            Listing::PassError => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "forwarded");
                Ok(McpAnswer::Body {
                    status: 200,
                    content_type: HeaderValue::from_static(APPLICATION_JSON),
                    body: bytes.clone(),
                    session: None,
                })
            }
            Listing::Legacy => {
                count(Era::Modern, Direction::ToClient, class.as_str(), LEGACY_UPSTREAM);
                Err(GatewayError::McpProtocolUnsupported)
            }
            Listing::Unavailable => {
                count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "dropped");
                Ok(unavailable(id))
            }
        }
    }

    /// The answer to a 400, 404 or 405 (§ 5.10). A legacy signal gets the phase 1 envelope (D16).
    /// A recognized modern error keeps its status, and its body passes when it is the error of the
    /// request (its id or a `null` id); else the client gets the status with no body, as in phase 1.
    async fn listing_refusal(&self, method: ModernMethod, id: &Value, status: u16, response: UpstreamResponse) -> Result<McpAnswer, GatewayError> {
        let body = response.read_capped(self.settings.max_response_bytes).await.map_err(refusal_error)?;
        if upstream_era(method, status, &body) != EraSignal::Modern {
            count(Era::Modern, Direction::ToClient, class_of(method).as_str(), LEGACY_UPSTREAM);
            return Err(GatewayError::McpProtocolUnsupported);
        }
        // A modern signal on these statuses is a parsed error response.
        let Ok(reply) = parse_modern_message(&body).or_else(|_| parse_null_id_error(&body)) else {
            return Ok(McpAnswer::Empty { status, session: None });
        };
        let of_request = reply.kind == Kind::Response
            && reply.value.get("error").is_some()
            && match &reply.id {
                Some(Value::Null) => true,
                other => other.as_ref() == Some(id),
            };
        if !of_request {
            count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "dropped");
            return Ok(McpAnswer::Empty { status, session: None });
        }
        if is_missing_capability(&reply) {
            count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "rewritten");
            return Ok(McpAnswer::json_rpc(status, &with_capability_removed(&reply.value)));
        }
        count(Era::Modern, Direction::ToClient, Class::Response.as_str(), "forwarded");
        Ok(McpAnswer::Body {
            status,
            content_type: HeaderValue::from_static(APPLICATION_JSON),
            body,
            session: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_observability::names;

    #[test]
    fn a_later_unknown_version_is_counted_as_a_modern_refusal() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || later_unknown(None, "2026-12-01"));
        let series: Vec<_> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, _, _, _)| key.key().name() == names::GATEWAY_MCP_MESSAGES_TOTAL)
            .map(|(key, _, _, v)| (key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect::<Vec<_>>(), v))
            .collect();
        let want = [("era", "modern"), ("direction", "to_server"), ("class", "modern_refused"), ("outcome", "refused")];
        let want: Vec<_> = want.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        assert_eq!(series, [(want, DebugValue::Counter(1))]);
    }
}
