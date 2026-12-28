// SPDX-License-Identifier: Apache-2.0

//! The operator timer store against a real Postgres (the agent timers issue, spec §5.2 and §5.3):
//! the list of agent timers, the pause, the resume and the cancel, and the races with a fire and
//! with an archive. Every test calls the store, not the RPCs.

mod support;

use std::sync::Arc;
use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::{Timestamp, civil};
use paigasus_agent_host::adapters::persistence::operator_timer_store::PgOperatorTimerStore;
use paigasus_agent_host::adapters::persistence::scheduler::{PgScheduler, SchedulerSettings};
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host::application::operator::{ChangeOutcome, Cursor, OperatorTimerKind, OperatorTimerRow, OperatorTimerStore, TimerChange, TimerFilter};
use paigasus_agent_host_core::ids::{InboxId, TimerId};
use paigasus_agent_host_core::ports::Scheduler;
use paigasus_agent_host_core::timer::{BundledTzResolver, TimerStatus, WALK_BOUND};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use uuid::Uuid;

struct Env {
    _node: support::TestPostgres,
    db: DatabaseConnection,
    org: Uuid,
}

struct Ib {
    id: InboxId,
    uuid: Uuid,
    agent: Uuid,
    principal: Uuid,
}

async fn env() -> Option<Env> {
    let (node, _url, db) = support::inbox::migrated_postgres().await?;
    Some(Env { _node: node, db, org: Uuid::new_v4() })
}

macro_rules! env_or_skip {
    () => {
        match env().await {
            Some(env) => env,
            None => {
                eprintln!("skipping operator_timers_pg: Docker unavailable");
                return;
            }
        }
    };
}

fn store(env: &Env) -> PgOperatorTimerStore {
    PgOperatorTimerStore::new(env.db.clone(), Arc::new(BundledTzResolver::new()), WALK_BOUND)
}

fn scheduler(env: &Env) -> PgScheduler {
    PgScheduler::new(
        env.db.clone(),
        Arc::new(BundledTzResolver::new()),
        SchedulerSettings {
            statement_timeout: Duration::from_secs(5),
            max_fire_attempts: 3,
            backoff_base: Duration::from_secs(60),
            walk_bound: WALK_BOUND,
        },
    )
}

async fn new_inbox(env: &Env) -> Ib {
    let uuid = Uuid::new_v4();
    let agent = Uuid::new_v4();
    let principal = Uuid::new_v4();
    support::inbox::insert_inbox(&env.db, env.org, uuid, agent, principal).await;
    Ib {
        id: InboxId::new(env.org, uuid),
        uuid,
        agent,
        principal,
    }
}

async fn exec(env: &Env, sql: &str) {
    env.db.execute_unprepared(sql).await.expect("exec");
}

async fn db_now(env: &Env) -> Timestamp {
    PgTimerStore::new(env.db.clone(), Arc::new(BundledTzResolver::new())).db_now().await.expect("now")
}

/// A follow-up of `origin` with the given status, due `secs` seconds ago (a whole second).
async fn follow_up(env: &Env, ib: &Ib, origin: &str, status: &str, secs: i64) -> Uuid {
    let id = Uuid::new_v4();
    support::timer::insert_follow_up_row(
        &env.db,
        ib.uuid,
        id,
        origin,
        &format!("date_trunc('second', now() - interval '{secs} seconds')"),
        "SECRET-NOTE check the build",
    )
    .await;
    support::timer::set_timer_status(&env.db, id, status).await;
    id
}

/// A schedule with the given status, stored slot (a UTC civil time) and due time.
async fn schedule(env: &Env, ib: &Ib, status: &str, cron: &str, tz: &str, slot: civil::DateTime, at: Timestamp) -> Uuid {
    let id = Uuid::new_v4();
    support::timer::insert_schedule_row(&env.db, ib.uuid, id, cron, tz, &civil_text(slot), &format!("to_timestamp({})", at.as_second())).await;
    support::timer::set_timer_status(&env.db, id, status).await;
    id
}

