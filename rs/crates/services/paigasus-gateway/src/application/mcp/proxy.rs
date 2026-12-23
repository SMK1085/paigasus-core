// SPDX-License-Identifier: Apache-2.0

//! The MCP proxy use case (SMA-756 §§ 5.2-5.4): one `POST`, `GET` or `DELETE` on `/mcp/{label}`
//! after the HTTP adapter authenticated the caller, checked `InvokeMcpTool`, found the route and
//! admitted the request.
//!
//! - `POST`: the body is one strictly parsed JSON-RPC message (§ 5.4.1). The allowlist of § 5.4.2
//!   decides. A forwarded message goes to the server as its original bytes; only the `initialize`
//!   request is re-serialised. A server answer goes to the client as its original bytes, except the
//!   `initialize` result, which is re-serialised. A server response whose id is not the id of the
//!   forwarded request is dropped and counted.
//! - `GET` takes an open-stream slot (§ 5.10) and refuses `Last-Event-ID` (§ 5.4.6).
//! - Every request other than `initialize` must carry a supported `MCP-Protocol-Version` (§ 5.3).
//!
//! `tools/call` is decided before the send ([`super::decisions`]): a malformed call gets its
//! JSON-RPC error, a blocked call gets the notice result, and neither reaches the server. A
//! `tools/list` result is decided when it comes back, on a JSON answer and on an SSE answer, and
//! the hidden tools are removed from it. An SSE answer (`text/event-stream`) goes through the relay of [`super::sse`]:
//! a `POST` stream ends with the response of its call, a `GET` stream holds its stream slot in the
//! client body. An SSE answer to `initialize` is read up to its response and answered as JSON, so
//! the client never gets the session of a refused version.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use metrics::counter;
use paigasus_gateway_core::mcp::{
    Class, Direction, Era, HeaderSlot, JsonRpcError, Kind, LEGACY_VERSIONS, Message, NEWEST_LEGACY_VERSION, RequestEra, Route, call_request, check_legacy_meta, check_version_header, classify,
    error_response, filter_list, parse_message, parse_null_id_error, request_era, rewrite_initialize_request, rewrite_initialize_result,
};
use paigasus_net_guard::redact_url;
use paigasus_observability::names;
use reqwest::Method;
use reqwest::header::HeaderValue;
use secrecy::SecretString;
use serde_json::Value;
use uuid::Uuid;

use super::decisions::{CallOutcome, HeldCall, McpCtx, McpDecisions, McpPolicy};
use super::export::close_session_detached;
use super::modern;
use super::sse::{Failure, PendingCall, RelayCtx, ResultDecision, first_response, relay_stream};
use super::streams::{StreamCounter, StreamGuard};
use crate::adapters::http::error::GatewayError;
use crate::adapters::mcp::client::McpParamHeaders;
use crate::adapters::mcp::{McpClients, UpstreamRequest, UpstreamResponse};
use crate::application::tool_policy::PolicyCache;
use crate::domain::mcp::{Refusal, StatusOutcome, map_status};
use crate::domain::tool_policy::McpRoute;

/// The `class` label of a message that does not parse.
pub(super) const MALFORMED: &str = "malformed";
/// The `outcome` of `gateway_mcp_messages_total` for a `tools/call` that the gateway answered with `mcp-upstream-unavailable`.
pub(super) const UPSTREAM_UNAVAILABLE: &str = "upstream_unavailable";
/// The `outcome` of `gateway_mcp_messages_total` for the legacy answer to a modern request (SMA-934 § 5.10).
/// It is not `upstream_unavailable`, so the upstream alert does not count it.
pub(super) const LEGACY_UPSTREAM: &str = "legacy_upstream";
pub(super) const APPLICATION_JSON: &str = "application/json";
const EVENT_STREAM: &str = "text/event-stream";
/// The longest wait for the `DELETE` of a session that the client never gets. The client's answer
/// waits for it, so it is short and not `json_timeout_ms`.
pub(super) const CLOSE_SESSION_TIMEOUT: Duration = Duration::from_secs(2);

/// The settings of the proxy, from `[mcp]` and `[tool_policy]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpSettings {
    /// The longest time with no byte on an SSE answer (`sse_idle_timeout_ms`).
    pub sse_idle_timeout: Duration,
    /// The longest life of an SSE answer (`sse_max_stream_secs`).
    pub sse_max_stream: Duration,
    /// The cap of one SSE event (`max_event_bytes`).
    pub max_event_bytes: usize,
    /// The body cap of the route group.
    pub max_request_bytes: usize,
    /// The cap of one JSON answer, applied while the body is read.
    pub max_response_bytes: usize,
    /// The longest wait for the registry of an org (`[tool_policy] load_timeout_ms`).
    pub registry_timeout: Duration,
    /// The most `tools/list` pages of one export (`export_max_pages`, § 5.1.4).
    pub export_max_pages: u32,
    /// The most bytes of the pages of one export (`export_max_bytes`, § 5.1.4).
    pub export_max_bytes: usize,
}

/// The settings of the MCP 2026-07-28 path, from `[mcp]` (SMA-934 § 5.17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModernSettings {
    /// `modern_enabled` (D13). With `false`, every request is a legacy request.
    pub enabled: bool,
    /// The highest `ttlMs` of a `tools/list` and a `server/discover` answer (`list_ttl_max_ms`).
    pub list_ttl_max_ms: u64,
}

impl Default for ModernSettings {
    fn default() -> Self {
        ModernSettings {
            enabled: true,
            list_ttl_max_ms: 60_000,
        }
    }
}

