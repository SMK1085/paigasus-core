// SPDX-License-Identifier: Apache-2.0

//! `InvitationGrpc`: the `InvitationService` gRPC server (SMA-930), a thin adapter over
//! `AppState.invitations`. It parses the wire request, calls the service and projects the answer.
//!
//! **The service authorizes, not this adapter.** There is no `enforce_tenancy` gate: with that
//! toggle off, an adapter-level check would not run, and any caller could invite a person into
//! any node. The three RPCs are bearer-required (`InvitationService` is not on the `:path`
//! exemption list of `grpc::authn`). The preview and the accept (SMA-974) need a bearer and no right
//! on the node: the token of the link is the permission. They rebuild the `AuthnPrincipal` from the
//! `AuthContext`. The wire state of a response is computed with one `now`.

use std::time::Instant;

use paigasus_iam_core::AuthnPrincipal;
use paigasus_observability::record_grpc;
use paigasus_proto::paigasus::iam::v1::invitation_service_server::InvitationService;
use paigasus_proto::paigasus::iam::v1::{
    AcceptInvitationRequest, AcceptInvitationResponse, CancelInvitationRequest, CancelInvitationResponse, CreateInvitationRequest, CreateInvitationResponse, ListInvitationsRequest,
    ListInvitationsResponse, PreviewInvitationRequest, PreviewInvitationResponse, RenewInvitationLinkRequest, RenewInvitationLinkResponse,
};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::convert;
use crate::adapters::auth::AuthContext;
use crate::adapters::http::AppState;
use crate::application::error::TenancyError;

/// The `InvitationService` gRPC server, a thin adapter over `AppState.invitations`.
pub struct InvitationGrpc {
    state: AppState,
}

impl InvitationGrpc {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

fn actor_context<T>(request: &Request<T>) -> Result<AuthContext, Status> {
    request.extensions().get::<AuthContext>().cloned().ok_or_else(convert::missing_auth_context)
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

#[tonic::async_trait]
impl InvitationService for InvitationGrpc {
    async fn create_invitation(&self, request: Request<CreateInvitationRequest>) -> Result<Response<CreateInvitationResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<CreateInvitationResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let issued = self.state.invitations.create(&actor, &req.node_prn, &req.email, &req.role_key).await.map_err(convert::status_to_grpc)?;
            let now = self.state.invitations.now();
            Ok(Response::new(CreateInvitationResponse {
                invitation: Some(convert::to_proto_invitation(&issued.invitation, now)),
                link_token: issued.token.as_str().to_string(),
            }))
        }
        .await;
        record_grpc("Invitation", "CreateInvitation", started, &result);
        result
    }

    async fn list_invitations(&self, request: Request<ListInvitationsRequest>) -> Result<Response<ListInvitationsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<ListInvitationsResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let page = convert::to_page(req.limit, req.offset).map_err(convert::status_to_grpc)?;
            let found = self.state.invitations.list(&actor, &req.node_prn, page).await.map_err(convert::status_to_grpc)?;
            let now = self.state.invitations.now();
            Ok(Response::new(ListInvitationsResponse {
                invitations: found.iter().map(|inv| convert::to_proto_invitation(inv, now)).collect(),
            }))
        }
        .await;
        record_grpc("Invitation", "ListInvitations", started, &result);
        result
    }

    async fn cancel_invitation(&self, request: Request<CancelInvitationRequest>) -> Result<Response<CancelInvitationResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<CancelInvitationResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let id = Uuid::parse_str(&req.id).map_err(|_| convert::status_to_grpc(TenancyError::InvalidUuid("invitation_id")))?;
            self.state.invitations.cancel(&actor, id).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(CancelInvitationResponse {}))
        }
        .await;
        record_grpc("Invitation", "CancelInvitation", started, &result);
        result
    }

    async fn renew_invitation_link(&self, request: Request<RenewInvitationLinkRequest>) -> Result<Response<RenewInvitationLinkResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<RenewInvitationLinkResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let id = Uuid::parse_str(&req.id).map_err(|_| convert::status_to_grpc(TenancyError::InvalidUuid("invitation_id")))?;
            let issued = self.state.invitations.renew(&actor, id).await.map_err(convert::status_to_grpc)?;
            let now = self.state.invitations.now();
            Ok(Response::new(RenewInvitationLinkResponse {
                invitation: Some(convert::to_proto_invitation(&issued.invitation, now)),
                link_token: issued.token.as_str().to_string(),
            }))
        }
        .await;
        record_grpc("Invitation", "RenewInvitationLink", started, &result);
        result
    }

    async fn preview_invitation(&self, request: Request<PreviewInvitationRequest>) -> Result<Response<PreviewInvitationResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<PreviewInvitationResponse>, Status> = async {
            let caller = caller(actor_context(&request)?);
            let req = request.into_inner();
            let preview = self.state.invitation_accept.preview(&caller, &req.link_token).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(PreviewInvitationResponse {
                node_prn: preview.node.canonical(),
                node_name: preview.node_name,
                org_name: preview.org_name.unwrap_or_default(),
                role_key: preview.role_key,
                inviter_name: preview.inviter_name.unwrap_or_default(),
                email: preview.email.as_str().to_string(),
                expires_at: Some(convert::ts(preview.expires_at)),
                email_matches: preview.email_matches,
            }))
        }
        .await;
        record_grpc("Invitation", "PreviewInvitation", started, &result);
        result
    }

    async fn accept_invitation(&self, request: Request<AcceptInvitationRequest>) -> Result<Response<AcceptInvitationResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<AcceptInvitationResponse>, Status> = async {
            let caller = caller(actor_context(&request)?);
            let req = request.into_inner();
            let node = self.state.invitation_accept.accept(&caller, &req.link_token).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(AcceptInvitationResponse { node_prn: node.canonical() }))
        }
        .await;
        record_grpc("Invitation", "AcceptInvitation", started, &result);
        result
    }
}
