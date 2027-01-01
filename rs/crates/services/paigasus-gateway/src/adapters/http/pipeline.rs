// SPDX-License-Identifier: Apache-2.0

//! The generic proxy pipeline of a model route (SMA-769 D6, spec § 8.1; SMA-750 § 5).
//!
//! One [`Endpoint`] descriptor per route holds every step that is specific to the route: the
//! upstream, the request parse, the non-stream usage reader, the stream usage reader, the
//! terminal SSE frame and the interception limits. [`proxy`] is the flow that is common to all of them. It is the
//! `/v1/chat/completions` handler flow, moved here step for step.
//!
//! By the time [`proxy`] runs, the [`require_iam_auth`](super::auth::require_iam_auth)
//! middleware has authenticated and authorized the caller and attached a [`CallerContext`].
//! The security rules of the chat handler apply unchanged to every route:
//!
//! - **Egress hygiene (load-bearing):** only the raw body bytes go to the OpenAI client. The
//!   caller's inbound headers never do. The caller's `Authorization: Bearer <paigasus-key>` must
//!   never reach OpenAI. The client builds fresh upstream headers with the key of the request. The
//!   Anthropic client also gets the [`Forward`] value of the handler: the raw query and the
//!   `anthropic-*` headers only (SMA-750 I2). The OpenAI routes pass an empty one.
//! - The upstream response is forwarded verbatim: a full body (non-stream) or an UNBUFFERED SSE
//!   stream. The one exception (SMA-1155): a chat stream for which the gateway added
//!   `include_usage` loses the usage record. A non-2xx upstream (the provider's own error envelope) passes through unchanged,
//!   with the upstream `content-type` (`application/json` when the client reports none, which is
//!   always the case for OpenAI). The D8 headers of [`ResponseHead::apply`] go on every
//!   forwarded answer; the OpenAI client reports none.
//! - The mid-stream terminal error and the cancel-on-drop contract are described on
//!   [`terminal_sse_error_stream`](super::relay::terminal_sse_error_stream).

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::header;
use axum::http::{HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use metrics::{counter, histogram};
use paigasus_gateway_core::{DecisionContext, Format, Limits, Metric, OnFailure, RequestEntry};
use paigasus_observability::Retryable;
use paigasus_observability::correlation::RETRYABLE_HEADER;
use paigasus_observability::names;

use super::AppState;
use super::ask_usage::ask_for_usage;
use super::bytes::EnvelopeBytes;
use super::error::GatewayError;
use super::interception::{self, ToolInterception};
use super::model_rewrite::{has_duplicate_model, rewrite_model};
use super::relay::terminal_sse_error_stream;
use super::usage::{BodyRecord, BodyUsage, StreamUsage, bytes_to_tokens};
use super::usage_filter::UsageRecordFilter;
use crate::adapters::anthropic::{AnthropicClient, AnthropicRoute, Forward};
use crate::adapters::key_scrub::{scrub_body, scrub_stream};
use crate::adapters::openai::{OpenAiClient, UpstreamRoute};
use crate::adapters::upstream::{Read, ResponseHead, UpstreamError, UpstreamResponse};
use crate::adapters::upstream_pool::ProviderClient;
use crate::application::charge_guard::{CacheTokens, ChargeGuard};
use crate::application::model_routes::{EndpointFamily, Selected, UpstreamKey, select_route};
use crate::application::request_meter::{RequestMeter, UsageDraft};
use crate::application::tool_policy::OverheadSample;
use crate::domain::model_routes::ScopeKey;
use crate::domain::usage::UsageOutcome;
use crate::domain::{CallerContext, Credential};

/// What the pipeline needs from a parsed request.
pub struct RequestFacts {
    /// The model name, for the request log.
    pub model: String,
    /// Whether the caller asked for a stream.
    pub stream: bool,
    /// The token estimate for the request side of the charge.
    pub request_estimate: u64,
}

/// The upstream of one endpoint: the provider and its route (SMA-750 § 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upstream {
    OpenAi(UpstreamRoute),
    Anthropic(AnthropicRoute),
}

/// The descriptor of one model route.
pub struct Endpoint {
    /// The endpoint name. `"chat_completions"` for chat. It is the `endpoint` log field and
    /// metric label.
    pub name: &'static str,
    /// The upstream this endpoint forwards to.
    pub upstream: Upstream,
    /// The wire format the interceptor reads.
    pub format: Format,
    /// Parse a COPY of the body. The second argument says whether interception is enabled (and,
    /// with [`strict_with_policy`](Self::strict_with_policy), the tool policy too).
    pub parse: fn(&[u8], bool) -> Result<RequestFacts, GatewayError>,
    /// SMA-750 D19: the second argument of [`parse`](Self::parse) is also `true` when only the
    /// tool policy is on. `false` keeps the OpenAI routes as they were.
    pub strict_with_policy: bool,
    /// The usage a non-stream 2xx body reports.
    pub non_stream_usage: fn(&[u8]) -> BodyUsage,
    /// The cached tokens a non-stream 2xx body reports. A second read of the body, with `[limits]`.
    pub non_stream_cache: fn(&[u8]) -> CacheTokens,
    /// The token split of a non-stream 2xx body, and whether the body reports a failure
    /// (SMA-1122). One parse. Read only with usage on.
    pub non_stream_tokens: fn(&[u8]) -> BodyRecord,
    /// A new usage reader for one stream.
    pub stream_usage: fn() -> StreamUsage,
    /// The terminal SSE frame for a mid-stream upstream failure.
    pub terminal: &'static str,
    /// The interception limits for this endpoint.
    pub limits: fn(&ToolInterception, &AppState) -> Limits,
    /// SMA-759: the cap on one non-stream upstream answer of this endpoint. `None` means that the
    /// settings of the route are missing, which boot validation makes unreachable.
    pub max_body_bytes: fn(&AppState) -> Option<usize>,
    /// SMA-759 § 4.5: the config key of [`max_body_bytes`](Self::max_body_bytes), for the warn
    /// line of a cap hit.
    pub cap_key: &'static str,
}

