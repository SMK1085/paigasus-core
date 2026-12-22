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
use paigasus_proto::paigasus::iam::v1::list_memberships_request::Filter;
use paigasus_proto::paigasus::iam::v1::service_account_service_client::ServiceAccountServiceClient;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::user_service_client::UserServiceClient;
use paigasus_proto::paigasus::iam::v1::{AcceptInvitationRequest, AcceptInvitationResponse, CreateServiceAccountRequest, IssueApiKeyRequest};
use paigasus_proto::paigasus::iam::v1::{
    ArchiveOrganizationRequest, CancelInvitationRequest, CreateInvitationRequest, CreateInvitationResponse, CreateOrganizationRequest, CreateUserRequest, Invitation, InvitationFailure,
    InvitationState, ListInvitationsRequest, ListMembershipsRequest, PreviewInvitationRequest, PreviewInvitationResponse, RenewInvitationLinkRequest, RenewInvitationLinkResponse,
};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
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
    channel: Channel,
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
        users: UserServiceClient::new(channel.clone()),
        state,
        idp,
        admin,
        org_prn: org.prn,
        tenancy,
        channel,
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

    /// An invite with `role_key` on the org. Returns the id and the link token.
    async fn invite(&mut self, email: &str, role_key: &str) -> (String, String) {
        let admin = self.admin.clone();
        let req = CreateInvitationRequest {
            node_prn: self.org_prn.clone(),
            email: email.to_string(),
            role_key: role_key.to_string(),
        };
        let made = self.client.create_invitation(authed(req, &admin)).await.unwrap().into_inner();
        (made.invitation.unwrap().id, made.link_token)
    }

    async fn preview(&mut self, link_token: &str, bearer: &str) -> Result<PreviewInvitationResponse, tonic::Status> {
        Ok(self
            .client
            .preview_invitation(authed(PreviewInvitationRequest { link_token: link_token.to_string() }, bearer))
            .await?
            .into_inner())
    }

    async fn accept(&mut self, link_token: &str, bearer: &str) -> Result<AcceptInvitationResponse, tonic::Status> {
        Ok(self
            .client
            .accept_invitation(authed(AcceptInvitationRequest { link_token: link_token.to_string() }, bearer))
            .await?
            .into_inner())
    }

    /// A user with the token email `email`, provisioned.
    async fn person(&self, sub: &str, email: &str) -> String {
        let token = self.idp.bearer(sub, Some(email), "paigasus", 3600);
        provision(&self.state, &token).await;
        token
    }

    /// The API key of a new service account of the org.
    async fn api_key(&self) -> String {
        let mut sa = ServiceAccountServiceClient::new(self.channel.clone());
        let created = sa
            .create_service_account(authed(
                CreateServiceAccountRequest {
                    owner_prn: self.org_prn.clone(),
                    name: "invite-bot".to_string(),
                },
                &self.admin,
            ))
            .await
            .unwrap()
            .into_inner()
            .service_account
            .unwrap();
        let issued = sa
            .issue_api_key(authed(
                IssueApiKeyRequest {
                    service_account_prn: created.prn,
                    scope_prn: self.org_prn.clone(),
                    expires_at: None,
                    scope_actions: Vec::new(),
                    scope_roles: Vec::new(),
                },
                &self.admin,
            ))
            .await
            .unwrap()
            .into_inner();
        issued.token
    }

    async fn text(&self, sql: &str) -> String {
        let row = self.state.db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_string())).await.unwrap().unwrap();
        row.try_get_by_index::<String>(0).unwrap()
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

