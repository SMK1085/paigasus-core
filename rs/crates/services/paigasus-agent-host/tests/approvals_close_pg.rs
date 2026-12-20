// SPDX-License-Identifier: Apache-2.0

//! The thread-close cleanup against a real Postgres: a commit that closes a thread with an open
//! deferral resolves the live rows, cancels their expiry timers, clears `open_deferral` and
//! unparks the events of the thread, in the same transaction.
//!
//! Each test makes the deferred thread with a real defer commit: two calls, two open rows, two
//! active expiry timers. Then it adds one parked event on the thread. The last two tests archive
//! the agent before the defer commit.

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Method, Request, StatusCode};
use paigasus_agent_host::adapters::approvals::decision_data::{DecisionFacts, build_decision_event};
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::inbox_repository::{PgInboxRepository, insert_event_in};
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::pending_calls::close_thread_with_cleanup;
use paigasus_agent_host::application::approvals::{ApprovalDesk, ApprovalStore, DecideResult};
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::deferral::{Decision, PendingToolCallState};
use paigasus_agent_host_core::ids::{AgentId, DeferralId, EventId, InboxId, PendingCallId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::ports::{AgentRegistry, InsertOutcome, LeaseRepository};
use paigasus_agent_host_core::run::{EventDelay, RunClass, RunRecord, RunUsage};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};
use support::approvals::{APPROVAL_TTL_SECS, KEY, ORG, OWNER, OWNER_TOKEN, approvals_committer, deferred_call, fake_iam, principal_prn};
use support::commit::{completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{backend_pid, insert_event_on_thread, insert_pending_event, wait_until_blocked_by};
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use tower::ServiceExt;
use uuid::Uuid;

const INBOX: Uuid = Uuid::from_u128(0x2001);
const AGENT: Uuid = Uuid::from_u128(0xc1);
/// The event of the deferring run.
const FIRST_EVENT: Uuid = Uuid::from_u128(0x10);
/// The event of the resuming run.
const RESUME_EVENT: Uuid = Uuid::from_u128(0x11);
/// The parked event of the deferred thread.
const PARKED_EVENT: Uuid = Uuid::from_u128(0x12);
const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
/// The error text of a run that fills the context window (`ModelError::ContextLengthExceeded`).
const CONTEXT_LIMIT: &str = "the model refused the request: the context window is full";

fn claim_config() -> ClaimConfig {
    ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    }
}

/// One test: a migrated database, one inbox of `OWNER` with two channels, and a thread with an
/// open deferral of two calls (`d1`, `d2`) and one parked event. The lease handle stays held.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    url: String,
    db: DatabaseConnection,
    store: PgLeaseStore,
    handle: LeaseHandle,
    thread: Uuid,
}

/// The database, the inbox and one claimed event. `thread` is the thread of the claimed run.
async fn claimed() -> Option<(Setup, Claim)> {
    let (node, url, db) = migrated_postgres().await?;
    insert_inbox(&db, ORG, INBOX, AGENT, OWNER).await;
    insert_channel(&db, ORG, OWNER, "webhook", true).await;
    insert_channel(&db, ORG, OWNER, "email", true).await;
    insert_pending_event(&db, INBOX, FIRST_EVENT, 20).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(ORG, INBOX), "w1", TTL).await.expect("acquire").expect("some");
    let claim = store.claim_events(&mut handle, &claim_config()).await.expect("claim").expect("some");
    let thread = scalar_uuid(&db, &format!("SELECT thread_id AS v FROM run WHERE id = '{}'", claim.run.uuid())).await;
    let s = Setup {
        _node: node,
        url,
        db,
        store,
        handle,
        thread,
    };
    Some((s, claim))
}