fn civil_text(dt: civil::DateTime) -> String {
    dt.strftime("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Sets `created_at` of a row to `secs` seconds before the epoch second `base`.
async fn set_created(env: &Env, id: Uuid, base: i64, secs: i64) {
    exec(env, &format!("UPDATE timer SET created_at = to_timestamp({}) WHERE id = '{id}'", base - secs)).await;
}

async fn updated_us(env: &Env, id: Uuid) -> i64 {
    support::scalar_i64(&env.db, &format!("SELECT (EXTRACT(EPOCH FROM updated_at) * 1000000)::bigint AS n FROM timer WHERE id = '{id}'")).await
}

async fn list(env: &Env, ib: &Ib, filter: TimerFilter) -> Vec<OperatorTimerRow> {
    store(env).list_timers(&ib.id, filter, None, 100).await.expect("list")
}

fn ids(rows: &[OperatorTimerRow]) -> Vec<Uuid> {
    rows.iter().map(|r| r.id.uuid()).collect()
}

async fn change(env: &Env, ib: &Ib, id: Uuid, change: TimerChange) -> ChangeOutcome {
    store(env).change_timer(&ib.id, TimerId::from_uuid(id), change).await.expect("change")
}

fn changed(outcome: ChangeOutcome) -> OperatorTimerRow {
    match outcome {
        ChangeOutcome::Changed(row) => row,
        other => panic!("expected Changed, got {other:?}"),
    }
}

/// Waits until a session of the database waits on a lock.
async fn wait_for_a_lock_wait(env: &Env) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let waiting = support::scalar_i64(
            &env.db,
            "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()",
        )
        .await;
        if waiting > 0 {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "no session waits on a lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The first full `hour` UTC that is after `t`.
fn next_hour_utc(t: Timestamp, hour: i8) -> Timestamp {
    let date = t.to_zoned_datetime(TimeZone::UTC).date();
    let today = date.at(hour, 0, 0, 0).to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    if today > t {
        today
    } else {
        date.tomorrow().expect("date").at(hour, 0, 0, 0).to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp()
    }
}

/// The hour of a daily schedule whose next slot is 11 to 12 hours after `now`, so that no slot
/// passes while a test runs. See `support::timer::far_hour`.
fn far_hour(now: Timestamp) -> i8 {
    i8::try_from(support::timer::far_hour(now.as_second())).expect("an hour is 0 to 23")
}

// ---------------------------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_live_filter_lists_active_and_paused_agent_timers() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let base = db_now(&env).await.as_second();
    let active = follow_up(&env, &ib, "agent", "active", 10).await;
    let paused = follow_up(&env, &ib, "agent", "paused", 10).await;
    let done = follow_up(&env, &ib, "agent", "done", 10).await;
    let cancelled = follow_up(&env, &ib, "agent", "cancelled", 10).await;
    let failed = follow_up(&env, &ib, "agent", "failed", 10).await;
    let system = follow_up(&env, &ib, "system", "active", 10).await;
    for (n, id) in [active, paused, done, cancelled, failed, system].into_iter().enumerate() {
        set_created(&env, id, base, 100 - i64::try_from(n).expect("n")).await;
    }

    let live = list(&env, &ib, TimerFilter::Live).await;
    assert_eq!(ids(&live), vec![paused, active], "newest first");
    assert_eq!(live[0].status, TimerStatus::Paused);
    assert_eq!(live[1].status, TimerStatus::Active);
    assert_eq!(live[1].kind, OperatorTimerKind::FollowUp);
    assert_eq!(live[1].note.as_deref(), Some("SECRET-NOTE check the build"));

    let failed_rows = list(&env, &ib, TimerFilter::Failed).await;
    assert_eq!(ids(&failed_rows), vec![failed]);
    assert_eq!(failed_rows[0].status, TimerStatus::Failed);
}

#[tokio::test]
async fn the_list_pages_with_the_cursor() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let other = new_inbox(&env).await;
    let base = db_now(&env).await.as_second();
    let mut seeded = Vec::new();
    for n in 0..5 {
        let id = follow_up(&env, &ib, "agent", if n % 2 == 0 { "active" } else { "paused" }, 10).await;
        set_created(&env, id, base, 10 * (n + 1)).await;
        seeded.push((base - 10 * (n + 1), id));
    }
    for _ in 0..2 {
        let id = follow_up(&env, &ib, "agent", "active", 10).await;
        set_created(&env, id, base, 25).await;
        seeded.push((base - 25, id));
    }
    // A row of another inbox never shows.
    follow_up(&env, &other, "agent", "active", 10).await;
    seeded.sort_by(|a, b| b.cmp(a));
    let expected: Vec<Uuid> = seeded.iter().map(|(_, id)| *id).collect();

    let store = store(&env);
    let mut got = Vec::new();
    let mut after: Option<Cursor> = None;
    let mut sizes = Vec::new();
    loop {
        let page = store.list_timers(&ib.id, TimerFilter::Live, after, 2).await.expect("page");
        sizes.push(page.len());
        got.extend(ids(&page));
        let Some(last) = page.last() else { break };
        if page.len() < 2 {
            break;
        }
        after = Some(Cursor {
            micros: last.created_at.as_microsecond(),
            id: last.id.uuid(),
        });
    }
    assert_eq!(got, expected, "all seven rows once, newest first, the id decides a tie");
    assert_eq!(sizes, vec![2, 2, 2, 1], "the last page has fewer rows than the limit");
}

#[tokio::test]
async fn the_list_shows_a_row_with_an_unknown_zone() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let slot = now.to_zoned_datetime(TimeZone::UTC).datetime();
    let id = schedule(&env, &ib, "failed", "not a cron", "Mars/Base", slot, now).await;
    exec(&env, &format!("UPDATE timer SET failure = 'unknown time zone' WHERE id = '{id}'")).await;

    let rows = list(&env, &ib, TimerFilter::Failed).await;
    assert_eq!(ids(&rows), vec![id]);
    let row = &rows[0];
    assert_eq!(row.kind, OperatorTimerKind::Schedule);
    assert_eq!(row.cron.as_deref(), Some("not a cron"));
    assert_eq!(row.tz.as_deref(), Some("Mars/Base"));
    assert_eq!(row.failure.as_deref(), Some("unknown time zone"));
    assert!(list(&env, &ib, TimerFilter::Live).await.is_empty());
}

#[tokio::test]
async fn the_list_reads_fire_count_and_last_fired_at() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let id = follow_up(&env, &ib, "agent", "active", 10).await;
    let fired = now.as_second() - 60;
    exec(
        &env,
        &format!("UPDATE timer SET fire_count = 2, fire_attempts = 1, last_fired_at = to_timestamp({fired}) WHERE id = '{id}'"),
    )
    .await;

    let rows = list(&env, &ib, TimerFilter::Live).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fire_count, 2);
    assert_eq!(rows[0].fire_attempts, 1);
    assert_eq!(rows[0].last_fired_at, Some(Timestamp::from_second(fired).expect("ts")));
    assert_eq!(rows[0].cron, None);
    assert_eq!(rows[0].tz, None);
    assert_eq!(rows[0].failure, None);
}

// ---------------------------------------------------------------------------------------------
// The changes
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn pause_makes_an_active_timer_paused() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "active", -3600).await;
    exec(&env, &format!("UPDATE timer SET updated_at = now() - interval '1 hour' WHERE id = '{id}'")).await;
    let before = updated_us(&env, id).await;

    let row = changed(change(&env, &ib, id, TimerChange::Pause).await);
    assert_eq!(row.id.uuid(), id);
    assert_eq!(row.status, TimerStatus::Paused);
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "paused");
    assert!(updated_us(&env, id).await > before, "updated_at moved");
}

#[tokio::test]
async fn pause_of_a_paused_or_done_timer_is_not_active() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    for status in ["paused", "done"] {
        let id = follow_up(&env, &ib, "agent", status, -3600).await;
        let before = support::timer::timer_state(&env.db, id).await;
        assert_eq!(change(&env, &ib, id, TimerChange::Pause).await, ChangeOutcome::NotActive, "{status}");
        assert_eq!(support::timer::timer_state(&env.db, id).await, before, "{status}");
    }
}