/// The values of one client header that must be there one time only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ClientSlot {
    #[default]
    Absent,
    One(HeaderValue),
    Duplicate,
}

impl ClientSlot {
    /// The same slot, as the core checks read it.
    #[must_use]
    pub fn as_core(&self) -> HeaderSlot<'_> {
        match self {
            Self::Absent => HeaderSlot::Absent,
            Self::One(value) => HeaderSlot::One(value.as_bytes()),
            Self::Duplicate => HeaderSlot::Duplicate,
        }
    }
}

/// The client headers that the gateway may forward (§ 5.2.4). Every other client header stays
/// at the gateway. `Debug` prints no credential.
#[derive(Default)]
pub struct ClientHeaders {
    pub accept: Option<HeaderValue>,
    pub content_type: Option<HeaderValue>,
    pub session: Option<HeaderValue>,
    pub version: Option<HeaderValue>,
    /// The value of `paigasus-upstream-authorization`. It goes to the route's server as
    /// `Authorization`, and to no other host (§ 5.2.3).
    pub authorization: Option<SecretString>,
    /// The request carried `Last-Event-ID`.
    pub last_event_id: bool,
    /// Every `MCP-Protocol-Version` value. `version` is the first one. Only the 2026-07-28 path
    /// reads this field and the three after it (SMA-934 § 5.2).
    pub version_slot: ClientSlot,
    pub mcp_method: ClientSlot,
    pub mcp_name: ClientSlot,
    pub mcp_params: McpParamHeaders,
}

impl std::fmt::Debug for ClientHeaders {
    // Manual: the credential prints as `<redacted>` (SMA-760 rule).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientHeaders")
            .field("accept", &self.accept)
            .field("content_type", &self.content_type)
            .field("session", &self.session)
            .field("version", &self.version)
            .field("authorization", &self.authorization.as_ref().map(|_| format_args!("<redacted>")))
            .field("last_event_id", &self.last_event_id)
            .field("version_slot", &self.version_slot)
            .field("mcp_method", &self.mcp_method)
            .field("mcp_name", &self.mcp_name)
            .field("mcp_params", &self.mcp_params)
            .finish()
    }
}

/// The caller and the route of one request.
#[derive(Debug, Clone)]
pub struct McpCall {
    pub org: Uuid,
    pub principal: String,
    /// The scope PRN of the caller (`context.request.scope`).
    pub scope: String,
    /// The API key id of the caller, `None` for an OIDC caller (`context.request.key`).
    pub api_key_id: Option<String>,
    /// The request id of the gateway, for the decision records.
    pub request_id: Option<String>,
    pub route: McpRoute,
}

/// The client body of an SSE answer.
pub type McpStream = std::pin::Pin<Box<dyn futures::Stream<Item = Bytes> + Send + 'static>>;

/// What the client gets when the proxy did not fail with a gateway error.
pub enum McpAnswer {
    /// A status with a body and its content type.
    Body {
        status: u16,
        content_type: HeaderValue,
        body: Bytes,
        session: Option<HeaderValue>,
    },
    /// A status with no body.
    Empty { status: u16, session: Option<HeaderValue> },
    /// The server answered 429: 429 with the server's `Retry-After`.
    TooMany { retry_after: Option<HeaderValue> },
    /// 200 `text/event-stream` with the relayed events.
    Stream { session: Option<HeaderValue>, body: McpStream },
    /// 405 with `Allow: POST`: a `GET` or `DELETE` of MCP 2026-07-28 (SMA-934 § 5.1).
    MethodNotAllowed,
}

impl std::fmt::Debug for McpAnswer {
    // Manual: the stream has no `Debug`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpAnswer::Body { status, content_type, body, session } => f
                .debug_struct("Body")
                .field("status", status)
                .field("content_type", content_type)
                .field("body_len", &body.len())
                .field("session", session)
                .finish(),
            McpAnswer::Empty { status, session } => f.debug_struct("Empty").field("status", status).field("session", session).finish(),
            McpAnswer::TooMany { retry_after } => f.debug_struct("TooMany").field("retry_after", retry_after).finish(),
            McpAnswer::Stream { session, .. } => f.debug_struct("Stream").field("session", session).finish_non_exhaustive(),
            McpAnswer::MethodNotAllowed => f.write_str("MethodNotAllowed"),
        }
    }
}

impl McpAnswer {
    /// A JSON-RPC message that the gateway wrote itself.
    pub(super) fn json_rpc(status: u16, value: &Value) -> Self {
        McpAnswer::Body {
            status,
            content_type: HeaderValue::from_static(APPLICATION_JSON),
            body: Bytes::from(value.to_string()),
            session: None,
        }
    }
}

/// The MCP proxy. Build once at boot, with `[mcp] enabled = true`.
pub struct McpProxy {
    pub(super) clients: Arc<McpClients>,
    cache: Arc<PolicyCache>,
    pub(super) streams: StreamCounter,
    pub(super) settings: McpSettings,
    pub(super) modern: ModernSettings,
    pub(super) decisions: Arc<McpDecisions>,
}

impl McpProxy {
    /// `policy` is the tool policy of the gateway: the MCP path has no mode without it (§ 5.12).
    #[must_use]
    pub fn new(clients: McpClients, cache: Arc<PolicyCache>, streams: StreamCounter, settings: McpSettings, policy: McpPolicy) -> Self {
        McpProxy {
            clients: Arc::new(clients),
            decisions: Arc::new(McpDecisions::new(Arc::clone(&cache), policy)),
            cache,
            streams,
            settings,
            modern: ModernSettings::default(),
        }
    }

