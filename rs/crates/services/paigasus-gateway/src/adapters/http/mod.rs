// SPDX-License-Identifier: Apache-2.0

//! axum HTTP surface: `/healthz` (liveness, no dependency checks) and `/readyz` (a real
//! readiness probe — IAM reachability via a sentinel introspect; the upstream is validated by
//! config-presence at boot) stay public; the protected `/v1/chat/completions` proxy ([`chat`]) is
//! fronted by the auth middleware ([`auth`]) plus a request-body size limit and renders failures
//! through the OpenAI-compatible error envelope ([`error`]). The inbound chat-completion request
//! DTO ([`dto`]) is parsed only to read `model`/`stream`. `GET /v1/service-info` ([`service_info`],
//! SMA-505) is a THIRD, separately-protected group: it authenticates via [`auth::require_authenticated`]
//! but never authorizes, and carries no body limit.

pub mod agent_decisions;
pub mod agent_screen;
pub mod anthropic_error;
pub mod anthropic_passthrough;
pub mod anthropic_usage;
pub mod auth;
pub(crate) mod bytes;
pub mod chat;
pub mod decision_trace;
pub mod dto;
pub(crate) mod duplicates;
pub mod error;
pub mod interception;
pub mod mcp;
pub mod messages;
pub mod path;
pub mod pipeline;
pub(crate) mod relay;
pub mod responses;
pub mod responses_usage;
pub mod service_info;
pub mod usage;

pub use auth::{AuthState, require_authenticated, require_iam_auth};
pub use dto::ChatCompletionRequest;
pub use error::GatewayError;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, http::StatusCode, routing::any, routing::get, routing::post};
use serde_json::json;

use crate::adapters::anthropic::AnthropicClient;
use crate::adapters::iam::Iam;
use crate::adapters::openai::OpenAiClient;
use crate::application::limits::Limits;

/// Deliberately-INVALID sentinel token for the `/readyz` IAM-reachability probe. It has no
/// `pgs_sk_` prefix, so a REACHABLE IAM parses and rejects it (an application-level `Status`, e.g.
/// `Unauthenticated`) while an UNREACHABLE IAM fails at the transport. It authenticates nothing —
/// the introspect is a cheap, unaudited parse-reject, never a real credential.
const READYZ_PROBE_TOKEN: &str = "readyz-probe";