/// Proxy one request through `endpoint`. See the module docs for the rules that bind it.
///
/// The body arrives as the house [`EnvelopeBytes`] that the handler extracted, and is unwrapped
/// here. The wrapped bytes are the ORIGINAL request bytes. They go upstream unchanged (D5), except
/// the edits of the tool policy, the vendor model name, and `include_usage` for a model with
/// `ask_stream_usage` (SMA-1155).
/// `fwd` goes to the Anthropic client only.
pub(crate) async fn proxy(endpoint: &'static Endpoint, state: AppState, caller: CallerContext, fwd: Forward, body: EnvelopeBytes) -> Response {
    let EnvelopeBytes(body) = body;
    // Parse a COPY only to read the facts; the parse changes no byte of `body`.
    // The parse function splits its failures (SMA-588): a body that PARSED but did not match the
    // type is reported distinctly from one that could not be read at all.
    let strict = state.tool_interception.is_some() || (endpoint.strict_with_policy && state.tool_policy.is_some());
    let RequestFacts { model, stream, request_estimate } = match (endpoint.parse)(&body, strict) {
        Ok(facts) => facts,
        Err(e) => return e.into_response(),
    };

    // SMA-505 D9: streaming is a request PARAMETER, not a route, so a disabled capability is
    // enforced here rather than by unmounting. Checked before any egress call, so a refused
    // request never reaches the upstream or its rate limit.
    if stream && !state.capabilities.chat_stream {
        return GatewayError::StreamingDisabled.into_response();
    }

    // SMA-986: the route is chosen by the `model` that the parse read. A parse keeps the last of
    // two top-level `model` keys, and a vendor may read the first, so such a body is refused.
    if has_duplicate_model(&body) {
        return GatewayError::BadRequestBody.into_response();
    }
    // SMA-1122: the usage record of this request starts here. A body that failed a check above
    // gives no record. With usage off there is no draft, and nothing below reads for one. The ids
    // are read here, where they exist.
    let mut draft = state
        .usage
        .as_ref()
        .and_then(|usage| usage.draft(&caller, endpoint.name, &model, stream, request_estimate, paigasus_observability::current_ids()));
    // SMA-986 § 5.5 steps 1-5: the route of the model name in the caller's resolved set. Every
    // refusal comes before the tool policy and the limits, so it uses no quota.
    let family = match endpoint.upstream {
        Upstream::OpenAi(UpstreamRoute::ChatCompletions) => EndpointFamily::ChatCompletions,
        Upstream::OpenAi(UpstreamRoute::Responses) => EndpointFamily::Responses,
        Upstream::Anthropic(_) => EndpointFamily::Anthropic,
    };
    let selected = match select(&state, &caller, &model, family).await {
        Ok(selected) => selected,
        Err(e) => return refused(&mut draft, e, &[]),
    };
    if let Some(draft) = draft.as_mut() {
        draft.set_route(&selected);
    }
    // Steps 8-9: the client of the route's base URL, under the address rules of the org. The
    // client holds no key.
    let client = match route_client(&state, &selected).map(|c| endpoint_client(endpoint.upstream, &c)) {
        Ok(Some(client)) => client,
        // The family check of `select` makes another provider unreachable.
        Ok(None) => return refused(&mut draft, GatewayError::Internal, &[]),
        Err(e) => return refused(&mut draft, e, &[]),
    };
    // SMA-759: a non-stream read stops at the cap of the endpoint. A missing cap is an internal
    // fault, refused before the limits so it uses no quota.
    let read = if stream {
        Read::Stream
    } else {
        match (endpoint.max_body_bytes)(&state) {
            Some(max_bytes) => Read::Full { max_bytes },
            None => return refused(&mut draft, GatewayError::Internal, &[]),
        }
    };

    // SMA-749: capture what the decider needs while the request ids still exist (SMA-504 § 4.3:
    // inside the stream they are `None`). `None` when interception and the tool policy are both
    // off: nothing is parsed or constructed (D27).
    //
    // SMA-752 D17, D19, § 6.5.0: this runs BEFORE the limits, so a refused request never uses
    // quota. The turn is parsed from exactly the bytes that `apply` plans from and rewrites, and
    // `body` is then `outcome.body`: nothing after this line changes the tools, the tool choice or
    // the tool results before the upstream send.
    let mut body = body;
    let mut request_entries: Vec<RequestEntry> = Vec::new();
    // Preflight F14: one overhead sample per request, recorded when this drops.
    let mut overhead: Option<OverheadSample> = None;
    // SMA-753 D4: the history write waits for the limits admission, so a refused request writes nothing.
    let mut pending_history = None;
    let prepared = if state.tool_interception.is_some() || state.tool_policy.is_some() {
        let turn = paigasus_gateway_core::parse_request(endpoint.format, &body);
        let request_id = paigasus_observability::current_ids().map(|ids| ids.request_id.to_string());
        let api_key_id = match &caller.credential {
            Credential::ApiKey { key_id } => Some(key_id.clone()),
            _ => None,
        };
        // SMA-986: the context keeps the model name that the client sent, and gets the route.
        let mut ctx = DecisionContext::new(caller.principal_prn.clone(), caller.scope_prn.clone(), request_id)
            .with_request(api_key_id, paigasus_gateway_core::ingress(endpoint.format), model.clone())
            .with_model_route(selected.route.model.vendor_model.clone(), selected.route.credential.id, selected.route.credential.generation);
        if let Some(tp) = &state.tool_policy {
            match tp.apply(&ctx, &model, endpoint.format, &turn, body).await {
                Ok(outcome) => {
                    body = outcome.body;
                    request_entries = outcome.entries;
                    overhead = Some(OverheadSample::new(Arc::clone(&outcome.snapshot)));
                    // D30: the decider uses this snapshot; without it, every call fails closed.
                    ctx = ctx.with_policy(outcome.snapshot);
                    if let Some(session) = outcome.session {
                        ctx = ctx.with_session(session);
                    }
                    pending_history = outcome.history;
                }
                Err(refused) => {
                    // The refusal metric is the operator's signal; this line stays at debug.
                    tracing::debug!(principal = %caller.principal_prn, scope = %caller.scope_prn, reason = ?refused.refusal, endpoint = endpoint.name, "request refused by the tool policy");
                    return self::refused(&mut draft, GatewayError::from(refused.refusal), &refused.entries);
                }
            }
        }
        // SMA-857 PD9: plain values until the admission, which adds the token charger.
        Some((ctx, turn))
    } else {
        None
    };

    // SMA-986 § 5.5 step 6: the vendor key of the route, after the tool policy (C15) and before the
    // limits, so a call with no usable key uses no quota.
    let key = match route_key(&state, &selected).await {
        Ok(key) => key,
        Err(e) => return refused(&mut draft, e, &request_entries),
    };
    // Step 7 (C6): the vendor model id goes into the body that the tool policy left. Every other
    // byte stays the same.
    if selected.route.model.vendor_model != model {
        match rewrite_model(&body, &selected.route.model.vendor_model) {
            Ok(rewritten) => body = rewritten,
            Err(e) => {
                tracing::warn!(endpoint = endpoint.name, reason = %e, "the model of the request body could not be rewritten");
                return refused(&mut draft, GatewayError::from(e), &request_entries);
            }
        }
    }

    // SMA-1155: a chat stream of a model with `ask_stream_usage` asks the vendor for the token
    // numbers. The edit is built here, so a body that the gateway cannot edit with certainty uses
    // no quota. It is applied after the admission, so a refused request is never "asked".
    let metered = draft.is_some() || state.limits.is_some();
    let asks = stream && endpoint.upstream == Upstream::OpenAi(UpstreamRoute::ChatCompletions) && selected.route.model.ask_stream_usage && metered;
    let asked = match asks.then(|| ask_for_usage(&body)) {
        None => None,
        Some(Ok(asked)) => asked,
        Some(Err(_)) => return refused(&mut draft, GatewayError::BadRequestBody, &request_entries),
    };

    // SMA-677 D9: the limits run after the body and streaming checks and just before egress, so a
    // refused body never uses quota. `None` (no `[limits]` table) skips them entirely (A6).
    let mut guard = match &state.limits {
        None => None,
        Some(limits) => match limits.admit_for(&caller, endpoint.name).await {
            Ok(guard) => Some(guard),
            Err(refusal) => {
                // The refusal metric is the operator's signal; this line stays at debug.
                tracing::debug!(principal = %caller.principal_prn, scope = %caller.scope_prn, reason = refusal.label(), endpoint = endpoint.name, "chat completion refused by a limit");
                // SMA-752 § 6.5.3: the header goes out whenever an entry exists, a limit refusal too.
                return refused(&mut draft, GatewayError::from(refusal), &request_entries);
            }
        },
    };
    // SMA-753 D4: the request is admitted (or has no `[limits]`), so the history write runs now.
    // Its time goes into this request's overhead sample: `apply` always sets the sample when it
    // returns a pending write.
    if let (Some(tp), Some(pending), Some(sample)) = (&state.tool_policy, pending_history.take(), overhead.as_ref()) {
        tp.commit_history(pending, sample.snapshot()).await;
    }
    // SMA-857 D10 "the order": the request is admitted, so the context gets the token charger of
    // its ticket now, and only then becomes the shared `Arc`. No ticket (no budget, or a store that
    // failed at the admission) gives no charger, so the judge charges nothing.
    let charger = guard.as_ref().and_then(ChargeGuard::charger);
    // SMA-1173: the ids and labels for the record of a judge call. The draft has its route here, so
    // the team of a project key is known. With usage off there is no draft.
    let attribution = draft.as_ref().and_then(UsageDraft::attribution).map(Arc::new);
    let interception = state.tool_interception.clone().zip(prepared).map(|(ti, (ctx, turn))| {
        let ctx = match &charger {
            Some(c) => ctx.with_charger(Arc::clone(c)),
            None => ctx,
        };
        let ctx = match &attribution {
            Some(a) => ctx.with_attribution(Arc::clone(a)),
            None => ctx,
        };
        let limits = (endpoint.limits)(&ti, &state);
        (ti, limits, Arc::new(ctx), Arc::new(turn))
    });
    if let Some(guard) = guard.as_mut() {
        guard.set_request_estimate(request_estimate);
        // The ids exist here; inside the stream `current_ids()` is `None` (SMA-504 § 4.3).
        guard.set_ids(paigasus_observability::current_ids());
        guard.set_endpoint(endpoint.name);
        guard.mark_sent();
    }
    if let Some(draft) = draft.as_mut() {
        draft.mark_sent();
    }
    // SMA-1122: the guard and the draft travel together from here. With both absent the meter is
    // inactive, and nothing is parsed.
    let mut meter = RequestMeter { guard, usage: draft };

    // SMA-1155: the last edit of the body.
    let usage_asked = asked.is_some();
    if let Some(asked) = asked {
        body = asked;
        if let Some(draft) = meter.usage.as_mut() {
            draft.set_usage_asked();
        }
    }

    let started = Instant::now();
    // EGRESS HYGIENE: only the raw body bytes cross the boundary — never the caller's headers.
    let result = match &client {
        Client::OpenAi(openai, route) => openai.send(*route, &key, body, read).await,
        Client::Anthropic(anthropic, route) => anthropic.send(*route, &key, Method::POST, body, read, &fwd).await,
    };

    let (response, status) = match result {
        Ok(UpstreamResponse::Full { status, head, body: upstream_body }) => {
            // Non-stream: the upstream head AND body have both landed, so this is a genuine
            // full-request latency, not just TTFB (see the NOTE on the stream arm below).
            record_upstream_call(status, started, endpoint.name);
            // A4: a 2xx reads a COPY of the body for its usage; a non-2xx charges nothing.
            let body_usage = (meter.guard.is_some() && status.is_success()).then(|| (endpoint.non_stream_usage)(&upstream_body));
            if let Some(guard) = meter.guard.as_mut() {
                if status.is_success() {
                    match body_usage {
                        Some(BodyUsage::Reported(total)) => guard.set_reported(total),
                        Some(BodyUsage::Completion(tokens)) => guard.set_completion_estimate(tokens),
                        None => {}
                    }
                    guard.set_cache_tokens((endpoint.non_stream_cache)(&upstream_body));
                } else {
                    guard.mark_no_charge();
                }
            }
            // SMA-1122: the record takes the same answer, split into its four numbers.
            if let Some(draft) = meter.usage.as_mut() {
                if status.is_success() {
                    let read = (endpoint.non_stream_tokens)(&upstream_body);
                    match read.tokens {
                        Some(tokens) => draft.set_tokens(tokens, true),
                        None => {
                            if let BodyUsage::Completion(tokens) = body_usage.unwrap_or_else(|| (endpoint.non_stream_usage)(&upstream_body)) {
                                draft.set_completion_estimate(tokens);
                            }
                        }
                    }
                    // A failure in the body has the rule of a failure in a stream: the first
                    // outcome wins, also over a later refusal of the interception. The tokens and
                    // the cost do not change.
                    if read.failed {
                        draft.finish(UsageOutcome::UpstreamError, None);
                    }
                } else {
                    draft.mark_no_tokens();
                }
            }
            // SMA-749 § 5.2: the guard read the ORIGINAL body above (D24); interception runs after.
            let outcome = match &interception {
                Some((ti, limits, ctx, turn)) if status.is_success() => {
                    interception::intercept_body(ti, *limits, endpoint.format, Arc::clone(ctx), Arc::clone(turn), &upstream_body, &request_entries).await
                }
                // § 6.5.3: the request entries also go out on a non-2xx answer.
                _ => interception::BodyOutcome::Forward {
                    rewritten: None,
                    report: interception::request_report(&request_entries),
                },
            };
            match outcome {
                interception::BodyOutcome::Refuse => {
                    let mut resp = GatewayError::ToolInterceptionMalformedResponse.into_response();
                    add_request_report(&mut resp, &request_entries);
                    let status = resp.status();
                    finish_usage(&mut meter, UsageOutcome::GatewayError, GatewayError::ToolInterceptionMalformedResponse.code(), status);
                    (resp, status)
                }
                interception::BodyOutcome::Forward { rewritten, report } => {
                    let out = rewritten.unwrap_or(upstream_body);
                    // SMA-986 A1: a vendor error body can repeat the key of the organization.
                    let out = if status.is_success() { out } else { scrub_body(out, &key) };
                    // Forward the upstream status + body VERBATIM (or rewritten by a block),
                    // including a non-2xx provider error envelope with its own content type.
                    let content_type = if status.is_success() {
                        HeaderValue::from_static("application/json")
                    } else {
                        error_content_type(&head)
                    };
                    let mut resp = (status, [(header::CONTENT_TYPE, content_type)], out).into_response();
                    head.apply(resp.headers_mut());
                    if let Some(r) = report
                        && let Ok(v) = axum::http::HeaderValue::from_str(&r)
                    {
                        resp.headers_mut().insert("paigasus-tool-decisions", v);
                    }
                    let outcome = if status.is_success() { UsageOutcome::Succeeded } else { UsageOutcome::UpstreamError };
                    finish_usage(&mut meter, outcome, None, status);
                    (resp, status)
                }
            }
        }
        Ok(UpstreamResponse::Stream { status, head, stream: upstream }) => {
            // NOTE: for `stream:true` this records TTFB (time-to-first-byte / response head), NOT
            // stream completion — the call is considered "done" for metrics purposes the moment
            // the upstream response head arrives. A mid-stream SSE failure (handled below by the
            // terminal-error adapter, once the 200 head is already committed) is NOT re-counted
            // here — it has no separate HTTP status to attribute.
            record_upstream_call(status, started, endpoint.name);
            let resp = if status.is_success() {
                // Success stream: SSE passthrough with the mid-stream terminal-error adapter.
                //
                // SMA-504 spec §4.3, situation 3: `current_ids() == None` from here on. The
                // `CorrelationLayer`'s task-local scope covers the request-HEAD future only, and
                // that future already resolved to this `Response<Body>` the moment this line
                // runs — hyper polls the `Body::from_stream` future (and therefore
                // `terminal_sse_error_stream` below) AFTERWARDS, outside the scope. Anything
                // added inside the stream adapter — a log line, a metric — will see no ids.
                let usage = (endpoint.stream_usage)();
                // SMA-1122: the relay ends the record. It gets the status now.
                if let Some(draft) = meter.usage.as_mut() {
                    draft.set_status(status.as_u16());
                }
                let out = match interception {
                    // SMA-749: the interceptor owns the terminal frame from here on (D17).
                    // SMA-752 § 6.5.3: the request entries go out before the first upstream frame,
                    // and the overhead sample lives as long as the stream (preflight F14).
                    Some((ti, limits, ctx, turn)) => Body::from_stream(interception::keep_until_end(
                        interception::intercepted_stream(
                            endpoint.format,
                            limits,
                            upstream,
                            meter,
                            usage,
                            usage_asked.then(UsageRecordFilter::new),
                            ti,
                            ctx,
                            turn,
                            endpoint.terminal.as_bytes(),
                            paigasus_gateway_core::request_comments(&request_entries),
                        ),
                        overhead.take(),
                    )),
                    None => Body::from_stream(terminal_sse_error_stream(upstream, meter, usage, usage_asked.then(UsageRecordFilter::new), endpoint.terminal)),
                };
                let mut resp = (status, [(header::CONTENT_TYPE, "text/event-stream")], out).into_response();
                head.apply(resp.headers_mut());
                resp
            } else {
                // Non-2xx `stream:true` request: the upstream answers with a JSON error body (NOT
                // SSE), so forward it as an error passthrough — no SSE terminal-error wrapping applies.
                if let Some(guard) = meter.guard.as_mut() {
                    guard.mark_no_charge();
                }
                if let Some(draft) = meter.usage.as_mut() {
                    draft.mark_no_tokens();
                }
                finish_usage(&mut meter, UsageOutcome::UpstreamError, None, status);
                // SMA-986 A1: the key is scrubbed from the error body, also across two chunks.
                let upstream = scrub_stream(upstream, key.clone());
                let mut resp = (status, [(header::CONTENT_TYPE, error_content_type(&head))], Body::from_stream(upstream)).into_response();
                head.apply(resp.headers_mut());
                add_request_report(&mut resp, &request_entries);
                resp
            };
            (resp, status)
        }
        Err(UpstreamError::BodyTooLarge { status, head, read, limit, .. }) => {
            // SMA-759 § 4.3–4.5: the upstream answered, so the metric records its own status (D5).
            record_upstream_call(status, started, endpoint.name);
            tracing::warn!(
                endpoint = endpoint.name,
                status = status.as_u16(),
                limit,
                config_key = endpoint.cap_key,
                "the upstream answer passed the body cap"
            );
            // D4: a 2xx did the work, and its usage is in the part of the body that was not read,
            // so the charge is the byte estimate of what was read (the cap after the pre-check).
            // A non-2xx charges nothing.
            let read_estimate = bytes_to_tokens(if read == 0 { limit } else { read });
            if let Some(guard) = meter.guard.as_mut() {
                if status.is_success() {
                    guard.set_completion_estimate(read_estimate);
                } else {
                    guard.mark_no_charge();
                }
            }
            // SMA-1122: the gateway refuses a 2xx that it cannot deliver; the vendor still bills it.
            let usage_outcome = if status.is_success() {
                if let Some(draft) = meter.usage.as_mut() {
                    draft.set_completion_estimate(read_estimate);
                }
                UsageOutcome::GatewayError
            } else {
                if let Some(draft) = meter.usage.as_mut() {
                    draft.mark_no_tokens();
                }
                UsageOutcome::UpstreamError
            };
            // G2: with interception on, a 2xx counts as a malformed body. `block` refuses it as one;
            // `allow` has no body to forward, so it gets the too-large error.
            let err = match &interception {
                Some((_, limits, _, _)) if status.is_success() => {
                    interception::record(Metric::OnFailure("malformed"));
                    match limits.on_failure {
                        OnFailure::Block => GatewayError::ToolInterceptionMalformedResponse,
                        OnFailure::Allow => GatewayError::UpstreamResponseTooLarge,
                    }
                }
                _ => GatewayError::UpstreamResponseTooLarge,
            };
            let mut resp = err.into_response();
            // Only the upstream `request-id` is copied: `retry-after` and `x-should-retry` of the
            // upstream do not describe this gateway answer. The 502 is not retryable, also when
            // the interception error (which sends no `x-should-retry` itself) is the answer.
            head.apply_request_id(resp.headers_mut());
            resp.headers_mut().insert("x-should-retry", HeaderValue::from_static("false"));
            resp.headers_mut().insert(RETRYABLE_HEADER, HeaderValue::from_static(Retryable::No.as_wire()));
            add_request_report(&mut resp, &request_entries);
            let status = resp.status();
            finish_usage(&mut meter, usage_outcome, err.code(), status);
            (resp, status)
        }
        Err(err) => {
            // Connect/transport/build → 502; timeout → 504 (see `GatewayError::from`). No upstream
            // HTTP status exists in this case at all, so record under the MAPPED gateway status
            // instead (still a `status_class` derived from an HTTP status, per the global
            // constraints — never a free-form error string).
            // A4: a connect failure never reached the upstream; any other failure after the send
            // (timeout, transport) keeps the request estimate.
            // A `3xx` is a non-2xx answer with no usable body (D16): no tokens either.
            if matches!(err, UpstreamError::Connect { .. } | UpstreamError::Redirect { .. })
                && let Some(guard) = meter.guard.as_mut()
            {
                guard.mark_no_charge();
            }
            // SMA-1122: the record has no tokens for each failure before the send, also a connect
            // that passed its time limit. The charge above keeps its own, smaller set.
            if (err.is_before_send() || matches!(err, UpstreamError::Redirect { .. }))
                && let Some(draft) = meter.usage.as_mut()
            {
                draft.mark_no_tokens();
            }
            let error = GatewayError::from(err);
            let mut resp = error.into_response();
            add_request_report(&mut resp, &request_entries);
            let status = resp.status();
            record_upstream_call(status, started, endpoint.name);
            finish_usage(&mut meter, UsageOutcome::UpstreamError, error.code(), status);
            (resp, status)
        }
    };

    // One structured line per request — model/stream/status/latency/principal/scope/credential
    // ONLY. NEVER the prompt, messages, body, or the OpenAI key. `principal` is a service account
    // for an API key and a USER for an OIDC token (SMA-635): a principal PRN is an opaque id, not
    // the user's name or e-mail, and it is kept deliberately for attribution and audit. The "never
    // PII" bar is about prompt/message content. `key_id` is logged only for an API key.
    // SMA-750 § 9: `anthropic_beta` is there only when the caller sent an `anthropic-beta` value
    // (a `None` field is not written), so the OpenAI lines do not change.
    let anthropic_beta = fwd.beta_values();
    match &caller.credential {
        Credential::ApiKey { key_id } => tracing::info!(
            model = %model,
            stream = stream,
            status = status.as_u16(),
            latency_ms = started.elapsed().as_millis() as u64,
            principal = %caller.principal_prn,
            scope = %caller.scope_prn,
            auth = "api_key",
            key_id = %key_id,
            endpoint = endpoint.name,
            model_credential_id = %selected.route.credential.id,
            credential_generation = selected.route.credential.generation,
            anthropic_beta = anthropic_beta.as_deref(),
            usage_asked = usage_asked.then_some(true),
            "chat completion proxied"
        ),
        Credential::Oidc => tracing::info!(
            model = %model,
            stream = stream,
            status = status.as_u16(),
            latency_ms = started.elapsed().as_millis() as u64,
            principal = %caller.principal_prn,
            scope = %caller.scope_prn,
            auth = "oidc",
            endpoint = endpoint.name,
            model_credential_id = %selected.route.credential.id,
            credential_generation = selected.route.credential.generation,
            anthropic_beta = anthropic_beta.as_deref(),
            usage_asked = usage_asked.then_some(true),
            "chat completion proxied"
        ),
    }

    // Preflight F14: a full answer (or a stream with no interceptor) records its sample here.
    drop(overhead);
    response
}