    /// Set the settings of the MCP 2026-07-28 path. Without this call they are the defaults.
    #[must_use]
    pub fn with_modern(mut self, modern: ModernSettings) -> Self {
        self.modern = modern;
        self
    }

    /// The body cap of the route group.
    #[must_use]
    pub fn max_request_bytes(&self) -> usize {
        self.settings.max_request_bytes
    }

    /// The route of `label` in the registry of `org` (§ 5.2.2).
    ///
    /// # Errors
    ///
    /// 404 `McpServerNotFound` for an unknown, disabled or foreign label (one answer for all), 503
    /// `McpRegistryUnavailable` when the registry of the org cannot be read now.
    pub async fn route(&self, org: Uuid, label: &str) -> Result<McpRoute, GatewayError> {
        let deadline = tokio::time::Instant::now() + self.settings.registry_timeout;
        match self.cache.mcp_route_until(org, label, deadline).await {
            Ok(Some(route)) => Ok(route),
            Ok(None) => Err(GatewayError::McpServerNotFound),
            Err(_) => Err(GatewayError::McpRegistryUnavailable),
        }
    }

    /// One `POST`: one JSON-RPC message from the client. The request selects its era (SMA-934
    /// § 5.1); a 2026-07-28 request goes to [`McpProxy::post_modern`].
    ///
    /// # Errors
    ///
    /// 400 `McpProtocolUnsupported` for a missing or unsupported version, and the 502 errors of
    /// § 5.2.5 for an upstream failure.
    pub async fn post(&self, call: &McpCall, headers: ClientHeaders, body: Bytes) -> Result<McpAnswer, GatewayError> {
        let parsed = parse_message(&body);
        let is_initialize = matches!(&parsed, Ok(m) if m.kind == Kind::Request && m.method.as_deref() == Some("initialize"));
        let version = headers.version.as_ref().and_then(|v| v.to_str().ok());
        match request_era(is_initialize, version, self.modern.enabled) {
            RequestEra::Modern => return self.post_modern(call, headers, body).await,
            RequestEra::LaterUnknown => return Ok(modern::later_unknown(parsed.ok().as_ref(), version.unwrap_or_default())),
            RequestEra::Legacy => {}
        }
        // The version check comes before the message rules, so a client of a newer era that sends
        // its own message shape gets the envelope 400 and falls back to `initialize` (Review Focus 5).
        if !is_initialize {
            check_version(&headers)?;
        }
        let Ok(message) = parsed else {
            count(Era::Legacy, Direction::ToServer, MALFORMED, "refused");
            return Ok(McpAnswer::json_rpc(400, &error_response(&Value::Null, &JsonRpcError::INVALID_REQUEST)));
        };
        let id = message.id.clone().unwrap_or(Value::Null);
        let (class, route) = classify(Direction::ToServer, &message, false);
        // D11: the original bytes go upstream, so `_meta` must not name another version.
        if !is_initialize && let Err(e) = check_legacy_meta(&message, version) {
            count(Era::Legacy, Direction::ToServer, class.as_str(), "refused");
            return Ok(McpAnswer::json_rpc(400, &error_response(&id, &e)));
        }
        // The decision facts of a `tools/list` page or of a forwarded `tools/call`, for its result.
        let mut held = None;
        // The stream slot of a `tools/call`, taken before the decision (§ 5.10).
        let mut call_slot = None;
        let outgoing = match route {
            Route::Forward => {
                if class == Class::ToolsList {
                    held = Some(Held::List(Arc::new(self.decisions.context(call, headers.session.as_ref()).await)));
                }
                count(Era::Legacy, Direction::ToServer, class.as_str(), "forwarded");
                body
            }
            // `tools/call`: the decision comes before any byte goes upstream (§ 5.5.3).
            Route::Decide => {
                let request = match call_request(&message) {
                    Ok(request) => request,
                    Err(e) => {
                        count(Era::Legacy, Direction::ToServer, class.as_str(), "answered");
                        return Ok(McpAnswer::json_rpc(200, &error_response(&id, &e)));
                    }
                };
                let ctx = self.decisions.context(call, headers.session.as_ref()).await;
                if let Some(notice) = self.decisions.refuse_invalid_name(&ctx, &request) {
                    count(Era::Legacy, Direction::ToServer, class.as_str(), "refused");
                    return Ok(McpAnswer::json_rpc(200, &notice));
                }
                // The slot comes before the decision, so a 429 never follows a recorded call. An
                // early return frees it.
                call_slot = Some(self.streams.try_open(call.org, &call.principal).ok_or(GatewayError::RateLimited { retry_after_secs: 1 })?);
                match self.decisions.decide_call(&ctx, &request).await {
                    CallOutcome::Notice(notice) => {
                        count(Era::Legacy, Direction::ToServer, class.as_str(), "refused");
                        return Ok(McpAnswer::json_rpc(200, &notice));
                    }
                    // The result is held for its decision (§ 5.5.4), which links the observed
                    // result to the call event of this decision.
                    CallOutcome::Forward { pending } => {
                        count(Era::Legacy, Direction::ToServer, class.as_str(), "forwarded");
                        held = Some(Held::Call(Arc::new(HeldCall { ctx, request, pending })));
                        body
                    }
                }
            }
            Route::Rewrite => match rewrite_initialize_request(&message) {
                Ok(value) => {
                    count(Era::Legacy, Direction::ToServer, class.as_str(), "rewritten");
                    Bytes::from(value.to_string())
                }
                Err(e) => {
                    count(Era::Legacy, Direction::ToServer, class.as_str(), "answered");
                    return Ok(McpAnswer::json_rpc(200, &error_response(&id, &e)));
                }
            },
            Route::AnswerMethodNotFound => {
                count(Era::Legacy, Direction::ToServer, class.as_str(), "answered");
                return Ok(McpAnswer::json_rpc(200, &error_response(&id, &JsonRpcError::METHOD_NOT_FOUND)));
            }
            Route::Accept202 => {
                count(Era::Legacy, Direction::ToServer, class.as_str(), "accepted");
                return Ok(McpAnswer::Empty { status: 202, session: None });
            }
            // The routes of a server message, and of the modern table, never come back for a legacy client
            // message; fail closed.
            Route::AnswerPingToServer | Route::AnswerMethodNotFoundToServer | Route::Drop | Route::AnswerInvalidRequest | Route::EndCall => {
                count(Era::Legacy, Direction::ToServer, class.as_str(), "dropped");
                return Ok(McpAnswer::Empty { status: 202, session: None });
            }
        };
        // § 5.10: a request with an id can be answered with a stream, so it takes a stream slot
        // before any byte goes upstream. `initialize` does not: it is always answered as JSON. A
        // JSON or 202 answer frees the slot when it returns; an SSE answer moves it into the relay.
        let slot = if call_slot.is_some() {
            call_slot
        } else if message.kind == Kind::Request && message.id.is_some() && !is_initialize {
            Some(self.streams.try_open(call.org, &call.principal).ok_or(GatewayError::RateLimited { retry_after_secs: 1 })?)
        } else {
            None
        };
        let request = UpstreamRequest {
            method: Method::POST,
            body: Some(outgoing),
            accept: headers.accept.clone(),
            content_type: headers.content_type.clone(),
            session: headers.session.clone(),
            // On `initialize` no version is negotiated yet, and the body version may be lowered:
            // the header of the client is not forwarded, so it cannot contradict the body.
            version: if is_initialize { None } else { headers.version.clone() },
            authorization: headers.authorization.clone(),
            mcp_method: None,
            mcp_name: None,
            mcp_params: McpParamHeaders::default(),
            request_id: request_id(),
        };
        let result = async {
            let response = self.send(call, request).await?;
            match response.outcome {
                StatusOutcome::Handle => self.answer(call, &headers, &message, class, response, slot, held).await,
                other => {
                    let expected = message.id.as_ref().filter(|_| message.kind == Kind::Request);
                    let held_call = match &held {
                        Some(Held::Call(held)) => Some(held.as_ref()),
                        _ => None,
                    };
                    self.other_status(other, response, expected, held_call).await
                }
            }
        }
        .await;
        // A `tools/call` that the gateway answers with `mcp-upstream-unavailable` as an HTTP 502
        // (the other answers of it are counted where they are made: `json_answer` and the relay).
        if class == Class::ToolsCall && matches!(result, Err(GatewayError::McpUpstreamUnavailable)) {
            count(Era::Legacy, Direction::ToClient, class.as_str(), UPSTREAM_UNAVAILABLE);
        }
        result
    }

