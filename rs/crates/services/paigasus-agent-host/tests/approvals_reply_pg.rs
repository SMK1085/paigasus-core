// SPDX-License-Identifier: Apache-2.0

//! The reply endpoint of deferred tool calls against a real Postgres (spec 6.10): the
//! conditional update `open → decided` and the decision event in one transaction, the idempotent
//! repeat (C14), the approver checks (D1, C13, C47) and the closed and expired answers.
//!
//! The requests go through the HTTP router with `ApprovalDesk`, the Postgres store and a fake
//! gRPC IAM.

mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Method, Request, StatusCode};
use jiff::Timestamp;
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::inbox_repository::PgInboxRepository;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::approvals::{ApprovalDesk, ApprovalRow};
use paigasus_agent_host_core::ids::InboxId;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::Value;
use support::approvals::{KEY, ORG, OTHER_USER_TOKEN, OWNER, OWNER_KEY, OWNER_OUTSIDE_TOKEN, OWNER_TOKEN, fake_iam, open_row, principal_prn, token_of};
use support::inbox::{insert_inbox, migrated_postgres};
use support::{scalar_bool, scalar_i64};
use tower::ServiceExt;
use uuid::Uuid;

const AGENT: Uuid = Uuid::from_u128(0xc1);
const RUN: Uuid = Uuid::from_u128(0x4001);
const APPROVE: &str = r#"{"decision":"approve"}"#;
const DENY: &str = r#"{"decision":"deny"}"#;

struct Setup {
    _node: support::TestPostgres,
    _iam: tokio::task::JoinHandle<()>,
    fake: Arc<support::fake_iam::FakeIam>,
    db: DatabaseConnection,
    app: Router,
    row: ApprovalRow,
    token: String,
}

/// The row `open_row(n)` in the inbox of the test.
fn row_of(n: u128) -> ApprovalRow {
    let mut row = open_row(n);
    row.inbox = InboxId::new(ORG, Uuid::from_u128(0x2001));
    row
}

/// Insert `row`, its thread and the run that deferred it.
async fn insert_row(db: &DatabaseConnection, row: &ApprovalRow) {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO thread (id, inbox_id) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING",
        [row.thread.uuid().into(), row.inbox.uuid().into()],
    ))
    .await
    .expect("insert thread");
    db.execute_unprepared(&format!(
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ('{RUN}', '{}', '{}', 1, 'deferred') ON CONFLICT (id) DO NOTHING",
        row.inbox.uuid(),
        row.thread.uuid()
    ))
    .await
    .expect("insert run");
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO pending_tool_call (id, inbox_id, thread_id, run_id, deferral_id, call_id, tool, handoff_path, prompt, \
         display_args, display_truncated, args_hash, token_nonce, state, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, '{}', $8, $9, $10, $11, $12, $13, to_timestamp($14::bigint))",
        [
            row.id.uuid().into(),
            row.inbox.uuid().into(),
            row.thread.uuid().into(),
            RUN.into(),
            row.deferral_id.as_str().into(),
            row.call_id.as_str().into(),
            row.tool.clone().into(),
            row.prompt.clone().into(),
            row.display_args.clone().into(),
            row.display_truncated.into(),
            row.args_hash.as_bytes().to_vec().into(),
            row.token_nonce.to_vec().into(),
            row.state.as_str().into(),
            row.expires_at.as_second().into(),
        ],
    ))
    .await
    .expect("insert pending_tool_call");
}

async fn setup_with(row: ApprovalRow) -> Option<Setup> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, ORG, row.inbox.uuid(), AGENT, OWNER).await;
    insert_row(&db, &row).await;
    let (fake, iam, task) = fake_iam().await;
    let desk = Arc::new(ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(db.clone())),
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        iam,
        support::approvals::approver_clients(),
    ));
    let app = app_router(
        AppState {
            db: db.clone(),
            inboxes: Arc::new(PgInboxRepository::new(db.clone())),
            ingress: None,
            agents: None,
            external_agents: None,
            delivery: None,
            approvals: Some(desk),
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())),
        },
        None,
    );
    let token = token_of(KEY, &row);
    Some(Setup {
        _node: node,
        _iam: task,
        fake,
        db,
        app,
        row,
        token,
    })
}

