// SPDX-License-Identifier: Apache-2.0

//! axum HTTP surface: `/healthz` (liveness, no dependency checks) and `/readyz` (a real
//! readiness probe — IAM gRPC health; the upstream is validated by
//! config-presence at boot) stay public; the protected `/v1/chat/completions` proxy ([`chat`]) is
//! fronted by the auth middleware ([`auth`]) plus a request-body size limit and renders failures
//! through the OpenAI-compatible error envelope ([`error`]). The inbound chat-completion request
//! DTO ([`dto`]) is parsed only to read `model`/`stream`. `GET /v1/service-info` ([`service_info`],
//! SMA-505) is a THIRD, separately-protected group: it authenticates via [`auth::require_authenticated`]
//! but never authorizes, and carries no body limit. `POST /v1/model-credentials/test`
//! ([`credential_test`], SMA-995) authenticates a person in its handler.

pub mod agent_decisions;
pub mod agent_screen;
pub mod agents;
pub mod anthropic_error;
pub mod anthropic_passthrough;
pub mod anthropic_usage;
mod ask_usage;
pub mod auth;
pub(crate) mod bytes;
pub mod chat;
pub mod credential_test;
pub mod decision_trace;
pub mod dto;
pub(crate) mod duplicates;
pub mod error;
pub mod interception;
mod json_member;
pub mod mcp;
pub mod messages;
pub mod model_rewrite;
pub mod models_list;
pub mod path;
pub mod pipeline;
pub(crate) mod relay;
pub mod responses;
pub mod responses_usage;
pub mod service_info;
pub mod usage;
pub(crate) mod usage_filter;

pub use auth::{AuthState, require_authenticated, require_iam_auth};
pub use dto::ChatCompletionRequest;
pub use error::GatewayError;

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, http::StatusCode, routing::any, routing::get, routing::post};
use serde_json::json;

use crate::adapters::iam::{Iam, IamError, IamHealth};
use crate::application::limits::Limits;

/// Shared handler state: the IAM port (an `Arc<dyn Iam>` so tests inject a fake and the binary
/// injects the real `IamClient`), the OpenAI egress client, and the inbound body-size cap. `Clone`
/// is cheap (all fields are `Arc`/`Copy`), as axum requires for `State`.
#[derive(Clone)]
pub struct AppState {
    /// The IAM port the auth middleware queries (introspect + self-query authorize).
    pub iam: Arc<dyn Iam>,
    /// SMA-986: the upstream model clients and their pool. A client holds no key: each request
    /// brings one.
    pub clients: Arc<crate::adapters::upstream_pool::ModelClients>,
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
    /// SMA-995: the test of a stored vendor key. [`router`] mounts `POST /v1/model-credentials/test`
    /// only when this is `Some`. `main` always sets it.
    pub credential_test: Option<Arc<crate::application::credential_test::CredentialTest>>,
    /// SMA-756: the MCP proxy, or `None` when `[mcp] enabled = false`. [`router`] mounts
    /// `/mcp/{label}` only when this is `Some`.
    pub mcp: Option<Arc<crate::application::mcp::McpProxy>>,
    /// SMA-1040: the external agents, or `None` when `[agents] enabled = false`. [`router`] mounts
    /// `/agents/{label}` and `/agents/{label}/ag-ui` only when this is `Some`.
    pub agents: Option<Arc<crate::application::agent_run::AgentProxy>>,
    /// SMA-986: the model routes of each caller scope, cached from IAM. `main` always sets it. It does
    /// not depend on `[tool_policy] enabled`.
    pub model_routes: Option<Arc<crate::application::model_routes::ModelRouteCache>>,
    /// SMA-986: opens the sealed vendor key of a route. It shares the gateway's key ring (ruling F13)
    /// with the opener of the agent credentials (SMA-1045). `main` always sets it.
    pub secrets: Option<Arc<dyn crate::application::model_routes::SecretResolver>>,
    /// SMA-1122: the capture of the usage records, or `None` when usage is off. `None` keeps the
    /// request path exactly as it was: no answer is parsed for usage, and no record is made.
    pub usage: Option<Arc<crate::application::request_meter::UsageCapture>>,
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