/// The answer of a refusal, with the request entries of the tool policy (§ 6.5.3). It ends the
/// usage record of the request as `refused`, with no tokens. Each refusal after the draft starts
/// goes through here, so that no early return can miss the record (SMA-1122).
fn refused(draft: &mut Option<UsageDraft>, error: GatewayError, requests: &[RequestEntry]) -> Response {
    let mut resp = error.into_response();
    add_request_report(&mut resp, requests);
    if let Some(draft) = draft.as_mut() {
        draft.set_status(resp.status().as_u16());
        draft.finish(UsageOutcome::Refused, error.code());
    }
    resp
}

/// Ends the usage record of a request whose answer the handler builds. A stream is ended by its
/// relay.
fn finish_usage(meter: &mut RequestMeter, outcome: UsageOutcome, error_code: Option<&'static str>, status: StatusCode) {
    if let Some(draft) = meter.usage.as_mut() {
        draft.set_status(status.as_u16());
        draft.finish(outcome, error_code);
    }
}

/// The client of one request's upstream, resolved before the limits. A copy of the pooled client
/// (a `reqwest::Client` handle and the base URL); it holds no key.
enum Client {
    OpenAi(OpenAiClient, UpstreamRoute),
    Anthropic(AnthropicClient, AnthropicRoute),
}