#[tokio::test]
async fn preview_and_accept_need_a_bearer() {
    let Some(mut h) = harness(true).await else { return };
    let err = h
        .client
        .preview_invitation(tonic::Request::new(PreviewInvitationRequest { link_token: "x".to_string() }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::Unauthenticated);
    let err = h
        .client
        .accept_invitation(tonic::Request::new(AcceptInvitationRequest { link_token: "x".to_string() }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::Unauthenticated);
}

/// Only a human user may preview or accept. An API key gets PERMISSION_DENIED, and the invite stays.
#[tokio::test]
async fn a_service_account_and_an_api_key_get_forbidden() {
    let Some(mut h) = harness(true).await else { return };
    let (_, token) = h.invite("anna@example.com", "org_member").await;
    let key = h.api_key().await;
    let err = h.preview(&token, &key).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    assert_eq!(reason_of(&err), wire(ErrorReason::Forbidden));
    let err = h.accept(&token, &key).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    assert_eq!(reason_of(&err), wire(ErrorReason::Forbidden));
    let admin = h.admin.clone();
    assert_eq!(h.list(&admin).await.unwrap().len(), 1);
}

/// Authentication refuses a disabled user before a handler runs. The invite stays.
#[tokio::test]
async fn a_disabled_user_is_refused_before_the_handlers() {
    let Some(mut h) = harness(true).await else { return };
    let (_, token) = h.invite("dora@example.com", "org_member").await;
    let dora = h.idp.bearer("dora-sub", Some("dora@example.com"), "paigasus", 3600);
    let prn = provision(&h.state, &dora).await;
    let id = support::principal_uuid(&prn);
    h.state
        .db
        .execute_raw(Statement::from_string(DbBackend::Postgres, format!("UPDATE principal SET status = 'disabled' WHERE id = '{id}'")))
        .await
        .unwrap();
    let err = h.preview(&token, &dora).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    assert_eq!(reason_of(&err), wire(ErrorReason::PrincipalInactive));
    let err = h.accept(&token, &dora).await.unwrap_err();
    assert_eq!(reason_of(&err), wire(ErrorReason::PrincipalInactive));
    let admin = h.admin.clone();
    assert_eq!(h.list(&admin).await.unwrap().len(), 1);
}

#[tokio::test]
async fn preview_then_accept_round_trip() {
    let Some(mut h) = harness(true).await else { return };
    let (_, token) = h.invite("Anna@Example.com", "org_member").await;
    let anna = h.person("anna-sub", "anna@example.com").await;
    let preview = h.preview(&token, &anna).await.unwrap();
    assert_eq!(preview.node_prn, h.org_prn);
    assert_eq!(preview.node_name, "Invite Org");
    assert_eq!(preview.org_name, "");
    assert_eq!(preview.role_key, "org_member");
    assert_eq!(preview.email, "Anna@Example.com");
    assert!(preview.email_matches);
    assert!(preview.expires_at.is_some());
    assert!(!preview.inviter_name.is_empty());
    let admin = h.admin.clone();
    assert_eq!(h.list(&admin).await.unwrap().len(), 1, "a preview changes nothing");

    let accepted = h.accept(&token, &anna).await.unwrap();
    assert_eq!(accepted.node_prn, h.org_prn);
    assert!(h.list(&admin).await.unwrap().is_empty());
    let err = h.accept(&token, &anna).await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
}

#[tokio::test]
async fn a_preview_for_the_wrong_person_says_email_matches_false() {
    let Some(mut h) = harness(true).await else { return };
    let (_, token) = h.invite("anna@example.com", "org_member").await;
    let bob = h.person("bob-sub", "bob@example.com").await;
    assert!(!h.preview(&token, &bob).await.unwrap().email_matches);
}

#[tokio::test]
async fn the_reasons_are_on_the_wire() {
    let Some(mut h) = harness(true).await else { return };
    let anna = h.person("anna-sub", "anna@example.com").await;

    let err = h.preview("short", &anna).await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationInvalid));
    let err = h.accept(&"A".repeat(43), &anna).await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);

    let (_, other) = h.invite("someone-else@example.com", "org_member").await;
    let err = h.accept(&other, &anna).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationEmailMismatch));

    let (id, token) = h.invite("anna@example.com", "org_member").await;
    h.state
        .db
        .execute_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("UPDATE invitation SET expires_at = now() - interval '1 day' WHERE id = '{id}'"),
        ))
        .await
        .unwrap();
    let err = h.accept(&token, &anna).await.unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationExpired));
    assert_eq!(h.preview(&token, &anna).await.unwrap_err().code(), Code::FailedPrecondition);

    let (_, fresh) = h.invite("anna2@example.com", "org_member").await;
    let anna2 = h.person("anna2-sub", "anna2@example.com").await;
    let (prn, admin) = (h.org_prn.clone(), h.admin.clone());
    h.tenancy.archive_organization(authed(ArchiveOrganizationRequest { prn }, &admin)).await.unwrap();
    let err = h.accept(&fresh, &anna2).await.unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationNodeArchived));
}