/// The deferred record of `claim` with the two calls `d1` and `d2`.
async fn deferred_record(db: &DatabaseConnection, claim: &Claim) -> RunRecord {
    let mut record = completed_record(claim, inbox_scope(db, &InboxId::new(ORG, INBOX)).await);
    let (rows, calls): (Vec<_>, Vec<_>) = [
        deferred_call("d1", json!({"to": "a@example.test"}), json!({"to": "a@example.test"})),
        deferred_call("d2", json!({"to": "b@example.test"}), json!({"to": "b@example.test"})),
    ]
    .into_iter()
    .unzip();
    record.session = rows;
    record.class = RunClass::Deferred {
        output: Some("waiting".to_owned()),
        usage: RunUsage::default(),
        calls,
    };
    record
}

async fn setup() -> Option<Setup> {
    let (mut s, claim) = claimed().await?;
    let record = deferred_record(&s.db, &claim).await;
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("defer commit");
    let thread = s.thread;
    s.db.execute_unprepared(&format!(
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope, thread_id, parked_on, received_at, not_before) \
         VALUES ('{PARKED_EVENT}', '{INBOX}', 'urn:test', '{PARKED_EVENT}', 'agents.x', '{{}}'::jsonb, '{thread}', '{thread}', now(), now() + interval '1 day')"
    ))
    .await
    .expect("insert the parked event");

    // The start state: two live rows, two active expiry timers, the flag and one parked event.
    assert_eq!(s.live_rows().await, 2);
    assert_eq!(s.active_expiry_timers().await, 2);
    assert!(s.open_deferral().await);
    assert_eq!(s.parked_events().await, 1);
    Some(s)
}

async fn scalar_uuid(db: &DatabaseConnection, sql: &str) -> Uuid {
    db.query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<Uuid>("", "v")
        .expect("uuid column named v")
}

impl Setup {
    async fn n(&self, sql: &str) -> i64 {
        scalar_i64(&self.db, sql).await
    }

    async fn live_rows(&self) -> i64 {
        self.n(&format!("SELECT count(*) AS n FROM pending_tool_call WHERE thread_id = '{}' AND state <> 'resolved'", self.thread))
            .await
    }

    async fn active_expiry_timers(&self) -> i64 {
        self.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL AND status = 'active'").await
    }

    async fn open_deferral(&self) -> bool {
        scalar_bool(&self.db, &format!("SELECT open_deferral AS v FROM thread WHERE id = '{}'", self.thread)).await
    }

    async fn parked_events(&self) -> i64 {
        self.n("SELECT count(*) AS n FROM inbox_event WHERE parked_on IS NOT NULL").await
    }

    async fn rows_with(&self, outcome: &str) -> i64 {
        self.n(&format!(
            "SELECT count(*) AS n FROM pending_tool_call WHERE thread_id = '{}' AND state = 'resolved' AND outcome = '{outcome}' AND resolved_at IS NOT NULL",
            self.thread
        ))
        .await
    }

    async fn row_id(&self, deferral: &str) -> PendingCallId {
        PendingCallId::from_uuid(scalar_uuid(&self.db, &format!("SELECT id AS v FROM pending_tool_call WHERE deferral_id = '{deferral}'")).await)
    }

