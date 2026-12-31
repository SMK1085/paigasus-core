// SPDX-License-Identifier: Apache-2.0

//! End-to-end gRPC coverage for `AuthorizationService` (SMA-444 Task 19): `IsAuthorized`'s
//! self-query default-deny and its self/admin exposure rule's `PermissionDenied` (nothing
//! leaked) on an unauthorized non-self query; the role-grant grant -> list -> revoke
//! lifecycle; `PutPolicy` forbidden for a non-admin; and, for a seeded platform_admin actor,
//! the `PutPolicy` -> `ListPolicies` -> `DeletePolicy` round trip for a non-system policy
//! (asserting `convert::to_proto_policy`'s field mapping) plus `DeletePolicy`'s
//! `FailedPrecondition` on a `system == true` starter policy. Mirrors `tests/http_authz.rs`'s
//! scenarios (same shared `Authorize::decide_gated` rule, SMA-444 Task 19 brief — the two
//! transports must never diverge) and `tests/grpc_tenancy.rs`'s harness: the real
//! `grpc::router(AppState::new(db, &cfg), ..)` over an ephemeral `TcpListener`, against an
//! ephemeral Postgres (Docker) + the HTTPS mock IdP.
//!
//! Every `AuthorizationService` RPC is bearer-enforced (Task 12, D14) — each request carries
//! an `authorization: Bearer <token>` metadata entry via the [`authed`] wrapper. Getting a
//! principal's own PRN (`self_principal_prn`) and seeding the bootstrap `platform_admin`
//! grant delegate to `support::provision`/`support::seed_platform_admin` (SMA-444 Task 20):
//! `provision` resolves directly through `state.authn` rather than by driving
//! `TenancyService.ListOrganizations` (that RPC is itself enforced now, so its own status
//! would depend on a grant that doesn't exist yet at that point).

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::{audit_log, event_outbox};
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::authz::engine::DEFAULT_DENY_MARKER;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::authz::roles::FORBID_ARCHIVED_WRITES_ID;
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::{
    CreateOrganizationRequest, DeletePolicyRequest, GrantRoleRequest, IsAuthorizedRequest, ListPoliciesRequest, ListRoleGrantsRequest, Policy, PrincipalKind as ProtoPrincipalKind, PutPolicyRequest,
    RevokeRoleRequest,
};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::Code;
use tonic::transport::Channel;
use uuid::Uuid;

/// Spawns the full `grpc::router` (health + tenancy + authn + authorization, all wrapped by
/// the bearer layer) on an ephemeral port; `abort()` the returned handle when the test
/// finishes.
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

async fn channel(addr: SocketAddr) -> Channel {
    tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap()
}

