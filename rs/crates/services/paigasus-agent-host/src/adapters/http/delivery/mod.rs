// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the delivery settings (SMA-792 spec §5.4). Each handler calls
//! `DeliveryAdmin`, which owns the authorization and the rules. This module authenticates the
//! caller (the code of ingress, not a copy) and maps the request and the answer.
//!
//! The order of a call: the agent marker check and the authentication (a middleware, before any
//! store read), the path
//! segments, the body, then `DeliveryAdmin`. A webhook target is never logged here.

pub mod dto;

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Request, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use paigasus_agent_host_core::ids::PrincipalId;
use serde_json::{Value, json};
use uuid::Uuid;

use self::dto::{ChannelBody, SettingsBody, channel_value, dead_json, kind_of, settings_of, view_json};
use super::agents::dto::{JsonBody, PageQuery, page_json, page_size};
use super::agents::error::AgentApiError;
use super::auth::{authenticate_request, refuses_marked_write};
use super::query::EnvelopeQuery;
use crate::application::agents::AdminError;
use crate::application::auth::Caller;
use crate::application::delivery::DeliveryAdmin;

/// The largest body of the delivery routes.
const MAX_BODY_BYTES: usize = 64 * 1024;

type Admin = State<Arc<DeliveryAdmin>>;
type Answer = Result<(StatusCode, Json<Value>), AgentApiError>;

const BASE: &str = "/v1/orgs/{org}/principals/{principal}/delivery";

/// The routes of the delivery settings. `admin.iam()` authenticates the caller.
pub fn delivery_routes(admin: Arc<DeliveryAdmin>) -> Router {
    Router::new()
        .route(BASE, get(get_settings).put(put_settings))
        .route(&format!("{BASE}/channels/webhook/rotate-secret"), post(rotate))
        .route(&format!("{BASE}/channels/{{kind}}"), put(put_channel).delete(delete_channel))
        .route(&format!("{BASE}/dead"), get(list_dead))
        .route(&format!("{BASE}/dead/{{delivery}}/redrive"), post(redrive))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(admin.clone())
        .route_layer(from_fn_with_state(admin, authenticate_middleware))
}

/// Authenticate through IAM. A marked request that is not a read is refused first (SMA-954 spec
/// §6.9): a rotated secret, a changed channel or a redrive is a write of the agent host.
async fn authenticate_middleware(State(admin): Admin, req: Request, next: Next) -> Response {
    if refuses_marked_write(&req) {
        return AgentApiError(AdminError::Forbidden).into_response();
    }
    authenticate_request(admin.iam().as_ref(), req, next).await
}

/// The path segments of a delivery route. A segment that is not a UUID is `invalid-uuid`. The
/// `kind` and `delivery` segments exist on some routes only.
struct Segments {
    org: Uuid,
    principal: PrincipalId,
    kind: Option<String>,
    delivery: Option<Uuid>,
}

impl<S: Send + Sync> FromRequestParts<S> for Segments {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let invalid = || AgentApiError(AdminError::InvalidUuid).into_response();
        let raw = match Path::<HashMap<String, String>>::from_request_parts(parts, state).await {
            Ok(Path(raw)) => raw,
            Err(rejection) if rejection.status() == StatusCode::BAD_REQUEST => return Err(invalid()),
            Err(rejection) => return Err(rejection.into_response()),
        };
        let uuid = |key: &str| raw.get(key).map(|v| Uuid::parse_str(v)).transpose().map_err(|_| ());
        let org = uuid("org").ok().flatten().ok_or_else(invalid)?;
        let principal = PrincipalId::from_uuid(uuid("principal").ok().flatten().ok_or_else(invalid)?);
        let delivery = uuid("delivery").map_err(|()| invalid())?;
        Ok(Segments {
            org,
            principal,
            kind: raw.get("kind").cloned(),
            delivery,
        })
    }
}

impl Segments {
    fn kind(&self) -> Result<paigasus_agent_host_core::outbox::ChannelKind, AgentApiError> {
        kind_of(self.kind.as_deref().unwrap_or_default()).map_err(AgentApiError)
    }
}

async fn get_settings(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments) -> Answer {
    let view = admin.get(&caller, seg.org, &seg.principal).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(view_json(&view))))
}

async fn put_settings(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments, JsonBody(body): JsonBody<SettingsBody>) -> Answer {
    let quiet = body.quiet_hours.as_ref().map(|q| (q.start.as_str(), q.end.as_str()));
    let settings = settings_of(body.time_zone.clone(), quiet).map_err(AgentApiError)?;
    let view = admin.put_settings(&caller, seg.org, &seg.principal, settings).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(view_json(&view))))
}

async fn put_channel(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments, JsonBody(body): JsonBody<ChannelBody>) -> Answer {
    let kind = seg.kind()?;
    // The same reading as the gRPC side: an empty target and a limit of 0 are "not set".
    let target = body.target.filter(|t| !t.is_empty());
    let limit = body.rate_limit_per_hour.filter(|n| *n != 0);
    let saved = admin.put_channel(&caller, seg.org, &seg.principal, kind, target, body.enabled, limit).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(json!({ "channel": channel_value(&saved.channel), "secret": saved.secret }))))
}

async fn delete_channel(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments) -> Result<StatusCode, AgentApiError> {
    let kind = seg.kind()?;
    admin.delete_channel(&caller, seg.org, &seg.principal, kind).await.map_err(AgentApiError)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rotate(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments) -> Answer {
    let secret = admin.rotate_webhook_secret(&caller, seg.org, &seg.principal).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(json!({ "secret": secret }))))
}

async fn list_dead(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments, EnvelopeQuery(q): EnvelopeQuery<PageQuery>) -> Answer {
    let size = page_size(q.page_size.as_deref())?;
    let (items, next) = admin
        .list_dead(&caller, seg.org, &seg.principal, size, q.page_token.as_deref().unwrap_or_default())
        .await
        .map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(page_json(items.iter().map(dead_json).collect(), next))))
}

async fn redrive(State(admin): Admin, Extension(caller): Extension<Caller>, seg: Segments) -> Result<StatusCode, AgentApiError> {
    let delivery = seg.delivery.ok_or(AgentApiError(AdminError::InvalidUuid))?;
    admin.redrive(&caller, seg.org, &seg.principal, delivery).await.map_err(AgentApiError)?;
    Ok(StatusCode::NO_CONTENT)
}