#[tokio::test]
async fn resume_of_an_active_timer_is_not_active() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "active", -3600).await;
    let before = support::timer::timer_state(&env.db, id).await;
    assert_eq!(change(&env, &ib, id, TimerChange::Resume).await, ChangeOutcome::NotActive);
    assert_eq!(support::timer::timer_state(&env.db, id).await, before);
}

#[tokio::test]
async fn cancel_of_a_done_timer_is_not_active() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "done", -3600).await;
    let before = support::timer::timer_state(&env.db, id).await;
    assert_eq!(change(&env, &ib, id, TimerChange::Cancel).await, ChangeOutcome::NotActive);
    assert_eq!(support::timer::timer_state(&env.db, id).await, before);
}

#[tokio::test]
async fn cancel_of_a_paused_timer_cancels_it() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "paused", -3600).await;
    let row = changed(change(&env, &ib, id, TimerChange::Cancel).await);
    assert_eq!(row.status, TimerStatus::Cancelled);
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "cancelled");
}

#[tokio::test]
async fn a_timer_of_another_inbox_or_a_system_timer_is_not_found() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let other = new_inbox(&env).await;
    let foreign = follow_up(&env, &other, "agent", "active", -3600).await;
    let system = follow_up(&env, &ib, "system", "active", -3600).await;
    for id in [foreign, system] {
        let before = support::timer::timer_state(&env.db, id).await;
        for c in [TimerChange::Pause, TimerChange::Resume, TimerChange::Cancel] {
            assert_eq!(change(&env, &ib, id, c).await, ChangeOutcome::NotFound, "{c:?}");
        }
        assert_eq!(support::timer::timer_state(&env.db, id).await, before);
    }
    // An unknown timer id and an unknown inbox are not found too.
    assert_eq!(change(&env, &ib, Uuid::new_v4(), TimerChange::Pause).await, ChangeOutcome::NotFound);
    let ghost = Ib {
        id: InboxId::new(env.org, Uuid::new_v4()),
        uuid: Uuid::new_v4(),
        agent: Uuid::new_v4(),
        principal: Uuid::new_v4(),
    };
    assert_eq!(change(&env, &ghost, foreign, TimerChange::Pause).await, ChangeOutcome::NotFound);
    // The inbox of another org is not found.
    let wrong_org = Ib {
        id: InboxId::new(Uuid::new_v4(), ib.uuid),
        uuid: ib.uuid,
        agent: ib.agent,
        principal: ib.principal,
    };
    let own = follow_up(&env, &ib, "agent", "active", -3600).await;
    assert_eq!(change(&env, &wrong_org, own, TimerChange::Pause).await, ChangeOutcome::NotFound);
    assert!(store(&env).list_timers(&wrong_org.id, TimerFilter::Live, None, 10).await.expect("list").is_empty());
}

#[tokio::test]
async fn each_change_on_an_archived_agent_is_archived() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let active = follow_up(&env, &ib, "agent", "active", -3600).await;
    let paused = follow_up(&env, &ib, "agent", "paused", -3600).await;
    exec(&env, &format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", ib.agent)).await;
    for (id, c) in [
        (active, TimerChange::Pause),
        (paused, TimerChange::Resume),
        (active, TimerChange::Cancel),
        (paused, TimerChange::Cancel),
    ] {
        let before = support::timer::timer_state(&env.db, id).await;
        assert_eq!(change(&env, &ib, id, c).await, ChangeOutcome::Archived, "{c:?}");
        assert_eq!(support::timer::timer_state(&env.db, id).await, before, "{c:?}");
    }
}

#[tokio::test]
async fn resume_of_a_past_follow_up_keeps_its_time_and_resets_attempts() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "paused", 3600).await;
    exec(&env, &format!("UPDATE timer SET fire_attempts = 3 WHERE id = '{id}'")).await;
    let before = support::timer::timer_state(&env.db, id).await;

    let row = changed(change(&env, &ib, id, TimerChange::Resume).await);
    assert_eq!(row.status, TimerStatus::Active);
    assert_eq!(row.scheduled_at.as_microsecond(), before.scheduled_at_us, "the follow-up keeps its time");
    assert_eq!(row.next_fire_at, row.scheduled_at);
    assert_eq!(row.fire_attempts, 0);
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_attempts, state.next_fire_at_us), ("active", 0, before.scheduled_at_us));

    assert_eq!(scheduler(&env).fire_due(10).await.expect("pass"), 1, "the past follow-up fires at the next tick");
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.fire_count), ("done", 1));
}

#[tokio::test]
async fn resume_after_missed_slots_takes_the_next_slot() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    // The hour is 11 to 12 hours away, so the next slot cannot pass before the scheduler pass below.
    let hour = far_hour(now);
    let cron = format!("0 {hour} * * *");
    let three_days_ago = now.to_zoned_datetime(TimeZone::UTC).date().checked_sub(jiff::Span::new().days(3)).expect("date");
    let slot = three_days_ago.at(hour, 0, 0, 0);
    let at = slot.to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    let id = schedule(&env, &ib, "paused", &cron, "UTC", slot, at).await;

    let row = changed(change(&env, &ib, id, TimerChange::Resume).await);
    assert_eq!(row.status, TimerStatus::Active);
    assert_eq!(row.next_fire_at, next_hour_utc(now, hour), "the first slot after now");
    assert_eq!(row.scheduled_at, row.next_fire_at);
    assert_eq!(row.cron.as_deref(), Some(cron.as_str()));
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!(state.next_slot, Some(civil_text(row.next_fire_at.to_zoned_datetime(TimeZone::UTC).datetime())));
    assert_eq!(state.next_fire_at_us, row.next_fire_at.as_microsecond());

    assert_eq!(scheduler(&env).fire_due(10).await.expect("pass"), 0, "the missed slots do not fire");
}