/// Shared handler state: the IAM port (an `Arc<dyn Iam>` so tests inject a fake and the binary
/// injects the real `IamClient`), the OpenAI egress client, and the inbound body-size cap. `Clone`
/// is cheap (all fields are `Arc`/`Copy`), as axum requires for `State`.
#[derive(Clone)]
pub struct AppState {
    /// The IAM port the auth middleware queries (introspect + self-query authorize).
    pub iam: Arc<dyn Iam>,
    /// The outbound OpenAI egress client (holds the real key; forwards raw request bytes).
    pub openai: Arc<OpenAiClient>,
    /// Max inbound request-body size in bytes; an over-limit body is rejected by [`bytes::EnvelopeBytes`]
    /// with a `413` rendered inside the OpenAI envelope (SMA-588).
    pub max_request_bytes: usize,
    /// The cap on one non-stream CHAT upstream answer, with tool interception on or off
    /// (SMA-759). Over it the gateway stops the read and answers 502 `upstream-response-too-large`.
    /// It does not cap `/v1/responses` or `/v1/messages`: those use `max_held_bytes` of their
    /// own table.
    pub max_response_bytes: usize,
    /// The capability toggles this build was configured with (SMA-505), projected once via
    /// `Capabilities::from_config` in `main.rs` (mirrors `paigasus-iam`'s `AppState.capabilities`
    /// — one source of truth, read by both the `chat` streaming guard and the `service_info`
    /// descriptor handler, rather than each holding/re-deriving its own bare bool).
    pub capabilities: crate::service_info::Capabilities,
    /// SMA-677: the rate limit and token budget, or `None` when `[limits]` is absent — then the
    /// handler skips them entirely and behaves exactly as before (A6).
    pub limits: Option<Arc<Limits>>,
    /// SMA-700: `GatewayConfig::dpop.enabled`. The auth middlewares read it through `AuthState`.
    pub dpop_enabled: bool,
    /// SMA-749: tool-call interception, or `None` when `[tool_interception] enabled = false`.
    /// `None` keeps the relay exactly as it was (D27).
    pub tool_interception: Option<Arc<interception::ToolInterception>>,
    /// SMA-752: the request side of the tool policy, or `None` when `[tool_policy] enabled = false`.
    /// `None` keeps the pipeline exactly as it was. `GatewayConfig::validate` refuses an enabled
    /// tool policy without tool interception, so `Some` comes with `tool_interception: Some`.
    pub tool_policy: Option<Arc<crate::application::tool_policy::RequestToolPolicy>>,
    /// SMA-769: the `POST /v1/responses` route, or `None` when `[responses] enabled = false`
    /// (D8). [`router`] mounts the route only when this is `Some`.
    pub responses: Option<Arc<ResponsesSettings>>,
    /// SMA-750: the Anthropic egress client, or `None` when `[messages] enabled = false`.
    /// `GatewayConfig::validate` refuses `[messages] enabled = true` without
    /// `[upstream.anthropic]`, so `messages: Some` comes with `anthropic: Some`.
    pub anthropic: Option<Arc<AnthropicClient>>,
    /// SMA-750 D4: the `/v1/messages` route group, or `None` when `[messages] enabled = false`.
    /// [`router`] mounts the group only when this is `Some`.
    pub messages: Option<Arc<MessagesSettings>>,
    /// SMA-802: the tenant export of the decision trace, or `None` when `[decision_log.export]` is
    /// absent. [`router`] mounts `GET /v1/decisions/trace` only when this is `Some`.
    pub decision_trace: Option<Arc<crate::application::decision_trace::DecisionTraceExport>>,
    /// SMA-793: the screen of agent tool calls. [`router`] mounts `POST` and `GET`
    /// `/v1/agent-tool-calls/screen` only when this is `Some`. `main` always sets it; with the
    /// tool policy or the detectors off, each screen answers `detection = disabled`.
    pub agent_screen: Option<Arc<crate::application::agent_screen::AgentScreen>>,
    /// SMA-793 5.9: the tenant export of the agent decision records, or `None` when
    /// `[decision_log.export]` is absent. [`router`] mounts `GET /v1/decisions/agent` only when this is `Some`.
    pub agent_export: Option<Arc<crate::application::agent_decision_export::AgentDecisionExport>>,
    /// SMA-756: the MCP proxy, or `None` when `[mcp] enabled = false`. [`router`] mounts
    /// `/mcp/{label}` only when this is `Some`.
    pub mcp: Option<Arc<crate::application::mcp::McpProxy>>,
}

/// SMA-769 D15: the limits of the Responses route, built from `[responses]` when it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponsesSettings {
    /// The cap on one request body of the route.
    pub max_request_bytes: usize,
    /// One SSE record larger than this is a failure.
    pub max_record_bytes: usize,
    /// The queued bytes of one stream; also the cap on the non-stream upstream read of
    /// `/v1/responses`, with tool interception on or off (SMA-759).
    pub max_held_bytes: usize,
}

/// SMA-750 D3, D15: the limits of the `/v1/messages` route group, built from `[messages]` when
/// it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagesSettings {
    /// The cap on one request body of the group.
    pub max_request_bytes: usize,
    /// One SSE record larger than this is a failure.
    pub max_record_bytes: usize,
    /// The queued bytes of one stream; also the cap on the non-stream upstream read of
    /// `/v1/messages`, `count_tokens` and `models`, with tool interception on or off (SMA-759).
    pub max_held_bytes: usize,
    /// The longest time that one tool call is held.
    pub max_hold: Duration,
}