    /// The four facts of a clean close: no live row, no active expiry timer, no open deferral and
    /// no parked event. The parked event is due now, and the thread is closed.
    async fn assert_cleaned_up(&self) {
        assert_eq!(self.live_rows().await, 0, "no live row");
        assert_eq!(self.active_expiry_timers().await, 0, "no active expiry timer");
        assert_eq!(self.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL AND status = 'cancelled'").await, 2);
        assert!(!self.open_deferral().await, "open_deferral is cleared");
        assert_eq!(self.parked_events().await, 0, "no parked event");
        assert!(
            scalar_bool(
                &self.db,
                &format!("SELECT not_before <= now() AND status = 'pending' AS v FROM inbox_event WHERE id = '{PARKED_EVENT}'")
            )
            .await,
            "the unparked event is due now"
        );
        assert!(
            scalar_bool(&self.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", self.thread)).await,
            "the thread is closed"
        );
    }
}

/// A resuming run on the deferred thread ends with `ContextLengthExceeded`: a deterministic end
/// that closes the thread. The failure commit runs the cleanup.
#[tokio::test]
async fn a_resuming_run_that_hits_the_context_limit_cleans_up() {
    let Some(mut s) = setup().await else { return };
    s.handle.record_complete();
    insert_event_on_thread(&s.db, INBOX, RESUME_EVENT, 0, s.thread).await;
    let claim: Claim = s.store.claim_events(&mut s.handle, &claim_config()).await.expect("claim").expect("some");
    assert_eq!(
        scalar_uuid(&s.db, &format!("SELECT thread_id AS v FROM run WHERE id = '{}'", claim.run.uuid())).await,
        s.thread,
        "the run resumes the deferred thread"
    );

    let mut record = completed_record(&claim, inbox_scope(&s.db, &InboxId::new(ORG, INBOX)).await);
    record.class = RunClass::Deterministic {
        error: CONTEXT_LIMIT.to_owned(),
        retry: claim
            .events
            .iter()
            .map(|e| EventDelay {
                event: e.id,
                delay: Duration::from_secs(60),
            })
            .collect(),
        usage: None,
    };
    record.close_thread = true;
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("failure commit");

    s.assert_cleaned_up().await;
    assert_eq!(s.rows_with("abandoned").await, 2);
}

/// `ArchiveAgent` (C43) abandons the rows of the deferred threads of the agent, and the reply
/// endpoint then answers 409 `approval-closed` for one of them.
#[tokio::test]
async fn archive_agent_abandons_the_deferred_rows() {
    let Some(s) = setup().await else { return };
    let token: String =
        s.db.query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT payload->>'token' AS t FROM outbox_message WHERE payload->>'deferral_id' = 'd1'".to_owned(),
        ))
        .await
        .expect("query")
        .expect("row")
        .try_get("", "t")
        .expect("token");

    PgAgentRegistry::new(s.db.clone()).archive(&AgentId::new(ORG, AGENT)).await.expect("archive");

    s.assert_cleaned_up().await;
    assert_eq!(s.rows_with("abandoned").await, 2);