async fn setup() -> Option<Setup> {
    setup_with(row_of(1)).await
}

async fn send(app: &Router, method: Method, token: &str, bearer: &str, body: Option<&str>) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(format!("/v1/approvals/{token}"))
        .header(AUTHORIZATION, format!("Bearer {bearer}"));
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_owned()));
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

impl Setup {
    async fn post(&self, bearer: &str, body: &str) -> (StatusCode, Value) {
        send(&self.app, Method::POST, &self.token, bearer, Some(body)).await
    }

    async fn get(&self, bearer: &str) -> (StatusCode, Value) {
        send(&self.app, Method::GET, &self.token, bearer, None).await
    }

    async fn events(&self) -> i64 {
        scalar_i64(&self.db, "SELECT count(*) AS n FROM inbox_event WHERE source = 'urn:paigasus:agents:approval'").await
    }

    async fn state(&self) -> String {
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT state || '/' || coalesce(decision, '-') AS v FROM pending_tool_call WHERE id = $1",
                [self.row.id.uuid().into()],
            ))
            .await
            .unwrap()
            .unwrap();
        row.try_get("", "v").unwrap()
    }

    async fn exec(&self, sql: &str) {
        self.db.execute_unprepared(sql).await.expect("exec");
    }
}

#[tokio::test]
async fn an_approve_records_the_decision_and_one_event() {
    let Some(s) = setup().await else { return };
    let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "decided");
    assert_eq!(body["decision"], "approve");
    assert_eq!(s.state().await, "decided/approve");
    assert_eq!(s.events().await, 1);

    let id = s.row.id.uuid();
    let decided_by: String =
        s.db.query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT decided_by AS v FROM pending_tool_call WHERE id = $1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "v")
        .unwrap();
    assert_eq!(decided_by, principal_prn(OWNER));
    let event =
        s.db.query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT e.ce_id, e.ce_type, e.thread_id, e.inbox_id, e.envelope::text AS envelope, \
             (EXTRACT(EPOCH FROM p.decided_at) * 1000000)::bigint AS decided_us \
             FROM inbox_event e JOIN pending_tool_call p ON p.inbox_id = e.inbox_id WHERE e.source = 'urn:paigasus:agents:approval'",
        ))
        .await
        .unwrap()
        .unwrap();
    let ce_id: String = event.try_get("", "ce_id").unwrap();
    assert_eq!(ce_id, format!("approval:{id}"));
    assert_eq!(event.try_get::<String>("", "ce_type").unwrap(), "agents.approval.decision");
    assert_eq!(event.try_get::<Option<Uuid>>("", "thread_id").unwrap(), Some(s.row.thread.uuid()));
    assert_eq!(event.try_get::<Uuid>("", "inbox_id").unwrap(), s.row.inbox.uuid());
    let envelope: Value = serde_json::from_str(&event.try_get::<String>("", "envelope").unwrap()).unwrap();
    let parsed = paigasus_cloudevents::parse(envelope.to_string().as_bytes()).unwrap();
    assert_eq!(parsed.actorprn(), Some(principal_prn(OWNER).as_str()));
    assert_eq!(parsed.schemaversion(), Some(1));
    assert_eq!(parsed.threadid(), Some(s.row.thread.uuid().hyphenated().to_string().as_str()));
    let decided_us: i64 = event.try_get("", "decided_us").unwrap();
    assert_eq!(parsed.time(), Some(Timestamp::from_microsecond(decided_us).unwrap()), "the event time is the decision time");
    assert_eq!(parsed.data(), Some(&serde_json::json!({ "deferralId": "def-1", "kind": "APPROVAL_DECISION_KIND_APPROVE" })));
    assert!(!envelope.to_string().contains(&s.token), "the event holds no token");
}

#[tokio::test]
async fn a_duplicate_approve_is_200_with_one_event() {
    let Some(s) = setup().await else { return };
    for _ in 0..2 {
        let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["decision"], "approve");
    }
    assert_eq!(s.events().await, 1);
}