/// The gateway's HTTP surface. `/healthz` + `/readyz` are public (no auth, no body limit); the
/// `/v1/chat/completions` proxy is protected by the G5 auth middleware and a
/// [`DefaultBodyLimit`] cap; `GET /v1/service-info` (SMA-505) is protected by
/// [`require_authenticated`] alone, in its OWN `route_layer` group. Each protected group's
/// middleware is applied via [`Router::route_layer`], which runs the layers ONLY for the matched
/// route in THAT group — so the health probes stay outside auth AND the body limit, the
/// descriptor never inherits the chat group's authorization check or body limit, and an
/// unmatched path still 404s without first being challenged for a credential.
///
/// The discovery route deliberately does NOT join `protected`: `require_iam_auth` runs a D9
/// self-query authorization on top of authentication, and discovery must authenticate but never
/// authorize (a caller who legitimately cannot invoke the model must still be able to learn that
/// streaming exists). It also needs no [`DefaultBodyLimit`] — it is a GET with no body. Merging
/// it into `protected` would silently saddle it with both.
///
/// SMA-750: `/v1/messages` ([`messages`]) is a FOURTH group, mounted only with `[messages]
/// enabled = true`. It has its own auth state (`accept_x_api_key: true`), its own body limit, and
/// the outermost [`anthropic_error::rerender`] layer.
///
/// The shared [`AppState`] is applied ONCE, at the end, over the whole tree so the stateful
/// `readyz` (it probes IAM), the protected chat handler, and the descriptor handler all read the
/// same state. `healthz` takes no state — a stateless handler is still valid inside a stateful
/// router.
///
/// [`paigasus_observability::http_metrics_layer`] is applied over the whole tree (health routes
/// included — they get a bounded `route` label, which is acceptable). `/metrics` itself is
/// deliberately NOT part of this router: it is merged in by `main` (or served on its own
/// listener) AFTER this function returns, so a scrape never inflates its own request metrics.
pub fn router(state: AppState) -> Router {
    // The auth middlewares' state is the IAM port and the DPoP switch (`AuthState`), captured here
    // BEFORE the final `with_state`, and independent of the handler's `AppState`.
    let auth_state = AuthState::invoke_model(state.iam.clone(), state.dpop_enabled);
    let auth = axum::middleware::from_fn_with_state(auth_state.clone(), require_iam_auth);
    // The body-size limit: an over-limit body fails the handler's `EnvelopeBytes` extractor with
    // a `413` rendered inside the OpenAI envelope (SMA-588), not axum's plain text.
    // Note (M0): auth runs BEFORE the 413 (the limit is enforced at body extraction, after the
    // middleware) — acceptable here since auth reads only headers, never the body.
    let body_limit = DefaultBodyLimit::max(state.max_request_bytes);

    let protected = Router::new().route("/v1/chat/completions", post(chat::chat_completions)).route_layer(auth).route_layer(body_limit);

    // SMA-769 D8, D15: `/v1/responses` exists only when `[responses] enabled = true`; otherwise it
    // is a 404, as an unknown path is. Its own group, because its body limit is
    // `[responses] max_request_bytes`, not the chat limit. The same auth layer as chat.
    let responses = match &state.responses {
        Some(settings) => Router::new()
            .route("/v1/responses", post(responses::create_response))
            .route_layer(axum::middleware::from_fn_with_state(auth_state.clone(), require_iam_auth))
            .route_layer(DefaultBodyLimit::max(settings.max_request_bytes)),
        None => Router::new(),
    };

    // SMA-750 D4, D6, D7: the Anthropic group exists only when `[messages] enabled = true`. Its auth
    // reads `x-api-key` too (D6), its body limit is `[messages] max_request_bytes`, and every
    // gateway error in it is re-rendered in the Anthropic envelope. `rerender` is the OUTERMOST
    // layer, so a 401 from auth and a 413 from the body limit are re-rendered too. The method
    // fallback answers the Anthropic 405 (after auth, as `route_layer` wraps it). With the group
    // off, both Messages paths answer the Anthropic 404, with no credential challenge.
    let messages = match &state.messages {
        Some(settings) => {
            let anthropic_auth = AuthState {
                accept_x_api_key: true,
                ..auth_state.clone()
            };
            Router::new()
                .route("/v1/messages", post(messages::create_message).fallback(anthropic_error::method_not_allowed))
                .route("/v1/messages/count_tokens", post(anthropic_passthrough::count_tokens).fallback(anthropic_error::method_not_allowed))
                .route_layer(axum::middleware::from_fn_with_state(anthropic_auth, require_iam_auth))
                .route_layer(DefaultBodyLimit::max(settings.max_request_bytes))
                .route_layer(axum::middleware::map_response(anthropic_error::rerender))
        }
        None => Router::new()
            .route("/v1/messages", any(anthropic_error::not_found))
            .route("/v1/messages/count_tokens", any(anthropic_error::not_found)),
    };

    // SMA-750 D11, D20: `GET /v1/models` is a group of its own, mounted with `[messages]`. The
    // `anthropic-version` check is the OUTERMOST layer, outside auth and the re-render, so an OpenAI
    // caller always gets the OpenAI-envelope 404 and no credential challenge. With the header, the
    // request goes through the Anthropic auth, the body limit and the re-render. With `[messages]`
    // off the path is not mounted and answers the plain 404 of an unknown path.
    let models = match &state.messages {
        Some(settings) => {
            let anthropic_auth = AuthState {
                accept_x_api_key: true,
                ..auth_state.clone()
            };
            Router::new()
                .route("/v1/models", get(anthropic_passthrough::list_models).fallback(anthropic_error::method_not_allowed))
                .route_layer(axum::middleware::from_fn_with_state(anthropic_auth, require_iam_auth))
                .route_layer(DefaultBodyLimit::max(settings.max_request_bytes))
                .route_layer(axum::middleware::map_response(anthropic_error::rerender))
                .route_layer(axum::middleware::from_fn(anthropic_passthrough::require_anthropic_version))
        }
        None => Router::new(),
    };

    // SMA-756 § 5.2: the MCP group exists only with `[mcp] enabled = true`; otherwise the path is
    // the plain 404 of an unknown path. Its auth layer asks `InvokeMcpTool`, not `InvokeModel`.
    // HEAD is refused (after the auth layer): axum would answer it with the GET handler, which
    // opens an upstream stream.
    let mcp_routes = match &state.mcp {
        Some(proxy) => {
            let mcp_auth = AuthState {
                action: auth::INVOKE_MCP_TOOL_ACTION,
                ..auth_state.clone()
            };
            // The export asks `ManageToolCatalog` (§ 5.1.4), not `InvokeMcpTool`: its own auth layer.
            let export_auth = AuthState {
                action: auth::MANAGE_TOOL_CATALOG_ACTION,
                ..auth_state.clone()
            };
            let export = Router::new()
                .route("/mcp/{label}/tools", get(mcp::export).head(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED }))
                .route_layer(axum::middleware::from_fn_with_state(export_auth, require_iam_auth));
            Router::new()
                .route(
                    "/mcp/{label}",
                    post(mcp::post).get(mcp::get).delete(mcp::delete).head(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED }),
                )
                .route_layer(axum::middleware::from_fn_with_state(mcp_auth, require_iam_auth))
                .merge(export)
                .route_layer(DefaultBodyLimit::max(proxy.max_request_bytes()))
        }
        None => Router::new(),
    };

    // SMA-505: its own group, because discovery authenticates but does not authorize, and needs
    // no body limit (it is a GET). `route_layer` keeps the middleware off unmatched paths, so a
    // 404 is still a 404 rather than a credential challenge.
    let discovery_auth = axum::middleware::from_fn_with_state(auth_state, require_authenticated);
    let discovery = Router::new().route(paigasus_service_info::ROUTE, get(service_info::get_service_info)).route_layer(discovery_auth);

    // SMA-802: the export route authenticates in its handler (spec 5.7 step 1: no `InvokeModel`, and the
    // order of the refusals is the handler's own), so it has no auth layer. A GET has no body limit.
    let decision_trace = match &state.decision_trace {
        // axum answers a HEAD with the GET handler and drops the body, so an explicit `head` refuses it
        // before any IAM call: a HEAD must not write an allowed audit row or hold an org slot.
        Some(_) => Router::new().route(
            decision_trace::ROUTE,
            get(decision_trace::get_decision_trace).head(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED }),
        ),
        None => Router::new(),
    };

    // SMA-793 5.9: the agent export follows the trace export: its own authentication, no auth layer, no HEAD.
    let agent_decisions = match &state.agent_export {
        Some(_) => Router::new().route(
            agent_decisions::ROUTE,
            get(agent_decisions::get_agent_decisions).head(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED }),
        ),
        None => Router::new(),
    };

    // SMA-793 § 5.4: the screen route authenticates in its handler (no `InvokeModel` ask; the right
    // is `ScreenToolCalls`), so it has no auth layer. The body limit applies only when the handler
    // reads the body, after the right check. HEAD is refused before any IAM call, as on the export.
    let agent_screen = match &state.agent_screen {
        Some(_) => Router::new()
            .route(
                agent_screen::ROUTE,
                post(agent_screen::post_screen)
                    .get(agent_screen::get_screen_health)
                    .head(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED }),
            )
            .route_layer(DefaultBodyLimit::max(state.max_request_bytes)),
        None => Router::new(),
    };

    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(protected)
        .merge(responses)
        .merge(messages)
        .merge(models)
        .merge(discovery)
        .merge(decision_trace)
        .merge(agent_decisions)
        .merge(agent_screen)
        .merge(mcp_routes)
        .layer(paigasus_observability::http_metrics_layer("gateway"))
        // SMA-504 D10: mirrors IAM's placement exactly — outermost, so an auth rejection is
        // attributable. Note this router DOES include /healthz and /readyz (unlike IAM's, which
        // merges them above `app_routes`), so they carry ids here; harmless and not worth
        // diverging the two services' composition for.
        .layer(paigasus_observability::CorrelationLayer)
        .with_state(state)
}