/// Steps 1-5 of SMA-986 § 5.5 for one call. No route cache (`None`) fails closed with 503
/// `model-registry-unavailable`.
pub(crate) async fn select(state: &AppState, caller: &CallerContext, model: &str, family: EndpointFamily) -> Result<Selected, GatewayError> {
    let Some(cache) = &state.model_routes else {
        tracing::warn!("the gateway has no model route cache");
        return Err(GatewayError::ModelRegistryUnavailable);
    };
    select_route(cache, caller, model, family).await
}

/// Step 6: the clear vendor key of the route. A failure is 503 `model-credential-unavailable`.
/// The resolver logs the org, the credential id and the reason class, never the blob or the key.
pub(crate) async fn route_key(state: &AppState, selected: &Selected) -> Result<UpstreamKey, GatewayError> {
    let Some(secrets) = &state.secrets else {
        tracing::warn!(org = %selected.org, credential_id = %selected.route.credential.id, reason = "no_resolver", "the model credential could not be resolved");
        return Err(GatewayError::ModelCredentialUnavailable);
    };
    secrets
        .resolve(
            ScopeKey {
                org: selected.org,
                caller: selected.caller,
            },
            &selected.route,
            selected.sealed.as_ref(),
        )
        .await
        .map_err(|_| GatewayError::ModelCredentialUnavailable)
}

