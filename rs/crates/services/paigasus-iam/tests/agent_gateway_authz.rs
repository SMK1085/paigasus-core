// SPDX-License-Identifier: Apache-2.0

//! The access rule of the gateway key for the agent routes (SMA-1063, ADR-0034): a service account
//! with an API key whose scope is one organization and with the role `agent_gateway` at Root. The
//! agent host asks IAM with a self-query, and it does not check the scope of the key. So the answer
//! of `IsAuthorized` must not depend on that scope. The design of the agent routes depends on it.
//!
//! The file also covers the right to reseal agent credentials (SMA-1045). The role
//! `agent_credential_resealer` at Root gives it. `platform_admin` also has it. No test in this file
//! covers `platform_admin`. The decision table in `paigasus-iam-core` (`authz/roles.rs`) covers it.
//!
//! The file also covers the role `usage_export_resealer` (SMA-1179), which gives the reseal of the
//! usage export targets at Root.

mod support;

use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::application::error::TenancyError;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{OrganizationId, PrincipalId};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1::authn_service_client::AuthnServiceClient;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyRequest, IsAuthorizedRequest};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;

const RESEAL: &str = "ResealAgentCredentials";

/// The self-query of the agent host: the key asks about its own principal.
async fn allowed(ch: &Channel, key: &str, principal_prn: &str, action: &str, resource_prn: &str) -> bool {
    let mut req = tonic::Request::new(IsAuthorizedRequest {
        principal_prn: principal_prn.to_owned(),
        action: action.to_owned(),
        resource_prn: resource_prn.to_owned(),
        context: Default::default(),
    });
    support::grpc_bearer(&mut req, key);
    AuthorizationServiceClient::new(ch.clone())
        .is_authorized(req)
        .await
        .expect("a self-query gets a decision")
        .into_inner()
        .allowed
}

struct World {
    state: AppState,
    admin: Prn,
    ch: Channel,
    key: String,
    sa_prn: String,
    key_scope: String,
    server: JoinHandle<()>,
    // A drop of one of these ends the database or the identity provider.
    pg: support::TestPostgres,
    idp: support::MockIdp,
}

