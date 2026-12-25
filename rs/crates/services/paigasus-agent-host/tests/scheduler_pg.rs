// SPDX-License-Identifier: Apache-2.0

//! The Postgres scheduler against a real Postgres (SMA-788 spec §11.1, §14.1, §14.2): one short
//! transaction per due row, exactly-once delivery, the isolation of bad rows and the rule that a
//! transient database error never ends a timer. Every test that uses the back-off sets the base
//! to 60 s, so a slow host cannot see a backed-off row come due again inside the test.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp, civil};
use metrics_util::debugging::DebuggingRecorder;
use paigasus_agent_host::adapters::persistence::inbox_repository::PgInboxRepository;
use paigasus_agent_host::adapters::persistence::scheduler::{AfterInsertHook, PgScheduler, SchedulerSettings};
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host::adapters::timer_event::{SOURCE_AGENT, TIMER_FIRED_TYPE, build_fire_event};
use paigasus_agent_host_core::ids::{EventId, InboxId, TimerId};
use paigasus_agent_host_core::inbox::NewInboxEvent;
use paigasus_agent_host_core::ports::{InboxRepository, InsertOutcome, Scheduler, TzResolver};
use paigasus_agent_host_core::timer::{BundledTzResolver, CronSchedule, Note, Slot, Timer, TimerKind, TimerOrigin, TimerParts, TimerStatus, WALK_BOUND, format_fire_at};
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, Statement, TransactionTrait};
use serde_json::json;
use uuid::Uuid;

struct Env {
    _node: support::TestPostgres,
    url: String,
    db: DatabaseConnection,
    org: Uuid,
}

struct Ib {
    id: InboxId,
    uuid: Uuid,
    thread: Uuid,
}

async fn env() -> Option<Env> {
    let (node, url, db) = support::inbox::migrated_postgres().await?;
    Some(Env {
        _node: node,
        url,
        db,
        org: Uuid::new_v4(),
    })
}

fn settings() -> SchedulerSettings {
    SchedulerSettings {
        statement_timeout: Duration::from_secs(5),
        max_fire_attempts: 3,
        backoff_base: Duration::from_secs(60),
        walk_bound: WALK_BOUND,
    }
}

fn scheduler(db: &DatabaseConnection, settings: SchedulerSettings) -> PgScheduler {
    PgScheduler::new(db.clone(), Arc::new(BundledTzResolver::new()), settings)
}

async fn new_inbox(env: &Env) -> Ib {
    let uuid = Uuid::new_v4();
    support::inbox::insert_inbox(&env.db, env.org, uuid, Uuid::new_v4(), Uuid::new_v4()).await;
    let thread = Uuid::new_v4();
    support::lease::insert_thread(&env.db, uuid, thread).await;
    Ib {
        id: InboxId::new(env.org, uuid),
        uuid,
        thread,
    }
}

/// An active follow-up that was due `secs` seconds ago, at a whole second.
async fn due_follow_up(env: &Env, ib: &Ib, secs: i64) -> Uuid {
    let id = Uuid::new_v4();
    support::timer::insert_follow_up_row(&env.db, ib.uuid, id, "agent", &format!("date_trunc('second', now() - interval '{secs} seconds')"), "check the build").await;
    id
}

/// An active schedule with the given stored slot (a UTC civil time) and a due `next_fire_at`.
async fn due_schedule(env: &Env, ib: &Ib, cron: &str, tz: &str, slot: &str, at: Timestamp) -> Uuid {
    let id = Uuid::new_v4();
    support::timer::insert_schedule_row(&env.db, ib.uuid, id, cron, tz, slot, &format!("to_timestamp({})", at.as_second())).await;
    id
}

fn civil_text(dt: civil::DateTime) -> String {
    dt.strftime("%Y-%m-%dT%H:%M:%S").to_string()
}

async fn db_now(env: &Env) -> Timestamp {
    PgTimerStore::new(env.db.clone(), Arc::new(BundledTzResolver::new())).db_now().await.expect("now")
}

async fn exec(env: &Env, sql: &str) {
    env.db.execute_unprepared(sql).await.expect("exec");
}

async fn events_like(env: &Env, ib: &Ib, ce_id_prefix: &str) -> i64 {
    support::scalar_i64(
        &env.db,
        &format!("SELECT count(*)::bigint AS n FROM inbox_event WHERE inbox_id = '{}' AND ce_id LIKE '{ce_id_prefix}%'", ib.uuid),
    )
    .await
}