    /// `true` when a `GET` or `DELETE` names MCP 2026-07-28 and the modern path is on.
    fn is_modern(&self, headers: &ClientHeaders) -> bool {
        let version = headers.version.as_ref().and_then(|v| v.to_str().ok());
        request_era(false, version, self.modern.enabled) == RequestEra::Modern
    }

    /// One `GET`: the stream that the server starts. A 2026-07-28 `GET` gets 405.
    ///
    /// # Errors
    ///
    /// 400 `McpProtocolUnsupported` for `Last-Event-ID` or a missing or unsupported version, 429
    /// `RateLimited` (`Retry-After: 1`) when a stream cap is full, and the 502 errors of § 5.2.5.
    pub async fn get(&self, call: &McpCall, headers: ClientHeaders) -> Result<McpAnswer, GatewayError> {
        if self.is_modern(&headers) {
            return Ok(McpAnswer::MethodNotAllowed);
        }
        if headers.last_event_id {
            return Err(GatewayError::McpProtocolUnsupported);
        }
        check_version(&headers)?;
        let guard = self.streams.try_open(call.org, &call.principal).ok_or(GatewayError::RateLimited { retry_after_secs: 1 })?;
        let request = UpstreamRequest {
            method: Method::GET,
            body: None,
            accept: headers.accept.clone(),
            content_type: None,
            session: headers.session.clone(),
            version: headers.version.clone(),
            authorization: headers.authorization.clone(),
            mcp_method: None,
            mcp_name: None,
            mcp_params: McpParamHeaders::default(),
            request_id: request_id(),
        };
        let response = self.send(call, request).await?;
        match response.outcome {
            StatusOutcome::Handle => {
                if !is_event_stream(response.head.content_type.as_ref()) {
                    tracing::warn!(target_url = %redact_url(call.route.url.as_str()), "MCP GET answer is not text/event-stream");
                    return Err(GatewayError::McpUpstreamUnavailable);
                }
                let session = response.head.session.clone();
                // The slot moves into the body: it is held while the client stream is open.
                let ctx = self.relay_ctx(call, &headers, session.clone().or_else(|| headers.session.clone()), headers.version.clone(), Some(guard));
                Ok(McpAnswer::Stream {
                    session,
                    body: Box::pin(relay_stream(response.into_stream(), None, ctx)),
                })
            }
            other => self.other_status(other, response, None, None).await,
        }
    }