    // SMA-986 Task 20: `GET /v1/models` is always mounted, and answers from the org model list. The
    // `models_list::gate` layer picks the authentication and the error format from the
    // `anthropic-version` header. With the header: the Anthropic auth and the re-render. Without it:
    // `require_iam_auth` and the OpenAI format. A method other than GET without the header gets the
    // OpenAI 404 before auth. GET has no body, so there is no body limit.
    let models = Router::new()
        .route("/v1/models", get(models_list::list_models).fallback(models_list::method_not_allowed))
        .route_layer(axum::middleware::from_fn_with_state(
            models_list::ModelsAuth {
                anthropic: AuthState {
                    accept_x_api_key: true,
                    ..auth_state.clone()
                },
                openai: auth_state.clone(),
            },
            models_list::gate,
        ));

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

    // SMA-1040: the external agents exist only with `[agents] enabled = true`; otherwise the paths are
    // the plain 404 of an unknown path. The auth layer only authenticates: the handler asks
    // `InvokeAgent` on the agent after the lookup (spec SMA-1038 § 8.2). HEAD is refused as above.
    let agent_routes = match &state.agents {
        Some(proxy) => Router::new()
            .route("/agents/{label}", get(agents::describe).head(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED }))
            .route("/agents/{label}/ag-ui", post(agents::run_ag_ui))
            .route_layer(axum::middleware::from_fn_with_state(auth_state.clone(), auth::require_agent_caller))
            .route_layer(DefaultBodyLimit::max(proxy.max_request_bytes())),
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

    // SMA-995: the vendor key test authenticates in its handler (a person only, and no
    // `InvokeModel` ask), so it has no auth layer. The body limit applies when the handler reads
    // the body, after the authentication.
    let credential_test = match &state.credential_test {
        Some(_) => Router::new()
            .route(credential_test::ROUTE, post(credential_test::post_credential_test))
            .route_layer(DefaultBodyLimit::max(credential_test::MAX_REQUEST_BYTES)),
        None => Router::new(),
    };

    // One router serves the process, so the last readiness result lives here, not in `AppState`.
    let readiness = ReadinessLog::default();

