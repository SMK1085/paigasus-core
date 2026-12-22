// SPDX-License-Identifier: Apache-2.0

//! `GET /v1/models` (SMA-986 Task 20, spec § 5.1a and § 5.5).
//!
//! The list is the models that the caller can use now. It comes from the route cache and makes no
//! upstream call. The steps are:
//!
//! 1. resolve the set of the caller scope with shadowing (§ 5.1a), so the own level wins on a name
//!    clash and a disabled model stays in the set;
//! 2. keep only the models that are active and have an active credential;
//! 3. sort by name, from all providers.
//!
//! A disabled model that shadows a lower level therefore hides its name from the list.
//!
//! The route is always mounted. A request with an `anthropic-version` header goes through the
//! Anthropic authentication and error layers and gets the Anthropic format. A request without it
//! goes through the OpenAI authentication and gets the OpenAI format. A method other than GET
//! without the header gets [`openai_not_found`] before authentication.
//!
//! With no route cache, or with an unreadable registry, the answer is the same as on the messages
//! routes: 503 [`GatewayError::ModelRegistryUnavailable`].

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::SecondsFormat;
use paigasus_iam_core::model_registry::RecordState;
use serde_json::{Value, json};

use super::AppState;
use super::anthropic_error;
use super::auth::{AuthState, require_iam_auth};
use super::error::GatewayError;
use crate::domain::CallerContext;
use crate::domain::model_routes::caller_scope_of;

/// The two authentication states of the route: the Anthropic one (it reads `x-api-key` too) and
/// the OpenAI one.
#[derive(Clone)]
pub(crate) struct ModelsAuth {
    pub anthropic: AuthState,
    pub openai: AuthState,
}

fn is_anthropic(headers: &HeaderMap) -> bool {
    headers.contains_key("anthropic-version")
}

/// The layer of the route. It picks the authentication and the error format from the
/// `anthropic-version` header.
pub(crate) async fn gate(State(auth): State<ModelsAuth>, req: Request, next: Next) -> Response {
    if is_anthropic(req.headers()) {
        let resp = require_iam_auth(State(auth.anthropic), req, next).await;
        anthropic_error::rerender(resp).await
    } else if req.method() == Method::GET {
        require_iam_auth(State(auth.openai), req, next).await
    } else {
        openai_not_found()
    }
}

/// The method fallback, after the gate: only a request with the header gets here.
pub(crate) async fn method_not_allowed(headers: HeaderMap) -> Response {
    if is_anthropic(&headers) {
        anthropic_error::method_not_allowed().await
    } else {
        openai_not_found()
    }
}

/// D20: the 404 in the OpenAI envelope. It has no `RenderedError` extension, so no re-render
/// layer changes it.
pub fn openai_not_found() -> Response {
    let body = r#"{"error":{"message":"Not found.","type":"invalid_request_error","param":null,"code":null}}"#;
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// One listed model.
struct Listed {
    name: String,
    provider: &'static str,
    created_at: chrono::DateTime<chrono::Utc>,
}

pub(crate) async fn list_models(State(state): State<AppState>, caller: Option<Extension<CallerContext>>, headers: HeaderMap) -> Response {
    let Some(Extension(caller)) = caller else {
        // Unreachable in practice: the auth layer always attaches a CallerContext.
        return GatewayError::Internal.into_response();
    };
    let listed = match listed_models(&state, &caller).await {
        Ok(listed) => listed,
        Err(e) => return e.into_response(),
    };
    let body = if is_anthropic(&headers) { anthropic_body(&listed) } else { openai_body(&listed) };
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

async fn listed_models(state: &AppState, caller: &CallerContext) -> Result<Vec<Listed>, GatewayError> {
    let Some(cache) = &state.model_routes else {
        tracing::warn!("the gateway has no model route cache");
        return Err(GatewayError::ModelRegistryUnavailable);
    };
    let Some((org, scope)) = caller_scope_of(&caller.scope_prn) else {
        return Err(GatewayError::ModelScopeInvalid);
    };
    let view = cache.org(org).await.map_err(|_| GatewayError::ModelRegistryUnavailable)?;
    // The resolved set is sorted by name (a `BTreeMap`). Shadowing is already applied: the
    // active filter comes after it.
    let listed = view
        .for_caller(scope)
        .iter()
        .filter(|(_, r)| r.model.state == RecordState::Active && r.credential.state == RecordState::Active)
        .map(|(name, r)| Listed {
            name: name.clone(),
            provider: r.credential.provider.as_str(),
            created_at: r.model.created_at,
        })
        .collect();
    Ok(listed)
}

fn anthropic_body(listed: &[Listed]) -> Value {
    let data: Vec<Value> = listed
        .iter()
        .map(|m| json!({"type": "model", "id": m.name, "display_name": m.name, "created_at": m.created_at.to_rfc3339_opts(SecondsFormat::Secs, true)}))
        .collect();
    json!({
        "data": data,
        "has_more": false,
        "first_id": listed.first().map(|m| m.name.as_str()),
        "last_id": listed.last().map(|m| m.name.as_str()),
    })
}

fn openai_body(listed: &[Listed]) -> Value {
    let data: Vec<Value> = listed
        .iter()
        .map(|m| json!({"id": m.name, "object": "model", "created": m.created_at.timestamp(), "owned_by": m.provider}))
        .collect();
    json!({"object": "list", "data": data})
}
