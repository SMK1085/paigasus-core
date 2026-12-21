// SPDX-License-Identifier: Apache-2.0

//! End-to-end gRPC coverage for `InvitationService` (SMA-930, SMA-974). `tests/http_invitations.rs` is the
//! twin. Drives the real `grpc::router(AppState::new(db, &cfg), ..)` over an ephemeral
//! `TcpListener` against an ephemeral Postgres (Docker; see `tests/support/mod.rs`).

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1::invitation_service_client::InvitationServiceClient;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::user_service_client::UserServiceClient;
use paigasus_proto::paigasus::iam::v1::{
    ArchiveOrganizationRequest, CancelInvitationRequest, CreateInvitationRequest, CreateInvitationResponse, CreateOrganizationRequest, CreateUserRequest, Invitation, InvitationFailure,
    InvitationState, ListInvitationsRequest, RenewInvitationLinkRequest, RenewInvitationLinkResponse,
};
use support::{provision, provision_platform_admin, reason_of, wire};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::Code;
use tonic::transport::Channel;

async fn spawn_server(state: AppState) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state, Duration::from_secs(5)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    (addr, server)
}

fn authed<T>(msg: T, token: &str) -> tonic::Request<T> {
    let mut req = tonic::Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

struct Harness {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    server: JoinHandle<()>,
    client: InvitationServiceClient<Channel>,
    users: UserServiceClient<Channel>,
    state: AppState,
    idp: support::MockIdp,
    admin: String,
    org_prn: String,
    tenancy: TenancyServiceClient<Channel>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn harness(enforce_tenancy: bool) -> Option<Harness> {
    let (node, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    cfg.authz.enforce_tenancy = enforce_tenancy;
    let state = AppState::new(db, &cfg).await.unwrap();
    let admin = idp.bearer("grpc-invite-admin", Some("grpc-invite-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let (addr, server) = spawn_server(state.clone()).await;
    let channel = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let mut tenancy = TenancyServiceClient::new(channel.clone());
    let org = tenancy
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "grpc-invite-org".to_string(),
                name: "Invite Org".to_string(),
            },
            &admin,
        ))
        .await
        .unwrap()
        .into_inner()
        .organization
        .unwrap();
    Some(Harness {
        _node: node,
        server,
        client: InvitationServiceClient::new(channel.clone()),
        users: UserServiceClient::new(channel),
        state,
        idp,
        admin,
        org_prn: org.prn,
        tenancy,
    })
}

impl Harness {
    async fn create_full(&mut self, email: &str, token: &str) -> Result<CreateInvitationResponse, tonic::Status> {
        let req = CreateInvitationRequest {
            node_prn: self.org_prn.clone(),
            email: email.to_string(),
            role_key: "org_member".to_string(),
        };
        Ok(self.client.create_invitation(authed(req, token)).await?.into_inner())
    }

    async fn create(&mut self, email: &str, token: &str) -> Result<Invitation, tonic::Status> {
        Ok(self.create_full(email, token).await?.invitation.unwrap())
    }

    async fn renew(&mut self, id: &str, token: &str) -> Result<RenewInvitationLinkResponse, tonic::Status> {
        Ok(self.client.renew_invitation_link(authed(RenewInvitationLinkRequest { id: id.to_string() }, token)).await?.into_inner())
    }

    async fn list(&mut self, token: &str) -> Result<Vec<Invitation>, tonic::Status> {
        let req = ListInvitationsRequest {
            node_prn: self.org_prn.clone(),
            limit: 0,
            offset: 0,
        };
        Ok(self.client.list_invitations(authed(req, token)).await?.into_inner().invitations)
    }

    async fn cancel(&mut self, id: &str, token: &str) -> Result<(), tonic::Status> {
        self.client.cancel_invitation(authed(CancelInvitationRequest { id: id.to_string() }, token)).await.map(|_| ())
    }

    async fn plain_token(&self) -> String {
        let token = self.idp.bearer("grpc-invite-plain", Some("grpc-invite-plain@example.com"), "paigasus", 3600);
        provision(&self.state, &token).await;
        token
    }
}

#[tokio::test]
async fn create_renew_list_cancel_round_trip() {
    let Some(mut h) = harness(true).await else { return };
    let admin = h.admin.clone();
    let created = h.create_full("Anna@Example.com", &admin).await.unwrap();
    assert_eq!(created.link_token.len(), 43);
    let invitation = created.invitation.unwrap();
    assert_eq!(invitation.email, "Anna@Example.com");
    assert_eq!(invitation.node_prn, h.org_prn);
    assert_eq!(invitation.role_key, "org_member");
    assert_eq!(invitation.state(), InvitationState::Pending);
    assert_eq!(invitation.failure(), InvitationFailure::Unspecified);
    assert!(invitation.has_link);
    assert!(invitation.link_created_at.is_some());

    let listed = h.list(&admin).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, invitation.id);
    assert_eq!(listed[0].state(), InvitationState::Pending);
    assert!(listed[0].has_link);
    assert!(listed[0].link_created_at.is_some());

    let renewed = h.renew(&invitation.id, &admin).await.unwrap();
    assert_eq!(renewed.link_token.len(), 43);
    assert_ne!(renewed.link_token, created.link_token, "a renew gives a new token");
    let renewed_inv = renewed.invitation.unwrap();
    assert_eq!(renewed_inv.id, invitation.id);
    assert!(renewed_inv.has_link);
    assert_eq!(renewed_inv.state(), InvitationState::Pending);

    h.cancel(&invitation.id, &admin).await.unwrap();
    assert!(h.list(&admin).await.unwrap().is_empty());
}

#[tokio::test]
async fn no_bearer_is_unauthenticated() {
    let Some(mut h) = harness(true).await else { return };
    let node_prn = h.org_prn.clone();
    let create = h
        .client
        .create_invitation(tonic::Request::new(CreateInvitationRequest {
            node_prn: node_prn.clone(),
            email: "a@example.com".to_string(),
            role_key: "org_member".to_string(),
        }))
        .await
        .unwrap_err();
    assert_eq!(create.code(), Code::Unauthenticated);
    let list = h
        .client
        .list_invitations(tonic::Request::new(ListInvitationsRequest { node_prn, limit: 0, offset: 0 }))
        .await
        .unwrap_err();
    assert_eq!(list.code(), Code::Unauthenticated);
    let cancel = h
        .client
        .cancel_invitation(tonic::Request::new(CancelInvitationRequest { id: uuid::Uuid::nil().to_string() }))
        .await
        .unwrap_err();
    assert_eq!(cancel.code(), Code::Unauthenticated);
}

#[tokio::test]
async fn renew_needs_a_bearer_and_the_rights() {
    let Some(mut h) = harness(true).await else { return };
    let admin = h.admin.clone();
    let created = h.create("someone@example.com", &admin).await.unwrap();
    let no_bearer = h
        .client
        .renew_invitation_link(tonic::Request::new(RenewInvitationLinkRequest { id: created.id.clone() }))
        .await
        .unwrap_err();
    assert_eq!(no_bearer.code(), Code::Unauthenticated);
    let plain = h.plain_token().await;
    assert_eq!(h.renew(&created.id, &plain).await.unwrap_err().code(), Code::PermissionDenied);
}

async fn each_missing_permission_is_forbidden(enforce_tenancy: bool) {
    let Some(mut h) = harness(enforce_tenancy).await else { return };
    let admin = h.admin.clone();
    let created = h.create("someone@example.com", &admin).await.unwrap();
    let plain = h.plain_token().await;
    for err in [
        h.create("other@example.com", &plain).await.unwrap_err(),
        h.list(&plain).await.unwrap_err(),
        h.cancel(&created.id, &plain).await.unwrap_err(),
        h.renew(&created.id, &plain).await.unwrap_err(),
    ] {
        assert_eq!(err.code(), Code::PermissionDenied, "enforce_tenancy={enforce_tenancy}: {err:?}");
    }
    assert_eq!(h.list(&admin).await.unwrap().len(), 1);
}

#[tokio::test]
async fn each_missing_permission_is_forbidden_with_enforcement_on() {
    each_missing_permission_is_forbidden(true).await;
}

#[tokio::test]
async fn each_missing_permission_is_forbidden_with_enforcement_off() {
    each_missing_permission_is_forbidden(false).await;
}

#[tokio::test]
async fn an_archived_node_is_forbidden() {
    let Some(mut h) = harness(true).await else { return };
    let admin = h.admin.clone();
    let created = h.create("archived@example.com", &admin).await.unwrap();
    let prn = h.org_prn.clone();
    h.tenancy.archive_organization(authed(ArchiveOrganizationRequest { prn }, &admin)).await.unwrap();
    assert_eq!(h.create("late@example.com", &admin).await.unwrap_err().code(), Code::PermissionDenied);
    assert_eq!(h.cancel(&created.id, &admin).await.unwrap_err().code(), Code::PermissionDenied);
}

#[tokio::test]
async fn an_unknown_invite_is_not_found() {
    let Some(mut h) = harness(true).await else { return };
    let admin = h.admin.clone();
    let err = h.cancel(&uuid::Uuid::from_u128(0xabc).to_string(), &admin).await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
    let err = h.renew(&uuid::Uuid::from_u128(0xabc).to_string(), &admin).await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
    let err = h.cancel("not-a-uuid", &admin).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = h.renew("not-a-uuid", &admin).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
}

/// A person who already has an account gets an invite too: a create answers the same for every email.
#[tokio::test]
async fn a_known_email_gets_an_invite() {
    let Some(mut h) = harness(true).await else { return };
    let admin = h.admin.clone();
    h.users
        .create_user(authed(
            CreateUserRequest {
                email: "taken@example.com".to_string(),
                display_name: "Taken".to_string(),
                locale: String::new(),
                timezone: String::new(),
            },
            &admin,
        ))
        .await
        .unwrap();
    let created = h.create_full("TAKEN@example.com", &admin).await.unwrap();
    assert_eq!(created.link_token.len(), 43);
    let listed = h.list(&admin).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state(), InvitationState::Pending, "an account with the email does not change the state");
}

#[tokio::test]
async fn the_error_reasons_are_on_the_wire() {
    let Some(mut h) = harness(true).await else { return };
    let admin = h.admin.clone();
    h.create("twice@example.com", &admin).await.unwrap();
    let err = h.create("Twice@example.com", &admin).await.unwrap_err();
    assert_eq!(err.code(), Code::AlreadyExists);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationAlreadyExists));

    let err = h.create("a b@example.com", &admin).await.unwrap_err();
    assert_eq!(reason_of(&err), wire(ErrorReason::InvalidEmail));
}