/// The agent is archived with SQL, not through `archive`, so that the timer is still `active` when
/// the scheduler fires. The pass counts the row, the timer is `cancelled` and no event exists.
#[tokio::test]
async fn a_due_timer_of_an_archived_agent_is_cancelled_and_writes_no_event() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 5).await;
    exec(&env, &format!("UPDATE agent SET archived_at = now() WHERE id = (SELECT agent_id FROM inbox WHERE id = '{}')", ib.uuid)).await;
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "active", "the archive by SQL leaves the timer active");

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(1).await.expect("pass"), 1, "the pass counts the row as processed");

    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_count), ("cancelled", 0));
    assert_eq!(support::timer::timer_events(&env.db, ib.uuid).await.len(), 0);
    let fired = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == names::AGENT_HOST_TIMER_FIRED_TOTAL)
        .any(|(key, ..)| key.key().labels().any(|l| l.key() == "outcome" && l.value() == "agent_archived"));
    assert!(fired, "the fire counter has the outcome agent_archived");
    // A second pass finds nothing due.
    assert_eq!(sched.fire_due(1).await.expect("pass"), 0);
}

#[tokio::test]
async fn restart_fires_a_missed_daily_slot_once() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let tz = BundledTzResolver::new();
    let berlin = tz.resolve("Europe/Berlin").expect("zone");
    let now = db_now(&env).await;
    let local_now = now.to_zoned_datetime(berlin.clone());
    let slot_civil = local_now.date().checked_sub(Span::new().days(2)).expect("date").at(9, 0, 0, 0);
    let schedule = CronSchedule::parse("0 9 * * *", "Europe/Berlin", &tz).expect("schedule");
    let stored_at = schedule.instant(Slot { civil: slot_civil, second: false }).expect("instant");
    let id = due_schedule(&env, &ib, "0 9 * * *", "Europe/Berlin", &civil_text(slot_civil), stored_at).await;

    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(1).await.expect("pass"), 1);
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].ce_id, format!("timer:{id}:{}", format_fire_at(stored_at)));
    assert_eq!(events[0].source, SOURCE_AGENT);
    assert_eq!(events[0].ce_type, TIMER_FIRED_TYPE);
    assert_eq!(events[0].status, "pending");
    // The planner's "now" is the `time` of the event. The next slot comes from that time, not from
    // a sample that the test took before the pass.
    let fired_now: Timestamp = events[0].envelope["time"].as_str().expect("event time").parse().expect("RFC 3339 time");
    let fired_local = fired_now.to_zoned_datetime(berlin.clone());
    let today_nine = fired_local.with().time(civil::time(9, 0, 0, 0)).build().expect("zoned");
    let want_next = if today_nine.timestamp() > fired_now {
        today_nine
    } else {
        today_nine.checked_add(Span::new().days(1)).expect("zoned")
    };
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_count, state.fire_attempts), ("active", 1, 0));
    assert_eq!(state.next_fire_at_us, want_next.timestamp().as_microsecond());
    assert_eq!(state.next_slot.as_deref(), Some(civil_text(want_next.datetime()).as_str()));
    // A second pass can fire the next slot if it came due between the passes, so the test does not
    // assert an empty pass. The missed slot fires once only.
    sched.fire_due(10).await.expect("pass");
    assert_eq!(events_like(&env, &ib, &format!("timer:{id}:{}", format_fire_at(stored_at))).await, 1);
}

#[tokio::test]
async fn a_follow_up_fires_once_and_is_done() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    exec(&env, &format!("UPDATE timer SET thread_id = '{}' WHERE id = '{id}'", ib.thread)).await;

    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].thread_id, Some(ib.thread));
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_count), ("done", 1));
    assert_eq!(sched.fire_due(10).await.expect("pass"), 0);
}

#[tokio::test]
async fn a_fired_expiry_timer_names_its_deferral() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    exec(
        &env,
        &format!("UPDATE timer SET origin = 'system', deferral_id = 'deferral-1', thread_id = '{}' WHERE id = '{id}'", ib.thread),
    )
    .await;

    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source, "urn:paigasus:agents:timer:system");
    assert_eq!(events[0].envelope["data"]["deferralId"], "deferral-1");
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_count), ("done", 1));
}

/// Sends the backend pid of the fire transaction, then waits for ever.
struct CrashHook(Mutex<Option<tokio::sync::oneshot::Sender<i64>>>);

#[async_trait]
impl AfterInsertHook for CrashHook {
    async fn after_insert(&self, txn: &DatabaseTransaction, _outcome: &InsertOutcome) {
        let row = txn
            .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, "SELECT pg_backend_pid()::bigint AS n".to_string()))
            .await
            .expect("pid")
            .expect("row");
        let pid: i64 = row.try_get("", "n").expect("n");
        if let Some(tx) = self.0.lock().expect("lock").take() {
            let _ = tx.send(pid);
        }
        std::future::pending::<()>().await;
    }
}