/// Builds a `tonic::Request` carrying an `authorization: Bearer <token>` metadata entry.
fn authed<T>(msg: T, token: &str) -> tonic::Request<T> {
    let mut req = tonic::Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

#[tokio::test]
async fn is_authorized_self_query_over_grpc_returns_a_default_deny_decision_for_an_ungranted_principal() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("grpc-authz-alice", Some("grpc-authz-alice@example.com"), "paigasus", 3600);
    let principal_prn = support::provision(&state, &token).await;
    let (addr, server) = spawn_server(state).await;
    let ch = channel(addr).await;

    let mut authz = AuthorizationServiceClient::new(ch);
    let resp = authz
        .is_authorized(authed(
            IsAuthorizedRequest {
                principal_prn: principal_prn.clone(),
                action: "ListOrganizations".to_string(),
                resource_prn: root_prn().canonical(),
                context: Default::default(),
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner();

    assert!(!resp.allowed);
    assert_eq!(resp.reason, "denied");
    assert_eq!(resp.determining_policies, vec![DEFAULT_DENY_MARKER.to_string()]);

    server.abort();
}

/// SMA-446 Unit 5 (Task A11): a completed `IsAuthorized` call records
/// `iam_grpc_requests_total{service="Authorization",method="IsAuthorized",grpc_status="ok"}`
/// via `paigasus_observability::record_grpc`.
#[tokio::test]
async fn is_authorized_over_grpc_records_iam_grpc_requests_total() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("grpc-authz-metrics", Some("grpc-authz-metrics@example.com"), "paigasus", 3600);
    let principal_prn = support::provision(&state, &token).await;
    let (addr, server) = spawn_server(state).await;
    let ch = channel(addr).await;

    let handle = paigasus_observability::init("test-iam-grpc-authz-metrics");

    let mut authz = AuthorizationServiceClient::new(ch);
    authz
        .is_authorized(authed(
            IsAuthorizedRequest {
                principal_prn: principal_prn.clone(),
                action: "ListOrganizations".to_string(),
                resource_prn: root_prn().canonical(),
                context: Default::default(),
            },
            &token,
        ))
        .await
        .unwrap();

    let out = handle.render();
    assert!(out.contains("iam_grpc_requests_total"), "expected iam_grpc_requests_total in:\n{out}");
    assert!(out.contains(r#"service="Authorization""#), "expected service=\"Authorization\" label in:\n{out}");
    assert!(out.contains(r#"method="IsAuthorized""#), "expected method=\"IsAuthorized\" label in:\n{out}");
    assert!(out.contains("iam_grpc_request_duration_seconds"), "expected the duration histogram in:\n{out}");

    server.abort();
}

#[tokio::test]
async fn is_authorized_non_self_query_by_an_unauthorized_actor_over_grpc_is_permission_denied_with_nothing_leaked() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let actor_token = idp.bearer("grpc-authz-bob", Some("grpc-authz-bob@example.com"), "paigasus", 3600);
    let other_token = idp.bearer("grpc-authz-carol", Some("grpc-authz-carol@example.com"), "paigasus", 3600);
    support::provision(&state, &actor_token).await;
    let other_prn = support::provision(&state, &other_token).await;
    let (addr, server) = spawn_server(state).await;
    let ch = channel(addr).await;

    let mut authz = AuthorizationServiceClient::new(ch);
    let err = authz
        .is_authorized(authed(
            IsAuthorizedRequest {
                principal_prn: other_prn,
                action: "ListOrganizations".to_string(),
                resource_prn: root_prn().canonical(),
                context: Default::default(),
            },
            &actor_token,
        ))
        .await
        .unwrap_err();

    // A trailers-only `PermissionDenied` — the 403-equivalent gRPC code — with the stable
    // `forbidden` reason carried in `ErrorInfo` and NOTHING else: no `allowed` bit, no
    // `determining_policies` for the probed principal ever reached the wire (there is no
    // response message on an error status at all).
    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    // SMA-504: the code is no longer in the message. Read it from ErrorInfo instead — asserting
    // the reason, not a prefix, is what the wire change actually moved.
    let details = tonic_types::StatusExt::get_error_details(&err);
    let info = details.error_info().expect("every IAM status carries ErrorInfo");
    assert_eq!(info.reason, "forbidden", "unexpected reason: {info:?}");
    assert_eq!(info.domain, *paigasus_proto::error::IAM_DOMAIN);

    server.abort();
}

#[tokio::test]
async fn grant_list_revoke_role_grant_lifecycle_over_grpc() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let ch = channel(addr).await;

    let admin_token = idp.bearer("grpc-authz-admin", Some("grpc-authz-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_platform_admin(&state, &admin_prn).await;

    let member_token = idp.bearer("grpc-authz-member", Some("grpc-authz-member@example.com"), "paigasus", 3600);
    let member_prn = support::provision(&state, &member_token).await;

    let mut authz = AuthorizationServiceClient::new(ch);

    // Grant: platform_admin at Root can grant anywhere, including Root itself.
    let granted = authz
        .grant_role(authed(
            GrantRoleRequest {
                principal_prn: member_prn.clone(),
                role_key: "platform_admin".to_string(),
                scope_prn: root_prn().canonical(),
            },
            &admin_token,
        ))
        .await
        .unwrap()
        .into_inner()
        .grant
        .expect("grant");
    assert_eq!(granted.principal_prn, member_prn);
    assert_eq!(granted.role_key, "platform_admin");
    assert_eq!(granted.scope_prn, root_prn().canonical());

    // List: the member's own grant is visible to the admin querying it.
    let listed = authz
        .list_role_grants(authed(
            ListRoleGrantsRequest {
                principal_prn: member_prn.clone(),
                ..Default::default()
            },
            &admin_token,
        ))
        .await
        .unwrap()
        .into_inner()
        .grants;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, granted.id);

    // Revoke, then confirm the list is empty.
    authz.revoke_role(authed(RevokeRoleRequest { id: granted.id.clone() }, &admin_token)).await.unwrap();

    let listed_after = authz
        .list_role_grants(authed(
            ListRoleGrantsRequest {
                principal_prn: member_prn,
                ..Default::default()
            },
            &admin_token,
        ))
        .await
        .unwrap()
        .into_inner()
        .grants;
    assert!(listed_after.is_empty());

    server.abort();
}

/// SMA-932: the creator of an organization holds its only `org_admin` grant and cannot revoke it.
#[tokio::test]
async fn revoke_of_the_last_org_admin_over_grpc_is_failed_precondition() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("grpc-last-admin", Some("grpc-last-admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_server(state).await;
    let ch = channel(addr).await;

    let org = TenancyServiceClient::new(ch.clone())
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "last-admin".to_string(),
                name: "Last Admin".to_string(),
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner()
        .organization
        .expect("organization");
    let mut authz = AuthorizationServiceClient::new(ch);
    let grants = authz
        .list_role_grants(authed(
            ListRoleGrantsRequest {
                scope_prn: org.prn,
                ..Default::default()
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner()
        .grants;
    assert_eq!(grants.len(), 1, "{grants:?}");
    assert_eq!(grants[0].role_key, "org_admin");

    let err = authz.revoke_role(authed(RevokeRoleRequest { id: grants[0].id.clone() }, &token)).await.unwrap_err();

    assert_eq!(err.code(), Code::FailedPrecondition, "{err:?}");
    assert_eq!(reason_of(&err), "last-admin");

    server.abort();
}

/// SMA-1120: the same requests as `the_policy_guards_over_http_have_their_status_and_code`.
#[tokio::test]
async fn the_policy_guards_over_grpc_have_their_code_and_reason() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let admin = idp.bearer("grpc-guards-admin", Some("grpc-guards-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let delegate = idp.bearer("grpc-guards-delegate", Some("grpc-guards-delegate@example.com"), "paigasus", 3600);
    let delegate_prn = support::provision(&state, &delegate).await;
    let (addr, server) = spawn_server(state).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);
    let put = |id: &str, source: String| PutPolicyRequest {
        policy: Some(Policy {
            policy_id: id.to_string(),
            kind: "static".to_string(),
            source,
            description: String::new(),
            system: false,
        }),
    };
    let one = r#"permit(principal, action == Pgs::Iam::Action::"GetTeam", resource);"#;

    let err = authz.put_policy(authed(put("wide", "forbid(principal, action, resource);".to_string()), &admin)).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::FailedPrecondition, "policy-self-lockout"), "{err:?}");

    let err = authz.put_policy(authed(put("two", format!("{one}\n{one}")), &admin)).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::InvalidArgument, "policy-invalid"), "{err:?}");

    let delegate_id = Prn::parse(&delegate_prn).unwrap().resource_id();
    let only_permit = format!(r#"permit(principal == Pgs::Iam::Principal::"{delegate_id}", action in [Pgs::Iam::Action::"PutPolicy", Pgs::Iam::Action::"DeletePolicy"], resource);"#);
    authz.put_policy(authed(put("delegate", only_permit), &admin)).await.unwrap();
    let delete = DeletePolicyRequest { policy_id: "delegate".to_string() };
    let err = authz.delete_policy(authed(delete, &delegate)).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::FailedPrecondition, "policy-self-lockout"), "{err:?}");

    let own = ListRoleGrantsRequest {
        principal_prn: admin_prn,
        ..Default::default()
    };
    let grants = authz.list_role_grants(authed(own, &admin)).await.unwrap().into_inner().grants;
    let err = authz.revoke_role(authed(RevokeRoleRequest { id: grants[0].id.clone() }, &admin)).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::FailedPrecondition, "last-admin"), "{err:?}");
    assert!(err.message().contains("no other active user with a linked identity holds platform_admin"), "{err:?}");

    server.abort();
}

#[tokio::test]
async fn put_policy_over_grpc_is_permission_denied_for_a_non_admin() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("grpc-authz-nonadmin", Some("grpc-authz-nonadmin@example.com"), "paigasus", 3600);
    support::provision(&state, &token).await;
    let (addr, server) = spawn_server(state).await;
    let ch = channel(addr).await;

    let mut authz = AuthorizationServiceClient::new(ch);
    let err = authz
        .put_policy(authed(
            PutPolicyRequest {
                policy: Some(Policy {
                    policy_id: "grpc-authz-test-policy".to_string(),
                    kind: "static".to_string(),
                    source: r#"permit(principal, action == Pgs::Iam::Action::"GetOrganization", resource);"#.to_string(),
                    description: "test policy".to_string(),
                    system: false,
                }),
            },
            &token,
        ))
        .await
        .unwrap_err();

    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");

    server.abort();
}

#[tokio::test]
async fn put_list_delete_policy_lifecycle_over_grpc() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let ch = channel(addr).await;

    let admin_token = idp.bearer("grpc-authz-policy-admin", Some("grpc-authz-policy-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_platform_admin(&state, &admin_prn).await;

    let mut authz = AuthorizationServiceClient::new(ch);
    let source = r#"permit(principal, action == Pgs::Iam::Action::"GetOrganization", resource);"#.to_string();

    // PutPolicy: a seeded platform_admin can author a non-system policy; the returned proto
    // `Policy` round-trips every field `convert::to_proto_policy` maps.
    let put = authz
        .put_policy(authed(
            PutPolicyRequest {
                policy: Some(Policy {
                    policy_id: "grpc-authz-lifecycle-policy".to_string(),
                    kind: "static".to_string(),
                    source: source.clone(),
                    description: "grpc lifecycle test policy".to_string(),
                    system: false,
                }),
            },
            &admin_token,
        ))
        .await
        .unwrap()
        .into_inner()
        .policy
        .expect("policy");
    assert_eq!(put.policy_id, "grpc-authz-lifecycle-policy");
    assert_eq!(put.kind, "static");
    assert_eq!(put.source, source);
    assert_eq!(put.description, "grpc lifecycle test policy");
    assert!(!put.system);

    // ListPolicies: the just-put policy is present alongside the reconcile-seeded starter
    // policies (`bootstrap::reconcile_starter` seeds `authz::roles::starter_policies()` at
    // `AppState::new`, all `system == true`) — assert `to_proto_policy`'s field mapping on
    // the returned entry too.
    let listed = authz
        .list_policies(authed(ListPoliciesRequest { limit: 0, offset: 0 }, &admin_token))
        .await
        .unwrap()
        .into_inner()
        .policies;
    let found = listed.iter().find(|p| p.policy_id == "grpc-authz-lifecycle-policy").expect("just-put policy listed");
    assert_eq!(found.kind, "static");
    assert_eq!(found.source, source);
    assert_eq!(found.description, "grpc lifecycle test policy");
    assert!(!found.system);
    assert!(listed.iter().any(|p| p.system), "the reconcile-seeded starter policies should also be listed");

    // DeletePolicy: delete the just-put policy, then confirm `ListPolicies` no longer
    // returns it.
    authz
        .delete_policy(authed(
            DeletePolicyRequest {
                policy_id: "grpc-authz-lifecycle-policy".to_string(),
            },
            &admin_token,
        ))
        .await
        .unwrap();

    let listed_after = authz
        .list_policies(authed(ListPoliciesRequest { limit: 0, offset: 0 }, &admin_token))
        .await
        .unwrap()
        .into_inner()
        .policies;
    assert!(!listed_after.iter().any(|p| p.policy_id == "grpc-authz-lifecycle-policy"));

    server.abort();
}

#[tokio::test]
async fn delete_policy_over_grpc_is_failed_precondition_for_a_system_policy() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let ch = channel(addr).await;

    let admin_token = idp.bearer("grpc-authz-policy-sys-admin", Some("grpc-authz-policy-sys-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_platform_admin(&state, &admin_prn).await;

    let mut authz = AuthorizationServiceClient::new(ch);

    // `PgPolicyStore::delete` rejects mutating an existing `system == true` row with
    // `AuthzError::SystemImmutable`, which `TenancyError::class()` maps to
    // `ErrorClass::Precondition` -> `Code::FailedPrecondition` (`convert::status_to_grpc`) —
    // NOT `PermissionDenied`: the actor IS authorized for `DeletePolicy@Root` (seeded
    // platform_admin); it's the store itself that refuses to touch a system row.
    let err = authz
        .delete_policy(authed(
            DeletePolicyRequest {
                policy_id: FORBID_ARCHIVED_WRITES_ID.to_string(),
            },
            &admin_token,
        ))
        .await
        .unwrap_err();

    assert_eq!(err.code(), Code::FailedPrecondition, "{err:?}");

    server.abort();
}

/// Reads `ErrorInfo.reason` off a `tonic::Status` (mirrors `tests/grpc_whoami.rs::reason_of`).
fn reason_of(err: &tonic::Status) -> String {
    let details = tonic_types::StatusExt::get_error_details(err);
    details.error_info().expect("every IAM status carries ErrorInfo").reason.clone()
}

/// SMA-676 D3, D6, D7 over gRPC: no principal and no scope is refused; an unknown kind is
/// refused; a scope page over 200 is refused; a scope request with a kind and a page works.
#[tokio::test]
async fn list_role_grants_over_grpc_applies_the_scope_path_rules() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);

    let admin_token = idp.bearer("grpc-scope-admin", Some("grpc-scope-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_platform_admin(&state, &admin_prn).await;

    let err = authz.list_role_grants(authed(ListRoleGrantsRequest::default(), &admin_token)).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert_eq!(reason_of(&err), "missing-required-field");

    let unknown_kind = ListRoleGrantsRequest {
        scope_prn: root_prn().canonical(),
        principal_kind: 7,
        ..Default::default()
    };
    let err = authz.list_role_grants(authed(unknown_kind, &admin_token)).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert_eq!(reason_of(&err), "invalid-principal-kind");

    let too_big = ListRoleGrantsRequest {
        scope_prn: root_prn().canonical(),
        limit: 201,
        ..Default::default()
    };
    let err = authz.list_role_grants(authed(too_big, &admin_token)).await.unwrap_err();
    assert_eq!(reason_of(&err), "invalid-pagination");

    let users_at_root = ListRoleGrantsRequest {
        scope_prn: root_prn().canonical(),
        principal_kind: ProtoPrincipalKind::User as i32,
        limit: 200,
        ..Default::default()
    };
    let listed = authz.list_role_grants(authed(users_at_root, &admin_token)).await.unwrap().into_inner().grants;
    assert!(listed.iter().any(|g| g.principal_prn == admin_prn && g.role_key == "platform_admin"), "{listed:?}");

    server.abort();
}

/// SMA-1073 over gRPC: `agent_org_prn` lists the grants at the agents of an organization, it excludes
/// a scope, and a grant at one agent is refused with its own reason while the setting is off.
#[tokio::test]
async fn the_agent_grants_of_an_organization_over_grpc() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    cfg.authz.agent_grants_enabled = true;
    let on = AppState::new(db.clone(), &cfg).await.unwrap();
    let admin_token = idp.bearer("grpc-agent-admin", Some("grpc-agent-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&on, &admin_token).await;
    // After the grant of the admin: the policy snapshot of this instance must hold it.
    let off = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let org_prn = support::seed_org_ref(&db).await.canonical();
    let org = Prn::parse(&org_prn).unwrap().resource_id();
    let grant = GrantRoleRequest {
        principal_prn: admin_prn.clone(),
        role_key: "agent_user".to_string(),
        scope_prn: paigasus_iam_core::AgentId::from_parts(org, uuid::Uuid::from_u128(0xa)).canonical(),
    };

    let (addr, server) = spawn_server(off).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);
    let err = authz.grant_role(authed(grant.clone(), &admin_token)).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::FailedPrecondition, "agent-grants-disabled"));
    server.abort();

    let (addr, server) = spawn_server(on).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);
    let made = authz.grant_role(authed(grant, &admin_token)).await.unwrap().into_inner().grant.unwrap();
    let by_org = ListRoleGrantsRequest {
        agent_org_prn: org_prn.clone(),
        ..Default::default()
    };
    let listed = authz.list_role_grants(authed(by_org.clone(), &admin_token)).await.unwrap().into_inner().grants;
    assert_eq!(listed.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), [made.id.as_str()]);
    let both = ListRoleGrantsRequest { scope_prn: org_prn, ..by_org };
    let err = authz.list_role_grants(authed(both, &admin_token)).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::InvalidArgument, "mutually-exclusive-fields"));
    server.abort();
}

