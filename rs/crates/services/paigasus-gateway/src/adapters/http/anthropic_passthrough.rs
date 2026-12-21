// SPDX-License-Identifier: Apache-2.0

//! `POST /v1/messages/count_tokens` and `GET /v1/models` (SMA-750 D11, D20).
//!
//! Both are plain pass-through. They do not use [`pipeline::proxy`](super::pipeline::proxy) and
//! have no [`Endpoint`](super::pipeline::Endpoint) descriptor. Each handler:
//!
//! 1. admits the request with `Limits::admit_for` when `[limits]` is on (one unit of the request
//!    rate; a refusal is the usual limit error);
//! 2. marks the charge guard no-charge, so no token is ever charged;
//! 3. sends the body (`count_tokens`) or no body (`models`) with the D5 `Forward`;
//! 4. returns the upstream status, `content-type` and body as they came, with the D8 headers.
//!
//! The body is never parsed. A non-2xx upstream answer is forwarded unchanged.
//!
//! `GET /v1/models` serves the Anthropic list only when the request carries `anthropic-version`
//! (D20). [`require_anthropic_version`] checks that OUTSIDE auth and the re-render layer, so an
//! OpenAI caller always gets [`openai_not_found`], with any credential or none, and no upstream
//! request is made.

use std::time::Instant;

