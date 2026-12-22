// SPDX-License-Identifier: Apache-2.0

//! The claim on an inbox with a deferred thread, against a real Postgres (spec §6.11, C28, C33):
//! the claim parks the events that wait on the deferred thread, so they do not block the inbox,
//! and a dead event of the deferred thread closes it with the thread-close cleanup.
//!
//! Each test makes the deferred thread with a real defer commit: two calls, two open rows, two
//! active expiry timers.

mod support;

use std::time::Duration;

use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::ids::{InboxId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::run::{RunClass, RunUsage};
use paigasus_agent_host_core::timer::TIMER_SOURCE_AGENT;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::json;
use support::approvals::{APPROVAL_TTL_SECS, ORG, OWNER, approvals_committer, deferred_call};
use support::commit::{completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{backend_pid, insert_event_on_thread, insert_pending_event, insert_thread, wait_until_blocked_by};
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use uuid::Uuid;

const INBOX: Uuid = Uuid::from_u128(0x2001);
const AGENT: Uuid = Uuid::from_u128(0xc1);
/// The event of the deferring run.
const FIRST_EVENT: Uuid = Uuid::from_u128(0x10);
/// The event that waits on the deferred thread.
const WAITING_EVENT: Uuid = Uuid::from_u128(0x11);
/// An event of another thread.
const OTHER_EVENT: Uuid = Uuid::from_u128(0x12);
/// Another thread of the inbox.
const OTHER_THREAD: Uuid = Uuid::from_u128(0x70);
/// A predecessor of the deferred thread.
const PREDECESSOR: Uuid = Uuid::from_u128(0x71);
const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: u32 = 5;

fn claim_config() -> ClaimConfig {
    ClaimConfig {
        batch_limit: 20,
        max_attempts: MAX_ATTEMPTS,
        thread_ttl: Duration::from_secs(86400),
    }
}

/// A migrated database, one inbox of `OWNER` with two channels, and a thread with an open
/// deferral of two calls (`d1`, `d2`). The lease handle stays held and has no open claim.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    url: String,
    db: DatabaseConnection,
    store: PgLeaseStore,
    handle: LeaseHandle,
    thread: Uuid,
}

async fn setup() -> Option<Setup> {
    let (node, url, db) = migrated_postgres().await?;
    insert_inbox(&db, ORG, INBOX, AGENT, OWNER).await;
    insert_channel(&db, ORG, OWNER, "webhook", true).await;
    insert_channel(&db, ORG, OWNER, "email", true).await;
    insert_pending_event(&db, INBOX, FIRST_EVENT, 1000).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT).serving_models(std::sync::Arc::new(vec!["scripted".to_owned()]));
    let mut handle = store.acquire(&InboxId::new(ORG, INBOX), "w1", TTL).await.expect("acquire").expect("some");
    let claim = store.claim_events(&mut handle, &claim_config()).await.expect("claim").expect("some");
    let thread = claim.thread.uuid();

    let mut record = completed_record(&claim, inbox_scope(&db, &InboxId::new(ORG, INBOX)).await);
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
    approvals_committer(&db, Some(APPROVAL_TTL_SECS)).commit_record(&mut handle, record).await.expect("defer commit");
    handle.record_complete();

    let s = Setup {
        _node: node,
        url,
        db,
        store,
        handle,
        thread,
    };
    assert!(s.bool(&format!("SELECT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE state = 'open'").await, 2);
    assert_eq!(s.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL AND status = 'active'").await, 2);
    Some(s)
}

impl Setup {
    async fn n(&self, sql: &str) -> i64 {
        scalar_i64(&self.db, sql).await
    }

    async fn bool(&self, sql: &str) -> bool {
        scalar_bool(&self.db, sql).await
    }

    async fn exec(&self, sql: &str) {
        self.db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn claim(&mut self) -> Option<Claim> {
        self.store.claim_events(&mut self.handle, &claim_config()).await.expect("claim")
    }

    /// Insert an agent timer event on `thread`, received `age_secs` seconds ago and due now.
    async fn insert_agent_timer_event(&self, event: Uuid, age_secs: i64, thread: Uuid) {
        insert_event_on_thread(&self.db, INBOX, event, age_secs, thread).await;
        self.exec(&format!("UPDATE inbox_event SET source = '{TIMER_SOURCE_AGENT}' WHERE id = '{event}'")).await;
    }

    /// True when `event` is parked on the deferred thread until the earliest `expires_at` of
    /// its open rows, with `attempts` 0 and no claim.
    async fn is_parked(&self, event: Uuid) -> bool {
        self.bool(&format!(
            "SELECT e.parked_on = '{thread}' AND e.not_before > now() AND e.attempts = 0 AND e.claimed_run_id IS NULL \
                    AND e.status = 'pending' \
                    AND e.not_before = (SELECT min(p.expires_at) FROM pending_tool_call p WHERE p.thread_id = '{thread}' AND p.state = 'open') AS v \
             FROM inbox_event e WHERE e.id = '{event}'",
            thread = self.thread
        ))
        .await
    }
}

/// B1: an agent timer event on the deferred thread is the oldest pending event of the inbox. A
/// later event of another thread is claimed at once, and the timer event is parked.
#[tokio::test]
async fn an_old_agent_timer_on_a_deferred_thread_does_not_block_the_inbox() {
    let Some(mut s) = setup().await else { return };
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;
    insert_thread(&s.db, INBOX, OTHER_THREAD).await;
    insert_event_on_thread(&s.db, INBOX, OTHER_EVENT, 50, OTHER_THREAD).await;

    let claim = s.claim().await.expect("the event of the other thread is claimed");
    assert_eq!(claim.thread, ThreadId::from_uuid(OTHER_THREAD));
    assert_eq!(claim.events.iter().map(|e| e.id.uuid()).collect::<Vec<_>>(), vec![OTHER_EVENT]);
    assert!(s.is_parked(WAITING_EVENT).await, "the timer event is parked");
}

/// B1: an inbox whose only pending event is parked is not a candidate, and `acquire_next` returns
/// no lease for it.
#[tokio::test]
async fn an_inbox_with_only_parked_events_is_not_a_candidate() {
    let Some(mut s) = setup().await else { return };
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;

    assert!(s.claim().await.is_none(), "the claim commits the parking and returns no claim");
    assert!(s.is_parked(WAITING_EVENT).await);

    let handle = s.handle;
    s.store.release(handle).await.expect("release");
    assert!(s.store.acquire_next("w2", TTL).await.expect("acquire_next").is_none(), "the inbox is a candidate again");
}

/// ADR (f): an event of a predecessor of the deferred thread does not supersede. It is parked.
#[tokio::test]
async fn a_predecessor_event_is_parked() {
    let Some(mut s) = setup().await else { return };
    insert_thread(&s.db, INBOX, PREDECESSOR).await;
    s.exec(&format!("UPDATE thread SET closed = true, successor_id = '{}' WHERE id = '{PREDECESSOR}'", s.thread)).await;
    insert_event_on_thread(&s.db, INBOX, WAITING_EVENT, 100, PREDECESSOR).await;

    assert!(s.claim().await.is_none());
    assert!(s.is_parked(WAITING_EVENT).await, "the predecessor event is parked");
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE state = 'open'").await, 2, "no row changed");
}

/// Spec §6.11: the claim classifies an event by the `threadid` of its envelope, as the worker
/// does. An earlier claim set the `thread_id` of this event to the predecessor, but its envelope
/// names no thread. So the claim does not park it as a predecessor event: it claims it, and the
/// worker then waits on the deferred thread.
#[tokio::test]
async fn the_claim_classifies_by_the_envelope_threadid() {
    let Some(mut s) = setup().await else { return };
    insert_thread(&s.db, INBOX, PREDECESSOR).await;
    s.exec(&format!("UPDATE thread SET closed = true, successor_id = '{}' WHERE id = '{PREDECESSOR}'", s.thread)).await;
    insert_pending_event(&s.db, INBOX, WAITING_EVENT, 100).await;
    s.exec(&format!("UPDATE inbox_event SET thread_id = '{PREDECESSOR}', attempts = 1 WHERE id = '{WAITING_EVENT}'")).await;

    let claim = s.claim().await.expect("the event is claimed, not parked");
    assert_eq!(claim.thread, ThreadId::from_uuid(s.thread), "the event resolves to the deferred thread");
    assert_eq!(claim.events.iter().map(|e| e.id.uuid()).collect::<Vec<_>>(), vec![WAITING_EVENT]);
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE state = 'open'").await, 2, "no row changed");
}

/// Parking item 5: a parked event comes due while an open row of its thread is overdue (a lost
/// expiry timer). The claim does not park it again: it claims it on the deferred thread.
#[tokio::test]
async fn a_parked_event_that_comes_due_wakes_the_thread() {
    let Some(mut s) = setup().await else { return };
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;
    s.exec(&format!(
        "UPDATE inbox_event SET parked_on = '{}', not_before = now() - interval '1 second' WHERE id = '{WAITING_EVENT}'",
        s.thread
    ))
    .await;
    s.exec("UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) - interval '1 minute' WHERE deferral_id = 'd1'")
        .await;

    let claim = s.claim().await.expect("the due parked event is claimed");
    assert_eq!(claim.thread, ThreadId::from_uuid(s.thread), "the claim wakes the deferred thread");
    assert_eq!(claim.events.iter().map(|e| e.id.uuid()).collect::<Vec<_>>(), vec![WAITING_EVENT]);
    assert!(!claim.fresh_thread);
    assert!(
        s.bool(&format!("SELECT parked_on IS NULL AS v FROM inbox_event WHERE id = '{WAITING_EVENT}'")).await,
        "a claimed event is not parked any more"
    );
}

/// C28: the events of the deferred thread reach `max_attempts`. The claim moves them to `dead`
/// and, in the same transaction, abandons the rows, cancels the timers, clears `open_deferral`,
/// unparks the parked events and closes the thread. The next event that names the thread goes to
/// a successor thread.
#[tokio::test]
async fn a_dead_event_on_a_deferred_thread_cleans_up() {
    let Some(mut s) = setup().await else { return };
    insert_event_on_thread(&s.db, INBOX, OTHER_EVENT, 200, s.thread).await;
    s.exec(&format!("UPDATE inbox_event SET attempts = {MAX_ATTEMPTS} WHERE id = '{OTHER_EVENT}'")).await;
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;
    s.exec(&format!(
        "UPDATE inbox_event SET parked_on = '{}', not_before = now() + interval '1 day' WHERE id = '{WAITING_EVENT}'",
        s.thread
    ))
    .await;

    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let claim = s.claim().await.expect("the unparked event is claimed");
    assert_eq!(
        support::lease::counter(&recorder, "agent_host_approval_resolutions_total", Some(("outcome", "abandoned"))),
        2,
        "the claim counts the abandoned rows after its commit"
    );

    assert!(s.bool(&format!("SELECT status = 'dead' AS v FROM inbox_event WHERE id = '{OTHER_EVENT}'")).await);
    let thread = s.thread;
    assert_eq!(
        s.n(&format!("SELECT count(*) AS n FROM pending_tool_call WHERE thread_id = '{thread}' AND state <> 'resolved'")).await,
        0
    );
    assert_eq!(
        s.n(&format!("SELECT count(*) AS n FROM pending_tool_call WHERE thread_id = '{thread}' AND outcome = 'abandoned'"))
            .await,
        2
    );
    assert_eq!(s.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL AND status = 'active'").await, 0);
    assert_eq!(s.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL AND status = 'cancelled'").await, 2);
    assert!(s.bool(&format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);

    // The unparked event names the closed thread, so it goes to a successor thread.
    assert_eq!(claim.events.iter().map(|e| e.id.uuid()).collect::<Vec<_>>(), vec![WAITING_EVENT]);
    assert_ne!(claim.thread.uuid(), thread);
    assert!(claim.fresh_thread);
    assert!(
        s.bool(&format!("SELECT predecessor_id = '{thread}' AS v FROM thread WHERE id = '{}'", claim.thread.uuid())).await,
        "the successor follows the closed thread"
    );
    assert_eq!(s.n("SELECT count(*) AS n FROM inbox_event WHERE parked_on IS NOT NULL").await, 0, "no event stays parked");
}

/// A row with a stored deferral id that is not valid (a hand-edited row) does not fail the
/// dead-event cleanup. The claim still commits: the row is abandoned and counted, and the
/// unparked event is claimed. A failed cleanup would fail every claim of the inbox.
#[tokio::test]
async fn a_bad_deferral_id_does_not_block_the_claim() {
    let Some(mut s) = setup().await else { return };
    s.exec("UPDATE pending_tool_call SET deferral_id = ' d1' WHERE deferral_id = 'd1'").await;
    insert_event_on_thread(&s.db, INBOX, OTHER_EVENT, 200, s.thread).await;
    s.exec(&format!("UPDATE inbox_event SET attempts = {MAX_ATTEMPTS} WHERE id = '{OTHER_EVENT}'")).await;
    insert_event_on_thread(&s.db, INBOX, WAITING_EVENT, 100, s.thread).await;
    s.exec(&format!(
        "UPDATE inbox_event SET parked_on = '{}', not_before = now() + interval '1 day' WHERE id = '{WAITING_EVENT}'",
        s.thread
    ))
    .await;

    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
    let claim = s.claim().await.expect("the claim commits");
    assert_eq!(claim.events.iter().map(|e| e.id.uuid()).collect::<Vec<_>>(), vec![WAITING_EVENT]);
    assert_eq!(
        support::lease::counter(&recorder, "agent_host_approval_resolutions_total", Some(("outcome", "abandoned"))),
        2,
        "the row with the bad id counts too"
    );
    let thread = s.thread;
    assert_eq!(
        s.n(&format!("SELECT count(*) AS n FROM pending_tool_call WHERE thread_id = '{thread}' AND outcome = 'abandoned'"))
            .await,
        2
    );
    let text = logs.text();
    assert!(text.contains("a deferral id that is not valid is abandoned"), "{text}");
    assert!(!text.contains(" d1\""), "the bad id is not logged: {text}");
}

/// The dead-event cleanup logs the closed thread only after its commit. Here the commit fails (a
/// deferred constraint trigger refuses the cleanup at COMMIT), so no close line is written.
#[tokio::test]
async fn a_failed_claim_commit_writes_no_close_line() {
    let Some(mut s) = setup().await else { return };
    insert_event_on_thread(&s.db, INBOX, OTHER_EVENT, 200, s.thread).await;
    s.exec(&format!("UPDATE inbox_event SET attempts = {MAX_ATTEMPTS} WHERE id = '{OTHER_EVENT}'")).await;
    s.exec("CREATE FUNCTION refuse_close() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN RAISE EXCEPTION 'refused close'; END $f$")
        .await;
    s.exec(
        "CREATE CONSTRAINT TRIGGER refuse_close AFTER UPDATE ON pending_tool_call DEFERRABLE INITIALLY DEFERRED \
         FOR EACH ROW WHEN (NEW.state = 'resolved') EXECUTE FUNCTION refuse_close()",
    )
    .await;

    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
    let result = s.store.claim_events(&mut s.handle, &claim_config()).await;
    // The error must come from the trigger at COMMIT, not from an earlier step of the claim.
    let err = format!("{:?}", result.expect_err("the COMMIT fails"));
    assert!(err.contains("refused close"), "the deferred trigger refused the COMMIT: {err}");
    let text = logs.text();
    assert!(!text.contains("the thread is closed"), "a rolled-back close writes no close line: {text}");
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE state = 'open'").await, 2, "the cleanup rolled back");
}

/// The only live row of the deferred thread is decided, and its `expires_at` is past. The claim
/// parks the event for at least the minimum wait, so the inbox does not become a candidate again
/// at once.
#[tokio::test]
async fn a_past_expiry_still_parks_for_the_minimum_wait() {
    let Some(mut s) = setup().await else { return };
    s.exec(
        "UPDATE pending_tool_call SET state = 'decided', decision = 'approve', decided_by = 'prn:test', decided_at = now(), \
         expires_at = date_trunc('second', now()) - interval '1 hour' WHERE deferral_id = 'd1'",
    )
    .await;
    s.exec("UPDATE pending_tool_call SET state = 'resolved', outcome = 'abandoned', resolved_at = now() WHERE deferral_id = 'd2'")
        .await;
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;

    // The database time before the claim, in microseconds. A pause before the readback cannot
    // move this lower bound.
    let before = s.n("SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint AS n").await;
    assert!(s.claim().await.is_none(), "the event is parked");
    assert!(
        s.bool(&format!(
            "SELECT parked_on = '{}' AND not_before >= timestamptz 'epoch' + {before} * interval '1 microsecond' + interval '60 seconds' \
             AND attempts = 0 AS v FROM inbox_event WHERE id = '{WAITING_EVENT}'",
            s.thread
        ))
        .await,
        "the parked event waits at least the minimum wait"
    );
}

/// The minimum wait counts from the park write, not from the start of the claim transaction. A
/// transaction holds the lease row, so the claim waits after its transaction starts. After the
/// release, the event waits at least the minimum wait. A `now()` term would measure it from the
/// start of the claim and give a shorter wait.
#[tokio::test]
async fn the_minimum_wait_counts_from_the_park_write() {
    let Some(mut s) = setup().await else { return };
    s.exec(
        "UPDATE pending_tool_call SET state = 'decided', decision = 'approve', decided_by = 'prn:test', decided_at = now(), \
         expires_at = date_trunc('second', now()) - interval '1 hour' WHERE deferral_id = 'd1'",
    )
    .await;
    s.exec("UPDATE pending_tool_call SET state = 'resolved', outcome = 'abandoned', resolved_at = now() WHERE deferral_id = 'd2'")
        .await;
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;

    let other = support::connect_pinned(&s.url).await;
    let txn = other.begin().await.expect("begin");
    txn.execute_unprepared(&format!("SELECT inbox_id FROM inbox_lease WHERE inbox_id = '{INBOX}' FOR UPDATE"))
        .await
        .expect("lock the lease row");
    let holder = backend_pid(&txn).await;

    let config = claim_config();
    let claim = s.store.claim_events(&mut s.handle, &config);
    let other_side = async {
        wait_until_blocked_by(&s.db, holder, Duration::from_secs(10)).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let released: i64 = txn
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint AS n".to_owned(),
            ))
            .await
            .expect("read the clock")
            .expect("row")
            .try_get("", "n")
            .expect("bigint");
        txn.commit().await.expect("commit the other side");
        released
    };
    let (claimed, released) = tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(claim, other_side) }).await.expect("no hang");
    assert!(claimed.expect("claim").is_none(), "the event is parked");
    assert!(
        s.bool(&format!(
            "SELECT not_before >= timestamptz 'epoch' + {released} * interval '1 microsecond' + interval '60 seconds' AS v \
             FROM inbox_event WHERE id = '{WAITING_EVENT}'"
        ))
        .await,
        "the minimum wait starts at the park write"
    );
}

/// The claim reads the expiry of the open rows at the time of the facts query, not at the start
/// of the claim transaction. A transaction holds the lease row, so the claim waits after it
/// starts. An open row expires during the wait. The claim then takes the due event on the
/// deferred thread and does not park it again.
#[tokio::test]
async fn a_row_that_expires_during_the_claim_is_overdue() {
    let Some(mut s) = setup().await else { return };
    s.insert_agent_timer_event(WAITING_EVENT, 100, s.thread).await;

    let other = support::connect_pinned(&s.url).await;
    let txn = other.begin().await.expect("begin");
    txn.execute_unprepared(&format!("SELECT inbox_id FROM inbox_lease WHERE inbox_id = '{INBOX}' FOR UPDATE"))
        .await
        .expect("lock the lease row");
    let holder = backend_pid(&txn).await;
    s.exec("UPDATE pending_tool_call SET expires_at = date_trunc('second', clock_timestamp()) + interval '2 seconds' WHERE deferral_id = 'd1'")
        .await;

    let config = claim_config();
    let claim = s.store.claim_events(&mut s.handle, &config);
    let other_side = async {
        wait_until_blocked_by(&s.db, holder, Duration::from_secs(10)).await;
        tokio::time::sleep(Duration::from_millis(2500)).await;
        txn.commit().await.expect("commit the other side");
    };
    let (claimed, ()) = tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(claim, other_side) }).await.expect("no hang");
    let claim = claimed.expect("claim").expect("the event on the overdue thread is claimed");
    assert_eq!(claim.thread, ThreadId::from_uuid(s.thread));
    assert_eq!(claim.events.iter().map(|e| e.id.uuid()).collect::<Vec<_>>(), vec![WAITING_EVENT]);
}