async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

/// Readiness probe: `200 {"status":"ready"}` only when the gateway can actually serve. For M0 the
/// meaningful hard dependency is IAM (every request introspects + authorizes against it), so
/// readiness turns on IAM reachability; a transient upstream blip must NOT flap readiness, so the
/// OpenAI and Anthropic upstreams are checked by config-presence only (see below), never a
/// per-poll network probe.
///
/// ## IAM reachability via a sentinel introspect (a dedicated gRPC health RPC is a follow-up)
/// The M0 [`Iam`] port exposes no health RPC, so reachability is inferred from a cheap sentinel
/// `IntrospectApiKey` with the deliberately-invalid [`READYZ_PROBE_TOKEN`]: a REACHABLE IAM parses
/// and rejects it, returning an application-level `Status` (e.g. `Unauthenticated`); an UNREACHABLE
/// IAM fails at the transport ([`IamError::Connect`], or an `Rpc` `Status` that
/// `auth::introspect_error` maps to `IamUnavailable`). The probe is a plain parse-reject — cheap and NOT
/// audited (it authenticates nothing). A dedicated IAM gRPC health RPC is the documented follow-up.
///
/// Classification: the probe is NOT ready (`503`) exactly when `auth::introspect_error` maps the
/// error to `GatewayError::IamUnavailable`. That is `Connect` and every `Rpc` code except
/// `Unauthenticated`, `PermissionDenied` and a `ResourceExhausted` with the DPoP quota reason.
/// So the probe and a real request read the same IAM error in the same way, for example `Cancelled`,
/// `Unknown` and `Unimplemented`. Any other outcome (an application-level verdict, or an `Ok`)
/// proves IAM answered → ready (`200`). The probe token fails IAM's parse step, before any database
/// read. So the probe does not see an IAM whose database is down.
///
/// ## Upstreams — config-presence only for M0 (a live probe is a follow-up)
/// Both upstreams are checked by config presence only. `upstream.openai.{base_url,api_key}` are
/// validated non-empty at boot by `GatewayConfig::validate`. `[upstream.anthropic]` is validated
/// at boot when `[messages] enabled = true` (SMA-750 D3): a missing table or an empty
/// `api_key` fails the boot. So there is nothing further to check here without a live network
/// probe on every poll (flaky + rate-costly). A live upstream-reachability probe is a documented
/// follow-up; deliberately NOT added here.
async fn readyz(State(state): State<AppState>) -> Response {
    match state.iam.introspect_api_key(READYZ_PROBE_TOKEN).await {
        // One mapping for the request path and the probe: not ready exactly when this error would
        // give a real request `IamUnavailable` (503).
        Err(err) => match auth::introspect_error(err) {
            GatewayError::IamUnavailable => iam_not_ready(),
            _ => ready(),
        },
        Ok(_) => ready(),
    }
}