    let (_fake, iam, _task) = fake_iam().await;
    let desk = Arc::new(ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(s.db.clone())),
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        iam,
        support::approvals::approver_clients(),
    ));
    let app = app_router(
        AppState {
            db: s.db.clone(),
            inboxes: Arc::new(PgInboxRepository::new(s.db.clone())),
            ingress: None,
            agents: None,
            delivery: None,
            approvals: Some(desk),
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(s.db.clone())),
        },
        None,
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/v1/approvals/{token}"))
        .header(AUTHORIZATION, format!("Bearer {OWNER_TOKEN}"))
        .body(Body::from(r#"{"decision":"approve"}"#))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let body: Value = serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "approval-closed");
    assert_eq!(s.n("SELECT count(*) AS n FROM inbox_event WHERE source = 'urn:paigasus:agents:approval'").await, 0);
}

/// The ids in `refused` get the outcome `refused`, every other live row gets `abandoned`.
#[tokio::test]
async fn the_helper_marks_refused_rows() {
    let Some(s) = setup().await else { return };
    let d1 = s.row_id("d1").await;
    let txn = s.db.begin().await.expect("begin");
    let counts = close_thread_with_cleanup(&txn, INBOX, s.thread, &[d1]).await.expect("cleanup");
    txn.commit().await.expect("commit");

    assert_eq!((counts.abandoned, counts.refused, counts.abandoned_rows.len()), (1, 1, 1));
    s.assert_cleaned_up().await;
    assert_eq!(s.n(&format!("SELECT count(*) AS n FROM pending_tool_call WHERE id = '{}' AND outcome = 'refused'", d1.uuid())).await, 1);
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE deferral_id = 'd2' AND outcome = 'abandoned'").await, 1);
}

/// A reply that comes after the close finds no open row: the store answers `NotOpen` with the
/// resolved row, and the desk maps that to `approval-closed`. The reply waits on the row lock of
/// the close while the close is open.
#[tokio::test]
async fn a_reply_after_the_close_is_closed() {
    let Some(s) = setup().await else { return };
    let d1 = s.row_id("d1").await;
    let closer = support::connect_pinned(&s.url).await;
    let txn = closer.begin().await.expect("begin");
    close_thread_with_cleanup(&txn, INBOX, s.thread, &[]).await.expect("cleanup");

    let replier = PgApprovalStore::new(support::connect_pinned(&s.url).await);
    let reply = tokio::spawn(async move { replier.decide(&InboxId::new(ORG, INBOX), d1, Decision::Approve, &principal_prn(OWNER)).await });
    wait_until_blocked_by(&s.db, backend_pid(&txn).await, Duration::from_secs(10)).await;
    txn.commit().await.expect("commit the close");

    let result = tokio::time::timeout(Duration::from_secs(10), reply).await.expect("the reply finishes").expect("join").expect("decide");
    let DecideResult::NotOpen { row, .. } = result else { panic!("the close wins: {result:?}") };
    assert_eq!(row.state, PendingToolCallState::Resolved);
    assert_eq!(row.decision, None);
    assert_eq!(s.n("SELECT count(*) AS n FROM inbox_event WHERE source = 'urn:paigasus:agents:approval'").await, 0);
    s.assert_cleaned_up().await;
}

/// A reply that holds the row lock first wins, and the archive waits for it. The reply then
/// inserts its event, which takes a key-share lock on the thread row that the archive holds. The
/// archive locks the thread with `FOR NO KEY UPDATE`, so that insert does not wait, and no
/// deadlock occurs. The row keeps its decision and gets the outcome `abandoned`.
#[tokio::test]
async fn a_reply_that_holds_the_row_delays_the_archive_and_keeps_its_decision() {
    let Some(s) = setup().await else { return };
    let d1 = s.row_id("d1").await;
    let replier = support::connect_pinned(&s.url).await;
    let txn = replier.begin().await.expect("begin");
    // The first statement of the reply: the conditional update of the row. `DECIDE_SQL` is private
    // to the reply store, so this is its text with the values bound.
    txn.execute_unprepared(&format!(
        "UPDATE pending_tool_call SET state = 'decided', decision = 'approve', decided_at = now(), decided_by = 'prn:test' \
         WHERE id = '{}' AND state = 'open' AND decision IS NULL AND expires_at > now()",
        d1.uuid()
    ))
    .await
    .expect("the reply update");

    let registry = PgAgentRegistry::new(support::connect_pinned(&s.url).await);
    let archive = tokio::spawn(async move { registry.archive(&AgentId::new(ORG, AGENT)).await });
    wait_until_blocked_by(&s.db, backend_pid(&txn).await, Duration::from_secs(10)).await;
    // The second statement of the reply: the decision event on the thread, through the insert of
    // the reply store.
    let event = build_decision_event(
        &DecisionFacts {
            row: d1,
            inbox: &InboxId::new(ORG, INBOX),
            thread: ThreadId::from_uuid(s.thread),
            deferral_id: &DeferralId::parse("d1").expect("deferral id"),
            decision: Decision::Approve,
            approver_prn: &principal_prn(OWNER),
            decided_at: jiff::Timestamp::now(),
        },
        EventId::from_uuid(Uuid::from_u128(0x99)),
    )
    .expect("the decision event");
    let inserted = insert_event_in(&txn, &event).await.expect("the reply event does not wait on the archive");
    assert!(matches!(inserted, InsertOutcome::Inserted { .. }), "{inserted:?}");
    txn.commit().await.expect("commit the reply");

    tokio::time::timeout(Duration::from_secs(10), archive)
        .await
        .expect("the archive finishes")
        .expect("join")
        .expect("archive");
    s.assert_cleaned_up().await;
    assert_eq!(
        s.n(&format!(
            "SELECT count(*) AS n FROM pending_tool_call WHERE id = '{}' AND decision = 'approve' AND outcome = 'abandoned'",
            d1.uuid()
        ))
        .await,
        1
    );
    assert_eq!(s.rows_with("abandoned").await, 2);
}

/// The archive runs the cleanup before its timer cancel. So it takes the thread row before the
/// timer rows, as a run commit does. A run commit that holds the thread row and then updates an
/// expiry timer does not deadlock with the archive.
#[tokio::test]
async fn the_archive_cleans_up_before_it_cancels_the_timers() {
    let Some(s) = setup().await else { return };
    let committer = support::connect_pinned(&s.url).await;
    let txn = committer.begin().await.expect("begin");
    txn.execute_unprepared(&format!("UPDATE thread SET last_run_at = now() WHERE id = '{}'", s.thread))
        .await
        .expect("the thread update");

    let registry = PgAgentRegistry::new(support::connect_pinned(&s.url).await);
    let archive = tokio::spawn(async move { registry.archive(&AgentId::new(ORG, AGENT)).await });
    wait_until_blocked_by(&s.db, backend_pid(&txn).await, Duration::from_secs(10)).await;
    txn.execute_unprepared(&format!("UPDATE timer SET updated_at = now() WHERE inbox_id = '{INBOX}' AND deferral_id = 'd1'"))
        .await
        .expect("the timer update does not deadlock with the archive");
    txn.commit().await.expect("commit");

    tokio::time::timeout(Duration::from_secs(10), archive)
        .await
        .expect("the archive finishes")
        .expect("join")
        .expect("archive");
    s.assert_cleaned_up().await;
}

/// The state after a deferred run whose agent was archived first: the run is `stopped`, no
/// pending call row, no expiry timer and no approval request exist, and the thread is closed.
async fn assert_no_deferral_after_the_archive(s: &Setup) {
    assert!(
        scalar_bool(&s.db, "SELECT status = 'stopped' AND error LIKE 'the agent is archived%' AS v FROM run").await,
        "the run stops"
    );
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call").await, 0, "no pending call row");
    assert_eq!(s.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL").await, 0, "no expiry timer");
    assert_eq!(s.n("SELECT count(*) AS n FROM outbox_message WHERE kind = 'approval_request'").await, 0, "no approval request");
    assert!(!s.open_deferral().await);
    assert!(scalar_bool(&s.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", s.thread)).await, "the thread is closed");
    assert_eq!(s.n(&format!("SELECT count(*) AS n FROM inbox_event WHERE id = '{FIRST_EVENT}' AND status = 'done'")).await, 1);
}

/// An archive that commits between the claim and the defer commit (C43): the archive saw no
/// deferred thread, so the defer commit must not write the rows.
#[tokio::test]
async fn a_deferred_run_after_an_archive_requests_no_approval() {
    let Some((mut s, claim)) = claimed().await else { return };
    PgAgentRegistry::new(s.db.clone()).archive(&AgentId::new(ORG, AGENT)).await.expect("archive");
    let record = deferred_record(&s.db, &claim).await;
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");
    assert_no_deferral_after_the_archive(&s).await;
}

/// An archive that holds the agent row while a deferred run commits: the commit waits on the
/// `FOR SHARE` lock of the agent row, then sees the archive.
#[tokio::test]
async fn a_deferred_commit_waits_for_an_open_archive() {
    let Some((mut s, claim)) = claimed().await else { return };
    let archiver = support::connect_pinned(&s.url).await;
    let txn = archiver.begin().await.expect("begin");
    txn.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{AGENT}'"))
        .await
        .expect("archive update");

    let record = deferred_record(&s.db, &claim).await;
    let committer = approvals_committer(&support::connect_pinned(&s.url).await, Some(APPROVAL_TTL_SECS));
    let mut handle = s.handle;
    let commit = tokio::spawn(async move {
        let out = committer.commit_record(&mut handle, record).await;
        (handle, out)
    });
    wait_until_blocked_by(&s.db, backend_pid(&txn).await, Duration::from_secs(10)).await;
    txn.commit().await.expect("commit the archive");

    let (handle, out) = tokio::time::timeout(Duration::from_secs(10), commit).await.expect("the commit finishes").expect("join");
    out.expect("commit");
    s.handle = handle;
    assert_no_deferral_after_the_archive(&s).await;
}
