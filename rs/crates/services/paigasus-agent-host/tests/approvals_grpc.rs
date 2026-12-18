// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ApprovalService` of the reply endpoint (spec 6.10). Every test goes through a real
//! tonic server on a loopback port, with an in-memory approval store and a fake IAM, so no test
//! needs Docker.

mod support;

use std::sync::Arc;

use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::grpc::ApprovalGrpcSlot;
use paigasus_agent_host::adapters::grpc::approval_service::mount_approval_service;
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host_core::deferral::PendingToolCallState;
use paigasus_proto::paigasus::agents::v1::approval_service_client::ApprovalServiceClient;
use paigasus_proto::paigasus::agents::v1::{ApprovalDecisionKind, ApprovalState, DecideApprovalRequest, GetApprovalRequest};
use support::approvals::{KEY, MemoryApprovals, OTHER_USER_TOKEN, OWNER_KEY, OWNER_TOKEN, fake_iam, open_row, token_of};
use support::fake_iam::FakeIam;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request};
use tonic_types::StatusExt;

struct Fixture {
    client: ApprovalServiceClient<Channel>,
    store: Arc<MemoryApprovals>,
    fake: Arc<FakeIam>,
    _iam: tokio::task::JoinHandle<()>,
}

/// A tonic server with the service on a loopback port. `install` false leaves the slot empty.
async fn serve(install: bool) -> Fixture {
    let (fake, iam, task) = fake_iam().await;
    let store = Arc::new(MemoryApprovals::default());
    store.insert(open_row(1));
    let slot = ApprovalGrpcSlot::default();
    if install {
        slot.install(Arc::new(ApprovalDesk::new(
            store.clone(),
            Arc::new(TokenKeys::from_bytes(KEY, None)),
            iam,
            support::approvals::approver_clients(),
        )))
        .unwrap();
    }
    let service = mount_approval_service(true, &slot).expect("mounted");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .layer(paigasus_observability::CorrelationLayer)
            .add_service(service)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    Fixture {
        client: ApprovalServiceClient::connect(format!("http://{addr}")).await.unwrap(),
        store,
        fake,
        _iam: task,
    }
}

fn req<T>(message: T, bearer: Option<&str>) -> Request<T> {
    let mut request = Request::new(message);
    if let Some(bearer) = bearer {
        request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {bearer}")).unwrap());
    }
    request
}

fn decide(token: &str, kind: ApprovalDecisionKind) -> DecideApprovalRequest {
    DecideApprovalRequest {
        token: token.to_owned(),
        decision: kind.into(),
    }
}

/// The code and the `ErrorInfo` reason of a refusal.
fn refusal(status: &tonic::Status) -> (Code, String) {
    let details = status.get_error_details();
    (status.code(), details.error_info().map(|i| i.reason.clone()).unwrap_or_default())
}

