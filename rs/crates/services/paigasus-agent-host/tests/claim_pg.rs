// SPDX-License-Identifier: Apache-2.0

//! The claim of the Postgres lease adapter against a real database (spec §8.4, §8.4.1): the token
//! rotation, the dead events, the thread resolution, the grouping and the poisoned handle.

mod support;

use std::time::{Duration, Instant};

use metrics_util::debugging::DebuggingRecorder;
use paigasus_agent_host::adapters::persistence::lease_store::{DEAD_REASON, PgLeaseStore};
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::ids::{EventId, InboxId, ThreadId};
use paigasus_agent_host_core::inbox::EventStatus;
use paigasus_agent_host_core::lease::{ClaimError, LeaseHandle};
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::run::LeaseToken;
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{backend_pid, counter, expire, insert_event_on_thread, insert_pending_event, insert_thread, wait_until_blocked_by};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
const INBOX: u128 = 2;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn cfg() -> ClaimConfig {
    ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    }
}

async fn count(db: &DatabaseConnection, sql: &str) -> i64 {
    support::scalar_i64(db, sql).await
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A migrated database with one inbox, a store and a lease taken by `w1`.
async fn setup() -> Option<(
    testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    DatabaseConnection,
    PgLeaseStore,
    LeaseHandle,
)> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(1), u(INBOX), u(3), u(4)).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let handle = store.acquire(&InboxId::new(u(1), u(INBOX)), "w1", TTL).await.expect("acquire").expect("some");
    Some((node, db, store, handle))
}

fn ids(claim: &Claim) -> Vec<Uuid> {
    claim.events.iter().map(|e| e.id.uuid()).collect()
}

/// True when the thread exists with exactly this predecessor (`None`: no predecessor).
async fn has_predecessor(db: &DatabaseConnection, thread: Uuid, want: Option<Uuid>) -> bool {
    let cond = want.map_or_else(|| "predecessor_id IS NULL".to_string(), |p| format!("predecessor_id = '{p}'"));
    count(db, &format!("SELECT count(*) AS n FROM thread WHERE id = '{thread}' AND {cond}")).await == 1
}

#[tokio::test]
async fn the_first_claim_uses_the_take_token() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(claim.lease_token, LeaseToken(1));
    assert_eq!(handle.token(), LeaseToken(1));
}

#[tokio::test]
async fn a_second_claim_rotates_the_token() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None));
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(claim.lease_token, LeaseToken(2));
    assert_eq!(handle.token(), LeaseToken(2));
    assert_eq!(count(&db, &format!("SELECT token AS n FROM inbox_lease WHERE inbox_id = '{}'", u(INBOX))).await, 2);
}

#[tokio::test]
async fn a_claim_on_an_open_claim_is_claim_open() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Err(ClaimError::ClaimOpen));
    assert_eq!(count(&db, &format!("SELECT attempts::bigint AS n FROM inbox_event WHERE id = '{}'", u(10))).await, 1);
}

#[tokio::test]
async fn a_claim_after_expiry_is_lease_lost() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    expire(&db, u(INBOX)).await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Err(ClaimError::LeaseLost));
    assert_eq!(count(&db, "SELECT count(*) AS n FROM run").await, 0);
    assert_eq!(counter(&recorder, names::AGENT_HOST_LEASE_LOST_TOTAL, Some(("operation", "claim"))), 1);
}

/// The rotation case of the expiry guard: a second claim after expiry is lost too.
#[tokio::test]
async fn a_rotation_after_expiry_is_lease_lost() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None));
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    expire(&db, u(INBOX)).await;
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Err(ClaimError::LeaseLost));
    assert_eq!(count(&db, "SELECT count(*) AS n FROM run").await, 0);
    assert_eq!(count(&db, &format!("SELECT token AS n FROM inbox_lease WHERE inbox_id = '{}'", u(INBOX))).await, 1);
}