#[tokio::test]
async fn approve_then_deny_is_closed() {
    let Some(s) = setup().await else { return };
    assert_eq!(s.post(OWNER_TOKEN, APPROVE).await.0, StatusCode::OK);
    let (status, body) = s.post(OWNER_TOKEN, DENY).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "approval-closed");
    assert_eq!(s.state().await, "decided/approve");
    assert_eq!(s.events().await, 1);
}

#[tokio::test]
async fn a_reply_to_a_superseded_row_is_closed() {
    let Some(s) = setup().await else { return };
    s.exec(&format!("UPDATE pending_tool_call SET state = 'superseded' WHERE id = '{}'", s.row.id.uuid())).await;
    let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "approval-closed");
    assert_eq!(s.state().await, "superseded/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn two_concurrent_replies_make_one_event() {
    let Some(s) = setup().await else { return };
    // A test transaction holds the row. Both replies arrive and wait on its lock. Then the lock
    // goes. Without the hold, the second reply could start after the first one ends, and the
    // test would pass with no overlap.
    let holder = s.db.begin().await.expect("begin");
    holder
        .execute_unprepared(&format!("SELECT id FROM pending_tool_call WHERE id = '{}' FOR UPDATE", s.row.id.uuid()))
        .await
        .expect("lock the row");
    let driver = async {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while scalar_i64(
            &s.db,
            "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()",
        )
        .await
            < 2
        {
            assert!(tokio::time::Instant::now() < deadline, "fewer than two replies wait on the row lock");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        holder.rollback().await.expect("release");
    };
    let (a, b, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(s.post(OWNER_TOKEN, APPROVE), s.post(OWNER_TOKEN, DENY), driver)
    })
    .await
    .expect("the replies end");
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT], "{a:?} {b:?}");
    assert_eq!(s.events().await, 1);
    let winner = if a.0 == StatusCode::OK { "approve" } else { "deny" };
    assert_eq!(s.state().await, format!("decided/{winner}"));
}

#[tokio::test]
async fn a_reply_after_the_expiry_is_410_with_no_event() {
    let mut row = row_of(1);
    row.expires_at = Timestamp::from_second(Timestamp::now().as_second() - 5).unwrap();
    let Some(s) = setup_with(row).await else { return };
    let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    assert_eq!(body["error"]["code"], "approval-expired");
    assert_eq!(s.events().await, 0);
    assert_eq!(s.state().await, "open/-");
}

