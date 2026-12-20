// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ApprovalService` of the reply endpoint (spec 6.10). Every test goes through a real
//! tonic server on a loopback port, with an in-memory approval store and a fake IAM, so no test
//! needs Docker.

mod support;

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::grpc::ApprovalGrpcSlot;
use paigasus_agent_host::adapters::grpc::approval_service::mount_approval_service;
use paigasus_agent_host::application::approvals::{ApprovalDesk, ApprovalRow};
use paigasus_agent_host::application::auth::MANAGE_AGENTS_ACTION;
use paigasus_agent_host::application::operator::AccessRule;
use paigasus_agent_host_core::deferral::PendingToolCallState;
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{PrincipalCheck, PrincipalCheckError};
use paigasus_proto::paigasus::agents::v1::approval_service_client::ApprovalServiceClient;
use paigasus_proto::paigasus::agents::v1::{
    ApprovalDecisionKind, ApprovalState, DecideApprovalRequest, DecidePendingApprovalRequest, GetApprovalRequest, InboxAccess, ListPendingApprovalsRequest, PendingApprovalHidden,
};
use support::approvals::{KEY, MemoryApprovals, ORG, OTHER_USER, OTHER_USER_TOKEN, OWNER, OWNER_KEY, OWNER_OUTSIDE_TOKEN, OWNER_TOKEN, fake_iam, open_row, token_of};
use support::fake_iam::FakeIam;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request};
use tonic_types::StatusExt;
use uuid::Uuid;

struct Fixture {
    client: ApprovalServiceClient<Channel>,
    store: Arc<MemoryApprovals>,
    fake: Arc<FakeIam>,
    _iam: tokio::task::JoinHandle<()>,
}

/// A tonic server with the service on a loopback port. `install` false leaves the slot empty.
async fn serve(install: bool) -> Fixture {
    serve_with(install, None).await
}