/// Another transaction holds the lease row with `FOR UPDATE` for `hold` and does not change the
/// row, while `claim` runs. It returns the result of the claim, and whether the claim ended after
/// the lock was released (so the claim waited for it).
async fn claim_behind_a_lock(db: &DatabaseConnection, store: &PgLeaseStore, handle: &mut LeaseHandle, hold: Duration) -> (Result<Option<Claim>, ClaimError>, bool) {
    let txn = db.begin().await.expect("begin");
    txn.execute_unprepared(&format!("SELECT token FROM inbox_lease WHERE inbox_id = '{}' FOR UPDATE", u(INBOX)))
        .await
        .expect("lock the lease row");
    let locked_at = tokio::time::Instant::now();
    let holder_pid = backend_pid(&txn).await;
    let claim = async {
        let result = store.claim_events(handle, &cfg()).await;
        (result, Instant::now())
    };
    let holder = async {
        // Guard: the claim waits on the row lock before the release. A claim that starts after
        // the release ends after it too, so the end time alone cannot prove a wait.
        wait_until_blocked_by(db, holder_pid, Duration::from_secs(2)).await;
        tokio::time::sleep_until(locked_at + hold).await;
        // The time before the commit is sent: the server can release the lock before the
        // client sees the commit reply, so a time taken after it can be later than the end of a
        // call that waited.
        let release = Instant::now();
        txn.commit().await.expect("commit the lock");
        release
    };
    let ((result, claim_done), released) = tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(claim, holder) }).await.expect("the claim ends");
    (result, claim_done >= released)
}

/// ADR-0028 (b): the first claim after a take waits on the lease row lock past the expiry. It must
/// give `LeaseLost` and claim nothing.
#[tokio::test]
async fn a_first_claim_that_waits_past_the_expiry_is_lease_lost() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(INBOX), u(3), u(4)).await;
    insert_pending_event(&db, u(INBOX), u(10), 5).await;
    let ttl = Duration::from_secs(2);
    let store = PgLeaseStore::new(support::connect(&url).await, HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(u(1), u(INBOX)), "w1", ttl).await.expect("acquire").expect("some");
    let (result, waited) = claim_behind_a_lock(&db, &store, &mut handle, ttl + Duration::from_secs(1)).await;
    assert!(waited, "the claim did not wait for the row lock, so this test proves nothing");
    assert_eq!(result, Err(ClaimError::LeaseLost), "a claim after the expiry passed");
    assert_eq!(count(&db, "SELECT count(*) AS n FROM run").await, 0, "the claim opened a run");
    assert_eq!(count(&db, "SELECT count(*) AS n FROM inbox_event WHERE attempts = 0 AND claimed_run_id IS NULL").await, 1);
}

/// ADR-0028 (b): a rotating claim waits on the lease row lock past the expiry. It must give
/// `LeaseLost`, and the token must not rotate.
#[tokio::test]
async fn a_rotating_claim_that_waits_past_the_expiry_is_lease_lost() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(INBOX), u(3), u(4)).await;
    let ttl = Duration::from_secs(2);
    let store = PgLeaseStore::new(support::connect(&url).await, HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(u(1), u(INBOX)), "w1", ttl).await.expect("acquire").expect("some");
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None), "the first claim finds nothing");
    assert!(handle.needs_rotation());
    insert_pending_event(&db, u(INBOX), u(10), 5).await;
    let token = handle.token().0;
    let (result, waited) = claim_behind_a_lock(&db, &store, &mut handle, ttl + Duration::from_secs(1)).await;
    assert!(waited, "the claim did not wait for the row lock, so this test proves nothing");
    assert_eq!(result, Err(ClaimError::LeaseLost), "a rotation after the expiry passed");
    assert_eq!(count(&db, &format!("SELECT count(*) AS n FROM inbox_lease WHERE token = {token}")).await, 1, "the token rotated");
    assert_eq!(count(&db, "SELECT count(*) AS n FROM run").await, 0, "the claim opened a run");
}

#[tokio::test]
async fn no_claimable_event_is_ok_none_and_keeps_the_lease() {
    let Some((_node, _db, store, mut handle)) = setup().await else { return };
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None));
    assert_eq!(handle.open_claim(), None);
    store.heartbeat(&handle, TTL).await.expect("heartbeat");
}

