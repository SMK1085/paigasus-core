// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the external agents (SMA-1039 spec 6.1). Each handler calls
//! `ExternalAgentAdmin`, which owns the authorization and the rules. The routes that the gateway
//! reads have no REST form: only gRPC serves them.
//!
//! The order of a call is the order of `adapters::http::agents`: the agent marker check, the
//! authentication, the path segment, the body, then the application service.

pub mod dto;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use serde_json::Value;
use zeroize::Zeroizing;

use self::dto::{CredentialBody, DeclaredFrameworkBody, EnabledBody, RegisterBody, UpdateBody, VersionQuery, agent_json, change_json};
use super::agents::dto::{JsonBody, ListQuery, PageQuery, include_archived, page_json, page_size, parse_org_prn};
use super::agents::error::AgentApiError;
use super::auth::{authenticate_request, read_source, refuses_marked_write};
use super::path::{AgentIdField, UuidPath};
use super::query::EnvelopeQuery;
use crate::application::agents::{AdminError, ResourceKey};
use crate::application::auth::Caller;
use crate::application::external_agents::ExternalAgentAdmin;

/// The largest body. The URL and the description are at most 2 KiB each before JSON escaping.
const MAX_BODY_BYTES: usize = 64 * 1024;

type Admin = State<Arc<ExternalAgentAdmin>>;
type Answer = Result<(StatusCode, Json<Value>), AgentApiError>;

/// The routes of the external agents. `admin.iam()` authenticates the caller.
pub fn external_agent_routes(admin: Arc<ExternalAgentAdmin>) -> Router {
    Router::new()
        .route("/v1/external-agents", post(register).get(list))
        .route("/v1/external-agents/{agent}", get(get_agent).patch(update).delete(archive))
        .route("/v1/external-agents/{agent}/enabled", put(set_enabled))
        .route("/v1/external-agents/{agent}/credential", put(set_credential).delete(clear_credential))
        .route("/v1/external-agents/{agent}/declared-framework", put(set_declared_framework))
        .route("/v1/external-agents/{agent}/changes", get(changes))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(admin.clone())
        .route_layer(from_fn_with_state(admin, authenticate_middleware))
}

/// As the middleware of `adapters::http::agents`: a marked request that is not a read is refused
/// first, then IAM authenticates the caller.
async fn authenticate_middleware(State(admin): Admin, req: Request, next: Next) -> Response {
    if refuses_marked_write(&req) {
        return AgentApiError(AdminError::Forbidden).into_response();
    }
    authenticate_request(admin.iam().as_ref(), req, next).await
}

/// A REST path holds a bare uuid, so the key has no org.
fn key(id: uuid::Uuid) -> ResourceKey {
    ResourceKey { id, org: None }
}

async fn register(State(admin): Admin, Extension(caller): Extension<Caller>, JsonBody(mut body): JsonBody<RegisterBody>) -> Answer {
    let credential = body.credential.take().map(Zeroizing::new);
    let org = parse_org_prn(&body.org)?;
    let fields = body.fields().map_err(AgentApiError)?;
    let view = admin.register(&caller, org, &body.label, fields, credential).await.map_err(AgentApiError)?;
    Ok((StatusCode::CREATED, Json(agent_json(&view))))
}

async fn list(State(admin): Admin, Extension(caller): Extension<Caller>, headers: HeaderMap, EnvelopeQuery(q): EnvelopeQuery<ListQuery>) -> Answer {
    let org = parse_org_prn(q.org.as_deref().unwrap_or_default())?;
    let archived = include_archived(q.include_archived.as_deref())?;
    let size = page_size(q.page_size.as_deref())?;
    let (items, next) = admin
        .list(&caller, read_source(&headers), org, archived, size, q.page_token.as_deref().unwrap_or_default())
        .await
        .map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(page_json(items.iter().map(agent_json).collect(), next))))
}

async fn get_agent(State(admin): Admin, Extension(caller): Extension<Caller>, headers: HeaderMap, UuidPath { id, .. }: UuidPath<AgentIdField>) -> Answer {
    let view = admin.get(&caller, read_source(&headers), key(id)).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn update(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, JsonBody(mut body): JsonBody<UpdateBody>) -> Answer {
    let credential = body.take_credential();
    let patch = body.patch().map_err(AgentApiError)?;
    let view = admin.update(&caller, key(id), body.version, patch, credential).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn set_enabled(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, JsonBody(body): JsonBody<EnabledBody>) -> Answer {
    let view = admin.set_enabled(&caller, key(id), body.enabled, body.version).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn set_credential(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, JsonBody(body): JsonBody<CredentialBody>) -> Answer {
    let view = admin.set_credential(&caller, key(id), body.version, Zeroizing::new(body.credential)).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn clear_credential(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, EnvelopeQuery(q): EnvelopeQuery<VersionQuery>) -> Answer {
    let view = admin.clear_credential(&caller, key(id), q.version).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn set_declared_framework(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, JsonBody(body): JsonBody<DeclaredFrameworkBody>) -> Answer {
    let view = admin.set_declared_framework(&caller, key(id), body.version, &body.framework).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn archive(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>) -> Answer {
    let view = admin.archive(&caller, key(id)).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&view))))
}

async fn changes(State(admin): Admin, Extension(caller): Extension<Caller>, headers: HeaderMap, UuidPath { id, .. }: UuidPath<AgentIdField>, EnvelopeQuery(q): EnvelopeQuery<PageQuery>) -> Answer {
    let size = page_size(q.page_size.as_deref())?;
    let (items, next) = admin
        .changes(&caller, read_source(&headers), key(id), size, q.page_token.as_deref().unwrap_or_default())
        .await
        .map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(page_json(items.iter().map(change_json).collect(), next))))
}
