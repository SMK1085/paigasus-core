// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the agent API (SMA-852 spec §6.5). Each handler calls `AgentAdmin`, which
//! owns the authorization and the rules. This module authenticates the caller (the code of
//! ingress, not a copy) and maps the request and the answer.
//!
//! The order of a call: the agent marker check and the authentication (a middleware, before any
//! registry read), the path
//! segment, the body, then `AgentAdmin`.

pub mod dto;
pub mod error;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::StatusCode;
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use paigasus_agent_host_core::ids::PrincipalId;
use serde_json::Value;

use self::dto::{BindBody, CreateBody, JsonBody, ListQuery, PageQuery, UpdateBody, agent_json, inbox_json, include_archived, page_json, page_size, parse_org_prn};
use self::error::AgentApiError;
use super::auth::{authenticate_request, refuses_marked_write};
use super::path::{AgentIdField, InboxIdField, UuidPath};
use super::query::EnvelopeQuery;
use crate::application::agents::{AdminError, AgentAdmin, ResourceKey};
use crate::application::auth::Caller;

/// The largest body of the agent API. The instructions are at most 32 KiB, and JSON escaping can
/// grow them.
const MAX_BODY_BYTES: usize = 256 * 1024;

type Admin = State<Arc<AgentAdmin>>;
type Answer = Result<(StatusCode, Json<Value>), AgentApiError>;

/// The routes of the agent API. `admin.iam()` authenticates the caller.
pub fn agent_routes(admin: Arc<AgentAdmin>) -> Router {
    Router::new()
        .route("/v1/agents", post(create).get(list))
        .route("/v1/agents/{agent}", get(get_agent).patch(update).delete(archive))
        .route("/v1/agents/{agent}/inboxes", post(bind).get(list_inboxes))
        .route("/v1/inboxes/{inbox}", get(get_inbox))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(admin.clone())
        .route_layer(from_fn_with_state(admin, authenticate_middleware))
}

/// Authenticate through IAM and put the [`Caller`] in the request extensions. It runs before any
/// extractor of the handler, so an unauthenticated call reads nothing. A marked request that is
/// not a read is refused first, as it needs no token check.
async fn authenticate_middleware(State(admin): Admin, req: Request, next: Next) -> Response {
    if refuses_marked_write(&req) {
        return AgentApiError(AdminError::Forbidden).into_response();
    }
    authenticate_request(admin.iam().as_ref(), req, next).await
}

/// A row that the path names. A REST path holds a bare uuid, so the key has no org.
fn key(id: uuid::Uuid) -> ResourceKey {
    ResourceKey { id, org: None }
}

async fn create(State(admin): Admin, Extension(caller): Extension<Caller>, JsonBody(body): JsonBody<CreateBody>) -> Answer {
    let org = parse_org_prn(&body.org)?;
    let record = admin.create(&caller, org, body.write().map_err(AgentApiError)?).await.map_err(AgentApiError)?;
    Ok((StatusCode::CREATED, Json(agent_json(&record))))
}

async fn list(State(admin): Admin, Extension(caller): Extension<Caller>, EnvelopeQuery(q): EnvelopeQuery<ListQuery>) -> Answer {
    let org = parse_org_prn(q.org.as_deref().unwrap_or_default())?;
    let archived = include_archived(q.include_archived.as_deref())?;
    let size = page_size(q.page_size.as_deref())?;
    let (items, next) = admin.list(&caller, org, archived, size, q.page_token.as_deref().unwrap_or_default()).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(page_json(items.iter().map(agent_json).collect(), next))))
}

async fn get_agent(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>) -> Answer {
    let record = admin.get(&caller, key(id)).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&record))))
}

async fn update(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, JsonBody(body): JsonBody<UpdateBody>) -> Answer {
    let record = admin.update(&caller, key(id), body.version, body.write().map_err(AgentApiError)?).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&record))))
}

async fn archive(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>) -> Answer {
    let record = admin.archive(&caller, key(id)).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(agent_json(&record))))
}

async fn bind(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, JsonBody(body): JsonBody<BindBody>) -> Answer {
    let principal = PrincipalId::parse(&body.principal).map_err(|_| AgentApiError(AdminError::InvalidField("principal")))?;
    let record = admin.create_inbox(&caller, key(id), principal).await.map_err(AgentApiError)?;
    Ok((StatusCode::CREATED, Json(inbox_json(&record))))
}

async fn list_inboxes(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<AgentIdField>, EnvelopeQuery(q): EnvelopeQuery<PageQuery>) -> Answer {
    let size = page_size(q.page_size.as_deref())?;
    let (items, next) = admin.list_inboxes(&caller, key(id), size, q.page_token.as_deref().unwrap_or_default()).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(page_json(items.iter().map(inbox_json).collect(), next))))
}

async fn get_inbox(State(admin): Admin, Extension(caller): Extension<Caller>, UuidPath { id, .. }: UuidPath<InboxIdField>) -> Answer {
    let record = admin.get_inbox(&caller, key(id)).await.map_err(AgentApiError)?;
    Ok((StatusCode::OK, Json(inbox_json(&record))))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Method;

    use super::*;

    fn request(method: Method, marker: Option<&str>) -> Request {
        let mut req = Request::builder().method(method).uri("/v1/agents");
        if let Some(value) = marker {
            req = req.header("paigasus-agent-egress", value);
        }
        req.body(Body::empty()).unwrap()
    }

    #[test]
    fn a_marked_request_is_refused_unless_it_is_a_read() {
        for marker in ["1", ""] {
            for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::OPTIONS] {
                assert!(refuses_marked_write(&request(method.clone(), Some(marker))), "{method} {marker:?}");
            }
            for method in [Method::GET, Method::HEAD] {
                assert!(!refuses_marked_write(&request(method.clone(), Some(marker))), "{method} {marker:?}");
            }
        }
    }

    #[test]
    fn an_unmarked_request_is_never_refused_by_the_marker_check() {
        for method in [Method::GET, Method::POST, Method::PATCH, Method::DELETE] {
            assert!(!refuses_marked_write(&request(method.clone(), None)), "{method}");
        }
    }
}