/// Like [`serve`], with the principal check of the access rule.
async fn serve_with(install: bool, kinds: Option<Arc<dyn PrincipalCheck>>) -> Fixture {
    let (fake, iam, task) = fake_iam().await;
    let store = Arc::new(MemoryApprovals::default());
    store.insert(open_row(1));
    let slot = ApprovalGrpcSlot::default();
    if install {
        slot.install(Arc::new(
            ApprovalDesk::new(store.clone(), Arc::new(TokenKeys::from_bytes(KEY, None)), iam.clone(), support::approvals::approver_clients()).with_access_rule(AccessRule::new(iam, kinds)),
        ))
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

// ---- The queue: decide by the row id, and the list (SMA-799 Task 6) ----

const FORBIDDEN: (Code, &str) = (Code::PermissionDenied, "approval-forbidden");

fn org_prn() -> String {
    format!("prn:pgs:iam:::organization/{ORG}")
}

fn inbox_prn_of(n: u128) -> String {
    open_row(n).inbox.as_prn().canonical()
}

fn by_id(n: u128, kind: ApprovalDecisionKind) -> DecidePendingApprovalRequest {
    DecidePendingApprovalRequest {
        inbox_prn: inbox_prn_of(n),
        approval_id: open_row(n).id.uuid().to_string(),
        decision: kind.into(),
    }
}

fn list(page_size: u32, page_token: &str, inbox: Option<String>) -> ListPendingApprovalsRequest {
    ListPendingApprovalsRequest {
        org_prn: org_prn(),
        inbox_prn: inbox,
        page_size,
        page_token: page_token.to_owned(),
    }
}

/// A row of inbox `n` that expires in `secs` seconds.
fn expiring(n: u128, secs: i64) -> ApprovalRow {
    let mut row = open_row(n);
    row.expires_at = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() + secs).unwrap();
    row
}

#[tokio::test]
async fn the_owner_decides_by_the_row_id() {
    let mut f = serve(true).await;
    for _ in 0..2 {
        let decided = f
            .client
            .decide_pending_approval(req(by_id(1, ApprovalDecisionKind::Approve), Some(OWNER_TOKEN)))
            .await
            .unwrap()
            .into_inner()
            .approval
            .unwrap();
        assert_eq!(decided.state(), ApprovalState::Decided);
        assert_eq!(decided.decision(), ApprovalDecisionKind::Approve);
    }
    assert_eq!(f.store.events(), 1, "a repeat is a success and writes no second event");
    let e = f.client.decide_pending_approval(req(by_id(1, ApprovalDecisionKind::Deny), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::FailedPrecondition, "approval-closed".to_owned()));
    let e = f.client.decide_pending_approval(req(by_id(1, ApprovalDecisionKind::Unspecified), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::InvalidArgument, "invalid-request-body".to_owned()));
}

#[tokio::test]
async fn an_expired_or_archived_row_is_closed_by_the_row_id() {
    let mut f = serve(true).await;
    f.store.insert(expiring(2, -10));
    let e = f.client.decide_pending_approval(req(by_id(2, ApprovalDecisionKind::Approve), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::FailedPrecondition, "approval-expired".to_owned()));
    f.store.insert_archived(open_row(3));
    let e = f.client.decide_pending_approval(req(by_id(3, ApprovalDecisionKind::Approve), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::FailedPrecondition, "approval-closed".to_owned()));
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn an_admin_a_stranger_and_an_unknown_inbox_get_the_same_answer_with_no_row_read() {
    let mut f = serve(true).await;
    // The fake IAM allows every action, so `OTHER_USER_TOKEN` is an admin of the org here.
    let mut deltas = Vec::new();
    let mut inbox_reads = Vec::new();
    for step in ["admin", "stranger", "unknown inbox", "unknown row of a real inbox"] {
        if step == "stranger" {
            f.fake.deny_action(MANAGE_AGENTS_ACTION);
        }
        let (introspections, authorizations, reads) = (f.fake.introspections(), f.fake.authorizations(), f.store.inbox_reads());
        let mut request = by_id(1, ApprovalDecisionKind::Approve);
        match step {
            "unknown inbox" => request.inbox_prn = inbox_prn_of(77),
            "unknown row of a real inbox" => request.approval_id = open_row(78).id.uuid().to_string(),
            _ => {}
        }
        let e = f.client.decide_pending_approval(req(request, Some(OTHER_USER_TOKEN))).await.unwrap_err();
        assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()), "{step}");
        deltas.push((f.fake.introspections() - introspections, f.fake.authorizations() - authorizations));
        inbox_reads.push(f.store.inbox_reads() - reads);
    }
    assert!(deltas.iter().all(|d| *d == deltas[0]), "the same kinds of IAM calls: {deltas:?}");
    assert_eq!(inbox_reads, vec![1, 1, 1, 1], "each refused caller makes one read of the inbox and none of a row");
    assert_eq!(f.store.row_reads(), 0, "no approval row is read for a caller who is not the owner");
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn the_id_of_another_inbox_is_not_found_for_the_owner_only() {
    let mut f = serve(true).await;
    f.store.insert(open_row(2));
    // Inbox 1 with the id of the row of inbox 2.
    let mut request = by_id(1, ApprovalDecisionKind::Approve);
    request.approval_id = open_row(2).id.uuid().to_string();
    let e = f.client.decide_pending_approval(req(request.clone(), Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (Code::NotFound, "approval-not-found".to_owned()));
    assert_eq!(f.store.row(open_row(2).id).state, PendingToolCallState::Open);
    // Another caller learns nothing: the same answer as for any refused caller.
    let e = f.client.decide_pending_approval(req(request, Some(OTHER_USER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()));
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn a_wrong_client_an_api_key_and_a_marked_request_are_forbidden_by_the_row_id() {
    let mut f = serve(true).await;
    f.fake.add_oidc_user_from("owner-cli", OWNER, &[ORG], support::fake_iam::FAKE_ISSUER, "paigasus-cli");
    let e = f.client.decide_pending_approval(req(by_id(1, ApprovalDecisionKind::Approve), Some("owner-cli"))).await.unwrap_err();
    assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()), "a wrong client");
    let e = f.client.decide_pending_approval(req(by_id(1, ApprovalDecisionKind::Approve), Some(OWNER_KEY))).await.unwrap_err();
    assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()), "an API key");
    let calls = f.fake.introspections();
    let mut marked = req(by_id(1, ApprovalDecisionKind::Approve), Some(OWNER_TOKEN));
    marked.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from("1").unwrap());
    let e = f.client.decide_pending_approval(marked).await.unwrap_err();
    assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()), "a marked request");
    assert_eq!(f.fake.introspections(), calls, "a marked request makes no IAM call");
    assert_eq!(f.store.row_reads(), 0);
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn the_list_shows_the_earliest_expiry_first_and_pages_without_a_gap() {
    let mut f = serve(true).await;
    f.store.insert(expiring(2, 100));
    f.store.insert(expiring(3, 300));
    f.store.insert(expiring(4, 200));
    f.store.insert(expiring(5, -5));
    f.store.insert_archived(expiring(6, 50));
    let mut seen = Vec::new();
    let mut token = String::new();
    loop {
        let page = f.client.list_pending_approvals(req(list(2, &token, None), Some(OWNER_TOKEN))).await.unwrap().into_inner();
        seen.extend(page.approvals.iter().map(|a| a.approval_id.clone()));
        if page.next_page_token.is_empty() {
            break;
        }
        assert_eq!(page.approvals.len(), 2);
        token = page.next_page_token;
    }
    // Rows 2, 4 and 3 expire in this order, and row 1 (a day) is last. Row 5 expired, row 6 is archived.
    let want: Vec<String> = [2, 4, 3, 1].iter().map(|n| open_row(*n).id.uuid().to_string()).collect();
    assert_eq!(seen, want);
    // A token of another list is refused.
    let page = f.client.list_pending_approvals(req(list(2, "", None), Some(OWNER_TOKEN))).await.unwrap().into_inner();
    assert!(!page.next_page_token.is_empty());
    let e = f
        .client
        .list_pending_approvals(req(list(2, &page.next_page_token, Some(inbox_prn_of(2))), Some(OWNER_TOKEN)))
        .await
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn the_hidden_value_follows_the_access_of_each_row() {
    let mut f = serve(true).await;
    // Inbox 2 belongs to another user. The fake IAM allows every action, so the owner is an
    // admin of the org too: they own inbox 1 and they are an admin of inbox 2.
    f.store.insert_for(open_row(2), OTHER_USER);
    let page = f.client.list_pending_approvals(req(list(0, "", None), Some(OWNER_TOKEN))).await.unwrap().into_inner();
    assert_eq!(page.approvals.len(), 2);
    let own = page.approvals.iter().find(|a| a.inbox_prn == inbox_prn_of(1)).unwrap();
    assert_eq!(own.access(), InboxAccess::Owner);
    assert_eq!(own.hidden(), PendingApprovalHidden::Unspecified);
    assert_eq!(own.approval.as_ref().unwrap().tool, "send_mail");
    let other = page.approvals.iter().find(|a| a.inbox_prn == inbox_prn_of(2)).unwrap();
    assert_eq!(other.access(), InboxAccess::Admin);
    assert_eq!(other.hidden(), PendingApprovalHidden::NotOwner);
    assert!(other.approval.is_none());
    assert_eq!(f.store.row_reads(), 1, "the private columns are read only for the row that gives the approval");

    // An owner with another client sees the row and the reason.
    f.fake.add_oidc_user_from("owner-cli", OWNER, &[ORG], support::fake_iam::FAKE_ISSUER, "paigasus-cli");
    let page = f.client.list_pending_approvals(req(list(0, "", Some(inbox_prn_of(1))), Some("owner-cli"))).await.unwrap().into_inner();
    assert_eq!(page.approvals.len(), 1);
    assert_eq!(page.approvals[0].access(), InboxAccess::Owner);
    assert_eq!(page.approvals[0].hidden(), PendingApprovalHidden::ApproverClientRequired);
    assert!(page.approvals[0].approval.is_none());

    // An admin who owns nothing gets NOT_OWNER for each row.
    let page = f.client.list_pending_approvals(req(list(0, "", None), Some(OTHER_USER_TOKEN))).await.unwrap().into_inner();
    assert_eq!(page.approvals.len(), 2);
    // Find each row by its inbox: the tuple of a row must not move to the other inbox.
    let row_of = |n: u128| page.approvals.iter().find(|a| a.inbox_prn == inbox_prn_of(n)).unwrap_or_else(|| panic!("no row for inbox {n}"));
    let (first, second) = (row_of(1), row_of(2));
    assert_eq!(
        (first.access(), first.hidden(), first.approval.is_some()),
        (InboxAccess::Admin, PendingApprovalHidden::NotOwner, false),
        "inbox 1 belongs to OWNER"
    );
    assert_eq!(
        (second.access(), second.hidden(), second.approval.is_some()),
        (InboxAccess::Owner, PendingApprovalHidden::Unspecified, true),
        "OTHER_USER owns inbox 2"
    );
}

struct Kinds(PrincipalKind);

#[async_trait]
impl PrincipalCheck for Kinds {
    async fn check(&self, _principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
        Ok(PrincipalStanding {
            in_org: true,
            active: true,
            kind: self.0,
        })
    }
}

#[tokio::test]
async fn an_admin_of_a_service_account_inbox_gets_no_approval() {
    let mut f = serve_with(true, Some(Arc::new(Kinds(PrincipalKind::ServiceAccount)))).await;
    f.store.insert_for(open_row(2), Uuid::from_u128(0xdead));
    let page = f.client.list_pending_approvals(req(list(0, "", Some(inbox_prn_of(2))), Some(OWNER_TOKEN))).await.unwrap().into_inner();
    assert_eq!(page.approvals.len(), 1);
    assert_eq!(page.approvals[0].access(), InboxAccess::AdminServiceAccount);
    assert_eq!(page.approvals[0].hidden(), PendingApprovalHidden::NotOwner);
    assert!(page.approvals[0].approval.is_none());
    assert_eq!(f.store.row_reads(), 0);
    // And the admin cannot decide it.
    let mut request = by_id(2, ApprovalDecisionKind::Approve);
    request.inbox_prn = inbox_prn_of(2);
    let e = f.client.decide_pending_approval(req(request, Some(OWNER_TOKEN))).await.unwrap_err();
    assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()));
}