/// Replaces the region and the organization slot of a canonical principal PRN.
fn principal_with(prn: &str, region: &str, org: &str) -> String {
    let uuid = prn.rsplit('/').next().expect("a principal prn ends in /<uuid>");
    format!("prn:pgs:iam:{region}:{org}:principal/{uuid}")
}

/// SMA-649 T6 (gRPC), AC11–AC13: a root-granted actor grants a role to a real principal. A
/// forged region or organization slot answers `InvalidArgument` / `prn-mismatch`, an unknown
/// uuid answers `NotFound` / `not-found`, and no refusal writes a `role_grant` row, an
/// `event_outbox` row or a `GrantRole` audit row. Control: the canonical PRN grants, and the
/// response carries the stored canonical PRN.
#[tokio::test]
async fn grant_role_over_grpc_confirms_the_principal_prn_against_storage() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);

    let admin_token = idp.bearer("t6-grpc-admin", Some("t6-grpc-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_platform_admin(&state, &admin_prn).await;
    let member_token = idp.bearer("t6-grpc-member", Some("t6-grpc-member@example.com"), "paigasus", 3600);
    let member_prn = support::provision(&state, &member_token).await;
    let member = PrincipalId::from_prn(Prn::parse(&member_prn).unwrap());

    let outbox_before = event_outbox::Entity::find().count(&db).await.unwrap();
    let audit_before = audit_log::Entity::find().filter(audit_log::Column::Action.eq("GrantRole")).count(&db).await.unwrap();
    let absent_org = Uuid::from_u128(0x0f49).as_hyphenated().to_string();
    let unknown = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0x0f4a).as_hyphenated());

    for (label, prn, code, reason) in [
        ("forged region", principal_with(&member_prn, "eu-west-1", ""), Code::InvalidArgument, "prn-mismatch"),
        ("forged org slot", principal_with(&member_prn, "", &absent_org), Code::InvalidArgument, "prn-mismatch"),
        ("unknown principal", unknown, Code::NotFound, "not-found"),
    ] {
        let err = authz
            .grant_role(authed(
                GrantRoleRequest {
                    principal_prn: prn,
                    role_key: "platform_admin".to_string(),
                    scope_prn: root_prn().canonical(),
                },
                &admin_token,
            ))
            .await
            .unwrap_err();
        assert_eq!(err.code(), code, "{label}: {err:?}");
        assert_eq!(reason_of(&err), reason, "{label}");
        assert!(
            state.role_grant_store.list_by_principal(&member).await.unwrap().is_empty(),
            "{label}: no grant row for the real principal"
        );
    }
    assert_eq!(event_outbox::Entity::find().count(&db).await.unwrap(), outbox_before, "a refused grant enqueues no event");
    assert_eq!(
        audit_log::Entity::find().filter(audit_log::Column::Action.eq("GrantRole")).count(&db).await.unwrap(),
        audit_before,
        "a refused grant records no GrantRole audit row"
    );

    let granted = authz
        .grant_role(authed(
            GrantRoleRequest {
                principal_prn: member_prn.clone(),
                role_key: "platform_admin".to_string(),
                scope_prn: root_prn().canonical(),
            },
            &admin_token,
        ))
        .await
        .expect("control: the canonical prn grants")
        .into_inner()
        .grant
        .expect("grant");
    assert_eq!(granted.principal_prn, member_prn, "the response carries the stored canonical prn");

    server.abort();
}

