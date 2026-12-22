// SPDX-License-Identifier: Apache-2.0

//! Step 5c of the run commit against a real Postgres (the agent timers spec §4.3): the timer
//! changes of a run go into the run transaction with `PgTimerStore::apply_in`. Only a completed,
//! stopped or deferred run writes them. An archived agent gets no timer change. Empty changes
//! take no agent lock.

mod support;

use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::ids::{InboxId, ThreadId, TimerId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::run::{CommitError, EventDelay, RunClass, RunRecord, RunUsage};
use paigasus_agent_host_core::timer::{BundledTzResolver, Note, Timer, TimerCaps, TimerChanges, TimerKind, TimerOrigin, TimerParts, TimerStatus};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::json;
use support::approvals::{APPROVAL_TTL_SECS, approvals_committer, deferred_call};
use support::commit::{committer, committer_with_timers, completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{backend_pid, insert_pending_event, wait_until_blocked_by};
use support::timer::insert_follow_up_row;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
const ORG: u128 = 1;
const INBOX: u128 = 2;
const AGENT: u128 = 3;
const PRINCIPAL: u128 = 4;
const OTHER_INBOX: u128 = 5;
const OTHER_PRINCIPAL: u128 = 6;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// One test: a migrated database, one inbox with one claimed event, and a held lease.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    handle: LeaseHandle,
    claim: Claim,
}

async fn setup() -> Option<Setup> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(INBOX), u(AGENT), u(PRINCIPAL)).await;
    insert_pending_event(&db, u(INBOX), u(10), 20).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let mut handle = store.acquire(&inbox(), "w1", TTL).await.expect("acquire").expect("some");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = store.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    Some(Setup { _node: node, db, handle, claim })
}

fn inbox() -> InboxId {
    InboxId::new(u(ORG), u(INBOX))
}

/// One active agent follow-up of `inbox` on the thread of the claim, due in one hour.
fn follow_up(s: &Setup, inbox: InboxId) -> Timer {
    let at = Timestamp::from_second(Timestamp::now().as_second()).expect("whole second") + SignedDuration::from_hours(1);
    Timer::new(TimerParts {
        id: TimerId::from_uuid(Uuid::new_v4()),
        inbox,
        kind: TimerKind::FollowUp,
        thread: Some(ThreadId::from_uuid(s.claim.thread.uuid())),
        note: Note::parse("check the build").expect("note"),
        origin: TimerOrigin::Agent,
        status: TimerStatus::Active,
        scheduled_at: at,
        next_fire_at: at,
        deferral_id: None,
    })
}

/// Seed one active agent timer of the inbox and return its id.
async fn seed_active(db: &DatabaseConnection) -> Uuid {
    let id = Uuid::new_v4();
    insert_follow_up_row(db, u(INBOX), id, "agent", "date_trunc('second', now() + interval '1 hour')", "seeded").await;
    id
}

/// A record of `class` with one insert of a new timer and one cancel of `cancel`.
async fn record_with(s: &Setup, class: RunClass, insert: &Timer, cancel: Option<Uuid>) -> RunRecord {
    let mut record = completed_record(&s.claim, inbox_scope(&s.db, &inbox()).await);
    record.class = class;
    record.timers = TimerChanges {
        inserts: vec![insert.clone()],
        cancels: cancel.map(|id| (TimerId::from_uuid(id), TimerOrigin::Agent)).into_iter().collect(),
    };
    record
}

fn completed() -> RunClass {
    RunClass::Completed {
        output: None,
        usage: RunUsage::default(),
    }
}

fn timers_committer(db: &DatabaseConnection) -> Arc<PgRunCommitter> {
    committer_with_timers(db, TimerCaps::default())
}

/// A committer with the approval issuer and the timer store, for a deferred run.
fn deferring_committer(db: &DatabaseConnection) -> PgRunCommitter {
    approvals_committer(db, Some(APPROVAL_TTL_SECS)).with_timers(PgTimerStore::new(db.clone(), Arc::new(BundledTzResolver::new())), TimerCaps::default())
}

/// The deferred class with one call, and the session row of that call.
fn deferred(record: &mut RunRecord) {
    let (row, call) = deferred_call("d1", json!({"to": "a@example.test"}), json!({"to": "a@example.test"}));
    record.session = vec![row];
    record.class = RunClass::Deferred {
        output: Some("waiting".to_owned()),
        usage: RunUsage::default(),
        calls: vec![call],
    };
}