#[tokio::test]
async fn resume_keeps_a_stored_slot_that_is_in_the_future() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let tomorrow = now.to_zoned_datetime(TimeZone::UTC).date().tomorrow().expect("date").tomorrow().expect("date");
    let slot = tomorrow.at(9, 0, 0, 0);
    let at = slot.to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    let id = schedule(&env, &ib, "paused", "0 9 * * *", "UTC", slot, at).await;

    let row = changed(change(&env, &ib, id, TimerChange::Resume).await);
    assert_eq!((row.status, row.next_fire_at, row.scheduled_at), (TimerStatus::Active, at, at));
    assert_eq!(support::timer::timer_state(&env.db, id).await.next_slot, Some(civil_text(slot)));
}

/// A slot that passes while the resume waits for the timer lock is missed: the resume reads the
/// clock after the locks, so it takes the slot after it, and the missed slot does not fire.
#[tokio::test]
async fn a_slot_that_passes_during_the_lock_wait_of_a_resume_is_missed() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let hour = far_hour(now);
    // The stored slot starts a day ahead. The holder moves it to 2 seconds ahead of the database
    // time after the resume waits for the lock, so the resume starts before the slot for sure.
    let far = Timestamp::from_second(now.as_second() + 86_400).expect("ts");
    let id = schedule(&env, &ib, "paused", &format!("0 {hour} * * *"), "UTC", far.to_zoned_datetime(TimeZone::UTC).datetime(), far).await;
    let store = Arc::new(store(&env));

    let holder = env.db.begin().await.expect("begin");
    holder.execute_unprepared(&format!("SELECT 1 FROM timer WHERE id = '{id}' FOR UPDATE")).await.expect("lock the timer");
    let resume = {
        let (store, inbox) = (store.clone(), ib.id.clone());
        tokio::spawn(async move { store.change_timer(&inbox, TimerId::from_uuid(id), TimerChange::Resume).await })
    };
    wait_for_a_lock_wait(&env).await;
    // The slot is not a slot of the cron: the resume keeps a future stored slot as it is, and
    // walks from it to the next cron slot. Set every column of the slot, as `schedule` does.
    let secs = holder
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT (EXTRACT(EPOCH FROM date_trunc('second', clock_timestamp())))::bigint + 2 AS n".to_owned(),
        ))
        .await
        .expect("holder time")
        .expect("a row")
        .try_get::<i64>("", "n")
        .expect("n");
    let at = Timestamp::from_second(secs).expect("ts");
    holder
        .execute_unprepared(&format!(
            "UPDATE timer SET next_fire_at = to_timestamp({secs}), scheduled_at = to_timestamp({secs}), next_slot = to_timestamp({secs}) AT TIME ZONE 'UTC' WHERE id = '{id}'"
        ))
        .await
        .expect("move the slot");
    // Wait until the database time is past the stored slot.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while db_now(&env).await <= at {
        assert!(tokio::time::Instant::now() < deadline, "the database time did not pass the slot");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!resume.is_finished(), "the resume waits for the timer lock");
    holder.commit().await.expect("release the lock");

    let row = changed(resume.await.expect("join").expect("resume"));
    let expected = next_hour_utc(at, hour);
    assert_eq!(row.status, TimerStatus::Active);
    assert_ne!(row.next_fire_at, at, "the slot that passed during the lock wait is kept");
    assert_eq!((row.next_fire_at, row.scheduled_at), (expected, expected), "the resume takes the slot after the missed slot");
    assert_eq!(
        support::timer::timer_state(&env.db, id).await.next_slot,
        Some(civil_text(expected.to_zoned_datetime(TimeZone::UTC).datetime()))
    );
    assert_eq!(scheduler(&env).fire_due(10).await.expect("pass"), 0, "the missed slot does not fire");
}

#[tokio::test]
async fn resume_of_a_schedule_with_an_unknown_zone_fails_it() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let id = schedule(&env, &ib, "paused", "0 9 * * *", "Mars/Base", now.to_zoned_datetime(TimeZone::UTC).datetime(), now).await;

    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let row = changed(change(&env, &ib, id, TimerChange::Resume).await);
    assert_eq!(row.status, TimerStatus::Failed);
    assert_eq!(row.failure.as_deref(), Some("unknown time zone"));
    let state = support::timer::timer_state(&env.db, id).await;
    assert_eq!((state.status.as_str(), state.failure.as_deref()), ("failed", Some("unknown time zone")));
    let text = logs.text();
    assert!(text.contains("unknown time zone"), "the warn line names the category: {text}");
    assert!(text.contains(&id.to_string()), "the warn line names the timer: {text}");
    assert!(!text.contains("Mars/Base"), "no zone text in the logs: {text}");
    assert!(!text.contains("0 9 * * *"), "no cron text in the logs: {text}");
    assert!(!text.contains("SECRET-NOTE"), "no note in the logs: {text}");
}

#[tokio::test]
async fn resume_past_the_walk_bound_fails_it() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let now = db_now(&env).await;
    let at = Timestamp::from_second(now.as_second() - 365 * 86_400).expect("ts");
    let id = schedule(&env, &ib, "paused", "*/15 * * * *", "UTC", at.to_zoned_datetime(TimeZone::UTC).datetime(), at).await;

    let low = PgOperatorTimerStore::new(env.db.clone(), Arc::new(BundledTzResolver::new()), 1);
    let row = changed(low.change_timer(&ib.id, TimerId::from_uuid(id), TimerChange::Resume).await.expect("change"));
    assert_eq!((row.status, row.failure.as_deref()), (TimerStatus::Failed, Some("walk bound exceeded")));
}