/// SMA-649 T7 (gRPC), AC15–AC18: `ListRoleGrants` with a principal filter confirms the PRN
/// against the stored principal, on the principal-only path and on the principal + Root-scope
/// path. A forged region or organization slot answers `InvalidArgument` / `prn-mismatch`, an
/// unknown uuid `NotFound` / `not-found`. Control: the canonical PRN lists the member's grant. An
/// ungranted caller gets `PermissionDenied` / `forbidden` for the member's PRN in every shape and
/// for its OWN uuid with a forged region (not a self listing), and its own canonical PRN lists.
#[tokio::test]
async fn list_role_grants_over_grpc_confirms_the_principal_prn_against_storage() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);

    let admin_token = idp.bearer("t7-grpc-admin", Some("t7-grpc-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_platform_admin(&state, &admin_prn).await;
    let member_token = idp.bearer("t7-grpc-member", Some("t7-grpc-member@example.com"), "paigasus", 3600);
    let member_prn = support::provision(&state, &member_token).await;
    let stranger_token = idp.bearer("t7-grpc-stranger", Some("t7-grpc-stranger@example.com"), "paigasus", 3600);
    let stranger_prn = support::provision(&state, &stranger_token).await;

    authz
        .grant_role(authed(
            GrantRoleRequest {
                principal_prn: member_prn.clone(),
                role_key: "platform_admin".to_string(),
                scope_prn: root_prn().canonical(),
            },
            &admin_token,
        ))
        .await
        .expect("seed: the admin grants the member a Root role");

    let request = |prn: &str, scoped: bool| ListRoleGrantsRequest {
        principal_prn: prn.to_string(),
        scope_prn: if scoped { root_prn().canonical() } else { String::new() },
        ..Default::default()
    };
    let absent_org = Uuid::from_u128(0x0f49).as_hyphenated().to_string();
    let unknown = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0x0f4a).as_hyphenated());
    let forged_region = principal_with(&member_prn, "eu-west-1", "");

    for (path, scoped) in [("principal-only", false), ("principal + Root scope", true)] {
        for (shape, prn, code, reason) in [
            ("forged region", forged_region.clone(), Code::InvalidArgument, "prn-mismatch"),
            ("forged org slot", principal_with(&member_prn, "", &absent_org), Code::InvalidArgument, "prn-mismatch"),
            ("unknown principal", unknown.clone(), Code::NotFound, "not-found"),
        ] {
            let err = authz.list_role_grants(authed(request(&prn, scoped), &admin_token)).await.unwrap_err();
            assert_eq!(err.code(), code, "{path}, {shape}: {err:?}");
            assert_eq!(reason_of(&err), reason, "{path}, {shape}");
        }
        let listed = authz
            .list_role_grants(authed(request(&member_prn, scoped), &admin_token))
            .await
            .expect("control: the canonical prn lists")
            .into_inner()
            .grants;
        assert!(listed.iter().any(|g| g.principal_prn == member_prn && g.role_key == "platform_admin"), "{path}: {listed:?}");
    }

    for (label, prn) in [
        ("member, canonical", member_prn.clone()),
        ("member, forged region", forged_region),
        ("unknown principal", unknown),
        ("own uuid, forged region", principal_with(&stranger_prn, "eu-west-1", "")),
    ] {
        let err = authz.list_role_grants(authed(request(&prn, false), &stranger_token)).await.unwrap_err();
        assert_eq!(err.code(), Code::PermissionDenied, "ungranted caller, {label}: {err:?}");
        assert_eq!(reason_of(&err), "forbidden", "ungranted caller, {label}");
    }
    let own = authz
        .list_role_grants(authed(request(&stranger_prn, false), &stranger_token))
        .await
        .expect("self listing")
        .into_inner()
        .grants;
    assert!(own.is_empty(), "the stranger holds no grant: {own:?}");

    server.abort();
}