#[tokio::test]
async fn events_of_one_thread_are_claimed_together() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    insert_event_on_thread(&db, u(INBOX), u(10), 100, u(70)).await;
    insert_pending_event(&db, u(INBOX), u(11), 90).await;
    insert_event_on_thread(&db, u(INBOX), u(12), 80, u(70)).await;
    insert_pending_event(&db, u(INBOX), u(13), 70).await;
    insert_event_on_thread(&db, u(INBOX), u(14), 60, u(70)).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(ids(&claim), vec![u(10), u(12), u(14)]);
    assert_eq!(claim.thread, ThreadId::from_uuid(u(70)));
    assert!(claim.fresh_thread);
}

#[tokio::test]
async fn an_oldest_event_with_no_thread_claims_only_no_thread_events() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    insert_pending_event(&db, u(INBOX), u(10), 100).await;
    insert_event_on_thread(&db, u(INBOX), u(11), 90, u(70)).await;
    insert_pending_event(&db, u(INBOX), u(12), 80).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(ids(&claim), vec![u(10), u(12)]);
    assert_ne!(claim.thread, ThreadId::from_uuid(u(70)));
    let sql = format!("SELECT count(*) AS n FROM inbox_event WHERE id = '{}' AND claimed_run_id IS NULL AND attempts = 0", u(11));
    assert_eq!(count(&db, &sql).await, 1);
}

#[tokio::test]
async fn events_of_another_inbox_never_enter_the_claim() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_inbox(&db, u(1), u(5), u(6), u(7)).await;
    insert_pending_event(&db, u(5), u(20), 100).await;
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(ids(&claim), vec![u(10)]);
    let sql = format!("SELECT count(*) AS n FROM inbox_event WHERE id = '{}' AND claimed_run_id IS NULL AND attempts = 0", u(20));
    assert_eq!(count(&db, &sql).await, 1);
}

#[tokio::test]
async fn the_batch_limit_caps_the_claim() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    for (i, age) in [(10, 50), (11, 40), (12, 30), (13, 20), (14, 10)] {
        insert_pending_event(&db, u(INBOX), u(i), age).await;
    }
    let cfg = ClaimConfig { batch_limit: 2, ..cfg() };
    let claim = store.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    assert_eq!(ids(&claim), vec![u(10), u(11)]);
}

#[tokio::test]
async fn no_thread_events_get_a_new_thread() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 20).await;
    insert_pending_event(&db, u(INBOX), u(11), 10).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    let thread = claim.thread.uuid();
    assert!(has_predecessor(&db, thread, None).await);
    assert!(claim.fresh_thread);
    for event in &claim.events {
        assert_eq!(event.thread, Some(claim.thread));
    }
    assert_eq!(count(&db, &format!("SELECT count(*) AS n FROM inbox_event WHERE thread_id = '{thread}'")).await, 2);
}

#[tokio::test]
async fn an_expired_thread_gets_a_successor() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    exec(&db, &format!("UPDATE thread SET last_run_at = now() - interval '2 days' WHERE id = '{}'", u(70))).await;
    insert_event_on_thread(&db, u(INBOX), u(10), 10, u(70)).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    let new = claim.thread.uuid();
    assert_ne!(new, u(70));
    assert!(has_predecessor(&db, new, Some(u(70))).await);
    assert_eq!(count(&db, &format!("SELECT count(*) AS n FROM thread WHERE id = '{}' AND successor_id IS NULL", u(70))).await, 1);
    assert!(claim.fresh_thread);
}

#[tokio::test]
async fn a_closed_thread_gets_a_successor() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    exec(&db, &format!("UPDATE thread SET closed = true WHERE id = '{}'", u(70))).await;
    insert_event_on_thread(&db, u(INBOX), u(10), 10, u(70)).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    let new = claim.thread.uuid();
    assert_ne!(new, u(70));
    assert!(has_predecessor(&db, new, Some(u(70))).await);
    assert_eq!(count(&db, &format!("SELECT count(*) AS n FROM thread WHERE id = '{}' AND successor_id IS NULL", u(70))).await, 1);
}