// ---------------------------------------------------------------------------------------------
// The races
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn pause_against_a_fire() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let store = Arc::new(store(&env));

    // (a) The fire wins on a follow-up: the row is `done`, so the pause is not active.
    let id = follow_up(&env, &ib, "agent", "active", 5).await;
    let fire = env.db.begin().await.expect("begin");
    fire.execute_unprepared(&format!("SELECT 1 FROM timer WHERE id = '{id}' FOR UPDATE")).await.expect("lock");
    fire.execute_unprepared(&format!("UPDATE timer SET status = 'done', fire_count = 1, last_fired_at = now() WHERE id = '{id}'"))
        .await
        .expect("fire");
    let pause = {
        let (store, inbox) = (store.clone(), ib.id.clone());
        tokio::spawn(async move { store.change_timer(&inbox, TimerId::from_uuid(id), TimerChange::Pause).await })
    };
    wait_for_a_lock_wait(&env).await;
    assert!(!pause.is_finished(), "the pause waits for the fire");
    fire.commit().await.expect("commit the fire");
    assert_eq!(pause.await.expect("join").expect("pause"), ChangeOutcome::NotActive);
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "done");

    // (b) The fire wins on a schedule: it stays active with its next slot, and the pause succeeds.
    let now = db_now(&env).await;
    let at = Timestamp::from_second(now.as_second() - 60).expect("ts");
    let sid = schedule(&env, &ib, "active", "0 9 * * *", "UTC", at.to_zoned_datetime(TimeZone::UTC).datetime(), at).await;
    let next = next_hour_utc(now, 9);
    let fire = env.db.begin().await.expect("begin");
    fire.execute_unprepared(&format!("SELECT 1 FROM timer WHERE id = '{sid}' FOR UPDATE")).await.expect("lock");
    fire.execute_unprepared(&format!(
        "UPDATE timer SET next_slot = '{}'::timestamp, scheduled_at = to_timestamp({n}), next_fire_at = to_timestamp({n}), fire_count = 1, last_fired_at = now() WHERE id = '{sid}'",
        civil_text(next.to_zoned_datetime(TimeZone::UTC).datetime()),
        n = next.as_second()
    ))
    .await
    .expect("fire");
    let pause = {
        let (store, inbox) = (store.clone(), ib.id.clone());
        tokio::spawn(async move { store.change_timer(&inbox, TimerId::from_uuid(sid), TimerChange::Pause).await })
    };
    wait_for_a_lock_wait(&env).await;
    assert!(!pause.is_finished(), "the pause waits for the fire");
    fire.commit().await.expect("commit the fire");
    let row = changed(pause.await.expect("join").expect("pause"));
    assert_eq!((row.status, row.next_fire_at, row.fire_count), (TimerStatus::Paused, next, 1));

    // (c) The pause wins: the scheduler skips the locked row and does not wait.
    let fid = follow_up(&env, &ib, "agent", "active", 5).await;
    let pause = env.db.begin().await.expect("begin");
    pause
        .execute_unprepared(&format!("SELECT 1 FROM agent WHERE id = '{}' FOR SHARE", ib.agent))
        .await
        .expect("lock the agent");
    pause.execute_unprepared(&format!("SELECT 1 FROM timer WHERE id = '{fid}' FOR UPDATE")).await.expect("lock the timer");
    pause
        .execute_unprepared(&format!("UPDATE timer SET status = 'paused', updated_at = now() WHERE id = '{fid}'"))
        .await
        .expect("pause");
    let pass = tokio::time::timeout(Duration::from_secs(5), scheduler(&env).fire_due(10)).await;
    pause.commit().await.expect("commit the pause");
    assert_eq!(pass.expect("the pass did not wait for the paused row").expect("pass"), 0);
    assert_eq!(scheduler(&env).fire_due(10).await.expect("pass"), 0, "a paused timer does not fire");
    let state = support::timer::timer_state(&env.db, fid).await;
    assert_eq!((state.status.as_str(), state.fire_count), ("paused", 0));
}

#[tokio::test]
async fn an_archive_and_a_resume_at_the_same_time() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "paused", -3600).await;
    let store = Arc::new(store(&env));

    let archive = env.db.begin().await.expect("begin");
    archive
        .execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", ib.agent))
        .await
        .expect("archive");
    archive
        .execute_unprepared(&format!(
            "UPDATE timer SET status = 'cancelled', updated_at = now() WHERE id IN (SELECT t.id FROM timer t JOIN inbox i ON i.id = t.inbox_id \
             WHERE i.org_id = '{}' AND i.agent_id = '{}' AND t.status IN ('active', 'paused') ORDER BY t.id FOR UPDATE OF t)",
            env.org, ib.agent
        ))
        .await
        .expect("cancel the timers");
    let resume = {
        let (store, inbox) = (store.clone(), ib.id.clone());
        tokio::spawn(async move { store.change_timer(&inbox, TimerId::from_uuid(id), TimerChange::Resume).await })
    };
    wait_for_a_lock_wait(&env).await;
    assert!(!resume.is_finished(), "the resume waits for the archive");
    archive.commit().await.expect("commit the archive");
    assert_eq!(resume.await.expect("join").expect("resume"), ChangeOutcome::Archived);
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "cancelled");
}

// ---------------------------------------------------------------------------------------------
// The operator methods (`OperatorAdmin::list_timers` and `OperatorAdmin::change_timer`)
// ---------------------------------------------------------------------------------------------

use async_trait::async_trait;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam};
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::agents::AdminError;
use paigasus_agent_host::application::auth::{Caller, CallerKind, MANAGE_AGENTS_ACTION};
use paigasus_agent_host::application::operator::{Access, AccessRule, OperatorAdmin, OperatorMemory, TimerPage};
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{PrincipalCheck, PrincipalCheckError, RepositoryError};
use paigasus_logging::test_support::capture_logs;
use paigasus_observability::names;
use support::stub_iam::StubIam;

/// The note and the failure text that no admin answer and no log line may hold.
const SECRET_NOTE: &str = "SECRET-NOTE";
const SECRET_FAILURE: &str = "SECRET-FAILURE the zone is gone";

fn oidc(principal: Uuid, org: Uuid) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(principal),
        credential: CallerCredential::Bearer("token".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: vec![org],
            issuer: String::new(),
            authorized_party: None,
        },
    }
}

fn api_key(principal: Uuid, org: Uuid) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(principal),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::ApiKey {
            scope_prn: format!("prn:pgs:iam:::organization/{org}"),
            key_id: "key-1".to_owned(),
        },
    }
}

fn owner_of(env: &Env, ib: &Ib) -> Caller {
    oidc(ib.principal, env.org)
}

/// The operator API with no timer store.
fn bare_ops(env: &Env, iam: StubIam, kinds: Option<Arc<dyn PrincipalCheck>>) -> OperatorAdmin {
    let iam: Arc<dyn Iam> = Arc::new(iam);
    let memory = OperatorMemory {
        store: Arc::new(PgMemoryStore::new(env.db.clone())),
        caps: MemoryCaps::default(),
    };
    OperatorAdmin::new(Arc::new(PgOperatorStore::new(env.db.clone())), AccessRule::new(iam, kinds), memory)
}