// --- SMA-802 Task 9: `AuthorizeAudited` ------------------------------------------------------

use paigasus_proto::paigasus::iam::v1::AuthorizeAuditedRequest;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::json;

/// A running `AuthorizeAudited` fixture: real `AppState` (real `CedarAuthorizer` with its
/// decision cache and the real denial buffer, drained into Postgres), an `org_admin` and an
/// `org_member` of one organization.
struct Audited {
    _node: Box<dyn std::any::Any + Send>,
    db: DatabaseConnection,
    server: JoinHandle<()>,
    authz: AuthorizationServiceClient<Channel>,
    org: String,
    admin: (String, String),
    member: (String, String),
}

async fn audited_fixture() -> Option<Audited> {
    let (node, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    // The denial buffer drain, as `main.rs` runs it. Without it a buffered denial never lands.
    let drain = state.take_denial_drain().expect("the drain is available once");
    let sink = state.audit_sink();
    tokio::spawn(async move { drain.run(sink, std::future::pending::<()>()).await });

    let org = support::seed_org_ref(&db).await.canonical();
    let admin_token = idp.bearer("audited-admin", Some("audited-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision(&state, &admin_token).await;
    support::seed_org_admin(&state, &admin_prn, &org).await;
    let member_token = idp.bearer("audited-member", Some("audited-member@example.com"), "paigasus", 3600);
    let member_prn = support::provision(&state, &member_token).await;
    support::seed_org_role(&state, &member_prn, &org, "org_member").await;

    let (addr, server) = spawn_server(state.clone()).await;
    let authz = AuthorizationServiceClient::new(channel(addr).await);
    Some(Audited {
        _node: Box::new(node),
        db,
        server,
        authz,
        org,
        admin: (admin_prn, admin_token),
        member: (member_prn, member_token),
    })
}

impl Audited {
    fn req(&self, who: &(String, String), detail: &[(&str, &str)]) -> tonic::Request<AuthorizeAuditedRequest> {
        authed(
            AuthorizeAuditedRequest {
                principal_prn: who.0.clone(),
                action: "ExportToolDecisions".to_string(),
                resource_prn: self.org.clone(),
                detail: detail.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            },
            &who.1,
        )
    }
}

/// The rows of `actor` for the audited action. Waits first, long enough for the denial buffer
/// to drain a stray second row, so "exactly one" is a real claim.
async fn rows_for(db: &DatabaseConnection, actor: &str) -> Vec<audit_log::Model> {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    audit_log::Entity::find()
        .filter(audit_log::Column::ActorPrn.eq(actor))
        .filter(audit_log::Column::Action.eq("ExportToolDecisions"))
        .all(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn authorize_audited_allow_writes_one_allowed_row_with_the_detail() {
    let Some(mut f) = audited_fixture().await else { return };
    let resp = f
        .authz
        .authorize_audited(f.req(&f.admin, &[("since", "2026-11-01T00:00:00Z"), ("until", "2026-11-08T00:00:00Z")]))
        .await
        .unwrap()
        .into_inner();
    assert!(resp.allowed, "{resp:?}");
    assert_eq!(resp.reason, "allowed");
    let rows = rows_for(&f.db, &f.admin.0).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].outcome, "allowed");
    assert_eq!(rows[0].resource_prn.as_deref(), Some(f.org.as_str()));
    let detail: serde_json::Value = serde_json::from_str(&rows[0].detail).unwrap();
    assert_eq!(detail["since"], "2026-11-01T00:00:00Z");
    assert!(rows[0].correlation_id.is_some());
    f.server.abort();
}

#[tokio::test]
async fn authorize_audited_deny_writes_one_denied_row_not_two() {
    let Some(mut f) = audited_fixture().await else { return };
    let resp = f.authz.authorize_audited(f.req(&f.member, &[])).await.unwrap().into_inner();
    assert!(!resp.allowed);
    assert_eq!(resp.reason, "denied");
    let rows = rows_for(&f.db, &f.member.0).await;
    assert_eq!(rows.len(), 1, "a deny must write one row, not one here and one through the denial buffer: {rows:?}");
    assert_eq!(rows[0].outcome, "denied");
    f.server.abort();
}

#[tokio::test]
async fn a_cached_allow_and_a_cached_deny_each_write_one_row() {
    let Some(mut f) = audited_fixture().await else { return };
    for _ in 0..2 {
        assert!(f.authz.authorize_audited(f.req(&f.admin, &[])).await.unwrap().into_inner().allowed);
    }
    for _ in 0..2 {
        assert!(!f.authz.authorize_audited(f.req(&f.member, &[])).await.unwrap().into_inner().allowed);
    }
    let allowed = rows_for(&f.db, &f.admin.0).await;
    assert_eq!(allowed.len(), 2, "{allowed:?}");
    assert!(allowed.iter().all(|r| r.outcome == "allowed"));
    let denied = rows_for(&f.db, &f.member.0).await;
    assert_eq!(denied.len(), 2, "{denied:?}");
    assert!(denied.iter().all(|r| r.outcome == "denied"));
    f.server.abort();
}

#[tokio::test]
async fn a_non_self_principal_is_permission_denied_with_no_row() {
    let Some(mut f) = audited_fixture().await else { return };
    let mut req = f.req(&f.admin, &[]);
    req.get_mut().principal_prn = f.member.0.clone();
    let err = f.authz.authorize_audited(req).await.unwrap_err();
    assert_eq!(err.code(), Code::PermissionDenied);
    assert_eq!(support::reason_of(&err), "forbidden");
    assert!(rows_for(&f.db, &f.admin.0).await.is_empty());
    assert!(rows_for(&f.db, &f.member.0).await.is_empty());
    f.server.abort();
}

#[tokio::test]
async fn a_non_audited_action_is_invalid_argument() {
    let Some(mut f) = audited_fixture().await else { return };
    for action in ["GetOrganization", "NoSuchAction"] {
        let mut req = f.req(&f.admin, &[]);
        req.get_mut().action = action.to_string();
        let err = f.authz.authorize_audited(req).await.unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument, "{action}");
        assert_eq!(support::reason_of(&err), "invalid-action", "{action}");
    }
    f.server.abort();
}

#[tokio::test]
async fn a_team_resource_is_invalid_argument() {
    let Some(mut f) = audited_fixture().await else { return };
    let org_ref = paigasus_iam_core::TenancyNodeRef::from_prn(Prn::parse(&f.org).unwrap()).unwrap();
    let team = support::seed_team_ref(&f.db, &org_ref).await.canonical();
    let mut req = f.req(&f.admin, &[]);
    req.get_mut().resource_prn = team;
    let err = f.authz.authorize_audited(req).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert_eq!(support::reason_of(&err), "invalid-scope");
    assert!(rows_for(&f.db, &f.admin.0).await.is_empty());
    f.server.abort();
}

#[tokio::test]
async fn each_detail_limit_is_invalid_argument() {
    let Some(mut f) = audited_fixture().await else { return };
    let nine: Vec<(String, String)> = (0..9).map(|i| (format!("k{i}"), "v".to_string())).collect();
    let nine_refs: Vec<(&str, &str)> = nine.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let long_key = "k".repeat(65);
    let long_value = "v".repeat(513);
    for detail in [nine_refs, vec![(long_key.as_str(), "v")], vec![("k", long_value.as_str())]] {
        let err = f.authz.authorize_audited(f.req(&f.admin, &detail)).await.unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);
        assert_eq!(support::reason_of(&err), "invalid-audit-detail");
    }
    assert!(rows_for(&f.db, &f.admin.0).await.is_empty(), "a refusal writes no row");
    // The limits themselves pass.
    let eight: Vec<(String, String)> = (0..8).map(|i| (format!("k{i}"), "v".to_string())).collect();
    let eight_refs: Vec<(&str, &str)> = eight.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert!(f.authz.authorize_audited(f.req(&f.admin, &eight_refs)).await.unwrap().into_inner().allowed);
    let k64 = "k".repeat(64);
    let v512 = "v".repeat(512);
    assert!(f.authz.authorize_audited(f.req(&f.admin, &[(k64.as_str(), v512.as_str())])).await.unwrap().into_inner().allowed);
    f.server.abort();
}

#[tokio::test]
async fn an_audit_write_failure_is_unavailable_and_never_an_allow() {
    let Some(mut f) = audited_fixture().await else { return };
    f.db.execute_unprepared("ALTER TABLE audit_log RENAME TO audit_log_gone").await.unwrap();
    let err = f.authz.authorize_audited(f.req(&f.admin, &[])).await.unwrap_err();
    assert_eq!(err.code(), Code::Unavailable, "{err:?}");
    assert_eq!(support::reason_of(&err), "store-unavailable");
    // A deny with a failed write still returns the deny.
    let resp = f.authz.authorize_audited(f.req(&f.member, &[])).await.unwrap().into_inner();
    assert!(!resp.allowed);
    f.server.abort();
}

#[tokio::test]
async fn a_plain_is_authorized_deny_still_writes_its_buffer_row() {
    let Some(mut f) = audited_fixture().await else { return };
    let resp = f
        .authz
        .is_authorized(authed(
            IsAuthorizedRequest {
                principal_prn: f.member.0.clone(),
                action: "ExportToolDecisions".to_string(),
                resource_prn: f.org.clone(),
                context: Default::default(),
            },
            &f.member.1,
        ))
        .await
        .unwrap()
        .into_inner();
    assert!(!resp.allowed);
    let rows = rows_for(&f.db, &f.member.0).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].outcome, "denied");
    f.server.abort();
}