#[tokio::test]
async fn crash_between_insert_and_commit() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    let at_us = support::timer::timer_state(&env.db, id).await.next_fire_at_us;
    let want_ce_id = format!("timer:{id}:{}", format_fire_at(Timestamp::from_microsecond(at_us).expect("ts")));

    let (tx, rx) = tokio::sync::oneshot::channel();
    let pool_a = support::connect(&env.url).await;
    let a = scheduler(&pool_a, settings()).with_after_insert_hook(Arc::new(CrashHook(Mutex::new(Some(tx)))));
    let task = tokio::spawn(async move { a.fire_due(10).await });
    let pid = tokio::time::timeout(Duration::from_secs(20), rx).await.expect("the hook ran").expect("pid");

    exec(&env, &format!("SELECT pg_terminate_backend({pid})")).await;
    task.abort();
    let _ = task.await;
    // The termination is asynchronous: wait until the backend is gone and its row lock with it.
    for _ in 0..100 {
        if support::scalar_i64(&env.db, &format!("SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE pid = {pid}")).await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        support::scalar_i64(&env.db, &format!("SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE pid = {pid}")).await,
        0,
        "the backend of A is still alive after 5 s, so B would skip the locked row"
    );
    assert_eq!(support::timer::timer_events(&env.db, ib.uuid).await.len(), 0, "the insert of A never committed");

    let pool_b = support::connect(&env.url).await;
    let b = scheduler(&pool_b, settings());
    assert_eq!(b.fire_due(10).await.expect("pass"), 1);
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].ce_id, want_ce_id);
    assert_eq!(support::timer::timer_state(&env.db, id).await.fire_count, 1);
}

#[tokio::test]
async fn skip_locked_leaves_a_locked_row() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let older = due_follow_up(&env, &ib, 600).await;
    let newer = due_follow_up(&env, &ib, 300).await;

    let holder = env.db.begin().await.expect("begin");
    holder
        .execute_unprepared(&format!("SELECT 1 FROM timer WHERE id = '{older}' FOR UPDATE"))
        .await
        .expect("hold the older row");

    let sched = scheduler(&env.db, settings());
    let result = tokio::time::timeout(Duration::from_secs(5), sched.fire_due(10)).await;
    holder.rollback().await.expect("release");
    assert_eq!(result.expect("the pass did not wait for the locked row").expect("pass"), 1);
    assert_eq!(support::timer::timer_state(&env.db, newer).await.status, "done");
    let state = support::timer::timer_state(&env.db, older).await;
    assert_eq!((state.status.as_str(), state.fire_count, state.fire_attempts), ("active", 0, 0));
}

/// Tells the test that the insert happened, then holds the transaction open until released.
struct HoldHook {
    reached: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: tokio::sync::Notify,
}

#[async_trait]
impl AfterInsertHook for HoldHook {
    async fn after_insert(&self, _txn: &DatabaseTransaction, _outcome: &InsertOutcome) {
        if let Some(tx) = self.reached.lock().expect("lock").take() {
            let _ = tx.send(());
        }
        self.release.notified().await;
    }
}

#[tokio::test]
async fn ingress_does_not_wait_for_a_fire() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    due_follow_up(&env, &ib, 30).await;

    let (tx, rx) = tokio::sync::oneshot::channel();
    let hook = Arc::new(HoldHook {
        reached: Mutex::new(Some(tx)),
        release: tokio::sync::Notify::new(),
    });
    let a = scheduler(&env.db, settings()).with_after_insert_hook(hook.clone());
    let task = tokio::spawn(async move { a.fire_due(10).await });
    tokio::time::timeout(Duration::from_secs(20), rx).await.expect("the hook ran").expect("signal");

    let repo = PgInboxRepository::new(env.db.clone());
    let event = NewInboxEvent {
        id: EventId::from_uuid(Uuid::new_v4()),
        inbox: ib.id.clone(),
        source: "urn:test".to_string(),
        ce_id: "ingress-1".to_string(),
        ce_type: "test.event".to_string(),
        thread: None,
        envelope: json!({"data": {}}),
    };
    let outcome = tokio::time::timeout(Duration::from_secs(1), repo.insert_event(event)).await;
    hook.release.notify_one();
    assert_eq!(task.await.expect("join").expect("pass"), 1);
    outcome.expect("ingress waited for the fire transaction (AG7)").expect("insert");
}

/// Records the insert outcome of each fire.
struct OutcomeHook(Mutex<Vec<InsertOutcome>>);

