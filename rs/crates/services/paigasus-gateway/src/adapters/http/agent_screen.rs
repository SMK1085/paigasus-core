// SPDX-License-Identifier: Apache-2.0

//! `POST /v1/agent-tool-calls/screen` (SMA-793 § 5.4): the agent host screens one tool call with
//! the gateway detectors. `GET` on the same path is a health call: 204 after the authentication
//! and the right check, with no screen.
//!
//! Order: authenticate (the credential legs of [`authenticate_export_caller`], with no `InvokeModel`
//! ask), check `ScreenToolCalls` on the org of the caller with an IAM self-query, and only then read
//! the body. The org is the org of the key scope (SMA-851 D3); the body has no org field, and an
//! unknown field is refused. The body is read under the route's `DefaultBodyLimit`
//! (`max_request_bytes`): a larger body gets 413 and is never cut.
//!
//! The handlers take only infallible extractors (`State`, `HeaderMap`, `Request`). The body is read
//! with [`EnvelopeBytes`] after the right check, so a refusal stays in the OpenAI envelope.

use axum::extract::{FromRequest, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use uuid::Uuid;

use super::AppState;
use super::auth::{authenticate_export_caller, authorize_self_for, export_rejection};
use super::bytes::EnvelopeBytes;
use super::error::GatewayError;
use crate::adapters::iam::{CallerCredential, Iam};
use crate::application::agent_screen::{SCREEN_ACTION, ScreenCaller, ScreenRequest};
use crate::application::decision_trace::ExportCaller;

/// The path of the route.
pub const ROUTE: &str = "/v1/agent-tool-calls/screen";

/// Authenticate the caller and check `ScreenToolCalls` on its org. Returns the org and the key.
///
/// Only an API key can screen, and the org is the org of its scope (SMA-851 D3). An OIDC token gets
/// 403 `AuthzDenied` before the right check: its org would come from the `paigasus-org` header.
///
/// The three refusals of [`authenticate_export_caller`] that name the decision export become the
/// generic ones: a key that is not an org key gets 403 `AuthzDenied`, and a DPoP token gets 401
/// `InvalidCredential`.
async fn authorize(iam: &dyn Iam, headers: &HeaderMap, dpop_enabled: bool) -> Result<ScreenCaller, GatewayError> {
    let caller = authenticate_export_caller(iam, headers, dpop_enabled).await.map_err(|e| match e {
        GatewayError::DecisionExportKeyScope | GatewayError::DecisionExportRootKey => GatewayError::AuthzDenied,
        GatewayError::DecisionExportDpopUnsupported => GatewayError::InvalidCredential,
        other => other,
    })?;
    let ExportCaller {
        principal_prn,
        org,
        credential,
        key_id,
        key_prefix,
    } = caller;
    if !matches!(credential, CallerCredential::ApiKey(_)) {
        return Err(GatewayError::AuthzDenied);
    }
    let org_prn = format!("prn:pgs:iam:::organization/{}", org.hyphenated());
    authorize_self_for(iam, &credential, &principal_prn, SCREEN_ACTION, &org_prn, None).await?;
    Ok(ScreenCaller {
        org,
        api_key_id: key_id.and_then(|id| Uuid::parse_str(&id).ok()),
        key_prefix,
    })
}

/// The screen handler. Order: authenticate, check the right, read the body, screen, answer.
pub async fn post_screen(State(state): State<AppState>, request: Request) -> Response {
    let Some(screen) = state.agent_screen.clone() else {
        // The router mounts the route only with the screen; this is a defence, not a path.
        return StatusCode::NOT_FOUND.into_response();
    };
    let headers = request.headers().clone();
    let caller = match authorize(state.iam.as_ref(), &headers, state.dpop_enabled).await {
        Ok(caller) => caller,
        Err(err) => return export_rejection(state.dpop_enabled, &headers, err),
    };
    let body = match EnvelopeBytes::from_request(request, &state).await {
        Ok(EnvelopeBytes(body)) => body,
        Err(response) => return response,
    };
    let req: ScreenRequest = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(e) if e.classify() == serde_json::error::Category::Data => return GatewayError::InvalidRequestSchema.into_response(),
        Err(_) => return GatewayError::BadRequestBody.into_response(),
    };
    match screen.screen(caller, req).await {
        Ok(answer) => {
            let mut response = axum::Json(answer).into_response();
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(err) => err.into_response(),
    }
}

/// The health call: 204 after the authentication and the right check. It reads no body.
pub async fn get_screen_health(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match authorize(state.iam.as_ref(), &headers, state.dpop_enabled).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => export_rejection(state.dpop_enabled, &headers, err),
    }
}