fn ops_with(env: &Env, iam: StubIam, kinds: Option<Arc<dyn PrincipalCheck>>) -> OperatorAdmin {
    bare_ops(env, iam, kinds).with_timers(Arc::new(store(env)))
}

/// The operator API of an owner (a member with no role).
fn owner_ops(env: &Env) -> OperatorAdmin {
    ops_with(env, StubIam::unprovisioned().allowing(false), None)
}

/// The operator API of an admin of the org.
fn admin_ops(env: &Env) -> OperatorAdmin {
    ops_with(env, StubIam::unprovisioned().granting(env.org, &[MANAGE_AGENTS_ACTION]), None)
}

/// Every principal is a service account.
struct ServiceAccounts;

#[async_trait]
impl PrincipalCheck for ServiceAccounts {
    async fn check(&self, _principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
        Ok(PrincipalStanding {
            in_org: true,
            active: true,
            kind: PrincipalKind::ServiceAccount,
        })
    }
}

/// A timer store that always fails, with a secret in the cause.
struct BrokenTimers;

#[async_trait]
impl OperatorTimerStore for BrokenTimers {
    async fn list_timers(&self, _inbox: &InboxId, _filter: TimerFilter, _after: Option<Cursor>, _limit: u32) -> Result<Vec<OperatorTimerRow>, RepositoryError> {
        Err(RepositoryError::Store(SECRET_NOTE.to_owned()))
    }
    async fn change_timer(&self, _inbox: &InboxId, _timer: TimerId, _change: TimerChange) -> Result<ChangeOutcome, RepositoryError> {
        Err(RepositoryError::Store(SECRET_NOTE.to_owned()))
    }
}

/// A live follow-up with the secret note and a failed follow-up with the secret failure text.
async fn seed_secret_timers(env: &Env, ib: &Ib) -> (Uuid, Uuid) {
    let live = follow_up(env, ib, "agent", "active", -3600).await;
    let failed = follow_up(env, ib, "agent", "failed", 10).await;
    exec(env, &format!("UPDATE timer SET failure = '{SECRET_FAILURE}' WHERE id = '{failed}'")).await;
    (live, failed)
}

fn assert_private_removed(rows: &[&OperatorTimerRow], what: &str) {
    for row in rows {
        assert_eq!((row.note.as_deref(), row.failure.as_deref()), (None, None), "{what}: {row:?}");
        let text = format!("{row:?}");
        assert!(!text.contains(SECRET_NOTE) && !text.contains("SECRET-FAILURE"), "{what}: {text}");
    }
}

/// The INFO, WARN and ERROR lines of the host, with no line of the database driver.
fn host_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| (l.contains(" INFO ") || l.contains(" WARN ") || l.contains(" ERROR ")) && !l.contains("sqlx::"))
        .collect()
}

async fn pause(ops: &OperatorAdmin, who: &Caller, ib: &Ib, id: Uuid) -> Result<OperatorTimerRow, AdminError> {
    ops.change_timer(who, &ib.id, TimerId::from_uuid(id), TimerChange::Pause).await.map(|a| a.timer)
}

#[tokio::test]
async fn an_admin_gets_no_note_and_no_failure() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let (live, failed) = seed_secret_timers(&env, &ib).await;
    let admin = oidc(Uuid::new_v4(), env.org);
    let ops = admin_ops(&env);

    let (logs, guard) = capture_logs();
    let live_page = ops.list_timers(&admin, &ib.id, TimerFilter::Live, 0, "").await.expect("admin live");
    let failed_page = ops.list_timers(&admin, &ib.id, TimerFilter::Failed, 0, "").await.expect("admin failed");
    let paused = ops.change_timer(&admin, &ib.id, TimerId::from_uuid(live), TimerChange::Pause).await.expect("admin pause");
    let resumed = ops.change_timer(&admin, &ib.id, TimerId::from_uuid(live), TimerChange::Resume).await.expect("admin resume");
    let cancelled = ops.change_timer(&admin, &ib.id, TimerId::from_uuid(live), TimerChange::Cancel).await.expect("admin cancel");
    let refused = ops.change_timer(&admin, &ib.id, TimerId::from_uuid(failed), TimerChange::Resume).await;
    let text = logs.text();
    drop(guard);

    for (page, want) in [(&live_page, live), (&failed_page, failed)] {
        assert_eq!(page.access, Access::Admin);
        assert_eq!(ids(&page.timers), vec![want]);
    }
    for answer in [&paused, &resumed, &cancelled] {
        assert_eq!(answer.access, Access::Admin);
    }
    assert_eq!(
        (paused.timer.status, resumed.timer.status, cancelled.timer.status),
        (TimerStatus::Paused, TimerStatus::Active, TimerStatus::Cancelled)
    );
    let rows: Vec<&OperatorTimerRow> = live_page.timers.iter().chain(&failed_page.timers).chain([&paused.timer, &resumed.timer, &cancelled.timer]).collect();
    assert_private_removed(&rows, "admin");
    assert_eq!(refused.map(|a| a.timer.id), Err(AdminError::TimerNotActive));
    for needle in [SECRET_NOTE, "SECRET-FAILURE", "check the build"] {
        assert!(!text.contains(needle), "{needle} in the logs: {text}");
    }

    // The owner gets both private fields.
    let owner = owner_of(&env, &ib);
    let ops = owner_ops(&env);
    let other = follow_up(&env, &ib, "agent", "active", -3600).await;
    let page = ops.list_timers(&owner, &ib.id, TimerFilter::Live, 0, "").await.expect("owner live");
    assert_eq!(page.access, Access::Owner);
    assert_eq!(page.timers[0].note.as_deref(), Some("SECRET-NOTE check the build"));
    let page = ops.list_timers(&owner, &ib.id, TimerFilter::Failed, 0, "").await.expect("owner failed");
    assert_eq!(page.timers[0].failure.as_deref(), Some(SECRET_FAILURE));
    let row = pause(&ops, &owner, &ib, other).await.expect("owner pause");
    assert_eq!(row.note.as_deref(), Some("SECRET-NOTE check the build"));

    // An admin of a service-account inbox gets both private fields.
    let ops = ops_with(&env, StubIam::unprovisioned().granting(env.org, &[MANAGE_AGENTS_ACTION]), Some(Arc::new(ServiceAccounts)));
    let page = ops.list_timers(&admin, &ib.id, TimerFilter::Failed, 0, "").await.expect("sa admin failed");
    assert_eq!(page.access, Access::AdminServiceAccount);
    assert_eq!(page.timers[0].failure.as_deref(), Some(SECRET_FAILURE));
    let answer = ops.change_timer(&admin, &ib.id, TimerId::from_uuid(other), TimerChange::Resume).await.expect("sa admin resume");
    assert_eq!(answer.access, Access::AdminServiceAccount);
    assert_eq!(answer.timer.note.as_deref(), Some("SECRET-NOTE check the build"));
}