#[async_trait]
impl AfterInsertHook for OutcomeHook {
    async fn after_insert(&self, _txn: &DatabaseTransaction, outcome: &InsertOutcome) {
        self.0.lock().expect("lock").push(outcome.clone());
    }
}

#[tokio::test]
async fn a_double_fire_is_a_matching_duplicate() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let slot = (now - SignedDuration::from_hours(3)).to_zoned_datetime(TimeZone::UTC).datetime();
    let slot = slot.with().minute(0).second(0).subsec_nanosecond(0).build().expect("slot");
    let at = slot.to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    let id = due_schedule(&env, &ib, "0 * * * *", "UTC", &civil_text(slot), at).await;

    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let outcomes = Arc::new(OutcomeHook(Mutex::new(Vec::new())));
    let sched = scheduler(&env.db, settings()).with_after_insert_hook(outcomes.clone());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    assert_eq!(support::lease::counter(&recorder, names::AGENT_HOST_TIMER_FIRED_TOTAL, Some(("outcome", "inserted"))), 1);

    exec(
        &env,
        &format!(
            "UPDATE timer SET next_slot = '{}'::timestamp, scheduled_at = to_timestamp({at}), next_fire_at = to_timestamp({at}) WHERE id = '{id}'",
            civil_text(slot),
            at = at.as_second()
        ),
    )
    .await;
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    assert_eq!(events_like(&env, &ib, &format!("timer:{id}:{}", format_fire_at(at))).await, 1, "one event for the ce_id");
    assert_eq!(support::lease::counter(&recorder, names::AGENT_HOST_TIMER_FIRED_TOTAL, Some(("outcome", "duplicate"))), 1);
    // The stored event is the first build. Build the event that the second fire made, from the same
    // row state, with the same function. Its type and data equal the stored ones, so the
    // duplicate is a matching one (`payload_matches = true`, the same comparison as the insert).
    let seen = outcomes.0.lock().expect("lock").clone();
    assert_eq!(seen.len(), 2, "one outcome for each pass");
    assert!(matches!(seen[0], InsertOutcome::Inserted { .. }), "{:?}", seen[0]);
    assert!(
        matches!(seen[1], InsertOutcome::Duplicate { payload_matches: true, .. }),
        "the replay is a matching duplicate: {:?}",
        seen[1]
    );
    let stored = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(stored.len(), 1);
    let second_timer = Timer::new(TimerParts {
        id: TimerId::from_uuid(id),
        inbox: ib.id.clone(),
        kind: TimerKind::Schedule {
            schedule: CronSchedule::parse("0 * * * *", "UTC", &BundledTzResolver::new()).expect("cron"),
            next_slot: Slot { civil: slot, second: false },
        },
        thread: None,
        note: Note::parse("").expect("note"),
        origin: TimerOrigin::Agent,
        status: TimerStatus::Active,
        scheduled_at: at,
        next_fire_at: at,
        deferral_id: None,
    });
    let second = build_fire_event(&second_timer, at, now, EventId::from_uuid(Uuid::new_v4()), None).expect("second build");
    assert_eq!(stored[0].ce_id, second.ce_id);
    assert_eq!(stored[0].ce_type, second.ce_type);
    assert_eq!(stored[0].envelope["data"], second.envelope["data"]);
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!(state.fire_count, 2);
    assert!(state.next_fire_at_us > now.as_microsecond(), "the row advanced again");
}

#[tokio::test]
async fn two_back_offs_from_the_same_read_count_one_attempt() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    let before = db_now(&env).await;
    let sched = scheduler(&env.db, settings());
    let read = support::timer::timer_state(&env.db, id).await;
    // Two workers read `fire_attempts = 0` and both fail. Only the first back-off counts.
    assert!(sched.back_off_after_read(id, 0, read.fire_count, read.next_fire_at_us, "test category").await.expect("first"));
    // The row now has the first back-off in it, so the second read value of `next_fire_at` is stale.
    assert!(
        !sched.back_off_after_read(id, 0, read.fire_count, read.next_fire_at_us, "test category").await.expect("second"),
        "the second found the row changed"
    );
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_attempts), ("active", 1));
    let after = db_now(&env).await;
    // The wait comes from the value that was read: base 60 s * 2^0. The scheduler rounds the time
    // up to a whole second before it adds the wait, so the upper bound has one more second.
    let low = before.as_microsecond() + 60_000_000;
    let high = after.as_microsecond() + 61_000_000;
    assert!((low..=high).contains(&state.next_fire_at_us), "next_fire_at {} not in [{low}, {high}]", state.next_fire_at_us);
}