    Router::new()
        .route("/healthz", get(healthz))
        .route(
            "/readyz",
            get(move |State(state): State<AppState>| {
                let log = readiness.clone();
                async move { readyz(state, log).await }
            }),
        )
        .merge(protected)
        .merge(responses)
        .merge(messages)
        .merge(models)
        .merge(discovery)
        .merge(decision_trace)
        .merge(agent_decisions)
        .merge(agent_screen)
        .merge(credential_test)
        .merge(mcp_routes)
        .merge(agent_routes)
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

/// The last readiness result, for the change log lines (SMA-937). `true` = last answer not ready.
/// The start value is "ready", so a healthy start writes no line.
#[derive(Clone, Default)]
struct ReadinessLog(Arc<AtomicBool>);

impl ReadinessLog {
    /// Logs only when `swap` returns a different value, so two probes on one change write one line.
    /// The `Err` value is the cause: `not_serving`, `connect`, or the `tonic::Code` in Debug form.
    fn record(&self, outcome: &Result<(), Cow<'static, str>>) {
        let not_ready = outcome.is_err();
        if self.0.swap(not_ready, Ordering::SeqCst) == not_ready {
            return;
        }
        match outcome {
            Err(cause) => tracing::warn!(cause = cause.as_ref(), "gateway readiness: not ready, IAM health check failed"),
            Ok(()) => tracing::info!("gateway readiness: ready again, IAM health is SERVING"),
        }
    }
}

/// Readiness probe: `200 {"status":"ready"}` only when the gateway can actually serve. For M0 the
/// meaningful hard dependency is IAM (every request introspects + authorizes against it), so
/// readiness turns on IAM health; a transient upstream blip must NOT flap readiness, so the
/// OpenAI and Anthropic upstreams are checked by config-presence only (see below), never a
/// per-poll network probe.
///
/// ## IAM health (SMA-937)
/// The check calls `grpc.health.v1.Health/Check` for the service `""` on the IAM channel
/// ([`Iam::health`]). `SERVING` is ready. `NOT_SERVING` is not ready. EVERY error is not ready
/// too: a verdict about one caller (`Unauthenticated`, `PermissionDenied`, a DPoP quota) has no
/// meaning for a health call, so there is no error that proves IAM is well.
///
/// - D1: IAM sets `NOT_SERVING` while its database is down, so all gateway replicas leave
///   readiness together while the IAM database is down.
/// - D4: an older IAM serves health without the database check. It answers `SERVING` while its
///   database is down, so the gateway cannot see that outage on such an IAM.
/// - D9: the gateway follows the one IAM replica its connection is on, not the whole IAM
///   deployment.
///
/// The health call is not counted in `gateway_iam_calls_total` and carries no correlation id
/// (D10). The handler logs one line on each change of the result, and none on a repeat.
///
/// ## Upstreams — config-presence only for M0 (a live probe is a follow-up)
/// Both upstreams are checked by config presence only. `upstream.openai.{base_url,api_key}` are
/// validated non-empty at boot by `GatewayConfig::validate`. `[upstream.anthropic]` is validated
/// at boot when `[messages] enabled = true` (SMA-750 D3): a missing table or an empty
/// `api_key` fails the boot. So there is nothing further to check here without a live network
/// probe on every poll (flaky + rate-costly). A live upstream-reachability probe is a documented
/// follow-up; deliberately NOT added here.
async fn readyz(state: AppState, log: ReadinessLog) -> Response {
    let outcome: Result<(), Cow<'static, str>> = match state.iam.health().await {
        Ok(IamHealth::Serving) => Ok(()),
        Ok(IamHealth::NotServing) => Err(Cow::Borrowed("not_serving")),
        Err(IamError::Connect(_)) => Err(Cow::Borrowed("connect")),
        Err(IamError::Rpc(status)) => Err(Cow::Owned(format!("{:?}", status.code()))),
    };
    log.record(&outcome);
    match outcome {
        Ok(()) => ready(),
        Err(_) => iam_not_ready(),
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
    use crate::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
    use crate::config::OpenAiConfig;
    use crate::debug_guard::assert_no_debug;
    use axum::body::Body;
    use axum::http::Request;
    use paigasus_proto::paigasus::iam::v1::IntrospectApiKeyResponse;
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
        async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<crate::adapters::iam::client::CredentialSummary>, IamError> {
            Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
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

    /// The `health` outcome a [`ProbeIam`] returns for `/readyz`. Every error outcome is not
    /// ready: a verdict about one caller has no meaning for a health call.
    #[derive(Clone, Copy)]
    enum Probe {
        Serving,
        NotServing,
        Connect,
        Unavailable,
        DeadlineExceeded,
        Unauthenticated,
        PermissionDenied,
        DpopQuota,
        NotFound,
        Unimplemented,
    }

    /// The eight error outcomes of [`Probe`].
    const ERROR_PROBES: [Probe; 8] = [
        Probe::Connect,
        Probe::Unavailable,
        Probe::DeadlineExceeded,
        Probe::Unauthenticated,
        Probe::PermissionDenied,
        Probe::DpopQuota,
        Probe::NotFound,
        Probe::Unimplemented,
    ];

    /// A configurable `Iam` for the readiness tests: `health` yields the selected [`Probe`]
    /// outcome. `introspect_api_key` panics, so a return to the old sentinel probe fails.
    struct ProbeIam(Probe);

    #[async_trait::async_trait]
    impl Iam for ProbeIam {
        async fn health(&self) -> Result<crate::adapters::iam::IamHealth, IamError> {
            use crate::adapters::iam::IamHealth;
            match self.0 {
                Probe::Serving => Ok(IamHealth::Serving),
                Probe::NotServing => Ok(IamHealth::NotServing),
                Probe::Connect => Err(IamError::Connect("channel build failed".to_string())),
                Probe::Unavailable => Err(IamError::Rpc(Status::unavailable("iam is down"))),
                Probe::DeadlineExceeded => Err(IamError::Rpc(Status::deadline_exceeded("iam timed out"))),
                Probe::Unauthenticated => Err(IamError::Rpc(Status::unauthenticated("invalid key"))),
                Probe::PermissionDenied => Err(IamError::Rpc(Status::permission_denied("inactive"))),
                Probe::NotFound => Err(IamError::Rpc(Status::not_found("no such service"))),
                Probe::Unimplemented => Err(IamError::Rpc(Status::unimplemented("old iam"))),
                Probe::DpopQuota => {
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
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unreachable!("readiness must not introspect")
        }
        async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<crate::adapters::iam::client::CredentialSummary>, IamError> {
            Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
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

    /// An `Iam` whose `health` pops its answers from a queue, in order.
    struct SequenceIam(std::sync::Mutex<std::collections::VecDeque<Result<crate::adapters::iam::IamHealth, IamError>>>);

    #[async_trait::async_trait]
    impl Iam for SequenceIam {
        async fn health(&self) -> Result<crate::adapters::iam::IamHealth, IamError> {
            self.0.lock().unwrap().pop_front().expect("the sequence has an answer left")
        }
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unreachable!("readiness must not introspect")
        }
        async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<crate::adapters::iam::client::CredentialSummary>, IamError> {
            Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
        }

        async fn authorize_audited(
            &self,
            _caller: &CallerCredential,
            _principal_prn: &str,
            _action: &str,
            _resource_prn: &str,
            _detail: &std::collections::BTreeMap<String, String>,
        ) -> Result<bool, IamError> {
            unreachable!("the readiness probe never authorizes")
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
    fn unused_openai() -> ModelClients {
        let cfg = OpenAiConfig {
            base_url: "http://127.0.0.1:1".to_string(),
            extra_ca_bundle_path: None,
        };
        ModelClients::operator(
            &cfg,
            None,
            UpstreamTimeouts {
                connect: Duration::from_secs(1),
                first_byte: Duration::from_secs(1),
                stream_idle: Duration::from_secs(1),
            },
        )
        .expect("clients build")
    }

    /// A test `AppState` over the given IAM port (the OpenAI client is never called by these routes).
    fn state_with_iam(iam: Arc<dyn Iam>) -> AppState {
        AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            agents: None,
            model_routes: None,
            secrets: None,
            credential_test: None,
            agent_screen: None,
            iam,
            clients: Arc::new(unused_openai()),
            max_request_bytes: 1_048_576,
            max_response_bytes: 33_554_432,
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
        let app = router(state_with_iam(Arc::new(ProbeIam(Probe::Unavailable))));
        assert_eq!(get_status(app, "/healthz").await, StatusCode::OK);
    }

    async fn get_body(app: Router, uri: &str) -> (StatusCode, serde_json::Value) {
        let resp = app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn readyz_is_200_when_iam_health_is_serving() {
        let app = router(state_with_iam(Arc::new(ProbeIam(Probe::Serving))));
        let (status, body) = get_body(app, "/readyz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "status": "ready" }));
    }

    #[tokio::test]
    async fn readyz_is_503_when_iam_health_is_not_serving() {
        let app = router(state_with_iam(Arc::new(ProbeIam(Probe::NotServing))));
        let (status, body) = get_body(app, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({ "status": "not_ready", "dependency": "iam" }));
    }

    #[tokio::test]
    async fn readyz_is_503_for_every_iam_error() {
        for probe in ERROR_PROBES {
            let app = router(state_with_iam(Arc::new(ProbeIam(probe))));
            let (status, body) = get_body(app, "/readyz").await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body, json!({ "status": "not_ready", "dependency": "iam" }));
        }
    }

    #[tokio::test]
    async fn readyz_logs_one_line_on_each_change_and_none_on_a_repeat() {
        use crate::adapters::iam::IamHealth;
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let answers = [
            Ok(IamHealth::Serving),
            Ok(IamHealth::NotServing),
            Ok(IamHealth::NotServing),
            Err(IamError::Rpc(Status::unavailable("iam is down"))),
            Ok(IamHealth::Serving),
            Ok(IamHealth::Serving),
        ];
        let app = router(state_with_iam(Arc::new(SequenceIam(std::sync::Mutex::new(answers.into())))));
        for _ in 0..6 {
            get_status(app.clone(), "/readyz").await;
        }
        let text = logs.text();
        let not_ready: Vec<&str> = text.lines().filter(|l| l.contains("gateway readiness: not ready")).collect();
        assert_eq!(not_ready.len(), 1, "{text}");
        assert!(not_ready[0].contains("WARN") && not_ready[0].contains("cause=\"not_serving\""), "{text}");
        let again: Vec<&str> = text.lines().filter(|l| l.contains("gateway readiness: ready again")).collect();
        assert_eq!(again.len(), 1, "{text}");
        assert!(again[0].contains("INFO"), "{text}");
    }

    /// An `Iam` whose `health` spins until two probes have arrived, then answers `NotServing`.
    /// A spin wait frees both threads within nanoseconds. A sleeping barrier wakes one thread late,
    /// and that hides the race. Both probes hold their answer before either reaches `record`.
    struct BarrierIam(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl Iam for BarrierIam {
        async fn health(&self) -> Result<crate::adapters::iam::IamHealth, IamError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            while self.0.load(Ordering::SeqCst) < 2 {
                std::hint::spin_loop();
            }
            Ok(crate::adapters::iam::IamHealth::NotServing)
        }
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unreachable!("readiness must not introspect")
        }
        async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<crate::adapters::iam::client::CredentialSummary>, IamError> {
            Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
        }

        async fn authorize_audited(
            &self,
            _caller: &CallerCredential,
            _principal_prn: &str,
            _action: &str,
            _resource_prn: &str,
            _detail: &std::collections::BTreeMap<String, String>,
        ) -> Result<bool, IamError> {
            unreachable!("the readiness probe never authorizes")
        }
        async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, _action: &str, _resource_prn: &str) -> Result<bool, IamError> {
            unreachable!("the readiness probe never authorizes")
        }
        async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<paigasus_proto::paigasus::iam::v1::IntrospectResponse, IamError> {
            unreachable!("the readiness probe never introspects a token")
        }
    }

    /// Two probes run on two threads and meet at a barrier inside `health`, so both hold an answer
    /// before either calls `record`. A separate load and store in `record` lets both log. A
    /// current-thread `join!` cannot show that, because it runs the two requests one after the
    /// other. The race window is short, so the test runs many rounds, each on a fresh router.
    #[test]
    fn two_probes_on_one_change_log_one_line() {
        const ROUNDS: usize = 2000;
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let dispatch = tracing::dispatcher::get_default(|d| d.clone());
        for _ in 0..ROUNDS {
            let app = router(state_with_iam(Arc::new(BarrierIam(std::sync::atomic::AtomicUsize::new(0)))));
            std::thread::scope(|scope| {
                for _ in 0..2 {
                    let app = app.clone();
                    let dispatch = dispatch.clone();
                    scope.spawn(move || {
                        tracing::dispatcher::with_default(&dispatch, || {
                            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
                            let status = rt.block_on(get_status(app, "/readyz"));
                            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                        });
                    });
                }
            });
        }
        let text = logs.text();
        let count = text.lines().filter(|l| l.contains("gateway readiness: not ready")).count();
        assert_eq!(count, ROUNDS, "one WARN line for each round, not two");
    }

    #[tokio::test]
    async fn readyz_names_the_grpc_code_as_the_cause() {
        for (probe, cause) in [(Probe::Unavailable, "cause=\"Unavailable\""), (Probe::Connect, "cause=\"connect\"")] {
            let (logs, _guard) = paigasus_logging::test_support::capture_logs();
            let app = router(state_with_iam(Arc::new(ProbeIam(probe))));
            get_status(app, "/readyz").await;
            let text = logs.text();
            let lines: Vec<&str> = text.lines().filter(|l| l.contains("gateway readiness: not ready")).collect();
            assert_eq!(lines.len(), 1, "{text}");
            assert!(lines[0].contains("WARN") && lines[0].contains(cause), "{text}");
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
        let app = router(state_with_iam(Arc::new(ProbeIam(Probe::Serving))));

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