/// The ledger ruling: a row with a decision answers by that decision, also after its expiry time.
/// The row is inserted with an expiry time in the past, so the token is signed over the stored
/// `expires_at`. Only the decision columns change after the insert, and the MAC does not cover
/// them.
#[tokio::test]
async fn a_decided_row_answers_by_its_decision_after_the_expiry() {
    let mut row = row_of(1);
    row.expires_at = Timestamp::from_second(Timestamp::now().as_second() - 5).unwrap();
    let Some(s) = setup_with(row).await else { return };
    s.exec(&format!(
        "UPDATE pending_tool_call SET state = 'decided', decision = 'approve', decided_by = '{}', decided_at = now() WHERE id = '{}'",
        principal_prn(OWNER),
        s.row.id.uuid()
    ))
    .await;

    let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::OK, "the same decision is a repeat: {body}");
    assert_eq!(body["decision"], "approve");

    let (status, body) = s.post(OWNER_TOKEN, DENY).await;
    assert_eq!(status, StatusCode::CONFLICT, "another decision is closed, not expired: {body}");
    assert_eq!(body["error"]["code"], "approval-closed");

    assert_eq!(s.state().await, "decided/approve");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn a_row_in_the_expired_state_is_410() {
    let mut row = row_of(1);
    row.state = paigasus_agent_host_core::deferral::PendingToolCallState::Expired;
    let Some(s) = setup_with(row).await else { return };
    let (status, body) = s.post(OWNER_TOKEN, DENY).await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    assert_eq!(body["error"]["code"], "approval-expired");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn the_wrong_user_is_forbidden_and_the_row_stays_open() {
    let Some(s) = setup().await else { return };
    for (status, body) in [s.get(OTHER_USER_TOKEN).await, s.post(OTHER_USER_TOKEN, APPROVE).await] {
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "approval-forbidden");
    }
    assert_eq!(s.state().await, "open/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn another_client_is_forbidden_and_the_row_stays_open() {
    let Some(s) = setup().await else { return };
    s.fake.add_oidc_user_from("owner-cli", OWNER, &[ORG], support::fake_iam::FAKE_ISSUER, "paigasus-cli");
    let (status, body) = s.post("owner-cli", APPROVE).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "approval-forbidden");
    assert_eq!(s.state().await, "open/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn a_forwarded_link_is_forbidden_and_the_owner_can_still_approve() {
    let Some(s) = setup().await else { return };
    assert_eq!(s.post(OTHER_USER_TOKEN, DENY).await.0, StatusCode::FORBIDDEN);
    assert_eq!(s.post(OTHER_USER_TOKEN, APPROVE).await.0, StatusCode::FORBIDDEN);
    let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(s.state().await, "decided/approve");
    assert_eq!(s.events().await, 1);
}

#[tokio::test]
async fn an_api_key_of_the_owner_is_forbidden() {
    let Some(s) = setup().await else { return };
    for (status, body) in [s.get(OWNER_KEY).await, s.post(OWNER_KEY, APPROVE).await] {
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "approval-forbidden");
    }
    assert_eq!(s.state().await, "open/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn a_user_of_another_org_is_forbidden_on_get_and_post() {
    let Some(s) = setup().await else { return };
    for (status, body) in [s.get(OWNER_OUTSIDE_TOKEN).await, s.post(OWNER_OUTSIDE_TOKEN, APPROVE).await] {
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "approval-forbidden");
    }
    assert_eq!(s.state().await, "open/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn an_archived_agent_is_closed() {
    let Some(s) = setup().await else { return };
    s.exec(&format!("UPDATE agent SET archived_at = now() WHERE id = '{AGENT}'")).await;
    for (status, body) in [s.get(OWNER_TOKEN).await, s.post(OWNER_TOKEN, APPROVE).await] {
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "approval-closed");
    }
    assert_eq!(s.state().await, "open/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn a_retry_after_executing_is_still_200() {
    let Some(s) = setup().await else { return };
    assert_eq!(s.post(OWNER_TOKEN, APPROVE).await.0, StatusCode::OK);
    s.exec(&format!(
        "UPDATE pending_tool_call SET state = 'executing', executing_at = now(), executing_run_id = '{RUN}' WHERE id = '{}'",
        s.row.id.uuid()
    ))
    .await;
    let (status, body) = s.post(OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "executing");
    assert_eq!(body["decision"], "approve");
    // The other decision is still closed.
    assert_eq!(s.post(OWNER_TOKEN, DENY).await.0, StatusCode::CONFLICT);
    assert_eq!(s.events().await, 1);
    assert!(scalar_bool(&s.db, &format!("SELECT state = 'executing' AS v FROM pending_tool_call WHERE id = '{}'", s.row.id.uuid())).await);
}

#[tokio::test]
async fn the_store_rolls_back_when_the_event_finds_the_agent_archived() {
    use paigasus_agent_host::application::approvals::{ApprovalStore, DecideResult};
    use paigasus_agent_host_core::deferral::Decision;
    let Some(s) = setup().await else { return };
    // The agent is archived after the checks of the desk: only the event insert can see it.
    s.exec(&format!("UPDATE agent SET archived_at = now() WHERE id = '{AGENT}'")).await;
    let result = PgApprovalStore::new(s.db.clone())
        .decide(&s.row.inbox, s.row.id, Decision::Approve, &principal_prn(OWNER))
        .await
        .expect("decide");
    assert!(matches!(result, DecideResult::Archived), "{result:?}");
    assert_eq!(s.state().await, "open/-", "the update rolled back");
    assert_eq!(s.events().await, 0);
}