#[tokio::test]
async fn the_back_off_deadline_counts_from_after_the_row_lock() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    let sched = scheduler(&env.db, settings());
    let read = support::timer::timer_state(&env.db, id).await;
    // Another transaction holds the row lock. The back-off waits on it. Its deadline must count
    // from the time after the lock, not from the start of its own transaction.
    let holder = env.db.begin().await.expect("begin");
    holder.execute_unprepared(&format!("SELECT 1 FROM timer WHERE id = '{id}' FOR UPDATE")).await.expect("lock");
    let release = async {
        // Poll until a backend waits on a lock, so the test does not rely on a fixed sleep. The
        // poll is bounded. Only the back-off statement can wait on the lock of the holder.
        let mut waiting = 0;
        for _ in 0..200 {
            waiting = support::scalar_i64(
                &env.db,
                "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()",
            )
            .await;
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(waiting > 0, "the back-off waits on the row lock");
        // Let the wait last, so the deadline of a wrong implementation would be older than the release.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let before_commit = db_now(&env).await;
        holder.commit().await.expect("commit");
        before_commit
    };
    let (changed, before_commit) = tokio::join!(sched.back_off_after_read(id, 0, read.fire_count, read.next_fire_at_us, "test category"), release);
    assert!(changed.expect("back-off"));
    let state = support::timer::timer_state(&env.db, id).await;
    let low = before_commit.as_microsecond() + 60_000_000;
    assert!(state.next_fire_at_us >= low, "next_fire_at {} is before the lock release plus 60 s ({low})", state.next_fire_at_us);
}

#[tokio::test]
async fn a_back_off_from_before_a_fire_changes_nothing() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    // A schedule stays active after a fire, so the stale back-off meets an active row.
    let now = db_now(&env).await;
    let back = (now - SignedDuration::from_hours(2)).as_second();
    let at = Timestamp::from_second(back - back.rem_euclid(3600)).expect("ts");
    let slot = at.to_zoned_datetime(TimeZone::UTC).datetime();
    let id = due_schedule(&env, &ib, "0 * * * *", "UTC", &civil_text(slot), at).await;
    let sched = scheduler(&env.db, settings());
    // Worker A reads the row and cannot decode it. Worker B fires the row.
    let read = support::timer::timer_state(&env.db, id).await;
    assert_eq!(sched.fire_due(10).await.expect("fire"), 1);
    let fired = support::timer::timer_state(&env.db, id).await;
    assert_eq!(fired.fire_count, read.fire_count + 1);
    // The stale back-off of A matches nothing, even at the last attempt.
    assert!(
        !sched
            .back_off_after_read(id, i64::from(read.fire_attempts), read.fire_count, read.next_fire_at_us, "stale")
            .await
            .expect("stale")
    );
    let after = support::timer::timer_state(&env.db, id).await;
    assert_eq!(
        (after.status.as_str(), after.fire_attempts, after.fire_count, after.next_fire_at_us),
        (fired.status.as_str(), fired.fire_attempts, fired.fire_count, fired.next_fire_at_us)
    );
}

#[tokio::test]
async fn missed_slots_fire_once() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let back = (now - SignedDuration::from_hours(6)).as_second();
    let at = Timestamp::from_second(back - back.rem_euclid(900)).expect("ts");
    let slot = at.to_zoned_datetime(TimeZone::UTC).datetime();
    let id = due_schedule(&env, &ib, "*/15 * * * *", "UTC", &civil_text(slot), at).await;

    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].ce_id, format!("timer:{id}:{}", format_fire_at(at)));
    let state = support::timer::timer_state(&env.db, id).await;
    assert!(state.next_fire_at_us > now.as_microsecond(), "next_fire_at is after now");
    assert_eq!(sched.fire_due(10).await.expect("pass"), 0);
}

#[tokio::test]
async fn an_unknown_zone_backs_off_then_fails() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let bad = due_schedule(&env, &ib, "*/15 * * * *", "Mars/Olympus", "2030-01-01T09:00:00", now - SignedDuration::from_secs(600)).await;
    exec(&env, &format!("UPDATE timer SET note = 'SECRET-NOTE' WHERE id = '{bad}'")).await;
    let good = due_follow_up(&env, &ib, 30).await;

    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let sched = scheduler(&env.db, SchedulerSettings { max_fire_attempts: 2, ..settings() });
    assert_eq!(sched.fire_due(10).await.expect("pass"), 2);
    assert_eq!(support::timer::timer_state(&env.db, good).await.status, "done");
    let state = support::timer::timer_state(&env.db, bad).await;
    assert_eq!((state.status.as_str(), state.fire_attempts), ("active", 1));
    assert!(state.next_fire_at_us > now.as_microsecond(), "backed off to a later time");

    exec(&env, &format!("UPDATE timer SET next_fire_at = now() - interval '1 second' WHERE id = '{bad}'")).await;
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    let state = support::timer::timer_state(&env.db, bad).await;
    assert_eq!((state.status.as_str(), state.fire_attempts), ("failed", 2));
    let failure = state.failure.expect("a failure text");
    assert!(failure.contains("unknown time zone"), "{failure}");
    assert!(!failure.contains("SECRET-NOTE"));
    assert_eq!(support::lease::counter(&recorder, names::AGENT_HOST_TIMER_FAILED_TOTAL, None), 1);
    assert_eq!(events_like(&env, &ib, &format!("timer:{bad}:")).await, 0);
}

