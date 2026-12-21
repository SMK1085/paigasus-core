// SPDX-License-Identifier: Apache-2.0

//! `/v1/invitations` handlers (SMA-930, SMA-974): create, list, renew and cancel the invite of a
//! person by email, and the preview and the accept of its link.
//! Thin extract -> service call -> map. `grpc::invitations` is the twin.
//!
//! **The service authorizes, not the handler.** There is no `enforce_tenancy` gate (see
//! `application::invitations`). The JSON `state` is a lower-case key, and one `now` computes the
//! states of a whole response. The token of a link is in the body of a create and of a renew only.
//! The preview and the accept take it in the request body. The token is the permission to see the
//! preview, so those two routes need a bearer but no right on the node. The handlers rebuild the
//! `AuthnPrincipal` from the `AuthContext` that the bearer middleware attached.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, post};
use axum::{Extension, Json, Router};

use super::AppState;
use super::dto::{AcceptedDto, CreateInvitationBody, InvitationDto, InvitationQuery, IssuedLinkDto, LinkTokenBody, PreviewDto};
use super::error::ApiError;
use super::json::EnvelopeJson;
use super::path::{InvitationId, UuidPath};
use super::query::EnvelopeQuery;
use crate::adapters::auth::AuthContext;
use crate::application::error::TenancyError;
use crate::application::pagination::Page;
use paigasus_iam_core::AuthnPrincipal;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/invitations", post(create_invitation).get(list_invitations))
        .route("/v1/invitations/{id}", delete(cancel_invitation))
        .route("/v1/invitations/{id}/link", post(renew_invitation_link))
        .route("/v1/invitations/preview", post(preview_invitation))
        .route("/v1/invitations/accept", post(accept_invitation))
}

/// The caller as the service wants it. `AuthContext` holds every field of an `AuthnPrincipal`.
fn caller(ctx: AuthContext) -> AuthnPrincipal {
    AuthnPrincipal {
        principal_id: ctx.principal_id,
        kind: ctx.kind,
        status: ctx.status,
        credential: ctx.credential,
    }
}

/// `POST /v1/invitations/preview`: 200 with what the accept page shows. An unknown, used or
/// replaced token is 404, an expired one is 410. A service account or an API key is 403.
async fn preview_invitation(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, EnvelopeJson(b): EnvelopeJson<LinkTokenBody>) -> Result<Json<PreviewDto>, ApiError> {
    let preview = s.invitation_accept.preview(&caller(ctx), &b.link_token).await?;
    Ok(Json(PreviewDto::from_preview(preview)))
}

/// `POST /v1/invitations/accept`: 200 with the node of the invite. The person has the membership
/// and the role when it answers.
async fn accept_invitation(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, EnvelopeJson(b): EnvelopeJson<LinkTokenBody>) -> Result<Json<AcceptedDto>, ApiError> {
    let node = s.invitation_accept.accept(&caller(ctx), &b.link_token).await?;
    Ok(Json(AcceptedDto { node_prn: node.canonical() }))
}

/// `POST /v1/invitations`: 201 with the invitation and the token of its link.
async fn create_invitation(
    State(s): State<AppState>,
    Extension(ctx): Extension<AuthContext>,
    EnvelopeJson(b): EnvelopeJson<CreateInvitationBody>,
) -> Result<(StatusCode, Json<IssuedLinkDto>), ApiError> {
    let issued = s.invitations.create(ctx.principal_id.prn(), &b.node_prn, &b.email, &b.role_key).await?;
    Ok((StatusCode::CREATED, Json(IssuedLinkDto::from_issued(&issued, s.invitations.now()))))
}

/// `POST /v1/invitations/{id}/link`: 200 with the invitation and the token of its new link. The
/// old token stops to work. An unknown id is 404.
async fn renew_invitation_link(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<InvitationId>) -> Result<Json<IssuedLinkDto>, ApiError> {
    let issued = s.invitations.renew(ctx.principal_id.prn(), path.id).await?;
    Ok(Json(IssuedLinkDto::from_issued(&issued, s.invitations.now())))
}

/// `GET /v1/invitations?node_prn=&limit=&offset=`: 200 with the invitations of exactly this node.
async fn list_invitations(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, EnvelopeQuery(q): EnvelopeQuery<InvitationQuery>) -> Result<Json<Vec<InvitationDto>>, ApiError> {
    let node_prn = q.node_prn.filter(|v| !v.trim().is_empty()).ok_or(TenancyError::MissingRequiredField("node_prn"))?;
    let page = Page::new(q.limit, q.offset)?;
    let found = s.invitations.list(ctx.principal_id.prn(), &node_prn, page).await?;
    let now = s.invitations.now();
    Ok(Json(found.iter().map(|inv| InvitationDto::from_invitation(inv, now)).collect()))
}

/// `DELETE /v1/invitations/{id}`: 204. An unknown id, an invitation that another admin removed, or one that a person accepted first, is 404.
async fn cancel_invitation(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<InvitationId>) -> Result<StatusCode, ApiError> {
    s.invitations.cancel(ctx.principal_id.prn(), path.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