/// Steps 8-9: the pooled client of the route's provider and base URL for the org. With no base
/// URL, the operator client of the provider. A refusal by the address rules is 503
/// `model-credential-unavailable`, logged with its reason class.
pub(crate) fn route_client(state: &AppState, selected: &Selected) -> Result<Arc<ProviderClient>, GatewayError> {
    let credential = &selected.route.credential;
    state.clients.client_for(selected.org, credential.provider, credential.base_url.as_deref()).map_err(|refused| {
        tracing::warn!(org = %selected.org, credential_id = %credential.id, provider = credential.provider.as_str(), reason = refused.as_reason(), "the model client was refused");
        GatewayError::ModelCredentialUnavailable
    })
}

/// The client of `upstream` from the pooled client, or `None` when the provider is of the other
/// family. A copy of the pooled client (a `reqwest::Client` handle and the base URL).
fn endpoint_client(upstream: Upstream, client: &ProviderClient) -> Option<Client> {
    match (upstream, client) {
        (Upstream::OpenAi(route), ProviderClient::OpenAi(c)) => Some(Client::OpenAi(c.clone(), route)),
        (Upstream::Anthropic(route), ProviderClient::Anthropic(c)) => Some(Client::Anthropic(c.clone(), route)),
        _ => None,
    }
}