#[tokio::test]
async fn a_dpop_follow_up_cannot_call_authorize_audited() {
    use paigasus_proto::paigasus::iam::v1::authn_service_client::AuthnServiceClient;
    let Some((_node, db)) = support::start_migrated_postgres().await else { return };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config_dpop(&idp)).await.unwrap();
    let org = support::seed_org_ref(&db).await.canonical();
    let key = support::DpopKey::generate();
    let token = idp.bound_bearer("audited-dpop", Some("audited-dpop@example.com"), "paigasus", 3600, &key.jkt());
    let prn = support::provision(&state, &idp.bearer("audited-dpop", Some("audited-dpop@example.com"), "paigasus", 3600)).await;
    support::seed_org_admin(&state, &prn, &org).await;
    let (addr, server) = spawn_server(state).await;
    let ch = channel(addr).await;
    let proof = key.proof("POST", support::CHAT_URL, &token, "jti-audited", json!({}));
    // A valid Introspect first, so a DPoP follow-up ticket exists for this proof.
    AuthnServiceClient::new(ch.clone()).introspect(support::dpop_introspect(&token, &proof)).await.expect("Introspect");
    let err = AuthorizationServiceClient::new(ch)
        .authorize_audited(support::dpop_follow_up(
            AuthorizeAuditedRequest {
                principal_prn: prn,
                action: "ExportToolDecisions".to_string(),
                resource_prn: org,
                detail: Default::default(),
            },
            &token,
            &proof,
        ))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::Unauthenticated, "{err:?}");
    server.abort();
}