    /// One `DELETE`: the client ends its session (§ 5.4.4). A 2026-07-28 `DELETE` gets 405.
    ///
    /// # Errors
    ///
    /// 400 `McpProtocolUnsupported` for a missing or unsupported version, and the 502 errors of
    /// § 5.2.5.
    pub async fn delete(&self, call: &McpCall, headers: ClientHeaders) -> Result<McpAnswer, GatewayError> {
        if self.is_modern(&headers) {
            return Ok(McpAnswer::MethodNotAllowed);
        }
        check_version(&headers)?;
        let request = UpstreamRequest {
            method: Method::DELETE,
            body: None,
            accept: None,
            content_type: None,
            session: headers.session.clone(),
            version: headers.version.clone(),
            authorization: headers.authorization.clone(),
            mcp_method: None,
            mcp_name: None,
            mcp_params: McpParamHeaders::default(),
            request_id: request_id(),
        };
        let response = self.send(call, request).await?;
        match response.outcome {
            StatusOutcome::Handle => Ok(McpAnswer::Empty { status: 200, session: None }),
            other => self.other_status(other, response, None, None).await,
        }
    }

    pub(super) async fn send(&self, call: &McpCall, request: UpstreamRequest) -> Result<UpstreamResponse, GatewayError> {
        tracing::debug!(request_id = %request.request_id, method = %request.method, target_url = %redact_url(call.route.url.as_str()), "MCP upstream request");
        self.clients.send(call.org, &call.route.url, request).await.map_err(refusal_error)
    }

    /// The answer to a status other than 200 (§ 5.2.5). `expected` is the id of the request (`None`
    /// for a `GET`, a `DELETE`, a notification or a response), and `held` the decision context of a
    /// forwarded `tools/call`.
    ///
    /// A 400, 404 or 405 keeps its status. Its body goes with it only when it is a JSON-RPC error
    /// response with the id of the request or a `null` id (I2, P-4: compared as JSON values). For
    /// a held `tools/call`, that error goes through the result decision first, as a 200 error does:
    /// on a replace, the client gets the notice result with 200. Every other body is not sent: the
    /// client gets the status with no body, so a 404 still means "session expired". A JSON-RPC
    /// message among them (a result, a request, a notification, an error with another id such as
    /// the `"server-error"` of the Python SDK) is counted as dropped.
    async fn other_status(&self, outcome: StatusOutcome, response: UpstreamResponse, expected: Option<&Value>, held: Option<&HeldCall>) -> Result<McpAnswer, GatewayError> {
        let session = response.head.session.clone();
        match outcome {
            StatusOutcome::Accepted202 => Ok(McpAnswer::Empty { status: 202, session }),
            StatusOutcome::TooMany => Ok(McpAnswer::TooMany {
                retry_after: response.head.retry_after.clone(),
            }),
            StatusOutcome::PassThrough(status) => {
                let content_type = response.head.content_type.clone().unwrap_or_else(|| HeaderValue::from_static(APPLICATION_JSON));
                let Ok(body) = response.read_capped(self.settings.max_response_bytes).await else {
                    return Ok(McpAnswer::Empty { status, session });
                };
                let Ok(reply) = parse_message(&body).or_else(|_| parse_null_id_error(&body)) else {
                    return Ok(McpAnswer::Empty { status, session });
                };
                let (class, _) = classify(Direction::ToClient, &reply, false);
                let is_error_of_request = reply.kind == Kind::Response
                    && reply.value.get("error").is_some()
                    && match &reply.id {
                        Some(Value::Null) => true,
                        id => id.is_some() && id.as_ref() == expected,
                    };
                if !is_error_of_request {
                    count(Era::Legacy, Direction::ToClient, class.as_str(), "dropped");
                    return Ok(McpAnswer::Empty { status, session });
                }
                if let Some(held) = held
                    && let ResultDecision::Replace(notice) = self.decisions.decide_result(held, &reply).await
                {
                    count(Era::Legacy, Direction::ToClient, class.as_str(), "rewritten");
                    return Ok(McpAnswer::json_rpc(200, &notice));
                }
                Ok(McpAnswer::Body { status, content_type, body, session })
            }
            // `send` returns these as a `Refusal`; a 200 is handled by the caller.
            StatusOutcome::Handle | StatusOutcome::Unauthorized | StatusOutcome::Unavailable => Err(GatewayError::McpUpstreamUnavailable),
        }
    }