fn ready() -> Response {
    (StatusCode::OK, Json(json!({ "status": "ready" }))).into_response()
}

/// The `503` readiness response when the IAM dependency is unreachable. Static, dependency-scoped,
/// and carries no upstream detail.
fn iam_not_ready() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "status": "not_ready", "dependency": "iam" }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::iam::{CallerCredential, DpopContext, IamError};
    use crate::config::OpenAiConfig;
    use crate::debug_guard::assert_no_debug;
    use axum::body::Body;
    use axum::http::Request;
    use paigasus_proto::paigasus::iam::v1::IntrospectApiKeyResponse;
    use secrecy::SecretString;
    use std::time::Duration;
    use tonic::Status;
    use tower::ServiceExt; // for `oneshot`

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(AppState);

    /// A never-invoked `Iam` for the routes that must NOT touch IAM (`/healthz`, and the unauth
    /// `/v1/chat/completions` row that 401s before any IAM call). Its methods panic, so a test
    /// using it that DID reach IAM would fail loudly — which is exactly how `/healthz` proves it
    /// has no IAM dependency. The full auth-path table lives in G5's `auth.rs` unit tests and G7's
    /// `tests/chat_proxy.rs`.
    struct UnusedIam;

    #[async_trait::async_trait]
    impl Iam for UnusedIam {
        async fn health(&self) -> Result<crate::adapters::iam::IamHealth, IamError> {
            unreachable!("this test never probes readiness")
        }
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unreachable!("this route must never call IAM")
        }
        async fn authorize_audited(
            &self,
            _caller: &CallerCredential,
            _principal_prn: &str,
            _action: &str,
            _resource_prn: &str,
            _detail: &std::collections::BTreeMap<String, String>,
        ) -> Result<bool, IamError> {
            unreachable!("this route never exports")
        }

        async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, _action: &str, _resource_prn: &str) -> Result<bool, IamError> {
            unreachable!("this route must never call IAM")
        }
        async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<paigasus_proto::paigasus::iam::v1::IntrospectResponse, IamError> {
            unreachable!("this route must never call IAM")
        }
    }

    /// The introspect outcome a [`ProbeIam`] returns for the `/readyz` sentinel probe. The route
    /// is not ready exactly when `auth::introspect_error` maps the outcome to `IamUnavailable`.
    /// REACHABLE: an `Ok`, an `Unauthenticated`, a `PermissionDenied`, or a `ResourceExhausted`
    /// with the DPoP quota reason (a verdict about one client). UNREACHABLE: `Connect`, and every
    /// other `Rpc` code, for example `Unavailable`, `DeadlineExceeded`, `Internal`, `Cancelled`,
    /// `Unknown`, `Unimplemented` and a `ResourceExhausted` without the quota reason.
    #[derive(Clone, Copy)]
    enum Probe {
        ReachableOk,
        ReachableUnauthenticated,
        UnreachableUnavailable,
        UnreachableDeadline,
        UnreachableInternal,
        UnreachableConnect,
        UnreachableCancelled,
        UnreachableUnknown,
        UnreachableUnimplemented,
        UnreachableExhausted,
        ReachablePermissionDenied,
        ReachableQuota,
    }

    /// A configurable `Iam` for the readiness tests: `introspect_api_key` yields the selected
    /// [`Probe`] outcome so `/readyz`'s reachable/unreachable classification is exercised.
    struct ProbeIam(Probe);

    #[async_trait::async_trait]
    impl Iam for ProbeIam {
        async fn health(&self) -> Result<crate::adapters::iam::IamHealth, IamError> {
            // Task 8 replaces ProbeIam.
            Ok(crate::adapters::iam::IamHealth::Serving)
        }
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            match self.0 {
                Probe::ReachableOk => Ok(IntrospectApiKeyResponse::default()),
                Probe::ReachableUnauthenticated => Err(IamError::Rpc(Status::unauthenticated("invalid key"))),
                Probe::UnreachableUnavailable => Err(IamError::Rpc(Status::unavailable("iam is down"))),
                Probe::UnreachableDeadline => Err(IamError::Rpc(Status::deadline_exceeded("iam timed out"))),
                Probe::UnreachableInternal => Err(IamError::Rpc(Status::internal("iam internal error"))),
                Probe::UnreachableConnect => Err(IamError::Connect("channel build failed".to_string())),
                Probe::UnreachableCancelled => Err(IamError::Rpc(Status::cancelled("call cancelled"))),
                Probe::UnreachableUnknown => Err(IamError::Rpc(Status::unknown("unknown"))),
                Probe::UnreachableUnimplemented => Err(IamError::Rpc(Status::unimplemented("old iam"))),
                Probe::UnreachableExhausted => Err(IamError::Rpc(Status::resource_exhausted("pool full"))),
                Probe::ReachablePermissionDenied => Err(IamError::Rpc(Status::permission_denied("inactive"))),
                Probe::ReachableQuota => {
                    use paigasus_proto::paigasus::common::v1::ErrorReason;
                    use tonic_types::StatusExt;
                    let details = tonic_types::ErrorDetails::with_error_info(
                        ErrorReason::DpopQuotaExceeded.as_wire_reason().expect("a declared reason"),
                        &*paigasus_proto::error::IAM_DOMAIN,
                        std::collections::HashMap::new(),
                    );
                    Err(IamError::Rpc(Status::with_error_details(tonic::Code::ResourceExhausted, "quota", details)))
                }
            }
        }
        async fn authorize_audited(
            &self,
            _caller: &CallerCredential,
            _principal_prn: &str,
            _action: &str,
            _resource_prn: &str,
            _detail: &std::collections::BTreeMap<String, String>,
        ) -> Result<bool, IamError> {
            unreachable!("this route never exports")
        }

        async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, _action: &str, _resource_prn: &str) -> Result<bool, IamError> {
            unreachable!("the readiness probe never authorizes")
        }
        async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<paigasus_proto::paigasus::iam::v1::IntrospectResponse, IamError> {
            unreachable!("the readiness probe never introspects a token")
        }
    }

    /// An OpenAI client that points nowhere in particular — the health/readiness routes never call
    /// the upstream, so it is only there to satisfy [`AppState`].
    fn unused_openai() -> OpenAiClient {
        let cfg = OpenAiConfig {
            base_url: "http://127.0.0.1:1".to_string(),
            api_key: SecretString::from("sk-unused".to_string()),
            extra_ca_bundle_path: None,
        };
        OpenAiClient::new(&cfg, Duration::from_secs(1), Duration::from_secs(1), Duration::from_secs(1)).expect("client builds")
    }

    /// A test `AppState` over the given IAM port (the OpenAI client is never called by these routes).
    fn state_with_iam(iam: Arc<dyn Iam>) -> AppState {
        AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            agent_screen: None,
            iam,
            openai: Arc::new(unused_openai()),
            max_request_bytes: 1_048_576,
            max_response_bytes: 33_554_432,
            capabilities: crate::service_info::Capabilities {
                chat_stream: true,
                decision_trace_export: false,
            },
            limits: None,
            dpop_enabled: false,
            tool_interception: None,
            tool_policy: None,
            responses: None,
            anthropic: None,
            messages: None,
        }
    }

    async fn get_status(app: Router, uri: &str) -> StatusCode {
        app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap().status()
    }

    #[tokio::test]
    async fn healthz_returns_200_with_status_ok_body_and_no_iam_dependency() {
        // `UnusedIam` panics if called — so a 200 here also proves `/healthz` never touches IAM.
        let app = router(state_with_iam(Arc::new(UnusedIam)));
        let resp = app.oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json, json!({ "status": "ok" }));
    }

    #[tokio::test]
    async fn healthz_stays_200_even_when_iam_is_unreachable() {
        // Liveness must not flap on a dependency outage: `/healthz` is 200 regardless of IAM.
        let app = router(state_with_iam(Arc::new(ProbeIam(Probe::UnreachableUnavailable))));
        assert_eq!(get_status(app, "/healthz").await, StatusCode::OK);
    }

    #[tokio::test]
    async fn readyz_is_200_when_iam_is_reachable() {
        // Both a reachable-Ok and a reachable-but-rejecting (`Unauthenticated`) IAM prove IAM
        // answered → ready.
        for probe in [Probe::ReachableOk, Probe::ReachableUnauthenticated] {
            let app = router(state_with_iam(Arc::new(ProbeIam(probe))));
            assert_eq!(get_status(app, "/readyz").await, StatusCode::OK, "reachable IAM must be ready");
        }
    }

    /// A real `IamClient` over an IAM that sends the response headers and then stalls. Each call
    /// ends at `iam.call_timeout_ms`, so a hung IAM gives `503` and does not hold the request.
    async fn state_with_hung_iam() -> AppState {
        let addr = crate::adapters::iam::client::headers_then_stall_server().await;
        let cfg = crate::config::IamClientConfig {
            grpc_addr: format!("http://{addr}"),
            tls: crate::config::IamTlsConfig::LoopbackInsecure,
            service_credential_file: None,
            call_timeout_ms: 200,
        };
        let iam = crate::adapters::iam::IamClient::connect(&cfg).await.expect("lazy connect");
        state_with_iam(Arc::new(iam))
    }

    #[tokio::test]
    async fn a_hung_iam_gives_503_on_a_protected_route() {
        let app = router(state_with_hung_iam().await);
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("authorization", "Bearer sk-test-key")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        // The limit of 10 s is only a stop for a hang. It is not a measure of speed.
        let resp = tokio::time::timeout(Duration::from_secs(10), app.oneshot(req))
            .await
            .expect("a hung IAM must not hold the request")
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("iam-unavailable"), "{}", String::from_utf8_lossy(&body));
    }

    #[tokio::test]
    async fn a_hung_iam_gives_503_on_readyz() {
        let app = router(state_with_hung_iam().await);
        let status = tokio::time::timeout(Duration::from_secs(10), get_status(app, "/readyz"))
            .await
            .expect("a hung IAM must not hold the probe");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn readyz_is_503_when_iam_is_unreachable() {
        // Every outcome that `introspect_error` maps to `IamUnavailable` is not ready. That is
        // `Connect` and every `Rpc` code except the three application verdicts.
        for probe in [
            Probe::UnreachableUnavailable,
            Probe::UnreachableDeadline,
            Probe::UnreachableInternal,
            Probe::UnreachableConnect,
            Probe::UnreachableCancelled,
            Probe::UnreachableUnknown,
            Probe::UnreachableUnimplemented,
            Probe::UnreachableExhausted,
        ] {
            let app = router(state_with_iam(Arc::new(ProbeIam(probe))));
            assert_eq!(get_status(app, "/readyz").await, StatusCode::SERVICE_UNAVAILABLE, "unreachable IAM must be not-ready");
        }
    }

    #[tokio::test]
    async fn readyz_is_200_for_an_iam_verdict_about_one_caller() {
        // `PermissionDenied` and the DPoP quota are answers of a live IAM, not an outage.
        for probe in [Probe::ReachablePermissionDenied, Probe::ReachableQuota] {
            let app = router(state_with_iam(Arc::new(ProbeIam(probe))));
            assert_eq!(get_status(app, "/readyz").await, StatusCode::OK, "an IAM verdict must be ready");
        }
    }

    #[tokio::test]
    async fn chat_route_requires_auth_missing_bearer_is_401() {
        // The protected route is behind the auth middleware; with no bearer it 401s before any
        // IAM/upstream call (proves the layer is wired, without needing a live upstream). `UnusedIam`
        // panics if reached, so the 401 also proves no IAM call happens on the missing-bearer path.
        let app = router(state_with_iam(Arc::new(UnusedIam)));
        let req = Request::builder().method("POST").uri("/v1/chat/completions").body(Body::from("{}")).unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    /// SMA-504 D10: the correlation layer attaches where `http_metrics_layer` attaches, so every
    /// API response carries both ids — including a 401 from the auth middleware.
    #[tokio::test]
    async fn every_api_response_carries_both_ids() {
        // `UnusedIam` panics if reached — the missing-bearer 401 rejects before any IAM call, so
        // this also proves the correlation layer sits OUTSIDE the auth middleware (not inside it).
        let app = router(state_with_iam(Arc::new(UnusedIam)));
        // No credential: `require_iam_auth` rejects at the middleware, before any handler.
        let resp = app
            .oneshot(axum::http::Request::builder().method("POST").uri("/v1/chat/completions").body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
        assert!(resp.headers().contains_key("paigasus-request-id"));
        assert!(resp.headers().contains_key("paigasus-correlation-id"));
        assert_eq!(resp.headers()["paigasus-retryable"], "false", "a 401 is not retryable");
    }

    /// SMA-504 D10 amendment (final whole-branch review, finding #4): unlike IAM, the gateway's
    /// `/healthz` and `/readyz` sit INSIDE `CorrelationLayer` and DO carry both ids — the router
    /// is flatter than IAM's (no pre-layer health/readyz split to carve them out of), and
    /// `/readyz` already does a real IAM RPC every poll, so two more UUIDv7 mints cost nothing
    /// extra. Pinned so this narrowing is a decision, not an accident a later reader "fixes" to
    /// match IAM's opposite choice.
    #[tokio::test]
    async fn healthz_and_readyz_carry_ids_too() {
        let app = router(state_with_iam(Arc::new(ProbeIam(Probe::ReachableOk))));

        let resp = app.clone().oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().contains_key("paigasus-request-id"), "the gateway's /healthz carries ids, unlike IAM's");
        assert!(resp.headers().contains_key("paigasus-correlation-id"));

        let resp = app.oneshot(Request::builder().uri("/readyz").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().contains_key("paigasus-request-id"), "the gateway's /readyz carries ids, unlike IAM's");
        assert!(resp.headers().contains_key("paigasus-correlation-id"));
    }
}