#[tokio::test]
async fn the_list_refuses_an_api_key_a_marked_request_and_an_inbox_of_another_caller() {
    let mut f = serve(true).await;
    let e = f.client.list_pending_approvals(req(list(0, "", None), Some(OWNER_KEY))).await.unwrap_err();
    assert_eq!(e.code(), Code::PermissionDenied);
    let calls = f.fake.introspections();
    let mut marked = req(list(0, "", None), Some(OWNER_TOKEN));
    marked.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from("1").unwrap());
    let e = f.client.list_pending_approvals(marked).await.unwrap_err();
    assert_eq!(e.code(), Code::PermissionDenied);
    assert_eq!(f.fake.introspections(), calls);
    assert_eq!(f.store.row_reads(), 0);

    // Not an admin: an inbox of another person, and an unknown inbox, give the same answer.
    f.fake.deny_action(MANAGE_AGENTS_ACTION);
    let known = f.client.list_pending_approvals(req(list(0, "", Some(inbox_prn_of(1))), Some(OTHER_USER_TOKEN))).await.unwrap_err();
    let unknown = f.client.list_pending_approvals(req(list(0, "", Some(inbox_prn_of(88))), Some(OTHER_USER_TOKEN))).await.unwrap_err();
    assert_eq!((known.code(), known.message()), (unknown.code(), unknown.message()));
    assert_eq!(known.code(), Code::PermissionDenied);
    // A member who is not an admin sees only the own inboxes.
    f.store.insert_for(open_row(2), OTHER_USER);
    let page = f.client.list_pending_approvals(req(list(0, "", None), Some(OTHER_USER_TOKEN))).await.unwrap().into_inner();
    assert_eq!(page.approvals.len(), 1);
    assert_eq!(page.approvals[0].inbox_prn, inbox_prn_of(2));
    // A user who is neither a member nor an admin gets an empty list.
    let page = f.client.list_pending_approvals(req(list(0, "", None), Some(OWNER_OUTSIDE_TOKEN))).await.unwrap().into_inner();
    assert!(page.approvals.is_empty());
    // An IAM outage is an error, never a shorter list.
    f.fake.fail_introspection();
    let e = f.client.list_pending_approvals(req(list(0, "", None), Some(OTHER_USER_TOKEN))).await.unwrap_err();
    assert_eq!(e.code(), Code::Unavailable);
}