/// The lock order of the dead-event step (C28). A dead event that is still parked on the deferred
/// thread (a later step can park a claimed event again) must not be locked before the thread. A
/// transaction holds the thread like the archive does, the claim waits for it, and the transaction
/// then unparks the events of the thread. With the event locked first, Postgres finds a deadlock
/// and aborts one side.
#[tokio::test]
async fn the_dead_event_step_locks_the_thread_before_the_event() {
    let Some(mut s) = setup().await else { return };
    let thread = s.thread;
    insert_event_on_thread(&s.db, INBOX, WAITING_EVENT, 100, thread).await;
    s.exec(&format!(
        "UPDATE inbox_event SET attempts = {MAX_ATTEMPTS}, parked_on = '{thread}', not_before = now() - interval '1 second' WHERE id = '{WAITING_EVENT}'"
    ))
    .await;

    let archive = support::connect_pinned(&s.url).await;
    let txn = archive.begin().await.expect("begin");
    txn.execute_unprepared(&format!("SELECT id FROM thread WHERE id = '{thread}' FOR NO KEY UPDATE"))
        .await
        .expect("lock the thread");
    let holder = backend_pid(&txn).await;

    let config = claim_config();
    let claim = s.store.claim_events(&mut s.handle, &config);
    let archive_side = async {
        wait_until_blocked_by(&s.db, holder, Duration::from_secs(10)).await;
        let unpark = txn
            .execute_unprepared(&format!(
                "UPDATE inbox_event SET not_before = now(), parked_on = NULL WHERE inbox_id = '{INBOX}' AND parked_on = '{thread}' AND status = 'pending'"
            ))
            .await;
        txn.commit().await.expect("commit the archive side");
        unpark
    };
    let (claimed, unpark) = tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(claim, archive_side) }).await.expect("no hang");
    unpark.expect("the archive side unparks with no deadlock");
    assert_eq!(claimed.expect("the claim ends with no deadlock"), None);
    assert!(s.bool(&format!("SELECT status = 'dead' AS v FROM inbox_event WHERE id = '{WAITING_EVENT}'")).await);
    assert!(s.bool(&format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
}