async fn status_of(db: &DatabaseConnection, id: Uuid) -> Option<String> {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("SELECT status FROM timer WHERE id = '{id}'")))
        .await
        .expect("query")
        .map(|row| row.try_get::<String>("", "status").expect("status"))
}

async fn run_status(db: &DatabaseConnection) -> String {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, "SELECT status FROM run".to_owned()))
        .await
        .expect("query")
        .expect("the run row")
        .try_get::<String>("", "status")
        .expect("status")
}

async fn agent_timers(db: &DatabaseConnection) -> i64 {
    support::scalar_i64(db, "SELECT count(*)::bigint AS n FROM timer WHERE origin = 'agent'").await
}

async fn archive_agent(db: &DatabaseConnection) {
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(AGENT)))
        .await
        .expect("archive");
}

fn error_lines(text: &str) -> usize {
    text.lines().filter(|l| l.contains("ERROR")).count()
}

#[tokio::test]
async fn a_completed_run_writes_its_inserts_and_cancels() {
    let Some(mut s) = setup().await else { return };
    let old = seed_active(&s.db).await;
    let new = follow_up(&s, inbox());
    let record = record_with(&s, completed(), &new, Some(old)).await;
    timers_committer(&s.db).commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(status_of(&s.db, new.id().uuid()).await.as_deref(), Some("active"));
    assert_eq!(status_of(&s.db, old).await.as_deref(), Some("cancelled"));
    assert_eq!(run_status(&s.db).await, "completed");
}

#[tokio::test]
async fn a_stopped_and_a_deferred_run_write_their_changes() {
    for case in ["stopped", "deferred"] {
        let Some(mut s) = setup().await else { return };
        let old = seed_active(&s.db).await;
        let new = follow_up(&s, inbox());
        let mut record = record_with(&s, completed(), &new, Some(old)).await;
        let committer = if case == "stopped" {
            record.class = RunClass::Stopped {
                output: None,
                reason: "max turns".to_owned(),
                usage: RunUsage::default(),
            };
            timers_committer(&s.db)
        } else {
            deferred(&mut record);
            Arc::new(deferring_committer(&s.db))
        };
        let committed = committer.commit_record(&mut s.handle, record).await.expect("commit");
        assert!(!committed.agent_archived, "{case}");
        assert_eq!(status_of(&s.db, new.id().uuid()).await.as_deref(), Some("active"), "{case}");
        assert_eq!(status_of(&s.db, old).await.as_deref(), Some("cancelled"), "{case}");
        assert_eq!(run_status(&s.db).await, case);
    }
}

#[tokio::test]
async fn a_failed_run_writes_no_timer() {
    let Some(mut s) = setup().await else { return };
    let old = seed_active(&s.db).await;
    let new = follow_up(&s, inbox());
    let retry = s
        .claim
        .events
        .iter()
        .map(|e| EventDelay {
            event: e.id,
            delay: Duration::from_secs(60),
        })
        .collect();
    let class = RunClass::Deterministic {
        error: "timed out".into(),
        retry,
        usage: None,
    };
    let record = record_with(&s, class, &new, Some(old)).await;
    timers_committer(&s.db).commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(run_status(&s.db).await, "failed");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(status_of(&s.db, old).await.as_deref(), Some("active"));
}

/// Empty changes take no agent lock and make no `apply_in` call. The `timer` table is renamed,
/// so any statement of `apply_in` on it would fail the commit.
#[tokio::test]
async fn empty_changes_do_not_lock_the_agent() {
    let Some(mut s) = setup().await else { return };
    s.db.execute_unprepared("ALTER TABLE timer RENAME TO timer_away").await.expect("rename");
    let holder = s.db.begin().await.expect("begin");
    holder
        .execute_unprepared(&format!("SELECT id FROM agent WHERE id = '{}' FOR UPDATE", u(AGENT)))
        .await
        .expect("lock the agent row");
    let record = completed_record(&s.claim, inbox_scope(&s.db, &inbox()).await);
    let result = tokio::time::timeout(Duration::from_secs(5), timers_committer(&s.db).commit_record(&mut s.handle, record)).await;
    holder.rollback().await.expect("rollback");
    result.expect("the commit does not wait on the agent row").expect("commit");
    assert_eq!(run_status(&s.db).await, "completed");
}