    /// The 200 answer to a `POST`: [`Self::answer_of`] under a guard for the new session of `initialize`.
    /// A session id that equals the `Mcp-Session-Id` of the client is not new: the guard stays off.
    /// From the answer head until the answer goes to the client, a dropped request future still
    /// ends the session. The guard is disarmed only when the answer carries the session to the
    /// client. In every other case (a refusal, an error, an answer that is dropped) it sends the
    /// one `DELETE`, and the client never gets the id.
    #[allow(clippy::too_many_arguments)]
    async fn answer(
        &self,
        call: &McpCall,
        headers: &ClientHeaders,
        sent: &Message,
        sent_class: Class,
        response: UpstreamResponse,
        slot: Option<StreamGuard>,
        held: Option<Held>,
    ) -> Result<McpAnswer, GatewayError> {
        let mut guard = response
            .head
            .session
            .clone()
            // A session id that the client sent and the server repeats is the client's: never close it.
            .filter(|session| sent_class == Class::Initialize && headers.session.as_ref() != Some(session))
            .map(|session| {
                // The version of the client when it is supported, else `NEWEST_LEGACY_VERSION`.
                let version = headers
                    .version
                    .clone()
                    .filter(|v| v.to_str().is_ok_and(|v| LEGACY_VERSIONS.contains(&v)))
                    .unwrap_or_else(|| HeaderValue::from_static(NEWEST_LEGACY_VERSION));
                SessionGuard {
                    clients: Arc::clone(&self.clients),
                    org: call.org,
                    url: call.route.url.clone(),
                    credential: headers.authorization.clone(),
                    version,
                    session: Some(session),
                }
            });
        let result = self.answer_of(call, headers, sent, sent_class, response, slot, held).await;
        if let Some(guard) = guard.as_mut() {
            if matches!(&result, Ok(McpAnswer::Body { session: Some(_), .. } | McpAnswer::Stream { session: Some(_), .. })) {
                guard.disarm();
            } else {
                guard.close().await;
            }
        }
        result
    }

    /// The work of [`Self::answer`]. `slot` is the stream slot of the request: an SSE answer moves it
    /// into the relay, every other answer frees it on return. `held` is the decision context of a
    /// `tools/list` request (its result is filtered) or of a forwarded `tools/call` (its result is
    /// decided), on both answer types.
    #[allow(clippy::too_many_arguments)]
    async fn answer_of(
        &self,
        call: &McpCall,
        headers: &ClientHeaders,
        sent: &Message,
        sent_class: Class,
        response: UpstreamResponse,
        slot: Option<StreamGuard>,
        held: Option<Held>,
    ) -> Result<McpAnswer, GatewayError> {
        let session = response.head.session.clone();
        let content_type = response.head.content_type.clone();
        // A notification or a response from the client has no answer to wait for.
        let expected = sent.id.as_ref().filter(|_| sent.kind == Kind::Request);
        if is_event_stream(content_type.as_ref()) {
            let Some(expected) = expected else {
                count(Era::Legacy, Direction::ToClient, sent_class.as_str(), "dropped");
                return Ok(McpAnswer::Empty { status: 202, session });
            };
            let is_initialize = sent_class == Class::Initialize;
            // The server's answers go with the session of this answer, else the client's. On
            // `initialize` no version is negotiated yet.
            let version = if is_initialize { None } else { headers.version.clone() };
            let mut ctx = self.relay_ctx(call, headers, session.clone().or_else(|| headers.session.clone()), version, slot);
            if is_initialize {
                // The answer is JSON to the client, so the read ends at the `json_timeout_ms`
                // deadline of the request.
                ctx.max_stream = response.time_left();
                return match first_response(response.into_stream(), expected.clone(), ctx).await {
                    Some(bytes) => self.json_answer(sent_class, expected, session, None, bytes, None).await,
                    None => {
                        // The guard of `answer` ends the session: the client never gets its id.
                        Ok(McpAnswer::json_rpc(200, &error_response(expected, &JsonRpcError::UPSTREAM_UNAVAILABLE)))
                    }
                };
            }
            let pending = match held {
                Some(Held::List(list)) => {
                    let decisions = Arc::clone(&self.decisions);
                    PendingCall::with_decider(
                        expected.clone(),
                        Box::new(move |reply: &Message| {
                            let out = filtered_list(&decisions, &list, reply).map_or(ResultDecision::Pass, ResultDecision::Replace);
                            Box::pin(async move { out })
                        }),
                    )
                }
                Some(Held::Call(held)) => {
                    let (decisions, decided) = (Arc::clone(&self.decisions), Arc::clone(&held));
                    let failed = Arc::clone(&self.decisions);
                    PendingCall::with_decider(
                        expected.clone(),
                        Box::new(move |reply: &Message| {
                            let reply = reply.clone();
                            Box::pin(async move { decisions.decide_result(&decided, &reply).await })
                        }),
                    )
                    .with_failure(Box::new(move |failure| failed.result_failure(&held, failure)))
                }
                None => PendingCall::pass(expected.clone()),
            };
            let body = relay_stream(response.into_stream(), Some(pending), ctx);
            return Ok(McpAnswer::Stream { session, body: Box::pin(body) });
        }
        // A refused `initialize` answer may carry a session: the guard of `answer` ends it.
        if !is_json(content_type.as_ref()) {
            tracing::warn!(target_url = %redact_url(call.route.url.as_str()), "MCP answer is neither application/json nor text/event-stream");
            return Err(GatewayError::McpUpstreamUnavailable);
        }
        let bytes = match response.read_capped(self.settings.max_response_bytes).await {
            Ok(bytes) => bytes,
            Err(refusal) => {
                // § 5.5.4: a call result over the cap cannot be scanned; it gets the notice.
                if let (Refusal::Cap, Some(Held::Call(held))) = (&refusal, &held) {
                    count(Era::Legacy, Direction::ToClient, Class::Response.as_str(), "rewritten");
                    return Ok(McpAnswer::json_rpc(200, &self.decisions.result_failure(held, Failure::TooLarge)));
                }
                return Err(refusal_error(refusal));
            }
        };
        let Some(expected) = expected else {
            count(Era::Legacy, Direction::ToClient, sent_class.as_str(), "dropped");
            return Ok(McpAnswer::Empty { status: 202, session });
        };
        self.json_answer(sent_class, expected, session, content_type, bytes, held).await
    }