/// A thread with an open deferral is live, whatever its `last_run_at` (A6). An approval that comes
/// after `thread_ttl` must resume the same thread, not start a fresh one.
#[tokio::test]
async fn a_deferred_thread_stays_live_after_the_ttl() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    exec(
        &db,
        &format!("UPDATE thread SET last_run_at = now() - interval '25 hours', open_deferral = true WHERE id = '{}'", u(70)),
    )
    .await;
    insert_event_on_thread(&db, u(INBOX), u(10), 10, u(70)).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(claim.thread, ThreadId::from_uuid(u(70)), "the deferred thread got a successor");
    assert_eq!(ids(&claim), vec![u(10)]);
    assert!(!claim.fresh_thread);
    assert_eq!(count(&db, "SELECT count(*) AS n FROM thread").await, 1, "the claim made a new thread");
}

/// A closed thread is not live, also with an open deferral.
#[tokio::test]
async fn a_closed_deferred_thread_is_not_live() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    exec(&db, &format!("UPDATE thread SET closed = true, open_deferral = true WHERE id = '{}'", u(70))).await;
    insert_event_on_thread(&db, u(INBOX), u(10), 10, u(70)).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    let new = claim.thread.uuid();
    assert_ne!(new, u(70));
    assert!(has_predecessor(&db, new, Some(u(70))).await);
    assert!(claim.fresh_thread);
}

#[tokio::test]
async fn a_successor_chain_resolves_to_its_end() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    insert_thread(&db, u(INBOX), u(71)).await;
    exec(&db, &format!("UPDATE thread SET closed = true, successor_id = '{}' WHERE id = '{}'", u(71), u(70))).await;
    insert_event_on_thread(&db, u(INBOX), u(10), 30, u(70)).await;
    insert_event_on_thread(&db, u(INBOX), u(11), 20, u(71)).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(claim.thread, ThreadId::from_uuid(u(71)));
    assert_eq!(ids(&claim), vec![u(10), u(11)]);
}

#[tokio::test]
async fn a_cycle_is_treated_as_no_thread() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_thread(&db, u(INBOX), u(70)).await;
    insert_thread(&db, u(INBOX), u(71)).await;
    exec(&db, &format!("UPDATE thread SET successor_id = '{}' WHERE id = '{}'", u(71), u(70))).await;
    exec(&db, &format!("UPDATE thread SET successor_id = '{}' WHERE id = '{}'", u(70), u(71))).await;
    insert_event_on_thread(&db, u(INBOX), u(10), 30, u(70)).await;
    insert_pending_event(&db, u(INBOX), u(11), 20).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    assert_eq!(ids(&claim), vec![u(10), u(11)]);
    let new = claim.thread.uuid();
    assert!(new != u(70) && new != u(71));
    assert!(has_predecessor(&db, new, None).await);
}

#[tokio::test]
async fn not_before_in_the_future_is_not_claimed() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    exec(&db, &format!("UPDATE inbox_event SET not_before = now() + interval '1 hour' WHERE id = '{}'", u(10))).await;
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None));
}

#[tokio::test]
async fn exhausted_events_move_to_dead() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    exec(&db, &format!("UPDATE inbox_event SET attempts = 5 WHERE id = '{}'", u(10))).await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None));
    let sql = format!(
        "SELECT count(*) AS n FROM inbox_event WHERE id = '{}' AND status = 'dead' AND last_error = '{DEAD_REASON}' AND dead_reason = 'max_attempts'",
        u(10)
    );
    assert_eq!(count(&db, &sql).await, 1);
    assert_eq!(counter(&recorder, names::AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL, Some(("reason", "max_attempts"))), 1);
}

#[tokio::test]
async fn a_dead_move_keeps_an_earlier_error() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    exec(&db, &format!("UPDATE inbox_event SET attempts = 5, last_error = 'model unavailable' WHERE id = '{}'", u(10))).await;
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Ok(None));
    let sql = format!(
        "SELECT count(*) AS n FROM inbox_event WHERE id = '{}' AND status = 'dead' AND last_error = 'model unavailable' AND dead_reason = 'max_attempts'",
        u(10)
    );
    assert_eq!(count(&db, &sql).await, 1);
}