/// The positive control of the test above: a commit with a timer change waits on the agent row.
#[tokio::test]
async fn changes_lock_the_agent() {
    let Some(mut s) = setup().await else { return };
    let new = follow_up(&s, inbox());
    let record = record_with(&s, completed(), &new, None).await;
    let holder = s.db.begin().await.expect("begin");
    let pid = backend_pid(&holder).await;
    holder
        .execute_unprepared(&format!("SELECT id FROM agent WHERE id = '{}' FOR UPDATE", u(AGENT)))
        .await
        .expect("lock the agent row");
    let committer = timers_committer(&s.db);
    let db = s.db.clone();
    let commit = tokio::spawn(async move {
        let result = committer.commit_record(&mut s.handle, record).await;
        (s, result)
    });
    wait_until_blocked_by(&db, pid, Duration::from_secs(4)).await;
    holder.rollback().await.expect("rollback");
    let (s, result) = commit.await.expect("join");
    result.expect("commit");
    assert_eq!(status_of(&s.db, new.id().uuid()).await.as_deref(), Some("active"));
}

#[tokio::test]
async fn a_cap_filled_by_a_concurrent_change_is_store() {
    let Some(mut s) = setup().await else { return };
    let new = follow_up(&s, inbox());
    let record = record_with(&s, completed(), &new, None).await;
    let caps = TimerCaps {
        max_active_per_inbox: 1,
        ..TimerCaps::default()
    };
    seed_active(&s.db).await;
    let (logs, guard) = paigasus_logging::test_support::capture_logs();
    let err = committer_with_timers(&s.db, caps).commit_record(&mut s.handle, record).await.expect_err("the cap is full");
    let text = logs.text();
    drop(guard);
    assert!(matches!(err, CommitError::Store(_)), "{err:?}");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(run_status(&s.db).await, "running");
    assert_eq!(support::scalar_i64(&s.db, "SELECT count(*)::bigint AS n FROM session_event").await, 0);
    // A `Store` error is transient: the committer tries `STORE_ATTEMPTS` (3) transactions, and each
    // one runs step 5c once.
    assert_eq!(apply_attempts(&text), STORE_ATTEMPTS, "{text}");
}

/// `STORE_ATTEMPTS` of the run commit: the most transactions for a transient `Store` error.
const STORE_ATTEMPTS: usize = 3;

/// The count of the step 5c attempts in `text`: each `apply_in` takes the lease row lock once, in
/// the span of step 5c.
fn apply_attempts(text: &str) -> usize {
    text.lines()
        .filter(|l| l.contains("agent_host.timers.apply") && l.contains("SELECT 1 FROM inbox_lease WHERE inbox_id = $1 FOR UPDATE"))
        .count()
}

#[tokio::test]
async fn an_agent_budget_spent_by_a_concurrent_change_is_store() {
    let Some(mut s) = setup().await else { return };
    let new = follow_up(&s, inbox());
    let record = record_with(&s, completed(), &new, None).await;
    let caps = TimerCaps {
        max_agent_timers_created_per_day: 1,
        ..TimerCaps::default()
    };
    seed_active(&s.db).await;
    let (logs, guard) = paigasus_logging::test_support::capture_logs();
    let err = committer_with_timers(&s.db, caps).commit_record(&mut s.handle, record).await.expect_err("the budget is spent");
    let text = logs.text();
    drop(guard);
    assert!(matches!(&err, CommitError::Store(m) if m.contains("budget")), "{err:?}");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(run_status(&s.db).await, "running");
    assert_eq!(apply_attempts(&text), STORE_ATTEMPTS, "{text}");
}