use axum::Extension;
use axum::body::Body;
use axum::extract::{OriginalUri, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use super::AppState;
use super::bytes::EnvelopeBytes;
use super::error::GatewayError;
use super::pipeline::record_upstream_call;
use crate::adapters::anthropic::AnthropicRoute;
use crate::adapters::upstream::{Read, UpstreamError, UpstreamResponse};
use crate::adapters::upstream_pool::ProviderClient;
use crate::domain::{CallerContext, Credential};
use paigasus_iam_core::model_registry::ModelProvider;

/// What differs between the two routes.
struct Call {
    route: AnthropicRoute,
    method: Method,
    body: Bytes,
    /// The metric label and log field.
    endpoint: &'static str,
}

/// D20: the 404 in the OpenAI envelope. It has no `RenderedError` extension, so no re-render
/// layer changes it.
pub fn openai_not_found() -> Response {
    let body = r#"{"error":{"message":"Not found.","type":"invalid_request_error","param":null,"code":null}}"#;
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// D20: the outermost layer of the `GET /v1/models` route. A request without `anthropic-version`
/// gets [`openai_not_found`] before auth runs, so a bad or missing credential is not challenged.
pub async fn require_anthropic_version(req: Request, next: Next) -> Response {
    if req.headers().contains_key("anthropic-version") {
        next.run(req).await
    } else {
        openai_not_found()
    }
}

/// Proxy `POST /v1/messages/count_tokens`. [`EnvelopeBytes`] consumes the body, so it comes last.
/// Build the answer with the upstream `Content-Type` only when the upstream sent one. A made-up
/// type would mislabel a body that has none.
fn with_upstream_content_type(status: StatusCode, head: &crate::adapters::upstream::ResponseHead, body: Body) -> Response {
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    if let Some(content_type) = head.content_type.clone() {
        resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
    }
    resp
}

pub(crate) async fn count_tokens(State(state): State<AppState>, caller: Option<Extension<CallerContext>>, headers: HeaderMap, uri: OriginalUri, body: EnvelopeBytes) -> Response {
    let EnvelopeBytes(body) = body;
    let call = Call {
        route: AnthropicRoute::CountTokens,
        method: Method::POST,
        body,
        endpoint: "messages_count_tokens",
    };
    pass_through(state, caller, &headers, uri.query(), call).await
}

/// Proxy `GET /v1/models`. The `anthropic-version` check is the layer
/// [`require_anthropic_version`], which runs before this handler and before auth.
pub(crate) async fn list_models(State(state): State<AppState>, caller: Option<Extension<CallerContext>>, headers: HeaderMap, uri: OriginalUri) -> Response {
    let call = Call {
        route: AnthropicRoute::Models,
        method: Method::GET,
        body: Bytes::new(),
        endpoint: "models",
    };
    pass_through(state, caller, &headers, uri.query(), call).await
}

async fn pass_through(state: AppState, caller: Option<Extension<CallerContext>>, headers: &HeaderMap, query: Option<&str>, call: Call) -> Response {
    let Call { route, method, body, endpoint } = call;
    let Some(Extension(caller)) = caller else {
        // Unreachable in practice: the auth middleware always attaches a CallerContext.
        return GatewayError::Internal.into_response();
    };
    // Boot validation makes a missing Anthropic key unreachable; it is refused before the limits.
    // SMA-986 TRANSITIONAL: the operator key and client, until Task 19 selects the route of the call.
    let Some(key) = state.clients.operator_key(ModelProvider::Anthropic).cloned() else {
        return GatewayError::Internal.into_response();
    };
    let org = crate::domain::org_of(&caller.scope_prn).unwrap_or(uuid::Uuid::nil());
    let client = match state.clients.client_for(org, ModelProvider::Anthropic, None).as_deref() {
        Ok(ProviderClient::Anthropic(client)) => client.clone(),
        Ok(ProviderClient::OpenAi(_)) => return GatewayError::Internal.into_response(),
        Err(refused) => {
            tracing::warn!(org = %org, reason = refused.as_reason(), "the model client was refused");
            return GatewayError::Internal.into_response();
        }
    };
    // SMA-759: the answer is read with the `[messages]` hold cap. The routes are mounted only
    // with `[messages]` on, so a missing table is an internal fault, refused before the limits.
    let Some(max_bytes) = state.messages.as_ref().map(|m| m.max_held_bytes) else {
        return GatewayError::Internal.into_response();
    };
    let fwd = state.clients.anthropic_forward(headers, query);

    // D11: one unit of the request rate; no token is charged (the guard drops with no charge).
    let mut guard = match &state.limits {
        None => None,
        Some(limits) => match limits.admit_for(&caller, endpoint).await {
            Ok(guard) => Some(guard),
            Err(refusal) => {
                tracing::debug!(principal = %caller.principal_prn, scope = %caller.scope_prn, reason = refusal.label(), endpoint, "anthropic request refused by a limit");
                return GatewayError::from(refusal).into_response();
            }
        },
    };
    if let Some(guard) = guard.as_mut() {
        guard.set_endpoint(endpoint);
        guard.mark_no_charge();
    }

    let started = Instant::now();
    let (response, status) = match client.send(route, &key, method, body, Read::Full { max_bytes }, &fwd).await {
        Ok(UpstreamResponse::Full { status, head, body }) => {
            record_upstream_call(status, started, endpoint);
            let mut resp = with_upstream_content_type(status, &head, Body::from(body));
            head.apply(resp.headers_mut());
            (resp, status)
        }
        Ok(UpstreamResponse::Stream { status, head, stream }) => {
            record_upstream_call(status, started, endpoint);
            let mut resp = with_upstream_content_type(status, &head, Body::from_stream(stream));
            head.apply(resp.headers_mut());
            (resp, status)
        }
        Err(UpstreamError::BodyTooLarge { status, head, limit, .. }) => {
            // SMA-759 § 4.3–4.5: the upstream status goes to the metric (D5), and the answer keeps
            // its `request-id`. The guard is already no-charge, so nothing is charged.
            record_upstream_call(status, started, endpoint);
            tracing::warn!(
                endpoint,
                status = status.as_u16(),
                limit,
                config_key = super::messages::MESSAGES.cap_key,
                "the upstream answer passed the body cap"
            );
            let mut resp = GatewayError::UpstreamResponseTooLarge.into_response();
            // Only the upstream `request-id` is copied, not `retry-after` or `x-should-retry`.
            head.apply_request_id(resp.headers_mut());
            let status = resp.status();
            (resp, status)
        }
        Err(err) => {
            let resp = GatewayError::from(err).into_response();
            let status = resp.status();
            record_upstream_call(status, started, endpoint);
            (resp, status)
        }
    };

    // One structured line per request. Never the body or the key.
    let beta = fwd.beta_values();
    match &caller.credential {
        Credential::ApiKey { key_id } => tracing::info!(
            status = status.as_u16(),
            latency_ms = started.elapsed().as_millis() as u64,
            principal = %caller.principal_prn,
            scope = %caller.scope_prn,
            auth = "api_key",
            key_id = %key_id,
            endpoint,
            anthropic_beta = beta.as_deref(),
            "anthropic request proxied"
        ),
        Credential::Oidc => tracing::info!(
            status = status.as_u16(),
            latency_ms = started.elapsed().as_millis() as u64,
            principal = %caller.principal_prn,
            scope = %caller.scope_prn,
            auth = "oidc",
            endpoint,
            anthropic_beta = beta.as_deref(),
            "anthropic request proxied"
        ),
    }
    drop(guard);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(Call);

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::Extension;
    use axum::http::{HeaderMap, Method, StatusCode};
    use bytes::Bytes;
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
    use secrecy::SecretString;

    use crate::adapters::anthropic::AnthropicRoute;
    use crate::adapters::http::AppState;
    use crate::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
    use crate::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
    use crate::config::{AnthropicConfig, OpenAiConfig};
    use crate::domain::{CallerContext, Credential};

    /// The handler runs after auth, so it never calls IAM.
    struct UnusedIam;

    #[async_trait::async_trait]
    impl Iam for UnusedIam {
        async fn health(&self) -> Result<IamHealth, IamError> {
            unreachable!("this test never probes readiness")
        }
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unreachable!("the handler never calls IAM")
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
            unreachable!("the handler never calls IAM")
        }
        async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
            unreachable!("the handler never calls IAM")
        }
    }

    /// A TCP listener that counts the connections it accepts and answers none of them.
    async fn counting_upstream() -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                held.push(socket);
            }
        });
        (base_url, accepted)
    }

    /// Review Focus 5 (SMA-759 § 4.3): with an Anthropic client but no `[messages]` settings, the
    /// passthrough has no cap. It refuses with `Internal` and never falls back to "no cap". The
    /// router mounts the route only with `[messages]`, so this test calls the handler directly.
    #[tokio::test]
    async fn a_passthrough_without_messages_settings_is_internal() {
        let (base_url, accepted) = counting_upstream().await;
        let anthropic = AnthropicConfig {
            base_url: base_url.clone(),
            api_key: SecretString::from("operator-key".to_owned()),
            extra_ca_bundle_path: None,
            default_version: "2023-06-01".to_owned(),
            non_stream_timeout_secs: 5,
        };
        let openai = OpenAiConfig {
            base_url,
            api_key: SecretString::from("sk-unused".to_owned()),
            extra_ca_bundle_path: None,
        };
        let state = AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            model_routes: None,
            secrets: None,
            agent_screen: None,
            iam: Arc::new(UnusedIam),
            clients: Arc::new(
                ModelClients::operator(
                    &openai,
                    Some(&anthropic),
                    UpstreamTimeouts {
                        connect: Duration::from_secs(1),
                        first_byte: Duration::from_secs(1),
                        stream_idle: Duration::from_secs(1),
                    },
                )
                .expect("clients build"),
            ),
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
            messages: None,
        };
        let caller = CallerContext {
            principal_prn: "prn:pgs:iam:::principal/p".to_owned(),
            scope_prn: "prn:pgs:iam:::organization/o".to_owned(),
            credential: Credential::Oidc,
        };
        let call = Call {
            route: AnthropicRoute::CountTokens,
            method: Method::POST,
            body: Bytes::from_static(b"{}"),
            endpoint: "messages_count_tokens",
        };
        let resp = pass_through(state, Some(Extension(caller)), &HeaderMap::new(), None, call).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
        let v: serde_json::Value = serde_json::from_slice(&body).expect("a JSON body");
        assert_eq!(v["error"]["code"], "internal", "{v}");
        tokio::task::yield_now().await;
        assert_eq!(accepted.load(Ordering::SeqCst), 0, "no request reached the upstream");
    }
}
