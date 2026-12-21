// SPDX-License-Identifier: Apache-2.0

//! `InvitationGrpc`: the `InvitationService` gRPC server (SMA-930), a thin adapter over
//! `AppState.invitations`. It parses the wire request, calls the service and projects the answer.
//!
//! **The service authorizes, not this adapter.** There is no `enforce_tenancy` gate: with that
//! toggle off, an adapter-level check would not run, and any caller could invite a person into
//! any node. The three RPCs are bearer-required (`InvitationService` is not on the `:path`
//! exemption list of `grpc::authn`). The wire state of a response is computed with one `now`.

use std::time::Instant;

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

    async fn preview_invitation(&self, _request: Request<PreviewInvitationRequest>) -> Result<Response<PreviewInvitationResponse>, Status> {
        Err(Status::unimplemented("SMA-974"))
    }

    async fn accept_invitation(&self, _request: Request<AcceptInvitationRequest>) -> Result<Response<AcceptInvitationResponse>, Status> {
        Err(Status::unimplemented("SMA-974"))
    }
}