#[tokio::test]
async fn a_low_walk_bound_is_permanent() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let at = Timestamp::from_second(now.as_second() - 365 * 86_400).expect("ts");
    let slot = at.to_zoned_datetime(TimeZone::UTC).datetime();
    let id = due_schedule(&env, &ib, "*/15 * * * *", "UTC", &civil_text(slot), at).await;

    let sched = scheduler(&env.db, SchedulerSettings { walk_bound: 1, ..settings() });
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_attempts), ("active", 1));
    assert_eq!(events_like(&env, &ib, "timer:").await, 0);
}

#[tokio::test]
async fn bigint_overflow_is_permanent() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let bad = due_follow_up(&env, &ib, 600).await;
    exec(&env, &format!("UPDATE timer SET fire_count = 9223372036854775807 WHERE id = '{bad}'")).await;
    let good = due_follow_up(&env, &ib, 300).await;

    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 2);
    assert_eq!(events_like(&env, &ib, &format!("timer:{bad}:")).await, 0, "the insert rolled back");
    let state = support::timer::timer_state(&env.db, bad).await;
    assert_eq!((state.status.as_str(), state.fire_attempts), ("active", 1));
    assert_eq!(support::timer::timer_state(&env.db, good).await.status, "done");
}

#[tokio::test]
async fn a_statement_timeout_is_transient_and_stops_the_pass() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let first = due_follow_up(&env, &ib, 600).await;
    let second = due_follow_up(&env, &ib, 300).await;
    let before_first = support::timer::timer_state(&env.db, first).await;
    let before_second = support::timer::timer_state(&env.db, second).await;
    let ce_id = format!("timer:{first}:{}", format_fire_at(Timestamp::from_microsecond(before_first.next_fire_at_us).expect("ts")));

    // An uncommitted event with the key of the first row: the insert of the scheduler waits on it.
    let blocker = env.db.begin().await.expect("begin");
    blocker
        .execute_unprepared(&format!(
            "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope) VALUES ('{}', '{}', '{SOURCE_AGENT}', '{ce_id}', '{TIMER_FIRED_TYPE}', '{{}}'::jsonb)",
            Uuid::new_v4(),
            ib.uuid
        ))
        .await
        .expect("blocking insert");

    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let sched = scheduler(
        &env.db,
        SchedulerSettings {
            statement_timeout: Duration::from_millis(200),
            ..settings()
        },
    );
    // The outer deadline is longer than the statement timeout of 200 ms. It only guards the test
    // against a hang. An elapsed outer deadline fails the test.
    let outcome = tokio::time::timeout(Duration::from_secs(30), sched.fire_due(10)).await;
    blocker.rollback().await.expect("release");
    let result = outcome.expect("the outer deadline did not elapse: the statement timeout must stop the pass");
    // `RepositoryError::Store` keeps only the text of the database error, not its SQLSTATE. So the
    // test reads the PostgreSQL message of SQLSTATE 57014 (`statement timeout`), the unchanged row
    // state and the `transient` label of the error counter.
    let error = result.expect_err("a statement timeout stops the pass");
    assert!(error.to_string().contains("canceling statement due to statement timeout"), "not a statement timeout: {error}");
    assert_eq!(support::timer::timer_state(&env.db, first).await, before_first);
    assert_eq!(support::timer::timer_state(&env.db, second).await, before_second);
    assert_eq!(support::lease::counter(&recorder, names::AGENT_HOST_TIMER_FIRE_ERRORS_TOTAL, Some(("class", "transient"))), 1);
}