#[tokio::test]
async fn a_bad_id_comes_after_the_marker_the_credential_and_the_client_checks() {
    let mut f = serve(true).await;
    let bad = |mut r: DecidePendingApprovalRequest, field: &str| {
        match field {
            "id" => r.approval_id = "x".to_owned(),
            _ => r.inbox_prn = "x".to_owned(),
        }
        r
    };
    for field in ["id", "inbox"] {
        let request = bad(by_id(1, ApprovalDecisionKind::Approve), field);
        // A marked request: approval-forbidden, and no IAM call.
        let calls = f.fake.introspections();
        let mut marked = req(request.clone(), Some(OWNER_TOKEN));
        marked.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from("1").unwrap());
        let e = f.client.decide_pending_approval(marked).await.unwrap_err();
        assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()), "{field}: marked");
        assert_eq!(f.fake.introspections(), calls);
        // No credential.
        let e = f.client.decide_pending_approval(req(request.clone(), None)).await.unwrap_err();
        assert_eq!(refusal(&e), (Code::Unauthenticated, "invalid-token".to_owned()), "{field}: no credential");
        // A wrong client.
        f.fake.add_oidc_user_from("owner-cli", OWNER, &[ORG], support::fake_iam::FAKE_ISSUER, "paigasus-cli");
        let e = f.client.decide_pending_approval(req(request.clone(), Some("owner-cli"))).await.unwrap_err();
        assert_eq!(refusal(&e), (FORBIDDEN.0, FORBIDDEN.1.to_owned()), "{field}: wrong client");
        // A good credential: the bad id is an invalid argument, and no row is read.
        let e = f.client.decide_pending_approval(req(request, Some(OWNER_TOKEN))).await.unwrap_err();
        assert_eq!(e.code(), Code::InvalidArgument, "{field}");
    }
    assert_eq!(f.store.row_reads(), 0);
    assert_eq!(f.store.inbox_reads(), 0);
}

