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
use paigasus_proto::paigasus::iam::v1::{CancelInvitationRequest, CancelInvitationResponse, CreateInvitationRequest, CreateInvitationResponse, ListInvitationsRequest, ListInvitationsResponse};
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
            let view = self.state.invitations.create(&actor, &req.node_prn, &req.email, &req.role_key).await.map_err(convert::status_to_grpc)?;
            let now = self.state.invitations.now();
            Ok(Response::new(CreateInvitationResponse {
                invitation: Some(convert::to_proto_invitation(&view, now)),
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
            let views = self.state.invitations.list(&actor, &req.node_prn, page).await.map_err(convert::status_to_grpc)?;
            let now = self.state.invitations.now();
            Ok(Response::new(ListInvitationsResponse {
                invitations: views.iter().map(|v| convert::to_proto_invitation(v, now)).collect(),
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
}