    /// The context of an SSE relay of a legacy request on the route of `call`.
    pub(super) fn relay_ctx(&self, call: &McpCall, headers: &ClientHeaders, session: Option<HeaderValue>, version: Option<HeaderValue>, guard: Option<StreamGuard>) -> RelayCtx {
        RelayCtx {
            clients: Arc::clone(&self.clients),
            org: call.org,
            url: call.route.url.clone(),
            session,
            version,
            authorization: headers.authorization.clone(),
            idle_timeout: self.settings.sse_idle_timeout,
            max_stream: self.settings.sse_max_stream,
            max_event_bytes: self.settings.max_event_bytes,
            era: Era::Legacy,
            _guard: guard,
        }
    }

    /// The answer to a request from one JSON message of the server (a JSON body, or the response
    /// of an SSE answer to `initialize`).
    #[allow(clippy::too_many_arguments)]
    async fn json_answer(
        &self,
        sent_class: Class,
        expected: &Value,
        session: Option<HeaderValue>,
        content_type: Option<HeaderValue>,
        bytes: Bytes,
        held: Option<Held>,
    ) -> Result<McpAnswer, GatewayError> {
        let unavailable = || {
            if sent_class == Class::ToolsCall {
                count(Era::Legacy, Direction::ToClient, sent_class.as_str(), UPSTREAM_UNAVAILABLE);
            }
            McpAnswer::json_rpc(200, &error_response(expected, &JsonRpcError::UPSTREAM_UNAVAILABLE))
        };
        let Ok(reply) = parse_message(&bytes) else {
            count(Era::Legacy, Direction::ToClient, MALFORMED, "dropped");
            // § 5.4.1: a malformed answer to a call is never forwarded.
            if let Some(Held::Call(held)) = &held {
                let answer = self.decisions.result_failure(held, Failure::Malformed);
                if is_upstream_unavailable(&answer) {
                    count(Era::Legacy, Direction::ToClient, sent_class.as_str(), UPSTREAM_UNAVAILABLE);
                }
                return Ok(McpAnswer::json_rpc(200, &answer));
            }
            return Ok(unavailable());
        };
        let (class, route) = classify(Direction::ToClient, &reply, sent_class == Class::Initialize);
        // The id match is the service's job: a response with another id, or a server message that
        // is not a response, is not the answer to this request (P-4: compared as JSON values).
        if reply.kind != Kind::Response || reply.id.as_ref() != Some(expected) {
            count(Era::Legacy, Direction::ToClient, class.as_str(), "dropped");
            return Ok(unavailable());
        }
        match route {
            Route::Rewrite if reply.value.get("error").is_some() => {
                // A server error to `initialize` is not a result: it passes unchanged. A session id
                // that came with it has no use, so the guard of `answer` ends that session.
                count(Era::Legacy, Direction::ToClient, class.as_str(), "forwarded");
                Ok(McpAnswer::Body {
                    status: 200,
                    content_type: content_type.unwrap_or_else(|| HeaderValue::from_static(APPLICATION_JSON)),
                    body: bytes,
                    session: None,
                })
            }
            Route::Rewrite => match rewrite_initialize_result(&reply) {
                Ok(value) => {
                    count(Era::Legacy, Direction::ToClient, class.as_str(), "rewritten");
                    Ok(McpAnswer::Body {
                        status: 200,
                        content_type: HeaderValue::from_static(APPLICATION_JSON),
                        body: Bytes::from(value.to_string()),
                        session,
                    })
                }
                Err(_) => {
                    // § 5.3: the server chose a version that the gateway does not support.
                    count(Era::Legacy, Direction::ToClient, class.as_str(), "refused");
                    Ok(McpAnswer::json_rpc(200, &error_response(expected, &JsonRpcError::PROTOCOL_UNSUPPORTED)))
                }
            },
            Route::Forward => {
                let replaced = match held {
                    Some(Held::List(list)) => filtered_list(&self.decisions, &list, &reply),
                    Some(Held::Call(held)) => match self.decisions.decide_result(&held, &reply).await {
                        ResultDecision::Pass => None,
                        // The call decision never drops; both send the gateway's message.
                        ResultDecision::Replace(value) | ResultDecision::Dropped(value) => Some(value),
                    },
                    None => None,
                };
                if let Some(filtered) = replaced {
                    count(Era::Legacy, Direction::ToClient, class.as_str(), "rewritten");
                    return Ok(McpAnswer::Body {
                        status: 200,
                        content_type: HeaderValue::from_static(APPLICATION_JSON),
                        body: Bytes::from(filtered.to_string()),
                        session,
                    });
                }
                count(Era::Legacy, Direction::ToClient, class.as_str(), "forwarded");
                Ok(McpAnswer::Body {
                    status: 200,
                    content_type: content_type.unwrap_or_else(|| HeaderValue::from_static(APPLICATION_JSON)),
                    body: bytes,
                    session,
                })
            }
            // Only the modern table ends a call; a legacy answer never gets here. Fail closed.
            Route::EndCall => {
                count(Era::Legacy, Direction::ToClient, class.as_str(), "dropped");
                Ok(unavailable())
            }
            _ => {
                count(Era::Legacy, Direction::ToClient, class.as_str(), "dropped");
                Ok(unavailable())
            }
        }
    }
}

/// The session that an `initialize` answer opened, until the answer goes to the client. A drop
/// that finds it armed (the client went away) sends the `DELETE` on its own task. The credential
/// goes to the route URL only.
struct SessionGuard {
    clients: Arc<McpClients>,
    org: Uuid,
    url: reqwest::Url,
    credential: Option<SecretString>,
    version: HeaderValue,
    session: Option<HeaderValue>,
}