#[tokio::test]
async fn an_api_key_is_refused_and_counts_forbidden() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "active", -3600).await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    names::TimerOperatorResult::prime_all();
    let key = api_key(ib.principal, env.org);
    let ops = owner_ops(&env);

    assert_eq!(ops.list_timers(&key, &ib.id, TimerFilter::Live, 0, "").await.map(|_| ()), Err(AdminError::Forbidden));
    for change in [TimerChange::Pause, TimerChange::Resume, TimerChange::Cancel] {
        assert_eq!(
            ops.change_timer(&key, &ib.id, TimerId::from_uuid(id), change).await.map(|_| ()),
            Err(AdminError::Forbidden),
            "{change:?}"
        );
    }
    let series = timer_series(&recorder);
    for action in ["pause", "resume", "cancel"] {
        assert_eq!(series.get(&(action.to_owned(), "forbidden".to_owned())), Some(&1), "{action}: {series:?}");
    }
    assert_eq!(series.values().sum::<u64>(), 3, "{series:?}");
    assert_eq!(support::timer::timer_state(&env.db, id).await.status, "active");
}

type Series = std::collections::BTreeMap<(String, String), u64>;

fn timer_series(recorder: &DebuggingRecorder) -> Series {
    let mut out = Series::new();
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        let DebugValue::Counter(n) = value else { continue };
        if key.key().name() != names::AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL {
            continue;
        }
        let label = |name: &str| key.key().labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
        *out.entry((label("action"), label("result"))).or_default() += n;
    }
    out
}

/// The status after a change, or the error.
async fn try_change(ops: &OperatorAdmin, who: &Caller, inbox: &InboxId, id: Uuid, c: TimerChange) -> Result<TimerStatus, AdminError> {
    ops.change_timer(who, inbox, TimerId::from_uuid(id), c).await.map(|a| a.timer.status)
}

/// Each path of `change_timer` counts exactly one result.
#[tokio::test]
async fn each_change_counts_its_result() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let gone = new_inbox(&env).await;
    let now = db_now(&env).await;
    let active = follow_up(&env, &ib, "agent", "active", -3600).await;
    let doomed = schedule(&env, &ib, "paused", "0 9 * * *", "Mars/Base", now.to_zoned_datetime(TimeZone::UTC).datetime(), now).await;
    let archived = follow_up(&env, &gone, "agent", "active", -3600).await;
    exec(&env, &format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", gone.agent)).await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    names::TimerOperatorResult::prime_all();
    let ops = owner_ops(&env);
    let owner = owner_of(&env, &ib);

    // The four results of the store.
    assert_eq!(try_change(&ops, &owner, &ib.id, active, TimerChange::Pause).await, Ok(TimerStatus::Paused));
    assert_eq!(try_change(&ops, &owner, &ib.id, active, TimerChange::Pause).await, Err(AdminError::TimerNotActive));
    assert_eq!(try_change(&ops, &owner, &ib.id, Uuid::new_v4(), TimerChange::Pause).await, Err(AdminError::NotFound));
    let gone_owner = owner_of(&env, &gone);
    assert_eq!(try_change(&ops, &gone_owner, &gone.id, archived, TimerChange::Pause).await, Err(AdminError::Archived));
    // A resume that ends `failed` is a change.
    assert_eq!(try_change(&ops, &owner, &ib.id, doomed, TimerChange::Resume).await, Ok(TimerStatus::Failed));
    // The refused callers: an API key, a stranger, an unknown inbox.
    assert_eq!(try_change(&ops, &api_key(ib.principal, env.org), &ib.id, active, TimerChange::Cancel).await, Err(AdminError::Forbidden));
    assert_eq!(try_change(&ops, &oidc(Uuid::new_v4(), env.org), &ib.id, active, TimerChange::Cancel).await, Err(AdminError::Forbidden));
    let ghost = InboxId::new(env.org, Uuid::new_v4());
    assert_eq!(try_change(&ops, &owner, &ghost, active, TimerChange::Cancel).await, Err(AdminError::Forbidden));
    // The errors: a store that fails, and a host with no timer store.
    // The broken store gives the secret note as its error text. No log line holds it.
    let broken = bare_ops(&env, StubIam::unprovisioned().allowing(false), None).with_timers(Arc::new(BrokenTimers));
    let (logs, log_guard) = capture_logs();
    assert_eq!(try_change(&broken, &owner, &ib.id, active, TimerChange::Resume).await, Err(AdminError::StoreUnavailable));
    let listed = broken.list_timers(&owner, &ib.id, TimerFilter::Live, 0, "").await.map(|p| p.timers.len());
    let text = logs.text();
    drop(log_guard);
    assert_eq!(listed, Err(AdminError::StoreUnavailable));
    assert!(text.contains("the operator timer store failed"), "the failure is logged: {text}");
    assert!(!text.contains(SECRET_NOTE), "the store text is in the logs: {text}");
    let bare = bare_ops(&env, StubIam::unprovisioned().allowing(false), None);
    assert_eq!(try_change(&bare, &owner, &ib.id, active, TimerChange::Resume).await, Err(AdminError::Internal));

    let got = timer_series(&recorder);
    let mut want: Series = Series::new();
    for action in ["pause", "resume", "cancel"] {
        for result in ["changed", "not_active", "not_found", "archived", "forbidden", "error"] {
            want.insert((action.to_owned(), result.to_owned()), 0);
        }
    }
    for (action, result, n) in [
        ("pause", "changed", 1),
        ("pause", "not_active", 1),
        ("pause", "not_found", 1),
        ("pause", "archived", 1),
        ("resume", "changed", 1),
        ("cancel", "forbidden", 3),
        ("resume", "error", 2),
    ] {
        want.insert((action.to_owned(), result.to_owned()), n);
    }
    assert_eq!(got, want, "each call counts exactly one result");
}