#[tokio::test]
async fn a_claim_marks_events_and_writes_run_event_rows() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 20).await;
    insert_pending_event(&db, u(INBOX), u(11), 10).await;
    let claim = store.claim_events(&mut handle, &cfg()).await.expect("claim").expect("some");
    let run = claim.run.uuid();
    assert_eq!(handle.open_claim(), Some(claim.run.clone()));
    for event in &claim.events {
        assert_eq!(event.attempts, 1);
        assert_eq!(event.status, EventStatus::Pending);
        assert_eq!(event.claimed_run.as_ref(), Some(&claim.run));
    }
    let marked = format!("SELECT count(*) AS n FROM inbox_event WHERE attempts = 1 AND status = 'pending' AND claimed_run_id = '{run}'");
    assert_eq!(count(&db, &marked).await, 2);
    let run_row = format!(
        "SELECT count(*) AS n FROM run WHERE id = '{run}' AND status = 'running' AND lease_token = 1 AND thread_id = '{}'",
        claim.thread.uuid()
    );
    assert_eq!(count(&db, &run_row).await, 1);
    for id in [u(10), u(11)] {
        assert_eq!(count(&db, &format!("SELECT count(*) AS n FROM run_event WHERE run_id = '{run}' AND event_id = '{id}'")).await, 1);
    }
    assert_eq!(count(&db, "SELECT count(*) AS n FROM run_event").await, 2);
    assert!(claim.events.iter().map(|e| e.id).eq([EventId::from_uuid(u(10)), EventId::from_uuid(u(11))]));
}

#[tokio::test]
async fn a_failed_commit_poisons_the_handle() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    exec(
        &db,
        "CREATE FUNCTION refuse_run() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused at commit'; END $$",
    )
    .await;
    exec(
        &db,
        "CREATE CONSTRAINT TRIGGER refuse_run AFTER INSERT ON run DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION refuse_run()",
    )
    .await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let first = store.claim_events(&mut handle, &cfg()).await;
    assert!(matches!(first, Err(ClaimError::Store(_))), "{first:?}");
    assert!(handle.is_poisoned());
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Err(ClaimError::Poisoned));
    assert_eq!(counter(&recorder, names::AGENT_HOST_CLAIMS_TOTAL, None), 0);
    assert_eq!(count(&db, "SELECT count(*) AS n FROM run").await, 0);
    exec(&db, "DROP TRIGGER refuse_run ON run").await;
}

/// A claim future that the caller drops while its COMMIT runs poisons the handle (spec §8.4: the
/// outcome is unknown). The database may commit the rotation and the run, so the handle must not
/// stay valid with its old token and no open claim. A deferred trigger holds the COMMIT open, and
/// the test drops the claim only when the database shows that the COMMIT is running.
#[tokio::test]
async fn a_claim_dropped_during_its_commit_poisons_the_handle() {
    let Some((_node, db, store, mut handle)) = setup().await else { return };
    insert_pending_event(&db, u(INBOX), u(10), 10).await;
    exec(&db, "CREATE FUNCTION slow_run() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(5); RETURN NULL; END $$").await;
    exec(
        &db,
        "CREATE CONSTRAINT TRIGGER slow_run AFTER INSERT ON run DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION slow_run()",
    )
    .await;
    let committing = "SELECT count(*) AS n FROM pg_stat_activity WHERE state = 'active' AND query = 'COMMIT' AND wait_event = 'PgSleep'";
    let config = cfg();
    let in_commit = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while count(&db, committing).await == 0 {
            assert!(tokio::time::Instant::now() < deadline, "the claim never reached its COMMIT");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        outcome = store.claim_events(&mut handle, &config) => panic!("the COMMIT must still run when the test drops the claim: {outcome:?}"),
        () = in_commit => {}
    }
    assert!(handle.is_poisoned(), "a claim dropped during its COMMIT must poison the handle");
    assert_eq!(store.claim_events(&mut handle, &cfg()).await, Err(ClaimError::Poisoned));
}