#[tokio::test]
async fn a_schedule_over_the_budget_still_fires() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    // The default budget is 100 agent timers in 24 hours (`max_agent_timers_created_per_day`). Seed
    // 101 done rows, so the inbox is over that budget before the schedule fires.
    const BUDGET: i64 = 100;
    exec(
        &env,
        &format!(
            "INSERT INTO timer (id, inbox_id, kind, origin, status, note, scheduled_at, next_fire_at) \
             SELECT gen_random_uuid(), '{}', 'follow_up', 'agent', 'done', 'old', now() - interval '1 hour', now() - interval '1 hour' FROM generate_series(1, {})",
            ib.uuid,
            BUDGET + 1
        ),
    )
    .await;
    let created = support::scalar_i64(
        &env.db,
        &format!(
            "SELECT count(*)::bigint AS n FROM timer WHERE inbox_id = '{}' AND origin = 'agent' AND created_at > now() - interval '24 hours'",
            ib.uuid
        ),
    )
    .await;
    assert!(created > BUDGET, "the inbox is over the budget: {created} created, budget {BUDGET}");
    let now = db_now(&env).await;
    let at = Timestamp::from_second(now.as_second() - 3600).expect("ts");
    let slot = at.to_zoned_datetime(TimeZone::UTC).datetime();
    let id = due_schedule(&env, &ib, "0 * * * *", "UTC", &civil_text(slot), at).await;

    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1, "no budget applies at fire time");
    assert_eq!(support::timer::timer_state(&env.db, id).await.fire_count, 1);
}

#[tokio::test]
async fn due_lag_is_zero_with_nothing_due_and_positive_with_a_backlog() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.due_lag().await.expect("lag"), Duration::ZERO);
    support::timer::insert_follow_up_row(&env.db, ib.uuid, Uuid::new_v4(), "agent", "now() + interval '1 hour'", "later").await;
    assert_eq!(sched.due_lag().await.expect("lag"), Duration::ZERO, "a future row is not due");
    due_follow_up(&env, &ib, 120).await;
    due_follow_up(&env, &ib, 30).await;
    let lag = sched.due_lag().await.expect("lag");
    assert!(lag >= Duration::from_secs(119) && lag < Duration::from_secs(300), "the lag is that of the oldest due row: {lag:?}");
}

/// Back off the row from its current state. It returns the state after the back-off.
async fn back_off_once(sched: &PgScheduler, env: &Env, id: Uuid) -> support::timer::TimerState {
    let read = support::timer::timer_state(&env.db, id).await;
    assert!(
        sched
            .back_off_after_read(id, i64::from(read.fire_attempts), read.fire_count, read.next_fire_at_us, "test category")
            .await
            .expect("back-off")
    );
    support::timer::timer_state(&env.db, id).await
}

#[tokio::test]
async fn a_back_off_moves_only_the_due_time_and_the_event_keeps_the_scheduled_slot() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    let sched = scheduler(&env.db, settings());
    let seeded = support::timer::timer_state(&env.db, id).await;
    let backed = back_off_once(&sched, &env, id).await;
    assert_eq!(backed.scheduled_at_us, seeded.scheduled_at_us, "the back-off leaves the scheduled instant");
    assert!(backed.next_fire_at_us > seeded.next_fire_at_us, "the back-off moves the due time");
    // The retry becomes due. It succeeds.
    exec(&env, &format!("UPDATE timer SET next_fire_at = now() - interval '1 second' WHERE id = '{id}'")).await;
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "done");
    let slot = Timestamp::from_microsecond(seeded.scheduled_at_us).expect("ts");
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].ce_id, format!("timer:{id}:{}", format_fire_at(slot)), "the event id carries the scheduled slot");
    assert_eq!(events[0].envelope["data"]["fireAt"].as_str().expect("fireAt"), format_fire_at(slot), "fireAt is the scheduled slot");
}

#[tokio::test]
async fn a_schedule_fire_after_a_back_off_advances_both_times() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let back = (now - SignedDuration::from_hours(2)).as_second();
    let at = Timestamp::from_second(back - back.rem_euclid(3600)).expect("ts");
    let slot = at.to_zoned_datetime(TimeZone::UTC).datetime();
    let id = due_schedule(&env, &ib, "0 * * * *", "UTC", &civil_text(slot), at).await;
    let sched = scheduler(&env.db, settings());
    let backed = back_off_once(&sched, &env, id).await;
    assert_eq!(backed.scheduled_at_us, at.as_microsecond());
    exec(&env, &format!("UPDATE timer SET next_fire_at = now() - interval '1 second' WHERE id = '{id}'")).await;
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events[0].ce_id, format!("timer:{id}:{}", format_fire_at(at)), "the event carries the slot");
    let after = support::timer::timer_state(&env.db, id).await;
    assert!(after.scheduled_at_us > now.as_microsecond(), "the next slot is after now");
    assert_eq!(after.scheduled_at_us, after.next_fire_at_us, "both times are the new slot");
}