#[tokio::test]
async fn a_marked_request_with_a_bad_id_counts_the_agent_marker_refusal() {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_agent_host::application::approvals::PendingError;
    use paigasus_agent_host::application::approvals::ReplyError;
    let (_fake, iam, _task) = fake_iam().await;
    let store = Arc::new(MemoryApprovals::default());
    store.insert(open_row(1));
    let desk = ApprovalDesk::new(store.clone(), Arc::new(TokenKeys::from_bytes(KEY, None)), iam, support::approvals::approver_clients());
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let called = std::sync::atomic::AtomicBool::new(false);
    let ids = || {
        called.store(true, std::sync::atomic::Ordering::SeqCst);
        Err::<(paigasus_agent_host_core::ids::InboxId, paigasus_agent_host_core::ids::PendingCallId), &str>("bad id")
    };
    let e = desk.decide_pending_with(Some(OWNER_TOKEN), true, ids, None).await.unwrap_err();
    assert_eq!(e, PendingError::Reply(ReplyError::Forbidden));
    assert!(!called.load(std::sync::atomic::Ordering::SeqCst), "the ids are not parsed for a marked request");
    let series = recorder.snapshotter().snapshot().into_vec();
    let value = series.iter().find_map(|(key, _, _, value)| {
        let labels: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
        (key.key().name() == "agent_host_approval_refusals_total" && labels == [("reason", "agent_marker")]).then_some(value)
    });
    assert_eq!(value, Some(&DebugValue::Counter(1)));
    // A good credential and a bad id: the ids error, and nothing is counted as a reply.
    let e = desk
        .decide_pending_with(
            Some(OWNER_TOKEN),
            false,
            || Err::<(paigasus_agent_host_core::ids::InboxId, paigasus_agent_host_core::ids::PendingCallId), &str>("bad id"),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(e, PendingError::Ids("bad id"));
    assert_eq!(store.row_reads(), 0);
}

/// A store that delegates to the memory store and loses every row of a batch read.
struct LosesBatch(Arc<MemoryApprovals>);

#[async_trait]
impl paigasus_agent_host::application::approvals::ApprovalStore for LosesBatch {
    async fn load(&self, id: paigasus_agent_host_core::ids::PendingCallId) -> Result<Option<paigasus_agent_host::application::approvals::StoredApproval>, paigasus_agent_host_core::ports::StoreError> {
        self.0.load(id).await
    }
    async fn load_in(
        &self,
        inbox: &paigasus_agent_host_core::ids::InboxId,
        id: paigasus_agent_host_core::ids::PendingCallId,
    ) -> Result<Option<paigasus_agent_host::application::approvals::StoredApproval>, paigasus_agent_host_core::ports::StoreError> {
        self.0.load_in(inbox, id).await
    }
    async fn load_batch(
        &self,
        _org: Uuid,
        _keys: &[(paigasus_agent_host_core::ids::InboxId, paigasus_agent_host_core::ids::PendingCallId)],
    ) -> Result<Vec<paigasus_agent_host::application::approvals::StoredApproval>, paigasus_agent_host_core::ports::StoreError> {
        Ok(Vec::new())
    }
    async fn inbox_principal(&self, inbox: &paigasus_agent_host_core::ids::InboxId) -> Result<Option<PrincipalId>, paigasus_agent_host_core::ports::StoreError> {
        self.0.inbox_principal(inbox).await
    }
    async fn inbox_facts(&self, inbox: &paigasus_agent_host_core::ids::InboxId) -> Result<Option<paigasus_agent_host::application::operator::InboxFacts>, paigasus_agent_host_core::ports::StoreError> {
        self.0.inbox_facts(inbox).await
    }
    async fn decide(
        &self,
        inbox: &paigasus_agent_host_core::ids::InboxId,
        id: paigasus_agent_host_core::ids::PendingCallId,
        decision: paigasus_agent_host_core::deferral::Decision,
        prn: &str,
    ) -> Result<paigasus_agent_host::application::approvals::DecideResult, paigasus_agent_host_core::ports::StoreError> {
        self.0.decide(inbox, id, decision, prn).await
    }
    async fn list_pending(
        &self,
        query: &paigasus_agent_host::application::approvals::PendingQuery,
    ) -> Result<Vec<paigasus_agent_host::application::approvals::PendingRow>, paigasus_agent_host_core::ports::StoreError> {
        self.0.list_pending(query).await
    }
}

#[tokio::test]
async fn a_row_that_the_batch_read_misses_is_an_error_and_not_a_shorter_page() {
    use paigasus_agent_host::application::agents::AdminError;
    use paigasus_agent_host::application::auth::{Caller, CallerKind};
    let (_fake, iam, _task) = fake_iam().await;
    let store = Arc::new(MemoryApprovals::default());
    store.insert(open_row(1));
    let desk = ApprovalDesk::new(Arc::new(LosesBatch(store)), Arc::new(TokenKeys::from_bytes(KEY, None)), iam, support::approvals::approver_clients());
    let owner = Caller {
        principal: PrincipalId::from_uuid(OWNER),
        credential: paigasus_agent_host::adapters::iam::CallerCredential::Bearer("t".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: vec![ORG],
            issuer: support::fake_iam::FAKE_ISSUER.to_owned(),
            authorized_party: Some(support::fake_iam::APPROVER_CLIENT.to_owned()),
        },
    };
    let e = desk.list_pending(&owner, ORG, None, 10, "").await.unwrap_err();
    assert_eq!(e, AdminError::Internal);
}

/// `main` builds one access rule for the desk and the operator API (one cache, one limit of lookups).
/// Both must hold the same `Arc`, and not a copy.
#[tokio::test]
async fn the_desk_and_the_operator_api_share_one_access_rule() {
    use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
    use paigasus_agent_host::application::operator::OperatorAdmin;
    let (_fake, iam, _task) = fake_iam().await;
    let rule = Arc::new(AccessRule::new(Arc::clone(&iam), None));
    let _desk = ApprovalDesk::new(
        Arc::new(MemoryApprovals::default()),
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        iam,
        support::approvals::approver_clients(),
    )
    .with_access_rule(Arc::clone(&rule));
    let _admin = OperatorAdmin::new(
        Arc::new(PgOperatorStore::new(sea_orm::DatabaseConnection::default())),
        Arc::clone(&rule),
        support::operator_memory::operator_memory(),
    );
    // The test, the desk and the operator API each hold one reference.
    assert_eq!(Arc::strong_count(&rule), 3);
}