/// The `content-type` of a forwarded non-2xx answer: the upstream's own, or `application/json`
/// when the client reports none (the OpenAI client never does, so its routes do not change).
fn error_content_type(head: &ResponseHead) -> HeaderValue {
    head.content_type.clone().unwrap_or_else(|| HeaderValue::from_static("application/json"))
}

/// SMA-752 § 6.5.3: put the request entries into the `paigasus-tool-decisions` header of an
/// answer that carries no call entries. No entries, no header (as before).
fn add_request_report(resp: &mut Response, requests: &[RequestEntry]) {
    if let Some(r) = interception::request_report(requests)
        && let Ok(v) = axum::http::HeaderValue::from_str(&r)
    {
        resp.headers_mut().insert("paigasus-tool-decisions", v);
    }
}

/// Record `gateway_upstream_requests_total{status_class, endpoint}` + `gateway_upstream_request_duration_seconds`
/// for one upstream call. `status` is either the upstream's OWN status (a completed response,
/// full or streamed) or, on a transport/connect/timeout failure, the GATEWAY status the error
/// was mapped to (502/504 — see `GatewayError::from<UpstreamError>`), since no upstream status
/// exists in that case. A cap hit (`UpstreamError::BodyTooLarge`, SMA-759 D5) records the
/// upstream's OWN status, because the upstream did answer: the read stopped at the cap, not the
/// call. See the call sites above for the TTFB-vs-stream-vs-full timing note.
pub(crate) fn record_upstream_call(status: StatusCode, started: Instant, endpoint: &'static str) {
    let status_class = format!("{}xx", status.as_u16() / 100);
    counter!(names::GATEWAY_UPSTREAM_REQUESTS_TOTAL, "status_class" => status_class, "endpoint" => endpoint).increment(1);
    histogram!(names::GATEWAY_UPSTREAM_REQUEST_DURATION_SECONDS).record(started.elapsed().as_secs_f64());
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use bytes::Bytes;
    use paigasus_iam_core::model_registry::{ModelProvider, OwnerScope, RecordState, RouteCredential, RouteModel};
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
    use uuid::Uuid;

    use super::*;
    use crate::adapters::http::chat::CHAT;
    use crate::adapters::http::chat::tests::admit;
    use crate::adapters::http::usage;
    use crate::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
    use crate::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
    use crate::application::model_routes::{ModelRouteCache, ModelRouteSettings, NoopObserver, ResolveError, ResolvedRoute, SecretResolver};
    use crate::application::request_meter::UsageCapture;
    use crate::config::OpenAiConfig;
    use crate::domain::decision_log::OsEntropy;
    use crate::domain::limits::{LimitRules, SystemClock};
    use crate::domain::model_routes::{ModelRouteSource, ScopeRoutes, SealedSecret, SourceError};
    use crate::test_support::{MemorySink, ORG_A_PRN, ScriptedStore, caller};

    static USAGE_READS: AtomicUsize = AtomicUsize::new(0);
    static CACHE_READS: AtomicUsize = AtomicUsize::new(0);
    static TOKEN_READS: AtomicUsize = AtomicUsize::new(0);

    /// The chat endpoint, with a count of each read of a non-stream answer.
    static COUNTED: Endpoint = Endpoint {
        name: CHAT.name,
        upstream: Upstream::OpenAi(UpstreamRoute::ChatCompletions),
        format: Format::OpenAiChat,
        parse: |body, _| {
            let model = serde_json::from_slice::<serde_json::Value>(body).map_err(|_| GatewayError::BadRequestBody)?["model"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            Ok(RequestFacts {
                model,
                stream: false,
                request_estimate: 1,
            })
        },
        strict_with_policy: false,
        non_stream_usage: |body| {
            USAGE_READS.fetch_add(1, Ordering::SeqCst);
            usage::non_stream_usage(body)
        },
        non_stream_cache: |body| {
            CACHE_READS.fetch_add(1, Ordering::SeqCst);
            usage::non_stream_cache(body)
        },
        non_stream_tokens: |body| {
            TOKEN_READS.fetch_add(1, Ordering::SeqCst);
            usage::non_stream_tokens(body)
        },
        stream_usage: || unreachable!("no stream in this test"),
        terminal: "",
        limits: |ti, _state| ti.limits,
        max_body_bytes: |s| Some(s.max_response_bytes),
        cap_key: "max_response_bytes",
    };

    /// `proxy` runs after auth, so it never calls IAM.
    struct UnusedIam;

    #[async_trait::async_trait]
    impl Iam for UnusedIam {
        async fn health(&self) -> Result<IamHealth, IamError> {
            unreachable!()
        }
        async fn introspect_api_key(&self, _: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unreachable!()
        }
        async fn introspect_token(&self, _: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
            unreachable!()
        }
        async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<crate::adapters::iam::client::CredentialSummary>, IamError> {
            unreachable!()
        }
        async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &BTreeMap<String, String>) -> Result<bool, IamError> {
            unreachable!()
        }
        async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
            unreachable!()
        }
    }

    /// One model, `fast`.
    struct OneModel;

    #[async_trait::async_trait]
    impl ModelRouteSource for OneModel {
        async fn routes(&self, _: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            let credential = Arc::new(RouteCredential {
                id: Uuid::from_u128(7),
                owner: OwnerScope::Org,
                provider: ModelProvider::OpenAi,
                base_url: None,
                state: RecordState::Active,
                generation: 1,
            });
            let model = RouteModel {
                id: Uuid::from_u128(8),
                owner: OwnerScope::Org,
                name: "fast".to_owned(),
                vendor_model: "gpt-test".to_owned(),
                credential_id: credential.id,
                state: RecordState::Active,
                max_output_tokens: 1,
                context_window_tokens: 10,
                prices: Default::default(),
                api_support: None,
                ask_stream_usage: false,
                created_at: Default::default(),
            };
            Ok(ScopeRoutes {
                models: BTreeMap::from([("fast".to_owned(), ResolvedRoute { model, credential })]),
                sealed: HashMap::new(),
                names: Default::default(),
            })
        }
    }

    struct OneKey;

    #[async_trait::async_trait]
    impl SecretResolver for OneKey {
        async fn resolve(&self, _: ScopeKey, _: &ResolvedRoute, _: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError> {
            Ok(UpstreamKey::new(zeroize::Zeroizing::new("sk-test".to_owned())))
        }
        fn retain(&self, _: ScopeKey, _: &ScopeRoutes) {}
    }

    /// A vendor that answers each request with one completion with usage.
    async fn vendor() -> String {
        const ANSWER: &str = r#"{"choices":[{"message":{"content":"a"}}],"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let app = axum::Router::new().fallback(|| async { ([(header::CONTENT_TYPE, "application/json")], ANSWER) });
        tokio::spawn(async move { axum::serve(listener, app).await });
        base_url
    }

    /// The reads of one non-stream answer: with usage off they are those of before SMA-1122, so
    /// none at all with `[limits]` off too. The token split is read only with usage on.
    #[tokio::test]
    async fn usage_off_reads_a_non_stream_answer_no_more_than_before() {
        let base_url = vendor().await;
        let clients = ModelClients::operator(
            &OpenAiConfig { base_url, extra_ca_bundle_path: None },
            None,
            UpstreamTimeouts {
                connect: Duration::from_secs(10),
                first_byte: Duration::from_secs(30),
                stream_idle: Duration::from_secs(30),
            },
        )
        .expect("clients build");
        let state = AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            agents: None,
            model_routes: Some(ModelRouteCache::new(Arc::new(OneModel), ModelRouteSettings::default(), Arc::new(SystemClock), Arc::new(NoopObserver))),
            secrets: Some(Arc::new(OneKey)),
            credential_test: None,
            agent_screen: None,
            iam: Arc::new(UnusedIam),
            clients: Arc::new(clients),
            max_request_bytes: 1 << 20,
            max_response_bytes: 1 << 20,
            capabilities: crate::service_info::Capabilities {
                chat_stream: true,
                decision_trace_export: false,
                usage: false,
            },
            limits: None,
            dpop_enabled: false,
            tool_interception: None,
            tool_policy: None,
            responses: None,
            messages: None,
            usage: None,
        };
        // (usage on, limits on) and the reads of (usage, cache, tokens).
        for (usage_on, limits_on, want) in [(false, false, (0, 0, 0)), (false, true, (1, 1, 0)), (true, false, (0, 0, 1)), (true, true, (1, 1, 1))] {
            for count in [&USAGE_READS, &CACHE_READS, &TOKEN_READS] {
                count.store(0, Ordering::SeqCst);
            }
            let mut state = state.clone();
            let sink = Arc::new(MemorySink::default());
            state.usage = usage_on.then(|| {
                Arc::new(UsageCapture {
                    sink: sink.clone(),
                    clock: Arc::new(SystemClock),
                    entropy: Arc::new(OsEntropy),
                })
            });
            state.limits = limits_on.then(|| Arc::new(crate::application::limits::Limits::new(LimitRules::default(), ScriptedStore::new(admit), Arc::new(SystemClock))));
            let body = EnvelopeBytes(Bytes::from_static(br#"{"model":"fast","messages":[]}"#));
            let resp = proxy(&COUNTED, state, caller(ORG_A_PRN), Forward::default(), body).await;
            assert_eq!(resp.status(), StatusCode::OK);
            let reads = (USAGE_READS.load(Ordering::SeqCst), CACHE_READS.load(Ordering::SeqCst), TOKEN_READS.load(Ordering::SeqCst));
            assert_eq!(reads, want, "usage {usage_on}, limits {limits_on}");
            assert_eq!(sink.records().len(), usize::from(usage_on));
        }
    }
}