#[tokio::test]
async fn replica_a_backs_off_and_replica_b_fires_one_event_with_the_scheduled_slot() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let id = due_follow_up(&env, &ib, 30).await;
    let a = scheduler(&env.db, settings());
    let b = scheduler(&env.db, settings());
    let seeded = support::timer::timer_state(&env.db, id).await;
    // Replica A fails to fire and backs off. The row becomes due again.
    back_off_once(&a, &env, id).await;
    exec(&env, &format!("UPDATE timer SET next_fire_at = now() - interval '1 second' WHERE id = '{id}'")).await;
    // Replica A read the row before replica B fired it.
    let stale = support::timer::timer_state(&env.db, id).await;
    // Replica B fires the row. A fresh pass of replica A finds a done row.
    assert_eq!(b.fire_due(10).await.expect("b"), 1);
    assert_eq!(a.fire_due(10).await.expect("a"), 0);
    // Replica A now backs off with its stale values. The fence matches no row.
    let fired = support::timer::timer_state(&env.db, id).await;
    assert!(
        !a.back_off_after_read(id, i64::from(stale.fire_attempts), stale.fire_count, stale.next_fire_at_us, "stale")
            .await
            .expect("stale back-off")
    );
    let after = support::timer::timer_state(&env.db, id).await;
    assert_eq!(
        (after.status.as_str(), after.fire_attempts, after.fire_count, after.next_fire_at_us, after.scheduled_at_us),
        (fired.status.as_str(), fired.fire_attempts, fired.fire_count, fired.next_fire_at_us, fired.scheduled_at_us)
    );
    let events = support::timer::timer_events(&env.db, ib.uuid).await;
    assert_eq!(events.len(), 1, "one event");
    let slot = Timestamp::from_microsecond(seeded.scheduled_at_us).expect("ts");
    assert_eq!(events[0].ce_id, format!("timer:{id}:{}", format_fire_at(slot)));
}

/// The values of the fire lag histogram of one `kind`. A snapshot of a `DebuggingRecorder` drains
/// the histograms, so each call returns only the samples since the last call.
fn fire_lag_samples(snapshotter: &metrics_util::debugging::Snapshotter, kind: &str) -> Vec<f64> {
    use metrics_util::debugging::DebugValue;
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == names::AGENT_HOST_TIMER_FIRE_LAG_SECONDS && key.key().labels().any(|l| l.key() == "kind" && l.value() == kind))
        .flat_map(|(_, _, _, value)| match value {
            DebugValue::Histogram(h) => h.into_iter().map(|v| v.into_inner()).collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[tokio::test]
async fn an_inserted_fire_records_its_lag_from_scheduled_at() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    due_follow_up(&env, &ib, 90).await;

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let sched = scheduler(&env.db, settings());
    assert_eq!(sched.fire_due(1).await.expect("pass"), 1);

    let samples = fire_lag_samples(&snapshotter, "follow_up");
    assert_eq!(samples.len(), 1, "one sample for the kind follow_up: {samples:?}");
    assert!((89.0..200.0).contains(&samples[0]), "the lag is about 90 s, got {}", samples[0]);
}

#[tokio::test]
async fn a_duplicate_fire_records_no_lag() {
    let Some(env) = env().await else {
        eprintln!("skipping scheduler_pg: Docker unavailable");
        return;
    };
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let slot = (now - SignedDuration::from_hours(3)).to_zoned_datetime(TimeZone::UTC).datetime();
    let slot = slot.with().minute(0).second(0).subsec_nanosecond(0).build().expect("slot");
    let at = slot.to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    let id = due_schedule(&env, &ib, "0 * * * *", "UTC", &civil_text(slot), at).await;

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let outcomes = Arc::new(OutcomeHook(Mutex::new(Vec::new())));
    let sched = scheduler(&env.db, settings()).with_after_insert_hook(outcomes.clone());
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    assert_eq!(fire_lag_samples(&snapshotter, "schedule").len(), 1, "the first fire inserted and recorded a lag");

    exec(
        &env,
        &format!(
            "UPDATE timer SET next_slot = '{}'::timestamp, scheduled_at = to_timestamp({at}), next_fire_at = to_timestamp({at}) WHERE id = '{id}'",
            civil_text(slot),
            at = at.as_second()
        ),
    )
    .await;
    assert_eq!(sched.fire_due(10).await.expect("pass"), 1);
    // The first read drained the first fire's sample, so any sample here comes from the second fire.
    assert!(fire_lag_samples(&snapshotter, "schedule").is_empty(), "the duplicate fire adds no sample");
    let seen = outcomes.0.lock().expect("lock").clone();
    assert!(
        matches!(seen.as_slice(), [InsertOutcome::Inserted { .. }, InsertOutcome::Duplicate { .. }]),
        "the second fire is a duplicate: {seen:?}"
    );
}
