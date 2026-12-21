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
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

struct Env {
    _node: ContainerAsync<Postgres>,
    db: DatabaseConnection,
    org: Uuid,
}

struct Ib {
    id: InboxId,
    uuid: Uuid,
    agent: Uuid,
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
    support::inbox::insert_inbox(&env.db, env.org, uuid, agent, Uuid::new_v4()).await;
    Ib {
        id: InboxId::new(env.org, uuid),
        uuid,
        agent,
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
        let waiting = support::scalar_i64(&env.db, "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock'").await;
        if waiting > 0 {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "no session waits on a lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The first 09:00 UTC that is after `t`.
fn next_nine_utc(t: Timestamp) -> Timestamp {
    let date = t.to_zoned_datetime(TimeZone::UTC).date();
    let today = date.at(9, 0, 0, 0).to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    if today > t {
        today
    } else {
        date.tomorrow().expect("date").at(9, 0, 0, 0).to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp()
    }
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
    };
    assert_eq!(change(&env, &ghost, foreign, TimerChange::Pause).await, ChangeOutcome::NotFound);
    // The inbox of another org is not found.
    let wrong_org = Ib {
        id: InboxId::new(Uuid::new_v4(), ib.uuid),
        uuid: ib.uuid,
        agent: ib.agent,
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
    let three_days_ago = now.to_zoned_datetime(TimeZone::UTC).date().checked_sub(jiff::Span::new().days(3)).expect("date");
    let slot = three_days_ago.at(9, 0, 0, 0);
    let at = slot.to_zoned_datetime(TimeZone::UTC).expect("zoned").timestamp();
    let id = schedule(&env, &ib, "paused", "0 9 * * *", "UTC", slot, at).await;

    let row = changed(change(&env, &ib, id, TimerChange::Resume).await);
    let after = db_now(&env).await;
    let expected = [next_nine_utc(now), next_nine_utc(after)];
    assert_eq!(row.status, TimerStatus::Active);
    assert!(expected.contains(&row.next_fire_at), "{} is not the first slot after now ({expected:?})", row.next_fire_at);
    assert_eq!(row.scheduled_at, row.next_fire_at);
    assert_eq!(row.cron.as_deref(), Some("0 9 * * *"));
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
    let next = next_nine_utc(now);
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