/// The person of an `org_admin` invite is authorized on the very next request. The first request
/// warms the policy snapshot, so only the generation bump can change the answer.
#[tokio::test]
async fn the_next_request_of_the_person_is_authorized() {
    let Some(mut h) = harness(true).await else { return };
    let (_, token) = h.invite("carla@example.com", "org_admin").await;
    let carla = h.person("carla-sub", "carla@example.com").await;
    let mut memberships = TenancyServiceClient::new(h.channel.clone());
    let list = |bearer: &str, node_prn: &str| {
        authed(
            ListMembershipsRequest {
                filter: Some(Filter::NodePrn(node_prn.to_string())),
                limit: 0,
                offset: 0,
                principal_kind: 0,
            },
            bearer,
        )
    };
    let err = memberships.list_memberships(list(&carla, &h.org_prn)).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied, "before the accept");
    h.accept(&token, &carla).await.unwrap();
    memberships.list_memberships(list(&carla, &h.org_prn)).await.expect("after the accept");
}

/// No log line and no audit record or event holds the token or its hash.
#[tokio::test]
async fn the_token_is_not_in_any_log_line_or_audit_record() {
    let Some(mut h) = harness(true).await else { return };
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (id, created_token) = h.invite("anna@example.com", "org_member").await;
    let admin = h.admin.clone();
    let token = h.renew(&id, &admin).await.unwrap().link_token;
    let anna = h.person("anna-sub", "anna@example.com").await;
    let bob = h.person("bob-sub", "bob@example.com").await;
    let hash_hex = h.text(&format!("SELECT encode(link_hash, 'hex') FROM invitation WHERE id = '{id}'")).await;
    assert!(!hash_hex.is_empty());

    h.preview(&token, &anna).await.unwrap();
    assert_eq!(h.accept(&token, &bob).await.unwrap_err().code(), Code::PermissionDenied);
    h.accept(&token, &anna).await.unwrap();

    let log_text = logs.text();
    assert!(!log_text.is_empty(), "the log capture recorded nothing, so the absence of the token proves nothing");
    let audit = h.text("SELECT coalesce(string_agg(row_to_json(a)::text, E'\\n'), '') FROM audit_log a").await;
    let events = h.text("SELECT coalesce(string_agg(row_to_json(e)::text, E'\\n'), '') FROM event_outbox e").await;
    assert!(audit.contains("AcceptInvitation") || audit.contains("invitation"), "the audit rows exist: {audit}");
    for (what, text) in [("log", &log_text), ("audit_log", &audit), ("event_outbox", &events)] {
        for secret in [&token, &created_token, &hash_hex] {
            assert!(!text.contains(secret.as_str()), "the {what} holds a secret");
        }
    }
}

/// The token claim decides, not the stored email: the wire shows both refusals (SMA-974, rule A).
#[tokio::test]
async fn the_claims_of_the_token_decide_the_email_rules() {
    let Some(mut h) = harness(true).await else { return };
    let (_, token) = h.invite("dora@example.com", "org_member").await;
    let _ = h.person("dora-sub", "dora@example.com").await;

    let unverified = h.idp.bearer_with("dora-sub", Some("dora@example.com"), "paigasus", 3600, serde_json::json!({"email_verified": false}));
    let err = h.accept(&token, &unverified).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationEmailNotVerified));

    let other_claim = h.idp.bearer_with("dora-sub", Some("other@example.com"), "paigasus", 3600, serde_json::json!({"email_verified": true}));
    let err = h.accept(&token, &other_claim).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied);
    assert_eq!(reason_of(&err), wire(ErrorReason::InvitationEmailMismatch));

    let ok = h.idp.bearer_with("dora-sub", Some("dora@example.com"), "paigasus", 3600, serde_json::json!({"email_verified": true}));
    h.accept(&token, &ok).await.unwrap();
}
