// SPDX-License-Identifier: Apache-2.0

//! `/v1/invitations` handlers (SMA-930): create, list and cancel the invite of a person by email.
//! Thin extract -> service call -> map. `grpc::invitations` is the twin.
//!
//! **The service authorizes, not the handler.** There is no `enforce_tenancy` gate (see
//! `application::invitations`). The JSON `state` and `failure` are lower-case keys, and one `now`
//! computes the states of a whole response.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, post};
use axum::{Extension, Json, Router};

use super::AppState;
use super::dto::{CreateInvitationBody, InvitationDto, InvitationQuery};
use super::error::ApiError;
use super::json::EnvelopeJson;
use super::path::{InvitationId, UuidPath};
use super::query::EnvelopeQuery;
use crate::adapters::auth::AuthContext;
use crate::application::error::TenancyError;
use crate::application::pagination::Page;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/invitations", post(create_invitation).get(list_invitations))
        .route("/v1/invitations/{id}", delete(cancel_invitation))
}

/// `POST /v1/invitations`: 201 with the invitation.
async fn create_invitation(
    State(s): State<AppState>,
    Extension(ctx): Extension<AuthContext>,
    EnvelopeJson(b): EnvelopeJson<CreateInvitationBody>,
) -> Result<(StatusCode, Json<InvitationDto>), ApiError> {
    let view = s.invitations.create(ctx.principal_id.prn(), &b.node_prn, &b.email, &b.role_key).await?;
    Ok((StatusCode::CREATED, Json(InvitationDto::from_view(&view, s.invitations.now()))))
}

/// `GET /v1/invitations?node_prn=&limit=&offset=`: 200 with the invitations of exactly this node.
async fn list_invitations(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, EnvelopeQuery(q): EnvelopeQuery<InvitationQuery>) -> Result<Json<Vec<InvitationDto>>, ApiError> {
    let node_prn = q.node_prn.filter(|v| !v.trim().is_empty()).ok_or(TenancyError::MissingRequiredField("node_prn"))?;
    let page = Page::new(q.limit, q.offset)?;
    let views = s.invitations.list(ctx.principal_id.prn(), &node_prn, page).await?;
    let now = s.invitations.now();
    Ok(Json(views.iter().map(|v| InvitationDto::from_view(v, now)).collect()))
}

/// `DELETE /v1/invitations/{id}`: 204. An unknown id, or an invitation that a login took first, is 404.
async fn cancel_invitation(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<InvitationId>) -> Result<StatusCode, ApiError> {
    s.invitations.cancel(ctx.principal_id.prn(), path.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