/// Adds the agent marker `paigasus-agent-egress` with `value` to a gRPC request (SMA-954).
fn marked<T>(mut req: tonic::Request<T>, value: &'static str) -> tonic::Request<T> {
    req.metadata_mut().insert("paigasus-agent-egress", tonic::metadata::MetadataValue::from_static(value));
    req
}

/// SMA-954 §6.9: `PutPolicy` and `DeletePolicy` with the agent marker are `PERMISSION_DENIED`
/// (reason `forbidden`) for a `platform_admin`, and write nothing; the unmarked calls succeed.
#[tokio::test]
async fn marked_put_policy_and_delete_policy_are_permission_denied() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let (addr, server) = spawn_server(state.clone()).await;
    let token = idp.bearer("grpc-authz-marked-admin", Some("grpc-authz-marked-admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let mut authz = AuthorizationServiceClient::new(channel(addr).await);
    let put = || PutPolicyRequest {
        policy: Some(Policy {
            policy_id: "grpc-marked-policy".to_string(),
            kind: "static".to_string(),
            source: r#"permit(principal, action == Pgs::Iam::Action::"GetOrganization", resource);"#.to_string(),
            description: "marked test policy".to_string(),
            system: false,
        }),
    };
    let delete = || DeletePolicyRequest {
        policy_id: "grpc-marked-policy".to_string(),
    };
    let listed = |policies: &[Policy]| policies.iter().any(|p| p.policy_id == "grpc-marked-policy");

    let err = authz.put_policy(marked(authed(put(), &token), "")).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::PermissionDenied, "forbidden"), "{err:?}");
    let all = authz.list_policies(authed(ListPoliciesRequest { limit: 0, offset: 0 }, &token)).await.unwrap().into_inner().policies;
    assert!(!listed(&all), "a marked PutPolicy must write nothing");
    authz.put_policy(authed(put(), &token)).await.expect("the unmarked PutPolicy");

    let err = authz.delete_policy(marked(authed(delete(), &token), "1")).await.unwrap_err();
    assert_eq!((err.code(), reason_of(&err).as_str()), (Code::PermissionDenied, "forbidden"), "{err:?}");
    let all = authz.list_policies(authed(ListPoliciesRequest { limit: 0, offset: 0 }, &token)).await.unwrap().into_inner().policies;
    assert!(listed(&all), "a marked DeletePolicy must delete nothing");
    authz.delete_policy(authed(delete(), &token)).await.expect("the unmarked DeletePolicy");

    server.abort();
}