#[tokio::test]
async fn an_insert_that_is_not_active_is_refused() {
    let Some(mut s) = setup().await else { return };
    let active = follow_up(&s, inbox());
    let paused = Timer::new(TimerParts {
        id: active.id(),
        inbox: inbox(),
        kind: TimerKind::FollowUp,
        thread: Some(ThreadId::from_uuid(s.claim.thread.uuid())),
        note: Note::parse("check the build").expect("note"),
        origin: TimerOrigin::Agent,
        status: TimerStatus::Paused,
        scheduled_at: active.scheduled_at(),
        next_fire_at: active.next_fire_at(),
        deferral_id: None,
    });
    let record = record_with(&s, completed(), &paused, None).await;
    let (logs, guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
    let err = timers_committer(&s.db).commit_record(&mut s.handle, record).await.expect_err("refused");
    let text = logs.text();
    drop(guard);
    assert!(matches!(err, CommitError::Refused(_)), "{err:?}");
    assert_eq!(status_of(&s.db, paused.id().uuid()).await, None);
    assert_eq!(run_status(&s.db).await, "running");
    assert_eq!(error_lines(&text), 1, "{text}");
    assert!(text.contains("invalid_insert"), "{text}");
    assert!(!text.contains(&paused.id().uuid().to_string()), "the log names the variant only: {text}");
}

#[tokio::test]
async fn a_completed_run_after_an_archive_writes_no_timer() {
    let Some(mut s) = setup().await else { return };
    let old = seed_active(&s.db).await;
    let new = follow_up(&s, inbox());
    let record = record_with(&s, completed(), &new, Some(old)).await;
    archive_agent(&s.db).await;
    let (logs, guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::INFO);
    let committed = timers_committer(&s.db).commit_record(&mut s.handle, record).await.expect("commit");
    let text = logs.text();
    drop(guard);
    assert!(!committed.agent_archived, "only a deferred run reports the archive");
    assert_eq!(run_status(&s.db).await, "completed");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(status_of(&s.db, old).await.as_deref(), Some("active"), "the step cancels nothing");
    // One info line with the run and the counts only.
    let dropped: Vec<&str> = text.lines().filter(|l| l.contains("drops the timer changes")).collect();
    assert_eq!(dropped.len(), 1, "{text}");
    assert!(
        dropped[0].contains("INFO") && dropped[0].contains("run_id=") && dropped[0].contains("inserts=1") && dropped[0].contains("cancels=1"),
        "{text}"
    );
    for secret in ["check the build", &new.id().uuid().to_string(), &old.to_string()] {
        assert!(!dropped[0].contains(secret), "the line holds {secret:?}: {text}");
    }
}

#[tokio::test]
async fn a_deferred_run_of_an_archived_agent_writes_no_timer() {
    let Some(mut s) = setup().await else { return };
    let old = seed_active(&s.db).await;
    let new = follow_up(&s, inbox());
    let mut record = record_with(&s, completed(), &new, Some(old)).await;
    deferred(&mut record);
    archive_agent(&s.db).await;
    let committed = deferring_committer(&s.db).commit_record(&mut s.handle, record).await.expect("commit");
    assert!(committed.agent_archived);
    assert_eq!(run_status(&s.db).await, "stopped");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(status_of(&s.db, old).await.as_deref(), Some("active"));
    assert_eq!(agent_timers(&s.db).await, 1);
}

#[tokio::test]
async fn an_insert_for_another_inbox_is_refused() {
    let Some(mut s) = setup().await else { return };
    insert_inbox(&s.db, u(ORG), u(OTHER_INBOX), u(AGENT), u(OTHER_PRINCIPAL)).await;
    let new = follow_up(&s, InboxId::new(u(ORG), u(OTHER_INBOX)));
    let record = record_with(&s, completed(), &new, None).await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
    let err = timers_committer(&s.db).commit_record(&mut s.handle, record).await.expect_err("refused");
    assert!(matches!(err, CommitError::Refused(_)), "{err:?}");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(run_status(&s.db).await, "running");
    let text = logs.text();
    assert_eq!(error_lines(&text), 1, "{text}");
    assert!(text.contains("inbox_mismatch"), "{text}");
    assert!(!text.contains(&new.id().uuid().to_string()), "the log names the variant only: {text}");
}

#[tokio::test]
async fn a_record_with_timers_and_no_timer_store_is_refused() {
    let Some(mut s) = setup().await else { return };
    let new = follow_up(&s, inbox());
    let record = record_with(&s, completed(), &new, None).await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
    let err = committer(&s.db).commit_record(&mut s.handle, record).await.expect_err("refused");
    assert!(matches!(err, CommitError::Refused(_)), "{err:?}");
    assert_eq!(status_of(&s.db, new.id().uuid()).await, None);
    assert_eq!(run_status(&s.db).await, "running");
    let text = logs.text();
    assert_eq!(error_lines(&text), 1, "{text}");
}