impl SessionGuard {
    /// The client gets the session: nothing to close.
    fn disarm(&mut self) {
        self.session = None;
    }

    /// Send the `DELETE` on its own task and wait for it. One `DELETE` at most.
    async fn close(&mut self) {
        if let Some(session) = self.session.take() {
            close_session_detached(Arc::clone(&self.clients), self.org, self.url.clone(), self.credential.clone(), Some(self.version.clone()), session).await;
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let Some(session) = self.session.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(close_session_detached(
            Arc::clone(&self.clients),
            self.org,
            self.url.clone(),
            self.credential.clone(),
            Some(self.version.clone()),
            session,
        ));
    }
}

/// The decision context whose result the proxy decides: a `tools/list` page or a forwarded `tools/call`.
#[derive(Clone)]
enum Held {
    List(Arc<McpCtx>),
    Call(Arc<HeldCall>),
}

/// The `tools/list` response `reply` without the tools that the list decision hides, or `None`
/// when it hides none (the server's bytes then pass) or `reply` is an error.
fn filtered_list(decisions: &McpDecisions, ctx: &McpCtx, reply: &Message) -> Option<Value> {
    let result = reply.value.get("result")?;
    let outcome = decisions.decide_list(ctx, result);
    if outcome.hidden.is_empty() {
        return None;
    }
    let mut out = reply.value.clone();
    out["result"] = filter_list(result, &outcome.hidden);
    Some(out)
}

/// A random v4 id for the one request id header (§ 5.2.4).
pub(super) fn request_id() -> Uuid {
    uuid::Builder::from_random_bytes(rand::random()).into_uuid()
}

/// § 5.3: every request other than `initialize` carries a supported `MCP-Protocol-Version`.
fn check_version(headers: &ClientHeaders) -> Result<(), GatewayError> {
    let value = match &headers.version {
        None => None,
        Some(v) => Some(v.to_str().map_err(|_| GatewayError::McpProtocolUnsupported)?),
    };
    check_version_header(value).map_err(|_| GatewayError::McpProtocolUnsupported)
}

/// The client error of an upstream refusal: 401 and 403 are `mcp-upstream-unauthorized`, every
/// other refusal is `mcp-upstream-unavailable` (§ 5.2.5).
pub(super) fn refusal_error(refusal: Refusal) -> GatewayError {
    match refusal {
        Refusal::Status(status) if map_status(status) == StatusOutcome::Unauthorized => GatewayError::McpUpstreamUnauthorized,
        _ => GatewayError::McpUpstreamUnavailable,
    }
}

/// `application/json`, with any parameters and in any case.
pub(super) fn is_json(content_type: Option<&HeaderValue>) -> bool {
    is_mime(content_type, APPLICATION_JSON)
}

/// `text/event-stream`, with any parameters and in any case.
pub(super) fn is_event_stream(content_type: Option<&HeaderValue>) -> bool {
    is_mime(content_type, EVENT_STREAM)
}

fn is_mime(content_type: Option<&HeaderValue>, mime: &str) -> bool {
    content_type
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|m| m.trim().eq_ignore_ascii_case(mime))
}

/// Whether `answer` is the JSON-RPC error `mcp-upstream-unavailable` of the gateway.
pub(super) fn is_upstream_unavailable(answer: &Value) -> bool {
    answer.pointer("/error/data/reason").and_then(Value::as_str) == JsonRpcError::UPSTREAM_UNAVAILABLE.reason
}

/// Add 1 to `gateway_mcp_messages_total`. No label carries a server label, a tool, an org or a principal.
pub(super) fn count(era: Era, direction: Direction, class: &'static str, outcome: &'static str) {
    let direction = match direction {
        Direction::ToServer => "to_server",
        Direction::ToClient => "to_client",
    };
    counter!(names::GATEWAY_MCP_MESSAGES_TOTAL, "era" => era.as_str(), "direction" => direction, "class" => class, "outcome" => outcome).increment(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_content_types() {
        for ok in ["application/json", "Application/JSON", "application/json; charset=utf-8"] {
            assert!(is_json(Some(&HeaderValue::from_static(ok))), "{ok}");
        }
        for no in ["text/event-stream", "application/jsonx", "text/plain"] {
            assert!(!is_json(Some(&HeaderValue::from_static(no))), "{no}");
        }
        assert!(!is_json(None));
        assert!(is_event_stream(Some(&HeaderValue::from_static("Text/Event-Stream; charset=utf-8"))));
        assert!(!is_event_stream(Some(&HeaderValue::from_static("application/json"))));
    }

    #[test]
    fn refusals_map_to_the_two_reasons() {
        assert_eq!(refusal_error(Refusal::Status(401)), GatewayError::McpUpstreamUnauthorized);
        assert_eq!(refusal_error(Refusal::Status(403)), GatewayError::McpUpstreamUnauthorized);
        for r in [Refusal::Status(500), Refusal::Address, Refusal::Redirect, Refusal::Cap, Refusal::Connect, Refusal::Timeout] {
            assert_eq!(refusal_error(r), GatewayError::McpUpstreamUnavailable, "{r:?}");
        }
    }

    #[test]
    fn the_credential_is_not_in_debug() {
        let headers = ClientHeaders {
            authorization: Some(SecretString::from("Bearer cred-7f3a".to_owned())),
            ..ClientHeaders::default()
        };
        let text = format!("{headers:?}");
        assert!(!text.contains("cred-7f3a"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
    }
}
