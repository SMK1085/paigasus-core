// SPDX-License-Identifier: Apache-2.0

//! The access rule of the gateway key for the agent routes (SMA-1063, ADR-0034): a service account
//! with an API key whose scope is one organization and with the role `agent_gateway` at Root. The
//! agent host asks IAM with a self-query, and it does not check the scope of the key. So the answer
//! of `IsAuthorized` must not depend on that scope. The design of the agent routes depends on it.

mod support;

use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1::authn_service_client::AuthnServiceClient;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyRequest, IsAuthorizedRequest};
use tokio::net::TcpListener;
use tonic::transport::Channel;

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

#[tokio::test]
async fn a_key_of_one_org_with_agent_gateway_at_root_reads_the_routes_of_a_second_org() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("agent-gateway-admin", Some("agent-gateway-admin@example.com"), "paigasus", 3600);
    let admin = Prn::parse(&support::provision_platform_admin(&state, &token).await).unwrap();
    // The scope of the key is the first org.
    let (_, key, sa_prn) = support::gateway_key_without_grant(&state, &admin).await;
    let second = state
        .orgs
        .create(&PrincipalId::from_prn(admin.clone()), "agent-routes-second", "Second")
        .await
        .expect("create the second org")
        .organization
        .id
        .canonical();
    let root = root_prn().canonical();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = grpc::router(state.clone(), Duration::from_secs(5)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();

    let scope = AuthnServiceClient::new(ch.clone())
        .introspect_api_key(IntrospectApiKeyRequest { token: key.clone() })
        .await
        .unwrap()
        .into_inner()
        .scope_prn;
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

    server.abort();
}