#[tokio::test]
async fn another_client_is_permission_denied() {
    let mut f = serve(true).await;
    f.fake
        .add_oidc_user_from("owner-cli", support::approvals::OWNER, &[support::approvals::ORG], support::fake_iam::FAKE_ISSUER, "paigasus-cli");
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let e = f.client.get_approval(req(GetApprovalRequest { token: good.clone() }, Some("owner-cli"))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::PermissionDenied, "approval-forbidden".to_owned()));
    let e = f.client.decide_approval(req(decide(&good, ApprovalDecisionKind::Approve), Some("owner-cli"))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::PermissionDenied, "approval-forbidden".to_owned()));
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn the_grpc_codes_match_the_table() {
    let mut f = serve(true).await;
    let good = token_of(KEY, &f.store.row(open_row(1).id));

    // UNAUTHENTICATED: no bearer.
    let e = f.client.get_approval(req(GetApprovalRequest { token: good.clone() }, None)).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::Unauthenticated, "invalid-token".to_owned()));
    // PERMISSION_DENIED: an API key, and another user.
    let e = f.client.get_approval(req(GetApprovalRequest { token: good.clone() }, Some(OWNER_KEY))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::PermissionDenied, "approval-forbidden".to_owned()));
    let e = f.client.decide_approval(req(decide(&good, ApprovalDecisionKind::Approve), Some(OTHER_USER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::PermissionDenied, "approval-forbidden".to_owned()));
    // NOT_FOUND: a bad token.
    let e = f.client.get_approval(req(GetApprovalRequest { token: format!("{good}/") }, Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::NotFound, "approval-not-found".to_owned()));
    // INVALID_ARGUMENT: no decision.
    let e = f.client.decide_approval(req(decide(&good, ApprovalDecisionKind::Unspecified), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::InvalidArgument, "invalid-request-body".to_owned()));
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);

    // OK: the owner reads and approves; a repeat is OK too (C14).
    let got = f.client.get_approval(req(GetApprovalRequest { token: good.clone() }, Some(OWNER_TOKEN))).await.unwrap().into_inner();
    let approval = got.approval.unwrap();
    assert_eq!(approval.deferral_id, "def-1");
    assert_eq!(approval.state(), ApprovalState::Open);
    assert_eq!(approval.decision(), ApprovalDecisionKind::Unspecified);
    for _ in 0..2 {
        let decided = f
            .client
            .decide_approval(req(decide(&good, ApprovalDecisionKind::Approve), Some(OWNER_TOKEN)))
            .await
            .unwrap()
            .into_inner();
        let approval = decided.approval.unwrap();
        assert_eq!(approval.state(), ApprovalState::Decided);
        assert_eq!(approval.decision(), ApprovalDecisionKind::Approve);
        assert!(approval.decided_at.is_some());
    }
    assert_eq!(f.store.events(), 1);
    // FAILED_PRECONDITION: the other decision after the approve.
    let e = f.client.decide_approval(req(decide(&good, ApprovalDecisionKind::Deny), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::FailedPrecondition, "approval-closed".to_owned()));

    // UNAVAILABLE: a store error, then an IAM outage.
    f.store.fail();
    let e = f.client.get_approval(req(GetApprovalRequest { token: good.clone() }, Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::Unavailable, "store-unavailable".to_owned()));
    f.fake.fail_introspection();
    let e = f.client.get_approval(req(GetApprovalRequest { token: good }, Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::Unavailable, "iam-unavailable".to_owned()));
}

#[tokio::test]
async fn an_expired_approval_is_failed_precondition() {
    let mut f = serve(true).await;
    let mut row = open_row(5);
    row.expires_at = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() - 10).unwrap();
    f.store.insert(row.clone());
    let e = f
        .client
        .decide_approval(req(decide(&token_of(KEY, &row), ApprovalDecisionKind::Approve), Some(OWNER_TOKEN)))
        .await
        .unwrap_err();
    assert_eq!(refusal(&e), (Code::FailedPrecondition, "approval-expired".to_owned()));
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn before_the_install_the_service_is_unavailable() {
    let mut f = serve(false).await;
    let e = f.client.get_approval(req(GetApprovalRequest { token: "t".into() }, Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::Unavailable, "service-migrating".to_owned()));
}

#[test]
fn without_approvals_the_service_is_not_mounted() {
    assert!(mount_approval_service(false, &ApprovalGrpcSlot::default()).is_none());
}

#[tokio::test]
async fn a_marked_grpc_request_is_permission_denied() {
    let mut f = serve(true).await;
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let calls = f.fake.introspections();
    for value in ["1", ""] {
        let mut get = req(GetApprovalRequest { token: good.clone() }, Some(OWNER_TOKEN));
        get.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from(value).unwrap());
        let e = f.client.get_approval(get).await.unwrap_err();
        assert_eq!(refusal(&e), (Code::PermissionDenied, "approval-forbidden".to_owned()), "{value:?}");
        let mut decide = req(decide(&good, ApprovalDecisionKind::Approve), Some(OWNER_TOKEN));
        decide.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from(value).unwrap());
        let e = f.client.decide_approval(decide).await.unwrap_err();
        assert_eq!(refusal(&e), (Code::PermissionDenied, "approval-forbidden".to_owned()), "{value:?}");
    }
    assert_eq!(f.fake.introspections(), calls, "a marked request makes no IAM call");
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
    assert_eq!(f.store.events(), 0);
}