/// A real IAM on gRPC, and a gateway key with no grant. `None` means that there is no Postgres.
async fn world() -> Option<World> {
    let (pg, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("agent-gateway-admin", Some("agent-gateway-admin@example.com"), "paigasus", 3600);
    let admin = Prn::parse(&support::provision_platform_admin(&state, &token).await).unwrap();
    // The scope of the key is the first org.
    let (_, key, sa_prn) = support::gateway_key_without_grant(&state, &admin).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = grpc::router(state.clone(), Duration::from_secs(5)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();

    let key_scope = AuthnServiceClient::new(ch.clone())
        .introspect_api_key(IntrospectApiKeyRequest { token: key.clone() })
        .await
        .unwrap()
        .into_inner()
        .scope_prn;

    Some(World {
        state,
        admin,
        ch,
        key,
        sa_prn,
        key_scope,
        server,
        pg,
        idp,
    })
}

/// A second organization. The scope of the key is not this organization.
async fn second_org(state: &AppState, admin: &Prn) -> OrganizationId {
    state
        .orgs
        .create(&PrincipalId::from_prn(admin.clone()), "agent-routes-second", "Second")
        .await
        .expect("create the second org")
        .organization
        .id
}

#[tokio::test]
async fn a_key_of_one_org_with_agent_gateway_at_root_reads_the_routes_of_a_second_org() {
    // Each field has a binding, because `..` drops the database and the identity provider here.
    let Some(World {
        state,
        admin,
        ch,
        key,
        sa_prn,
        key_scope: scope,
        server,
        pg: _pg,
        idp: _idp,
    }) = world().await
    else {
        return;
    };
    let second = second_org(&state, &admin).await.canonical();
    let root = root_prn().canonical();

    assert_ne!(scope, second, "the key has the scope of the first org");

    // The control: without the grant, each query is a denial. So the grant is what permits them.
    assert!(!allowed(&ch, &key, &sa_prn, "ReadAgentRoutes", &second).await);
    assert!(!allowed(&ch, &key, &sa_prn, "ReportAgentObservations", &root).await);

    state.roles.grant(&admin, &sa_prn, "agent_gateway", &root).await.expect("grant agent_gateway at Root");

    assert!(allowed(&ch, &key, &sa_prn, "ReadAgentRoutes", &scope).await, "the org of the key");
    assert!(allowed(&ch, &key, &sa_prn, "ReadAgentRoutes", &second).await, "a second org");
    assert!(allowed(&ch, &key, &sa_prn, "ReportAgentObservations", &root).await, "a claim on the Root node");
    // The role gives no other right on the second org.
    assert!(!allowed(&ch, &key, &sa_prn, "ReadAgents", &second).await);
    assert!(!allowed(&ch, &key, &sa_prn, "ManageExternalAgents", &second).await);
    // SMA-1047, criterion 5: a gateway key cannot update or disable an agent of any organization.
    assert!(!allowed(&ch, &key, &sa_prn, "ManageExternalAgents", &scope).await, "the org of the key");
    assert!(!allowed(&ch, &key, &sa_prn, "ManageExternalAgents", &root).await, "the Root node");

    server.abort();
}

#[tokio::test]
async fn the_reseal_role_at_root_gives_the_right_to_reseal_agent_credentials() {
    let Some(w) = world().await else {
        return;
    };
    let second_id = second_org(&w.state, &w.admin).await;
    let second = second_id.canonical();
    let second_id = second_id.uuid();
    let root = root_prn().canonical();

    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "no grant");

    w.state.roles.grant(&w.admin, &w.sa_prn, "org_admin", &w.key_scope).await.expect("grant org_admin");
    assert!(allowed(&w.ch, &w.key, &w.sa_prn, "ManageModels", &w.key_scope).await, "the control: the grant is active");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &w.key_scope).await, "an org_admin in its own org");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "an org_admin");

    let refused = w.state.roles.grant(&w.admin, &w.sa_prn, "agent_credential_resealer", &w.key_scope).await;
    assert!(matches!(refused, Err(TenancyError::InvalidScope(_))), "the role is for Root only");

    w.state.roles.grant(&w.admin, &w.sa_prn, "agent_credential_resealer", &root).await.expect("grant at Root");
    assert!(allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "a key with the scope of one org");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, "ResealModelCredentials", &root).await, "not the vendor keys");
    assert!(allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &second).await, "the control: an active org permits");

    w.state.orgs.archive(second_id, &PrincipalId::from_prn(w.admin.clone())).await.expect("archive the second org");
    assert!(allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "Root is never archived");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &second).await, "an archived org refuses the write");

    w.server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grant_of_the_export_reseal_role_works_only_at_root() {
    const EXPORT_RESEAL: &str = "ResealUsageExportTargets";
    let Some(w) = world().await else { return };
    let root = root_prn().canonical();

    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, EXPORT_RESEAL, &root).await, "no grant yet");

    w.state.roles.grant(&w.admin, &w.sa_prn, "org_admin", &w.key_scope).await.expect("grant org_admin in the own org");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, EXPORT_RESEAL, &w.key_scope).await, "an org_admin in its own org");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, EXPORT_RESEAL, &root).await, "an org_admin");

    let refused = w.state.roles.grant(&w.admin, &w.sa_prn, "usage_export_resealer", &w.key_scope).await;
    assert!(matches!(refused, Err(TenancyError::InvalidScope(_))), "the role is for Root only");

    w.state.roles.grant(&w.admin, &w.sa_prn, "usage_export_resealer", &root).await.expect("grant at Root");
    assert!(allowed(&w.ch, &w.key, &w.sa_prn, EXPORT_RESEAL, &root).await, "a key with the scope of one org");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, "ResealModelCredentials", &root).await, "not the vendor keys");
    assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "not the agent credentials");

    w.server.abort();
}