#[tokio::test]
async fn each_write_logs_one_info_line() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let id = follow_up(&env, &ib, "agent", "active", -3600).await;
    let owner = owner_of(&env, &ib);
    let ops = owner_ops(&env);
    for (change, action) in [(TimerChange::Pause, "PauseTimer"), (TimerChange::Resume, "ResumeTimer"), (TimerChange::Cancel, "CancelTimer")] {
        let (logs, guard) = capture_logs();
        let answer = ops.change_timer(&owner, &ib.id, TimerId::from_uuid(id), change).await.expect("change");
        let text = logs.text();
        drop(guard);
        assert_eq!(answer.timer.note.as_deref(), Some("SECRET-NOTE check the build"), "the owner gets the note");
        let lines = host_lines(&text);
        assert_eq!(lines.len(), 1, "{text}");
        let line = lines[0];
        assert!(line.contains(" INFO "), "{line}");
        assert!(line.contains(&format!("action=\"{action}\"")) || line.contains(&format!("action={action}")), "{line}");
        assert!(line.contains(&owner.principal.as_prn().canonical()), "{line}");
        assert!(line.contains(&ib.id.as_prn().canonical()), "{line}");
        assert!(line.contains(&id.to_string()), "{line}");
        assert!(!text.contains(SECRET_NOTE) && !text.contains("check the build"), "no note in the logs: {text}");
    }
    // A refused change writes no INFO line.
    let (logs, guard) = capture_logs();
    let _ = pause(&ops, &owner, &ib, id).await;
    let text = logs.text();
    drop(guard);
    assert!(host_lines(&text).iter().all(|l| !l.contains(" INFO ")), "{text}");
}

#[tokio::test]
async fn a_cursor_of_another_filter_is_refused() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    let other = new_inbox(&env).await;
    let base = db_now(&env).await.as_second();
    let mut seeded = Vec::new();
    for n in 0..3 {
        let id = follow_up(&env, &ib, "agent", "active", -3600).await;
        set_created(&env, id, base, 10 * (n + 1)).await;
        seeded.push(id);
    }
    let admin = oidc(Uuid::new_v4(), env.org);
    let ops = admin_ops(&env);

    let first: TimerPage = ops.list_timers(&admin, &ib.id, TimerFilter::Live, 2, "").await.expect("first page");
    assert_eq!(ids(&first.timers), seeded[..2].to_vec());
    assert!(!first.next_page_token.is_empty(), "a next page");
    let second = ops.list_timers(&admin, &ib.id, TimerFilter::Live, 2, &first.next_page_token).await.expect("second page");
    assert_eq!(ids(&second.timers), seeded[2..].to_vec());
    assert!(second.next_page_token.is_empty(), "the last page");

    let token = &first.next_page_token;
    assert_eq!(ops.list_timers(&admin, &ib.id, TimerFilter::Failed, 2, token).await.map(|_| ()), Err(AdminError::InvalidPageToken));
    assert_eq!(ops.list_timers(&admin, &other.id, TimerFilter::Live, 2, token).await.map(|_| ()), Err(AdminError::InvalidPageToken));
    assert_eq!(ops.list_timers(&admin, &ib.id, TimerFilter::Live, 2, "garbage").await.map(|_| ()), Err(AdminError::InvalidPageToken));
    // A refused caller learns nothing from a bad token.
    let stranger = oidc(Uuid::new_v4(), env.org);
    assert_eq!(
        owner_ops(&env).list_timers(&stranger, &ib.id, TimerFilter::Live, 2, "garbage").await.map(|_| ()),
        Err(AdminError::Forbidden)
    );
}

#[tokio::test]
async fn a_page_size_out_of_range_is_invalid_pagination() {
    let env = env_or_skip!();
    let ib = new_inbox(&env).await;
    for _ in 0..3 {
        follow_up(&env, &ib, "agent", "active", -3600).await;
    }
    let owner = owner_of(&env, &ib);
    let ops = owner_ops(&env);
    assert_eq!(ops.list_timers(&owner, &ib.id, TimerFilter::Live, 0, "").await.expect("default").timers.len(), 3);
    assert_eq!(ops.list_timers(&owner, &ib.id, TimerFilter::Live, 100, "").await.expect("max").timers.len(), 3);
    assert_eq!(ops.list_timers(&owner, &ib.id, TimerFilter::Live, 1, "").await.expect("one").timers.len(), 1);
    for size in [101, u32::MAX] {
        assert_eq!(
            ops.list_timers(&owner, &ib.id, TimerFilter::Live, size, "").await.map(|_| ()),
            Err(AdminError::InvalidPagination),
            "{size}"
        );
    }
    // The access check comes first.
    assert_eq!(
        ops.list_timers(&api_key(ib.principal, env.org), &ib.id, TimerFilter::Live, 101, "").await.map(|_| ()),
        Err(AdminError::Forbidden)
    );
    // A host with no timer store gives Internal after the access check.
    let bare = bare_ops(&env, StubIam::unprovisioned().allowing(false), None);
    assert_eq!(bare.list_timers(&owner, &ib.id, TimerFilter::Live, 0, "").await.map(|_| ()), Err(AdminError::Internal));
    assert_eq!(
        bare.list_timers(&api_key(ib.principal, env.org), &ib.id, TimerFilter::Live, 0, "").await.map(|_| ()),
        Err(AdminError::Forbidden)
    );
}
