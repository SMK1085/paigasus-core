// SPDX-License-Identifier: Apache-2.0

//! The inbox tables against a real Postgres (spec §7.1): the dedup key, the composite foreign
//! keys that keep a thread, a run and an event in one inbox, the status check and the indexes.

mod support;

use paigasus_agent_host::adapters::persistence::Migrator;
use paigasus_agent_host_core::deferral::{Decision, PendingToolCallState, ResolutionOutcome};
use sea_orm::{ConnectionTrait, DatabaseConnection, SqlErr, TransactionTrait};
use sea_orm_migration::MigratorTrait;
use support::inbox::{insert_inbox, migrated_postgres};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Two inboxes: A (id 1) and B (id 2).
async fn two_inboxes(db: &DatabaseConnection) {
    insert_inbox(db, id(100), id(1), id(10), id(20)).await;
    insert_inbox(db, id(100), id(2), id(11), id(21)).await;
}

async fn insert_thread(db: &DatabaseConnection, thread: Uuid, inbox: Uuid) {
    db.execute_unprepared(&format!("INSERT INTO thread (id, inbox_id) VALUES ('{thread}', '{inbox}')"))
        .await
        .expect("insert thread");
}

async fn insert_run(db: &DatabaseConnection, run: Uuid, inbox: Uuid, thread: Uuid) -> Result<(), sea_orm::DbErr> {
    db.execute_unprepared(&format!(
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ('{run}', '{inbox}', '{thread}', 1, 'running')"
    ))
    .await
    .map(|_| ())
}

fn event_sql(ev: Uuid, inbox: Uuid, source: &str, ce_id: &str, thread: Option<Uuid>, run: Option<Uuid>, status: &str) -> String {
    let thread = thread.map_or("NULL".to_string(), |t| format!("'{t}'"));
    let run = run.map_or("NULL".to_string(), |r| format!("'{r}'"));
    format!(
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, thread_id, envelope, status, claimed_run_id) \
         VALUES ('{ev}', '{inbox}', '{source}', '{ce_id}', 'agents.x', {thread}, '{{}}', '{status}', {run})"
    )
}

#[tokio::test]
async fn the_dedup_key_refuses_a_second_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    db.execute_unprepared(&event_sql(id(1000), id(1), "s", "c", None, None, "pending")).await.expect("first");
    let err = db.execute_unprepared(&event_sql(id(1001), id(1), "s", "c", None, None, "pending")).await.expect_err("second must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))), "expected 23505, got {err:?}");
}

#[tokio::test]
async fn the_same_ce_id_from_two_sources_gives_two_rows() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    db.execute_unprepared(&event_sql(id(1000), id(1), "s1", "c", None, None, "pending")).await.expect("first");
    db.execute_unprepared(&event_sql(id(1001), id(1), "s2", "c", None, None, "pending")).await.expect("second");
}

#[tokio::test]
async fn an_event_cannot_name_a_thread_of_another_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_thread(&db, id(500), id(2)).await;
    let err = db
        .execute_unprepared(&event_sql(id(1000), id(1), "s", "c", Some(id(500)), None, "pending"))
        .await
        .expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
}

#[tokio::test]
async fn a_run_cannot_name_a_thread_of_another_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_thread(&db, id(500), id(2)).await;
    let err = insert_run(&db, id(600), id(1), id(500)).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
}

#[tokio::test]
async fn an_event_cannot_name_a_run_of_another_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_thread(&db, id(500), id(2)).await;
    insert_run(&db, id(600), id(2), id(500)).await.expect("run in inbox B");
    let err = db
        .execute_unprepared(&event_sql(id(1000), id(1), "s", "c", None, Some(id(600)), "pending"))
        .await
        .expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
}

#[tokio::test]
async fn the_status_check_refuses_claimed() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    for (n, status) in ["pending", "done", "dead"].into_iter().enumerate() {
        db.execute_unprepared(&event_sql(id(1000 + n as u128), id(1), "s", &format!("c{n}"), None, None, status))
            .await
            .unwrap_or_else(|e| panic!("status {status} must be accepted: {e:?}"));
    }
    let err = db
        .execute_unprepared(&event_sql(id(2000), id(1), "s", "cx", None, None, "claimed"))
        .await
        .expect_err("claimed must fail");
    assert!(err.to_string().contains("inbox_event_status_check"), "expected the status check, got {err:?}");
}

#[tokio::test]
async fn the_claimable_index_is_partial_on_pending() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let ok = support::scalar_bool(
        &db,
        "SELECT indexdef LIKE '%WHERE (status = ''pending''::text)' AS v FROM pg_indexes WHERE indexname = 'inbox_event_claimable'",
    )
    .await;
    assert!(ok, "inbox_event_claimable must be partial on status = 'pending'");
}

#[tokio::test]
async fn no_index_names_the_holder_column() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let n = support::scalar_i64(&db, "SELECT count(*)::bigint AS n FROM pg_indexes WHERE tablename = 'inbox_lease' AND indexdef ~ 'holder'").await;
    assert_eq!(n, 0, "holder is diagnostic only and must not be indexed");
    let all = support::scalar_i64(&db, "SELECT count(*)::bigint AS n FROM pg_indexes WHERE tablename = 'inbox_lease'").await;
    assert!(all >= 1, "the check must see the primary key index of inbox_lease");
}

#[tokio::test]
async fn down_drops_every_table_of_m0003_in_dependency_order() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    // m0004 (the timer table, SMA-788), m0005 (the session table, SMA-790), m0006 (the agent
    // table, SMA-852) and m0007 (the context policy, SMA-883) are newer than m0003, so five steps
    // down reach m0003.
    Migrator::down(&db, Some(19))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010, m0009, m0008, m0007, m0006, m0005, m0004 and m0003");
    for table in ["thread", "inbox_lease", "run", "run_event", "inbox_event"] {
        assert!(support::scalar_bool(&db, &format!("SELECT to_regclass('{table}') IS NULL AS v")).await, "{table} must be gone");
    }
    assert!(support::scalar_bool(&db, "SELECT to_regclass('memory_file') IS NOT NULL AS v").await, "m0002 must stay");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('inbox') IS NOT NULL AS v").await, "m0001 must stay");
}

#[tokio::test]
async fn m0004_creates_the_timer_table() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    for object in ["timer", "timer_due", "timer_inbox_live", "timer_inbox_agent_created"] {
        assert!(support::scalar_bool(&db, &format!("SELECT to_regclass('{object}') IS NOT NULL AS v")).await, "{object} must exist");
    }
}

/// An insert into `timer` for inbox 1 with the given columns. `extra` is a list of
/// `(column, SQL literal)` pairs that come on top of the valid base row.
async fn insert_timer(db: &DatabaseConnection, tid: u128, base: &[(&str, &str)], extra: &[(&str, &str)]) -> Result<(), sea_orm::DbErr> {
    let mut cols: Vec<(String, String)> = base.iter().map(|(c, v)| ((*c).to_string(), (*v).to_string())).collect();
    for (c, v) in extra {
        cols.retain(|(k, _)| k != c);
        cols.push(((*c).to_string(), (*v).to_string()));
    }
    let names: Vec<&str> = cols.iter().map(|(c, _)| c.as_str()).collect();
    let values: Vec<&str> = cols.iter().map(|(_, v)| v.as_str()).collect();
    db.execute_unprepared(&format!(
        "INSERT INTO timer (id, inbox_id, {}) VALUES ('{}', '{}', {})",
        names.join(", "),
        id(tid),
        id(1),
        values.join(", ")
    ))
    .await
    .map(|_| ())
}

/// A valid `follow_up` row.
const FOLLOW_UP: [(&str, &str); 6] = [
    ("kind", "'follow_up'"),
    ("origin", "'agent'"),
    ("status", "'active'"),
    ("note", "'n'"),
    ("scheduled_at", "now()"),
    ("next_fire_at", "now()"),
];

/// The extra columns that make the base row a valid `schedule`.
const SCHEDULE: [(&str, &str); 5] = [
    ("kind", "'schedule'"),
    ("cron", "'0 * * * *'"),
    ("tz", "'Europe/Berlin'"),
    ("next_slot", "'2026-01-01 10:00:00'"),
    ("next_slot_second", "false"),
];

fn assert_check_violation(r: Result<(), sea_orm::DbErr>, what: &str) {
    let err = r.expect_err(what);
    let code = match &err {
        sea_orm::DbErr::Exec(sea_orm::RuntimeErr::SqlxError(e)) | sea_orm::DbErr::Query(sea_orm::RuntimeErr::SqlxError(e)) => e.as_database_error().and_then(|d| d.code().map(|c| c.to_string())),
        _ => None,
    };
    assert_eq!(code.as_deref(), Some("23514"), "{what}: expected SQLSTATE 23514, got {err:?}");
}

#[tokio::test]
async fn timer_checks_hold() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    // The two valid shapes are accepted.
    insert_timer(&db, 5000, &FOLLOW_UP, &[]).await.expect("valid follow_up");
    insert_timer(&db, 5001, &FOLLOW_UP, &SCHEDULE).await.expect("valid schedule");
    insert_timer(&db, 5002, &FOLLOW_UP, &[("note", &format!("'{}'", "é".repeat(1000)))])
        .await
        .expect("1000 two-byte characters are accepted");

    assert_check_violation(insert_timer(&db, 5010, &FOLLOW_UP, &[("kind", "'schedule'")]).await, "schedule with no cron");
    assert_check_violation(insert_timer(&db, 5011, &FOLLOW_UP, &[("cron", "'0 * * * *'")]).await, "follow_up with a cron");
    let no_tz: Vec<(&str, &str)> = SCHEDULE.iter().filter(|(c, _)| *c != "tz").copied().collect();
    assert_check_violation(insert_timer(&db, 5012, &FOLLOW_UP, &no_tz).await, "cron without tz");
    assert_check_violation(
        insert_timer(
            &db,
            5013,
            &FOLLOW_UP,
            &[("kind", "'schedule'"), ("cron", "'0 * * * *'"), ("tz", "'UTC'"), ("next_slot", "'2026-01-01 10:00:00'")],
        )
        .await,
        "next_slot without next_slot_second",
    );
    assert_check_violation(insert_timer(&db, 5014, &FOLLOW_UP, &[("note", &format!("'{}'", "é".repeat(1001)))]).await, "note of 1001 characters");
    assert_check_violation(
        insert_timer(&db, 5015, &FOLLOW_UP, &[("failure", &format!("'{}'", "x".repeat(501)))]).await,
        "failure of 501 characters",
    );
    assert_check_violation(insert_timer(&db, 5016, &FOLLOW_UP, &[("status", "'paused_x'")]).await, "status paused_x");
    for (n, col, lit) in [
        (5017, "next_fire_at", "'-infinity'"),
        (5018, "next_fire_at", "'infinity'"),
        (5022, "scheduled_at", "'-infinity'"),
        (5023, "scheduled_at", "'infinity'"),
        (5019, "last_fired_at", "'-infinity'"),
        (5020, "last_fired_at", "'infinity'"),
    ] {
        assert_check_violation(insert_timer(&db, n, &FOLLOW_UP, &[(col, lit)]).await, &format!("{col} {lit}"));
    }
    insert_timer(&db, 5021, &FOLLOW_UP, &[("last_fired_at", "now()")]).await.expect("a finite last_fired_at");
    // `next_fire_at` is the due time. It must not be before `scheduled_at`.
    assert_check_violation(
        insert_timer(&db, 5024, &FOLLOW_UP, &[("scheduled_at", "now() + interval '1 minute'"), ("next_fire_at", "now()")]).await,
        "next_fire_at before scheduled_at",
    );
    insert_timer(&db, 5025, &FOLLOW_UP, &[("scheduled_at", "now()"), ("next_fire_at", "now() + interval '1 minute'")])
        .await
        .expect("a due time after the scheduled instant (a back-off)");
    let no_scheduled: Vec<(&str, &str)> = FOLLOW_UP.iter().filter(|(c, _)| *c != "scheduled_at").copied().collect();
    let err = insert_timer(&db, 5026, &no_scheduled, &[]).await.expect_err("scheduled_at is required");
    assert!(
        err.to_string().contains("scheduled_at") && err.to_string().contains("null value"),
        "expected a NOT NULL error on scheduled_at, got {err:?}"
    );
}

#[tokio::test]
async fn timer_thread_must_be_of_the_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_thread(&db, id(300), id(2)).await;
    let thread = format!("'{}'", id(300));
    let err = insert_timer(&db, 5100, &FOLLOW_UP, &[("thread_id", &thread)])
        .await
        .expect_err("a thread of inbox B must be refused for inbox A");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
    insert_thread(&db, id(301), id(1)).await;
    let own = format!("'{}'", id(301));
    insert_timer(&db, 5101, &FOLLOW_UP, &[("thread_id", &own)]).await.expect("a thread of the same inbox is accepted");
}

#[tokio::test]
async fn m0004_down_drops_only_the_timer_table() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(18))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010, m0009, m0008, m0007, m0006, m0005 and m0004");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('timer') IS NULL AS v").await, "timer must be gone");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('inbox_event') IS NOT NULL AS v").await, "m0003 must stay");
}

fn session_event_sql(inbox: Uuid, thread: Uuid, seq: i64, run: Uuid) -> String {
    format!("INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload) VALUES ('{inbox}', '{thread}', {seq}, '{run}', 'user_message', '{{}}')")
}

#[tokio::test]
async fn m0005_adds_session_event_and_the_run_columns() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    assert!(support::scalar_bool(&db, "SELECT to_regclass('session_event') IS NOT NULL AS v").await);
    for col in ["final_output", "error", "error_class", "input_tokens", "output_tokens", "cached_input_tokens", "reasoning_tokens"] {
        let sql = format!("SELECT count(*) = 1 AS v FROM information_schema.columns WHERE table_name = 'run' AND column_name = '{col}'");
        assert!(support::scalar_bool(&db, &sql).await, "{col}");
    }
    two_inboxes(&db).await;
    insert_thread(&db, id(500), id(1)).await;
    insert_run(&db, id(600), id(1), id(500)).await.expect("insert run");
    let row = |inbox: Uuid, seq: i64| session_event_sql(inbox, id(500), seq, id(600));
    // The primary key refuses a second row with the same (thread, sequence).
    db.execute_unprepared(&row(id(1), 0)).await.expect("first row");
    let err = db.execute_unprepared(&row(id(1), 0)).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))), "expected 23505, got {err:?}");
}

#[tokio::test]
async fn down_of_m0005_drops_session_event_and_the_run_columns() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(17))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010, m0009, m0008, m0007, m0006 and m0005");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('session_event') IS NULL AS v").await);
    assert!(
        support::scalar_bool(
            &db,
            "SELECT count(*) = 0 AS v FROM information_schema.columns WHERE table_name = 'run' AND column_name = 'final_output'"
        )
        .await
    );
    assert!(support::scalar_bool(&db, "SELECT to_regclass('run') IS NOT NULL AS v").await, "m0003 must stay");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('timer') IS NOT NULL AS v").await, "m0004 must stay");
}

/// Thread 500 and run 600 are of inbox 1. Thread 501 and run 601 are of inbox 2.
async fn session_fence_fixture(db: &DatabaseConnection) {
    two_inboxes(db).await;
    insert_thread(db, id(500), id(1)).await;
    insert_run(db, id(600), id(1), id(500)).await.expect("insert run 600");
    insert_thread(db, id(501), id(2)).await;
    insert_run(db, id(601), id(2), id(501)).await.expect("insert run 601");
}

#[tokio::test]
async fn a_session_event_cannot_name_a_thread_of_another_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    session_fence_fixture(&db).await;
    // Inbox 1, run 600 of inbox 1, thread 501 of inbox 2: only the thread key fails.
    let err = db.execute_unprepared(&session_event_sql(id(1), id(501), 0, id(600))).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
}

#[tokio::test]
async fn a_session_event_cannot_name_a_run_of_another_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    session_fence_fixture(&db).await;
    // Inbox 1, thread 500 of inbox 1, run 601 of inbox 2: only the run key fails.
    let err = db.execute_unprepared(&session_event_sql(id(1), id(500), 0, id(601))).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
}

fn raw_inbox_sql(org: Uuid, inbox: Uuid, agent: Uuid) -> String {
    format!("INSERT INTO inbox (id, org_id, agent_id, principal_id) VALUES ('{inbox}', '{org}', '{agent}', '{inbox}')")
}

fn raw_agent_sql(org: Uuid, agent: Uuid, name: &str) -> String {
    format!("INSERT INTO agent (id, org_id, name, model, instructions) VALUES ('{agent}', '{org}', '{name}', 'scripted', 'test')")
}

#[tokio::test]
async fn m0006_creates_the_agent_table_and_the_inbox_foreign_key() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    // No agent row: the foreign key refuses the inbox.
    let err = db.execute_unprepared(&raw_inbox_sql(id(100), id(1), id(10))).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
    // An agent row of the same org: the inbox succeeds.
    db.execute_unprepared(&raw_agent_sql(id(100), id(10), "a")).await.expect("insert agent");
    db.execute_unprepared(&raw_inbox_sql(id(100), id(1), id(10))).await.expect("inbox of the same org");
    // An inbox of another org than its agent's org fails.
    let err = db.execute_unprepared(&raw_inbox_sql(id(101), id(2), id(10))).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
}

#[tokio::test]
async fn m0006_down_drops_the_agent_table_and_the_constraint() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    assert!(support::scalar_bool(&db, "SELECT to_regclass('agent') IS NOT NULL AS v").await, "agent must exist before down");
    let err = db.execute_unprepared(&raw_inbox_sql(id(100), id(1), id(10))).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected 23503, got {err:?}");
    Migrator::down(&db, Some(16))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010, m0009, m0008, m0007 and m0006");
    db.execute_unprepared(&raw_inbox_sql(id(100), id(1), id(10))).await.expect("an inbox without an agent");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('agent') IS NULL AS v").await, "agent must be gone");
}

#[tokio::test]
async fn m0006_fails_on_an_inbox_without_an_agent() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    Migrator::up(&db, Some(5)).await.expect("up to m0005");
    db.execute_unprepared(&raw_inbox_sql(id(100), id(1), id(10))).await.expect("insert inbox");
    let err = Migrator::up(&db, None).await.expect_err("m0006 must fail");
    assert!(format!("{err}").contains("inbox_agent_fk"), "the error must name the constraint: {err}");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_host_migrations").await, 5);
    assert!(
        support::scalar_bool(&db, "SELECT to_regclass('agent') IS NULL AS v").await,
        "the failed m0006 must roll back the agent table"
    );
}

#[tokio::test]
async fn the_agent_name_is_unique_among_active_agents_only() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    db.execute_unprepared(&raw_agent_sql(id(100), id(10), "same")).await.expect("first agent");
    let err = db.execute_unprepared(&raw_agent_sql(id(100), id(11), "same")).await.expect_err("must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))), "expected 23505, got {err:?}");
    assert!(format!("{err}").contains("agent_org_name_active"), "the error must name the index: {err}");
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", id(10))).await.expect("archive");
    db.execute_unprepared(&raw_agent_sql(id(100), id(11), "same")).await.expect("the name is free again");
}

#[tokio::test]
async fn m0007_adds_the_policy_columns_with_their_defaults_and_checks() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    // The insert names no policy column, so the defaults apply.
    db.execute_unprepared(&raw_agent_sql(id(100), id(10), "a")).await.expect("insert agent");
    assert!(
        support::scalar_bool(&db, "SELECT (prompt_cache = '5m' AND overhead_budget_tokens = 16000) AS v FROM agent").await,
        "the defaults must be 5m and 16000"
    );
    for (set, what) in [
        ("prompt_cache = '10m'", "an unknown prompt_cache"),
        ("overhead_budget_tokens = 0", "a budget of 0"),
        ("overhead_budget_tokens = 200001", "a budget over 200000"),
    ] {
        assert_check_violation(db.execute_unprepared(&format!("UPDATE agent SET {set}")).await.map(|_| ()), what);
    }
    for ok in ["prompt_cache = 'off'", "prompt_cache = '1h'", "overhead_budget_tokens = 1", "overhead_budget_tokens = 200000"] {
        db.execute_unprepared(&format!("UPDATE agent SET {ok}")).await.unwrap_or_else(|e| panic!("{ok} must pass: {e}"));
    }
    assert!(
        support::scalar_bool(
            &db,
            "SELECT count(*) = 1 AS v FROM information_schema.columns \
             WHERE table_name = 'run' AND column_name = 'cache_creation_input_tokens' AND data_type = 'bigint' AND is_nullable = 'YES'"
        )
        .await,
        "run must have a nullable bigint cache_creation_input_tokens"
    );
}

#[tokio::test]
async fn m0007_down_drops_the_three_columns() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_inbox(&db, id(100), id(1), id(10), id(20)).await;
    insert_thread(&db, id(500), id(1)).await;
    insert_run(&db, id(600), id(1), id(500)).await.expect("insert run");
    Migrator::down(&db, Some(15))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010, m0009, m0008 and m0007");
    for (table, col) in [("agent", "prompt_cache"), ("agent", "overhead_budget_tokens"), ("run", "cache_creation_input_tokens")] {
        let sql = format!("SELECT count(*) = 0 AS v FROM information_schema.columns WHERE table_name = '{table}' AND column_name = '{col}'");
        assert!(support::scalar_bool(&db, &sql).await, "{table}.{col} must be gone");
    }
    assert!(support::scalar_bool(&db, "SELECT count(*) = 1 AS v FROM agent").await, "the agent row must stay");
    assert!(support::scalar_bool(&db, "SELECT count(*) = 1 AS v FROM run").await, "the run row must stay");
}

#[tokio::test]
async fn m0008_adds_the_compaction_columns_with_their_defaults_and_checks() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_inbox(&db, id(100), id(1), id(10), id(20)).await;
    insert_thread(&db, id(500), id(1)).await;
    let agent = id(10);
    let defaults = format!("SELECT compaction = 'summarize' AND compact_at_tokens IS NULL AND verbatim_runs = 2 AND summary_max_tokens = 4096 AS v FROM agent WHERE id = '{agent}'");
    assert!(support::scalar_bool(&db, &defaults).await, "the agent defaults");
    let thread = format!("SELECT compaction_failures = 0 AND compacted_at_tokens IS NULL AS v FROM thread WHERE id = '{}'", id(500));
    assert!(support::scalar_bool(&db, &thread).await, "the thread defaults");
    for (set, name) in [
        ("compaction = 'none'", "agent_compaction_check"),
        ("compact_at_tokens = 0", "agent_compact_at_tokens_check"),
        ("verbatim_runs = 11", "agent_verbatim_runs_check"),
        ("verbatim_runs = -1", "agent_verbatim_runs_check"),
        ("summary_max_tokens = 255", "agent_summary_max_tokens_check"),
    ] {
        let err = db.execute_unprepared(&format!("UPDATE agent SET {set} WHERE id = '{agent}'")).await.expect_err(set);
        assert!(err.to_string().contains(name), "{set}: {err}");
    }
    // The accepted boundaries.
    for set in ["verbatim_runs = 0", "verbatim_runs = 10", "summary_max_tokens = 256"] {
        db.execute_unprepared(&format!("UPDATE agent SET {set} WHERE id = '{agent}'"))
            .await
            .unwrap_or_else(|e| panic!("{set}: {e}"));
    }
    // The largest u32 values fit the bigint columns.
    db.execute_unprepared(&format!("UPDATE agent SET compact_at_tokens = 4294967295, summary_max_tokens = 4294967295 WHERE id = '{agent}'"))
        .await
        .expect("u32::MAX fits");
}

#[tokio::test]
async fn only_a_compacted_row_has_covers_through_sequence() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_thread(&db, id(500), id(1)).await;
    insert_run(&db, id(600), id(1), id(500)).await.expect("insert run");
    let row = |seq: i64, kind: &str, covers: &str| {
        format!(
            "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload, covers_through_sequence) VALUES ('{}', '{}', {seq}, '{}', '{kind}', '{{}}', {covers})",
            id(1),
            id(500),
            id(600)
        )
    };
    for (seq, kind, covers) in [(0, "user_message", "3"), (1, "compacted", "NULL")] {
        let err = db.execute_unprepared(&row(seq, kind, covers)).await.expect_err("must fail");
        assert!(err.to_string().contains("session_event_covers_check"), "{kind} {covers}: {err}");
    }
    db.execute_unprepared(&row(2, "compacted", "3")).await.expect("compacted with covers");
    db.execute_unprepared(&row(3, "user_message", "NULL")).await.expect("user_message without covers");
}

#[tokio::test]
async fn m0008_down_drops_the_columns_and_the_index() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_inbox(&db, id(100), id(1), id(10), id(20)).await;
    insert_thread(&db, id(500), id(1)).await;
    assert!(
        support::scalar_bool(&db, "SELECT to_regclass('session_event_compacted_idx') IS NOT NULL AS v").await,
        "the index must exist after up"
    );
    let partial = "SELECT indpred IS NOT NULL AS v FROM pg_index WHERE indexrelid = 'session_event_compacted_idx'::regclass";
    assert!(support::scalar_bool(&db, partial).await, "the index must be partial");
    Migrator::down(&db, Some(14))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010, m0009 and m0008");
    for (table, col) in [
        ("agent", "compaction"),
        ("agent", "compact_at_tokens"),
        ("agent", "verbatim_runs"),
        ("agent", "summary_max_tokens"),
        ("thread", "compaction_failures"),
        ("thread", "compacted_at_tokens"),
        ("session_event", "covers_through_sequence"),
    ] {
        let sql = format!("SELECT count(*) = 0 AS v FROM information_schema.columns WHERE table_name = '{table}' AND column_name = '{col}'");
        assert!(support::scalar_bool(&db, &sql).await, "{table}.{col} must be gone");
    }
    assert!(
        support::scalar_bool(&db, "SELECT to_regclass('session_event_compacted_idx') IS NULL AS v").await,
        "the index must be gone"
    );
    assert!(support::scalar_bool(&db, "SELECT count(*) = 1 AS v FROM agent").await, "the agent row must stay");
    assert!(support::scalar_bool(&db, "SELECT count(*) = 1 AS v FROM thread").await, "the thread row must stay");
}

/// The README section about the rollback of m0007. A binary refuses a database that holds a
/// migration it does not know: the row `m0022_unknown` stands for a migration after m0021 that this binary does not know.
/// After the manual statements of the README, m0007 is as if it was never applied: `up` applies it
/// again.
#[tokio::test]
async fn an_unknown_migration_refuses_the_boot_and_the_manual_rollback_of_m0007_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    db.execute_unprepared("INSERT INTO agent_host_migrations (version, applied_at) VALUES ('m0022_unknown', 0)")
        .await
        .expect("insert the unknown migration");
    let err = Migrator::up(&db, None).await.expect_err("an unknown applied migration must be refused");
    assert!(err.to_string().contains("Migration file of version 'm0022_unknown' is missing"), "{err}");
    db.execute_unprepared("DELETE FROM agent_host_migrations WHERE version = 'm0022_unknown'")
        .await
        .expect("delete the unknown migration");

    for sql in [
        "ALTER TABLE run DROP COLUMN cache_creation_input_tokens",
        "ALTER TABLE agent DROP COLUMN overhead_budget_tokens, DROP COLUMN prompt_cache",
        "DELETE FROM agent_host_migrations WHERE version = 'm0007_add_context_policy'",
    ] {
        let done = db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(!sql.starts_with("DELETE") || done.rows_affected() == 1, "{sql}");
    }
    Migrator::up(&db, None).await.expect("up applies m0007 again");
    let n = "SELECT count(*) AS n FROM information_schema.columns WHERE column_name IN ('prompt_cache', 'overhead_budget_tokens', 'cache_creation_input_tokens')";
    assert_eq!(support::scalar_i64(&db, n).await, 3);
}

/// The README section about the rollback of m0009. The test runs the SQL block of that section, so
/// the README text and the real schema cannot drift apart. After the statements, m0009 is as if it
/// was never applied: `up` applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0009_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0009: the outbox").nth(1).expect("the m0009 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    let statements: Vec<&str> = block.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    for sql in &statements[1..statements.len() - 1] {
        let done = db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(!sql.contains("agent_host_migrations") || done.rows_affected() == 1, "{sql}");
    }
    let tables = "SELECT count(*) AS n FROM information_schema.tables WHERE table_name IN ('delivery_settings', 'delivery_channel', 'outbox_message', 'outbox_delivery')";
    let column = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'run' AND column_name = 'report'";
    assert_eq!(support::scalar_i64(&db, tables).await, 0, "the tables must be gone");
    assert_eq!(support::scalar_i64(&db, column).await, 0, "run.report must be gone");
    Migrator::up(&db, None).await.expect("up applies m0009 again");
    assert_eq!(support::scalar_i64(&db, tables).await, 4);
    assert_eq!(support::scalar_i64(&db, column).await, 1);
}

/// The README section about the rollback of m0008. The test runs the SQL block of that section, so
/// the README text and the real schema cannot drift apart. After the statements, m0008 is as if it
/// was never applied: `up` applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0008_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0008: the compaction policy").nth(1).expect("the m0008 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    two_inboxes(&db).await;
    insert_thread(&db, id(500), id(1)).await;
    insert_run(&db, id(600), id(1), id(500)).await.expect("insert run");
    db.execute_unprepared(&format!(
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload, covers_through_sequence) VALUES ('{}', '{}', 0, '{}', 'compacted', '{{}}', 0)",
        id(1),
        id(500),
        id(600)
    ))
    .await
    .expect("insert a compacted row");
    db.execute_unprepared(&format!(
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload) VALUES ('{}', '{}', 1, '{}', 'user_message', '{{}}')",
        id(1),
        id(500),
        id(600)
    ))
    .await
    .expect("insert a user_message row");
    let statements: Vec<&str> = block.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    for sql in &statements[1..statements.len() - 1] {
        let done = db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(!sql.contains("agent_host_migrations") || done.rows_affected() == 1, "{sql}");
    }
    let n = "SELECT count(*) AS n FROM information_schema.columns WHERE column_name IN ('compaction', 'compact_at_tokens', 'verbatim_runs', 'summary_max_tokens', 'compaction_failures', 'compacted_at_tokens', 'covers_through_sequence')";
    assert_eq!(support::scalar_i64(&db, n).await, 0, "the columns must be gone");
    assert_eq!(
        support::scalar_i64(&db, "SELECT count(*) AS n FROM session_event WHERE kind = 'compacted'").await,
        0,
        "the compacted row must be deleted"
    );
    assert_eq!(
        support::scalar_i64(&db, "SELECT count(*) AS n FROM session_event WHERE kind = 'user_message'").await,
        1,
        "the other row must stay"
    );
    Migrator::up(&db, None).await.expect("up applies m0008 again");
    assert_eq!(support::scalar_i64(&db, n).await, 7);
}

/// A lease row that exists before m0011 keeps the old meaning: it was released, and it was not
/// taken over. The defaults of the two new columns say so.
#[tokio::test]
async fn m0011_adds_the_lease_flags_with_their_defaults() {
    let Some((_node, url, _)) = support::empty_postgres().await.map(|(n, u)| (n, u, ())) else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    Migrator::up(&db, Some(10)).await.expect("up to m0010");
    two_inboxes(&db).await;
    db.execute_unprepared(&format!("INSERT INTO inbox_lease (inbox_id, holder, token, expires_at) VALUES ('{}', 'h', 1, now())", id(1)))
        .await
        .expect("insert a lease row before m0011");
    Migrator::up(&db, None).await.expect("up applies m0011");
    let sql = format!("SELECT released AND NOT taken_over AS v FROM inbox_lease WHERE inbox_id = '{}'", id(1));
    assert!(support::scalar_bool(&db, &sql).await, "an old lease row must read released = true and taken_over = false");
    let cols = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'inbox_lease' AND is_nullable = 'NO' AND column_name IN ('released', 'taken_over')";
    assert_eq!(support::scalar_i64(&db, cols).await, 2, "both columns are NOT NULL");
}

#[tokio::test]
async fn m0011_down_drops_only_the_two_columns() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(11))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012 and m0011");
    let flags = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'inbox_lease' AND column_name IN ('released', 'taken_over')";
    assert_eq!(support::scalar_i64(&db, flags).await, 0, "both columns must be gone");
    let rest = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'inbox_lease' AND column_name IN ('inbox_id', 'holder', 'token', 'expires_at')";
    assert_eq!(support::scalar_i64(&db, rest).await, 4, "the table and its other columns must stay");
}

/// SMA-919: the down of m0012 drops the two credential tables and `agent.egress_domains`, and
/// keeps the agent table and its rows. `up` applies m0012 again.
#[tokio::test]
async fn m0012_down_drops_the_tables_and_the_column() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    support::inbox::insert_agent(&db, id(1), id(10), "scripted", "test", &[]).await;
    let column = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'agent' AND column_name = 'egress_domains'";
    assert_eq!(support::scalar_i64(&db, column).await, 1, "m0012 adds the column");
    Migrator::down(&db, Some(10))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013 and m0012");
    for table in ["credential", "credential_token"] {
        assert!(support::scalar_bool(&db, &format!("SELECT to_regclass('{table}') IS NULL AS v")).await, "{table} must be gone");
    }
    assert_eq!(support::scalar_i64(&db, column).await, 0, "agent.egress_domains must be gone");
    assert!(support::scalar_bool(&db, "SELECT count(*) = 1 AS v FROM agent").await, "the agent row must stay");
    Migrator::up(&db, None).await.expect("up applies m0012 again");
    assert_eq!(support::scalar_i64(&db, column).await, 1);
}

/// SMA-919: the README section about the rollback of m0012. The test runs the SQL block of that
/// section, so the README text and the real schema cannot drift apart. After the statements,
/// m0012 is as if it was never applied: `up` applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0012_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0012: the credential vault").nth(1).expect("the m0012 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    let statements: Vec<&str> = block.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    for sql in &statements[1..statements.len() - 1] {
        let done = db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(!sql.contains("agent_host_migrations") || done.rows_affected() == 1, "{sql}");
    }
    for table in ["credential", "credential_token"] {
        assert!(support::scalar_bool(&db, &format!("SELECT to_regclass('{table}') IS NULL AS v")).await, "{table} must be gone");
    }
    let column = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'agent' AND column_name = 'egress_domains'";
    assert_eq!(support::scalar_i64(&db, column).await, 0, "agent.egress_domains must be gone");
    Migrator::up(&db, None).await.expect("up applies m0012 again");
    assert_eq!(support::scalar_i64(&db, column).await, 1);
}

/// The README section about the rollback of m0011. The test runs the SQL block of that section, so
/// the README text and the real schema cannot drift apart. After the statements, m0011 is as if it
/// was never applied: `up` applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0011_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0011: the lease release flags").nth(1).expect("the m0011 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    let statements: Vec<&str> = block.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    for sql in &statements[1..statements.len() - 1] {
        let done = db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(!sql.contains("agent_host_migrations") || done.rows_affected() == 1, "{sql}");
    }
    let flags = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'inbox_lease' AND column_name IN ('released', 'taken_over')";
    assert_eq!(support::scalar_i64(&db, flags).await, 0, "both columns must be gone");
    let rest = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'inbox_lease' AND column_name IN ('inbox_id', 'holder', 'token', 'expires_at')";
    assert_eq!(support::scalar_i64(&db, rest).await, 4, "the table and its other columns must stay");
    Migrator::up(&db, None).await.expect("up applies m0011 again");
    assert_eq!(support::scalar_i64(&db, flags).await, 2);
}

/// One `pending_tool_call` row. `extra` replaces the columns after `state`: it is a list of
/// `(column, value)` pairs, and the value is SQL text.
fn pending_sql(row: Uuid, deferral: &str, inbox: Uuid, thread: Uuid, run: Uuid, columns: &[(&str, &str)]) -> String {
    let mut cols = vec![
        ("id", format!("'{row}'")),
        ("inbox_id", format!("'{inbox}'")),
        ("thread_id", format!("'{thread}'")),
        ("run_id", format!("'{run}'")),
        ("deferral_id", format!("'{deferral}'")),
        ("call_id", "'call-1'".to_string()),
        ("tool", "'t'".to_string()),
        ("handoff_path", "'{}'".to_string()),
        ("prompt", "'p'".to_string()),
        ("display_args", "'{}'".to_string()),
        ("display_truncated", "false".to_string()),
        ("args_hash", "decode(repeat('ab', 32), 'hex')".to_string()),
        ("token_nonce", "decode(repeat('cd', 16), 'hex')".to_string()),
        ("state", "'open'".to_string()),
        ("expires_at", "'2030-01-01 00:00:00+00'".to_string()),
    ];
    for (name, value) in columns {
        cols.retain(|(n, _)| n != name);
        cols.push((name, (*value).to_string()));
    }
    let names: Vec<&str> = cols.iter().map(|(n, _)| *n).collect();
    let values: Vec<&str> = cols.iter().map(|(_, v)| v.as_str()).collect();
    format!("INSERT INTO pending_tool_call ({}) VALUES ({})", names.join(", "), values.join(", "))
}

/// One inbox with a thread and a run, for the `pending_tool_call` tests.
async fn inbox_thread_run(db: &DatabaseConnection) -> (Uuid, Uuid, Uuid) {
    insert_inbox(db, id(100), id(1), id(10), id(20)).await;
    insert_thread(db, id(500), id(1)).await;
    insert_run(db, id(600), id(1), id(500)).await.expect("insert run");
    (id(1), id(500), id(600))
}

/// A case of `m0013_refuses_a_bad_row`: the rule, the deferral id and the changed columns.
type BadRow<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>);

/// The columns of a valid `decided` row, with the decision word that the caller gives.
fn decided(decision: &str) -> Vec<(&str, &str)> {
    vec![("state", "'decided'"), ("decision", decision), ("decided_by", "'prn:x'"), ("decided_at", "now()")]
}

/// The CHECK lists of m0013 refuse a bad row, and each negative case is otherwise valid, so the
/// insert fails for the one rule that the case names. Each error must be a CHECK violation (or
/// the unique key, for the last case).
#[tokio::test]
async fn m0013_refuses_a_bad_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let (inbox, thread, run) = inbox_thread_run(&db).await;
    db.execute_unprepared(&pending_sql(id(700), "d-ok", inbox, thread, run, &[])).await.expect("a valid open row");
    let run_lit = format!("'{run}'");
    let executing = |decision: Option<&'static str>, with_run: bool| -> Vec<(&'static str, &str)> {
        let mut c = vec![("state", "'executing'")];
        if let Some(d) = decision {
            c.extend([("decision", d), ("decided_by", "'prn:x'"), ("decided_at", "now()")]);
        }
        if with_run {
            c.push(("executing_run_id", run_lit.as_str()));
        }
        c
    };
    let cases: [BadRow; 12] = [
        ("a decided row with no decision", "d1", vec![("state", "'decided'")]),
        ("a decision with no approver", "d2", vec![("state", "'decided'"), ("decision", "'approve'"), ("decided_at", "now()")]),
        ("an executing row with a deny", "d3", executing(Some("'deny'"), true)),
        ("an executing row with no decision", "d3a", executing(None, true)),
        ("an executing row with no executing run", "d3b", executing(Some("'approve'"), false)),
        ("a resolved row with no outcome", "d4", vec![("state", "'resolved'")]),
        ("an expiry with a fraction of a second", "d5", vec![("expires_at", "'2030-01-01 00:00:00.5+00'")]),
        ("an args hash of 31 bytes", "d6", vec![("args_hash", "decode(repeat('ab', 31), 'hex')")]),
        ("a nonce of 15 bytes", "d7", vec![("token_nonce", "decode(repeat('cd', 15), 'hex')")]),
        ("a state word that is not in the list", "w0", vec![("state", "'paused'")]),
        ("a decision word that is not in the list", "w1", decided("'maybe'")),
        ("a second row with the same deferral id", "d-ok", vec![]),
    ];
    for (n, (what, deferral, columns)) in cases.iter().enumerate() {
        let sql = pending_sql(id(710 + n as u128), deferral, inbox, thread, run, columns);
        let err = db.execute_unprepared(&sql).await.expect_err(what).to_string();
        let want = if *deferral == "d-ok" { "violates unique constraint" } else { "violates check constraint" };
        assert!(err.contains(want), "{what}: expected `{want}`, got {err}");
    }
    let mut resolved = vec![("state", "'resolved'"), ("outcome", "'lost'")];
    resolved.push(("resolved_at", "now()"));
    let err = db
        .execute_unprepared(&pending_sql(id(750), "w2", inbox, thread, run, &resolved))
        .await
        .expect_err("an outcome word")
        .to_string();
    assert!(err.contains("violates check constraint"), "an outcome word that is not in the list: {err}");
}

/// Every word of the core types is accepted by the CHECK lists of m0013. The words come from the
/// `as_str` of the core types, not from a copy, so a typo in the migration fails here.
#[tokio::test]
async fn m0013_accepts_every_word_of_the_core_types() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let (inbox, thread, run) = inbox_thread_run(&db).await;
    let run_lit = format!("'{run}'");
    let mut n = 0u128;
    let mut insert = |what: String, columns: Vec<(&str, String)>| {
        n += 1;
        let pairs: Vec<(&str, &str)> = columns.iter().map(|(c, v)| (*c, v.as_str())).collect();
        (what, pending_sql(id(800 + n), &format!("ok{n}"), inbox, thread, run, &pairs))
    };
    let mut rows = Vec::new();
    for state in [
        PendingToolCallState::Open,
        PendingToolCallState::Decided,
        PendingToolCallState::Expired,
        PendingToolCallState::Superseded,
        PendingToolCallState::Executing,
        PendingToolCallState::Resolved,
    ] {
        let word = state.as_str();
        let mut c = vec![("state", format!("'{word}'"))];
        match state {
            PendingToolCallState::Decided => c.extend(decided_owned("approve")),
            PendingToolCallState::Expired => c.push(("decided_at", "now()".into())),
            PendingToolCallState::Executing => {
                c.extend(decided_owned("approve").into_iter().skip(1));
                c.push(("executing_run_id", run_lit.clone()));
            }
            PendingToolCallState::Resolved => c.push(("outcome", "'executed'".into())),
            _ => {}
        }
        rows.push(insert(format!("state {word}"), c));
    }
    for decision in [Decision::Approve, Decision::Deny] {
        let word = decision.as_str();
        rows.push(insert(format!("decision {word}"), decided_owned(word)));
    }
    for outcome in [
        ResolutionOutcome::Executed,
        ResolutionOutcome::Denied,
        ResolutionOutcome::Expired,
        ResolutionOutcome::Superseded,
        ResolutionOutcome::OutcomeUnknown,
        ResolutionOutcome::Refused,
        ResolutionOutcome::Abandoned,
    ] {
        let word = outcome.as_str();
        rows.push(insert(format!("outcome {word}"), vec![("state", "'resolved'".into()), ("outcome", format!("'{word}'"))]));
    }
    for (what, sql) in rows {
        db.execute_unprepared(&sql).await.unwrap_or_else(|e| panic!("{what}: {e}"));
    }
}

/// The columns of a valid `decided` row, as owned text, for the decision word that is given.
fn decided_owned(decision: &str) -> Vec<(&'static str, String)> {
    vec![
        ("state", "'decided'".into()),
        ("decision", format!("'{decision}'")),
        ("decided_by", "'prn:x'".into()),
        ("decided_at", "now()".into()),
    ]
}

/// The per-thread lookup of the rows with the outcome `outcome_unknown` (`outcome_unknown_pairs`)
/// has its own partial index. `pending_tool_call_live` leaves out the resolved rows, so it cannot
/// serve the lookup.
#[tokio::test]
async fn m0013_indexes_the_outcome_unknown_lookup() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let def = "SELECT count(*)::bigint AS n FROM pg_indexes WHERE tablename = 'pending_tool_call' \
               AND indexname = 'pending_tool_call_outcome_unknown' \
               AND indexdef LIKE '%(thread_id) WHERE ((state = ''resolved''::text) AND (outcome = ''outcome_unknown''::text))'";
    assert_eq!(support::scalar_i64(&db, def).await, 1, "the partial index on thread_id");
}

/// The expiry and the supersede set `decided_at` and no decision. m0013 allows that.
#[tokio::test]
async fn m0013_allows_an_expiry_without_a_decision() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let (inbox, thread, run) = inbox_thread_run(&db).await;
    let sql = pending_sql(id(700), "d-exp", inbox, thread, run, &[("state", "'expired'"), ("decided_at", "now()")]);
    db.execute_unprepared(&sql).await.expect("an expired row with decided_at and no decision");
}

fn timer_sql(timer: Uuid, inbox: Uuid, origin: &str, kind: &str) -> String {
    format!(
        "INSERT INTO timer (id, inbox_id, kind, origin, status, note, scheduled_at, next_fire_at, deferral_id) \
         VALUES ('{timer}', '{inbox}', '{kind}', '{origin}', 'active', 'approval expiry', now(), now(), 'd-1')"
    )
}

#[tokio::test]
async fn a_deferral_id_needs_a_system_follow_up_timer() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let (inbox, _thread, _run) = inbox_thread_run(&db).await;
    db.execute_unprepared(&timer_sql(id(800), inbox, "agent", "follow_up")).await.expect_err("an agent timer");
    db.execute_unprepared(&timer_sql(id(801), inbox, "system", "follow_up")).await.expect("a system follow-up timer");
}

#[tokio::test]
async fn a_deferred_run_may_report_message() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let (_inbox, _thread, run) = inbox_thread_run(&db).await;
    db.execute_unprepared(&format!("UPDATE run SET status = 'deferred', report = 'message' WHERE id = '{run}'"))
        .await
        .expect("a deferred run with a report");
    db.execute_unprepared(&format!("UPDATE run SET status = 'running' WHERE id = '{run}'"))
        .await
        .expect_err("a running run keeps no report");
}

/// The README section about the rollback of m0013. The test runs the SQL block of that section
/// on a database with one open deferral. After the statements, m0013 is as if it was never
/// applied: `up` applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0013_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let (inbox, thread, run) = inbox_thread_run(&db).await;
    db.execute_unprepared(&format!("UPDATE thread SET open_deferral = true WHERE id = '{thread}'"))
        .await
        .expect("open deferral");
    db.execute_unprepared(&pending_sql(id(700), "d-1", inbox, thread, run, &[])).await.expect("open row");
    db.execute_unprepared(&timer_sql(id(800), inbox, "system", "follow_up")).await.expect("expiry timer");
    db.execute_unprepared(&event_sql(id(900), inbox, "s", "c", Some(thread), None, "pending")).await.expect("event");
    db.execute_unprepared(&format!(
        "UPDATE inbox_event SET parked_on = '{thread}', not_before = now() + interval '1 day' WHERE id = '{}'",
        id(900)
    ))
    .await
    .expect("park the event");
    db.execute_unprepared(&format!("UPDATE run SET status = 'deferred', report = 'message' WHERE id = '{run}'"))
        .await
        .expect("deferred run");
    // Four pending events: a decision event and a system expiry timer event end `dead`. An ordinary
    // event and an agent timer event are controls and stay `pending`.
    for (n, source, ce_id, envelope) in [
        (960, "urn:paigasus:agents:approval", "decision", r#"{"data": {"deferralId": "d-1"}}"#),
        (961, "urn:paigasus:agents:timer:system", "expiry", r#"{"data": {"deferralId": "d-1"}}"#),
        (962, "urn:other:source", "ordinary", "{}"),
        (963, "urn:paigasus:agents:timer:agent", "agent-timer", r#"{"data": {"note": "n"}}"#),
    ] {
        db.execute_unprepared(&event_sql(id(n), inbox, source, ce_id, None, None, "pending")).await.expect("pending event");
        db.execute_unprepared(&format!("UPDATE inbox_event SET envelope = '{envelope}'::jsonb WHERE id = '{}'", id(n)))
            .await
            .expect("envelope");
    }
    // One pending approval request and one pending ordinary message. The old dispatcher would
    // send the approval link of a call that the rollback deletes.
    for (n, kind) in [(950, "approval_request"), (951, "message")] {
        db.execute_unprepared(&format!(
            "INSERT INTO outbox_message (id, org_id, inbox_id, thread_id, run_id, principal_id, kind, body, payload, pacing_exempt) \
             VALUES ('{m}', '{org}', '{inbox}', '{thread}', '{run}', '{org}', '{kind}', 'body', '{{}}'::jsonb, {exempt})",
            m = id(n),
            org = id(1),
            exempt = kind == "approval_request",
        ))
        .await
        .expect("outbox message");
        db.execute_unprepared(&format!(
            "INSERT INTO outbox_delivery (id, message_id, inbox_id, exempt, seq) SELECT '{d}', id, inbox_id, pacing_exempt, seq FROM outbox_message WHERE id = '{m}'",
            d = id(n + 100),
            m = id(n),
        ))
        .await
        .expect("pending delivery");
    }

    let readme = include_str!("../README.md");
    let section = readme.split("#### m0013: pending tool calls").nth(1).expect("the m0013 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    let statements: Vec<&str> = block.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    for sql in &statements[1..statements.len() - 1] {
        let done = db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(!sql.contains("agent_host_migrations") || done.rows_affected() == 1, "{sql}");
    }

    assert!(support::scalar_bool(&db, &format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
    assert!(support::scalar_bool(&db, "SELECT status = 'cancelled' AS v FROM timer").await, "the timer must be cancelled");
    assert!(support::scalar_bool(&db, &format!("SELECT not_before <= now() AS v FROM inbox_event WHERE id = '{}'", id(900))).await);
    assert!(support::scalar_bool(&db, &format!("SELECT report IS NULL AS v FROM run WHERE id = '{run}'")).await);
    for n in [960, 961] {
        let dead = format!("SELECT status = 'dead' AND last_error = 'rolled back' AS v FROM inbox_event WHERE id = '{}'", id(n));
        assert!(support::scalar_bool(&db, &dead).await, "the approval event {n} must be dead");
    }
    for n in [962, 963] {
        let kept = format!("SELECT status = 'pending' AND last_error IS NULL AS v FROM inbox_event WHERE id = '{}'", id(n));
        assert!(support::scalar_bool(&db, &kept).await, "the control event {n} must stay pending");
    }
    let approval = format!(
        "SELECT state = 'dead' AND last_error = 'rolled back' AND claim_expires_at IS NULL AS v FROM outbox_delivery WHERE id = '{}'",
        id(1050)
    );
    assert!(support::scalar_bool(&db, &approval).await, "the approval request must be dead");
    let message = format!("SELECT state = 'pending' AS v FROM outbox_delivery WHERE id = '{}'", id(1051));
    assert!(support::scalar_bool(&db, &message).await, "an ordinary message must stay pending");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('pending_tool_call') IS NULL AS v").await, "the table must be gone");
    let columns = "SELECT count(*) AS n FROM information_schema.columns WHERE (table_name = 'timer' AND column_name = 'deferral_id') OR (table_name = 'inbox_event' AND column_name = 'parked_on')";
    assert_eq!(support::scalar_i64(&db, columns).await, 0, "both columns must be gone");
    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0013_create_pending_tool_call'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0013 row must be gone");
    db.execute_unprepared(&format!("UPDATE run SET status = 'deferred', report = 'message' WHERE id = '{run}'"))
        .await
        .expect_err("the restored run_report_check refuses a deferred run with a report");
    Migrator::up(&db, None).await.expect("up applies m0013 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    assert!(support::scalar_bool(&db, "SELECT to_regclass('pending_tool_call') IS NOT NULL AS v").await);
}

/// m0014 backfills the reason of the old dead events from `last_error`. A reason of `screened`
/// starts with `screened: `. A row with a real error is `max_attempts`. A row with no error, or
/// with the error of the m0013 rollback block, has no known reason, and the column stays NULL.
#[tokio::test]
async fn m0014_backfills_the_dead_reason_of_old_rows() {
    let Some((_node, url, _)) = support::empty_postgres().await.map(|(n, u)| (n, u, ())) else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    Migrator::up(&db, Some(13)).await.expect("up to m0013");
    two_inboxes(&db).await;
    // The pending and done rows carry an error on purpose: a backfill that loses its status filter
    // would give them a reason, and the CHECK of m0014 would refuse it. The two near-miss prefixes
    // must get `max_attempts`, so the rule is the exact prefix `screened: `.
    let rows: [(u128, &str, Option<&str>, Option<&str>); 9] = [
        (1, "dead", Some("screened: x: y"), Some("screened")),
        (2, "dead", Some("boom"), Some("max_attempts")),
        (3, "dead", None, None),
        (4, "dead", Some("rolled back"), None),
        (5, "pending", Some("boom"), None),
        (6, "done", Some("screened: x: y"), None),
        (7, "dead", Some("screened-ish"), Some("max_attempts")),
        (8, "dead", Some("x screened: y"), Some("max_attempts")),
        (9, "pending", None, None),
    ];
    for (n, status, error, _) in rows {
        db.execute_unprepared(&event_sql(id(1000 + n), id(1), "s", &format!("c{n}"), None, None, status))
            .await
            .expect("insert event");
        if let Some(error) = error {
            db.execute_unprepared(&format!("UPDATE inbox_event SET last_error = '{error}' WHERE id = '{}'", id(1000 + n)))
                .await
                .expect("set last_error");
        }
    }
    Migrator::up(&db, None).await.expect("up applies m0014");
    for (n, _, _, reason) in rows {
        // IS NOT DISTINCT FROM never gives NULL, so a wrong value is an assert message.
        let want = reason.map_or("dead_reason IS NULL".to_string(), |r| format!("dead_reason IS NOT DISTINCT FROM '{r}'"));
        let sql = format!(
            "SELECT ({want} AND replay_count = 0 AND replayed_at IS NULL AND replayed_by IS NULL) AS v FROM inbox_event WHERE id = '{}'",
            id(1000 + n)
        );
        assert!(support::scalar_bool(&db, &sql).await, "row {n} must have the reason {reason:?}");
    }
}

/// The CHECK lists of m0014: a reason is one of two words, and only a dead event has one.
#[tokio::test]
async fn m0014_refuses_a_bad_dead_reason() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    for (n, status, reason, ok) in [
        (1, "dead", "'screened'", true),
        (2, "dead", "'max_attempts'", true),
        (3, "dead", "'other'", false),
        (4, "pending", "'screened'", false),
        (5, "done", "'max_attempts'", false),
    ] {
        db.execute_unprepared(&event_sql(id(1000 + n), id(1), "s", &format!("c{n}"), None, None, "pending"))
            .await
            .expect("insert");
        let result = db
            .execute_unprepared(&format!("UPDATE inbox_event SET status = '{status}', dead_reason = {reason} WHERE id = '{}'", id(1000 + n)))
            .await;
        assert_eq!(result.is_ok(), ok, "case {n}: {result:?}");
    }
}

/// The five indexes of m0014 exist, and the dead index is partial.
#[tokio::test]
async fn m0014_adds_its_indexes() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let names = "'inbox_event_by_status', 'inbox_event_by_time', 'inbox_event_dead', 'run_by_time', 'run_event_by_event'";
    let sql = format!("SELECT count(*) AS n FROM pg_indexes WHERE indexname IN ({names})");
    assert_eq!(support::scalar_i64(&db, &sql).await, 5);
    let partial = "SELECT indexdef LIKE '%WHERE%' AS v FROM pg_indexes WHERE indexname = 'inbox_event_dead'";
    assert!(support::scalar_bool(&db, partial).await, "the dead index must be partial");
}

/// The README section about the rollback of m0014. The test runs the SQL block of that section on
/// a database with dead events that have a reason and a replay fact. After the statements, m0014
/// is as if it was never applied: the columns and the indexes are gone, the rows stay, and `up`
/// applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0014_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    // m0015 is applied on top of m0014. The README block of m0014 needs it rolled back first.
    Migrator::down(&db, Some(7)).await.expect("down of m0021, m0020, m0019, m0018, m0017, m0016 and m0015");
    two_inboxes(&db).await;
    db.execute_unprepared(&event_sql(id(1001), id(1), "s", "c1", None, None, "dead")).await.expect("dead event");
    db.execute_unprepared(&format!(
        "UPDATE inbox_event SET dead_reason = 'screened', replay_count = 2, replayed_at = now(), replayed_by = 'prn:x' WHERE id = '{}'",
        id(1001)
    ))
    .await
    .expect("set the m0014 columns");

    let readme = include_str!("../README.md");
    let section = readme.split("#### m0014: the dead reason and the replay facts").nth(1).expect("the m0014 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    // The operator runs the whole block, with its BEGIN and COMMIT. The simple query protocol runs the
    // statements on one connection, in one transaction, so a statement that cannot run in a transaction fails here.
    let statements: Vec<&str> = block.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the README block does not run as written: {e}"));

    let columns = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'inbox_event' AND column_name IN ('dead_reason', 'replay_count', 'replayed_at', 'replayed_by')";
    assert_eq!(support::scalar_i64(&db, columns).await, 0, "the four columns must be gone");
    let indexes = "SELECT count(*) AS n FROM pg_indexes WHERE indexname IN ('inbox_event_by_status', 'inbox_event_by_time', 'inbox_event_dead', 'run_by_time', 'run_event_by_event')";
    assert_eq!(support::scalar_i64(&db, indexes).await, 0, "the five indexes must be gone");
    assert!(support::scalar_bool(&db, &format!("SELECT status = 'dead' AS v FROM inbox_event WHERE id = '{}'", id(1001))).await);
    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0014_add_replay'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0014 row must be gone");
    Migrator::up(&db, None).await.expect("up applies m0014 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    // The old dead row has no reason after the second `up`: the backfill gives NULL for no error.
    assert!(support::scalar_bool(&db, &format!("SELECT dead_reason IS NULL AND replay_count = 0 AS v FROM inbox_event WHERE id = '{}'", id(1001))).await);
}

async fn timer_check_names(db: &DatabaseConnection) -> Vec<String> {
    use sea_orm::{DbBackend, Statement};
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT conname FROM pg_constraint WHERE conrelid = 'timer'::regclass AND contype = 'c' AND pg_get_constraintdef(oid) LIKE '%status%'",
        ))
        .await
        .expect("query the CHECK names");
    rows.iter().map(|r| r.try_get::<String>("", "conname").expect("conname")).collect()
}

async fn has_index(db: &DatabaseConnection, name: &str) -> bool {
    support::scalar_bool(db, &format!("SELECT count(*) = 1 AS v FROM pg_indexes WHERE indexname = '{name}'")).await
}

/// m0004 names its status CHECK `timer_status_check`. The `down` of m0015 restores that name.
#[tokio::test]
async fn m0004_names_its_status_check_timer_status_check() {
    let Some((_node, _url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(17)).await.expect("down of m0021 to m0005, back to m0004");
    assert_eq!(timer_check_names(&db).await, vec!["timer_status_check".to_string()]);
}

/// After the full `up`, a `paused` row is allowed, the CHECK and the indexes have the m0015 names.
#[tokio::test]
async fn m0015_allows_paused_and_names_its_check() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_timer(&db, 6000, &FOLLOW_UP, &[("status", "'paused'")]).await.expect("a paused agent row");
    assert_eq!(timer_check_names(&db).await, vec!["timer_status_words".to_string()]);
    for name in ["timer_inbox_live", "timer_inbox_agent_listed", "timer_due"] {
        assert!(has_index(&db, name).await, "{name} must exist");
    }
    assert!(!has_index(&db, "timer_inbox_active").await, "timer_inbox_active must be gone");
    let def = support::scalar_bool(
        &db,
        "SELECT pg_get_indexdef('timer_inbox_agent_listed'::regclass) LIKE '%created_at DESC, id DESC%' AND pg_get_indexdef('timer_inbox_agent_listed'::regclass) LIKE '%origin = ''agent''%' AS v",
    )
    .await;
    assert!(def, "the listed index must order by created_at DESC, id DESC and hold origin = 'agent'");
}

/// The `down` of m0015 moves `paused` rows to `cancelled` and restores the old CHECK and index.
#[tokio::test]
async fn m0015_down_moves_paused_to_cancelled() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_timer(&db, 6001, &FOLLOW_UP, &[("status", "'paused'"), ("updated_at", "now() - interval '1 day'")])
        .await
        .expect("paused row");
    insert_timer(&db, 6002, &FOLLOW_UP, &[]).await.expect("active row");
    Migrator::down(&db, Some(7)).await.expect("down of m0021, m0020, m0019, m0018, m0017, m0016 and m0015");
    let paused = format!("SELECT status = 'cancelled' AND updated_at > now() - interval '1 hour' AS v FROM timer WHERE id = '{}'", id(6001));
    assert!(support::scalar_bool(&db, &paused).await, "the paused row must be cancelled with a new updated_at");
    let active = format!("SELECT status = 'active' AS v FROM timer WHERE id = '{}'", id(6002));
    assert!(support::scalar_bool(&db, &active).await);
    assert_check_violation(insert_timer(&db, 6003, &FOLLOW_UP, &[("status", "'paused'")]).await, "paused after the down");
    assert_eq!(timer_check_names(&db).await, vec!["timer_status_check".to_string()]);
    assert!(has_index(&db, "timer_inbox_active").await);
    assert!(!has_index(&db, "timer_inbox_live").await);
    assert!(!has_index(&db, "timer_inbox_agent_listed").await);
}

/// `down` then `up` again gives the same schema as the first `up`.
#[tokio::test]
async fn m0015_down_then_up_again_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    Migrator::down(&db, Some(7)).await.expect("down of m0021, m0020, m0019, m0018, m0017, m0016 and m0015");
    Migrator::up(&db, None).await.expect("up of m0015 to m0021 again");
    insert_timer(&db, 6010, &FOLLOW_UP, &[("status", "'paused'")]).await.expect("a paused agent row");
    assert_eq!(timer_check_names(&db).await, vec!["timer_status_words".to_string()]);
    for name in ["timer_inbox_live", "timer_inbox_agent_listed", "timer_due"] {
        assert!(has_index(&db, name).await, "{name} must exist");
    }
    assert!(!has_index(&db, "timer_inbox_active").await);
}

/// The README section about the rollback of m0015. The test runs the first SQL block on a database
/// with a `paused` and an `active` agent timer. After it, m0015 is as if it was never applied: the
/// paused row is `cancelled`, the old CHECK and the old index are back, and the migration row is
/// gone. Then it runs the optional statement, which cancels the active row. `up` applies m0015 again.
#[tokio::test]
async fn the_manual_rollback_of_m0015_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    insert_timer(&db, 7001, &FOLLOW_UP, &[("status", "'paused'")]).await.expect("a paused agent row");
    insert_timer(&db, 7002, &FOLLOW_UP, &[]).await.expect("an active agent row");

    let readme = include_str!("../README.md");
    let section = readme.split("#### m0015: the paused timer status").nth(1).expect("the m0015 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let mut blocks = section.split("```sql\n").skip(1).map(|b| b.split("```").next().expect("the end of the block"));
    let rollback = blocks.next().expect("the first SQL block");
    let optional = blocks.next().expect("the second SQL block");
    assert!(blocks.next().is_none(), "the section holds two SQL blocks");

    let statements: Vec<&str> = rollback.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect();
    assert_eq!(statements.first().copied(), Some("BEGIN"));
    assert_eq!(statements.get(1).copied(), Some("LOCK TABLE timer IN ACCESS EXCLUSIVE MODE"));
    assert!(statements.last().copied().is_some_and(|s| s.trim_end_matches(';') == "COMMIT"));
    db.execute_unprepared(rollback).await.unwrap_or_else(|e| panic!("the README block does not run as written: {e}"));

    let status = |n: u128| format!("SELECT status = 'cancelled' AS v FROM timer WHERE id = '{}'", id(n));
    assert!(support::scalar_bool(&db, &status(7001)).await, "the paused row must be cancelled");
    assert!(!support::scalar_bool(&db, &status(7002)).await, "the active row stays active after the first block");
    assert_check_violation(insert_timer(&db, 7003, &FOLLOW_UP, &[("status", "'paused'")]).await, "paused after the rollback");
    assert_eq!(timer_check_names(&db).await, vec!["timer_status_check".to_string()]);
    assert!(has_index(&db, "timer_inbox_active").await, "timer_inbox_active must exist");
    assert!(!has_index(&db, "timer_inbox_live").await);
    assert!(!has_index(&db, "timer_inbox_agent_listed").await);
    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0015_add_timer_paused'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0015 row must be gone");

    db.execute_unprepared(optional).await.unwrap_or_else(|e| panic!("the optional statement does not run as written: {e}"));
    assert!(support::scalar_bool(&db, &status(7002)).await, "the active row must be cancelled by the optional statement");

    Migrator::up(&db, None).await.expect("up applies m0015 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    insert_timer(&db, 7004, &FOLLOW_UP, &[("status", "'paused'")]).await.expect("paused is accepted again");
}

fn raw_external_sql(org: Uuid, agent: Uuid, label: &str) -> String {
    format!("INSERT INTO agent (id, org_id, name, kind, model, instructions) VALUES ('{agent}', '{org}', '{label}', 'external', '', '')")
}

/// Every value of one row of `table` as it was before m0016, as JSON. The columns of m0016 are
/// left out, so the text before the migration and the text after it can be compared.
async fn row_json(db: &DatabaseConnection, table: &str, row: Uuid) -> String {
    let sql = format!("SELECT (to_jsonb(t) - 'kind' - 'agent_kind')::text AS v FROM {table} t WHERE id = '{row}'");
    db.query_one_raw(sea_orm::Statement::from_string(sea_orm::DbBackend::Postgres, sql))
        .await
        .expect("read the row")
        .expect("one row")
        .try_get("", "v")
        .expect("text")
}

/// SMA-1039: the migration keeps each value of a hosted agent and of an inbox, active or archived,
/// and gives them the kind `hosted`. The `down` keeps them too and deletes the external agents.
#[tokio::test]
async fn m0016_keeps_each_value_of_a_hosted_agent_and_of_its_inbox() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    Migrator::up(&db, Some(15)).await.expect("up to m0015");
    // A value in every column that is not the default.
    db.execute_unprepared(&format!(
        "INSERT INTO agent (id, org_id, name, model, instructions, tools, version, created_at, updated_at, prompt_cache, overhead_budget_tokens, compaction, compact_at_tokens, \
         verbatim_runs, summary_max_tokens, egress_domains) VALUES ('{}', '{}', 'full', 'claude', 'Be brief.', '{{memory,Bash}}', 7, now() - interval '9 days', now() - interval '2 days', \
         '1h', 1234, 'rotate', 5000, 3, 2048, '{{api.example.com}}')",
        id(10),
        id(100)
    ))
    .await
    .expect("a full agent row");
    db.execute_unprepared(&raw_agent_sql(id(100), id(11), "old")).await.expect("a second agent");
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() - interval '1 day' WHERE id = '{}'", id(11)))
        .await
        .expect("archive it");
    for (inbox, agent) in [(1, 10), (2, 11)] {
        db.execute_unprepared(&raw_inbox_sql(id(100), id(inbox), id(agent))).await.expect("an inbox");
    }
    let rows = [("agent", 10), ("agent", 11), ("inbox", 1), ("inbox", 2)];
    let mut before = Vec::new();
    for (table, row) in rows {
        before.push(row_json(&db, table, id(row)).await);
    }

    Migrator::up(&db, None).await.expect("up to m0021");
    for ((table, row), want) in rows.iter().zip(&before) {
        assert_eq!(&row_json(&db, table, id(*row)).await, want, "{table} {row} after the up");
    }
    assert!(support::scalar_bool(&db, "SELECT bool_and(kind = 'hosted') AS v FROM agent").await);
    assert!(support::scalar_bool(&db, "SELECT bool_and(agent_kind = 'hosted') AS v FROM inbox").await);

    db.execute_unprepared(&raw_external_sql(id(100), id(12), "ext")).await.expect("an external agent");
    db.execute_unprepared(&format!(
        "INSERT INTO agent_external (org_id, agent_id, description, url, protocol) VALUES ('{}', '{}', '', 'https://a.example.com/', 'ag_ui')",
        id(100),
        id(12)
    ))
    .await
    .expect("its side row");
    Migrator::down(&db, Some(6)).await.expect("down of m0021, m0020, m0019, m0018, m0017 and m0016");
    for ((table, row), want) in rows.iter().zip(&before) {
        assert_eq!(&row_json(&db, table, id(*row)).await, want, "{table} {row} after the down");
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 2, "the external agent is gone");
    Migrator::up(&db, None).await.expect("up of m0016 to m0021 again");
}

/// The lease poll of an old replica reads `inbox`, then `agent`, in one statement. The test does the
/// same in one open transaction: the migration waits behind the read of `inbox`, and then the old
/// replica reads `agent`. If the migration held `agent` at that time, Postgres would find a deadlock
/// and stop one of the two.
#[tokio::test]
async fn m0016_does_not_deadlock_with_the_lease_poll_of_an_old_replica() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    Migrator::up(&db, Some(15)).await.expect("up to m0015");
    let old = db.begin().await.expect("the transaction of the old replica");
    old.execute_unprepared("SELECT id FROM inbox").await.expect("the old replica reads inbox");
    let migration = tokio::spawn({
        let db = support::connect(&url).await;
        async move { Migrator::up(&db, None).await }
    });
    let waits = "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) AND relation = 'inbox'::regclass) AS v";
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !support::scalar_bool(&db, waits).await {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the migration waits for inbox");
    old.execute_unprepared("SELECT id FROM agent").await.expect("the old replica reads agent");
    old.commit().await.expect("the old replica ends its transaction");
    migration.await.expect("the task").expect("the migration");
}

/// SMA-1039: an external agent has no value that only a hosted agent has, and the kind is one of two words.
#[tokio::test]
async fn m0016_refuses_a_bad_agent_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    let insert = |kind: &str, model: &str, instructions: &str, tools: &str, egress: &str| {
        format!(
            "INSERT INTO agent (id, org_id, name, kind, model, instructions, tools, egress_domains) VALUES (gen_random_uuid(), '{}', gen_random_uuid()::text, '{kind}', '{model}', '{instructions}', '{tools}', '{egress}')",
            id(100)
        )
    };
    db.execute_unprepared(&insert("external", "", "", "{}", "{}")).await.expect("an empty external row");
    for (what, sql) in [
        ("a model", insert("external", "claude", "", "{}", "{}")),
        ("instructions", insert("external", "", "Be brief.", "{}", "{}")),
        ("a tool", insert("external", "", "", "{memory}", "{}")),
        ("an egress domain", insert("external", "", "", "{}", "{api.example.com}")),
    ] {
        let err = db.execute_unprepared(&sql).await.expect_err(what);
        assert!(err.to_string().contains("agent_external_is_empty"), "{what}: {err}");
    }
    let err = db.execute_unprepared(&insert("other", "m", "i", "{}", "{}")).await.expect_err("an unknown kind");
    assert!(err.to_string().contains("agent_kind_words"), "{err}");
}

/// SMA-1039 spec 5.5: an inbox of an external agent cannot exist. The key is temporary, see part 2,
/// 5.2. A side row of a hosted agent cannot exist either.
#[tokio::test]
async fn m0016_refuses_an_inbox_of_an_external_agent_and_a_side_row_of_a_hosted_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    db.execute_unprepared(&raw_external_sql(id(100), id(12), "ext")).await.expect("an external agent");
    let err = db.execute_unprepared(&raw_inbox_sql(id(100), id(1), id(12))).await.expect_err("an inbox of an external agent");
    assert!(err.to_string().contains("inbox_hosted_agent_fk"), "{err}");
    let err = db
        .execute_unprepared(&format!(
            "INSERT INTO inbox (id, org_id, agent_id, principal_id, agent_kind) VALUES ('{0}', '{1}', '{2}', '{0}', 'external')",
            id(1),
            id(100),
            id(12)
        ))
        .await
        .expect_err("an inbox that names the other kind");
    assert!(err.to_string().contains("inbox_agent_kind_hosted"), "{err}");

    db.execute_unprepared(&raw_agent_sql(id(100), id(10), "hosted")).await.expect("a hosted agent");
    let side = |kind: &str| {
        format!(
            "INSERT INTO agent_external (org_id, agent_id, agent_kind, description, url, protocol) VALUES ('{}', '{}', '{kind}', '', 'https://a.example.com/', 'ag_ui')",
            id(100),
            id(10)
        )
    };
    let err = db.execute_unprepared(&side("external")).await.expect_err("a side row of a hosted agent");
    assert!(err.to_string().contains("agent_external_agent_fk"), "{err}");
    let err = db.execute_unprepared(&side("hosted")).await.expect_err("a side row of the hosted kind");
    assert!(err.to_string().contains("agent_external_kind"), "{err}");
}

/// Runs the SQL block of `#### m0021`. The README says that it runs before the block of an older migration.
async fn run_the_m0021_readme_block(db: &DatabaseConnection) {
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0021: the detection work of the external agents").nth(1).expect("the m0021 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    assert!(block.starts_with("BEGIN;") && block.trim_end().ends_with("COMMIT;"), "{block}");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the m0021 block does not run as written: {e}"));
}

/// Runs the SQL block of `#### m0020`. The README says that it runs before the block of an older migration.
async fn run_the_m0020_readme_block(db: &DatabaseConnection) {
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0020: the framework of the external agents").nth(1).expect("the m0020 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    assert!(block.starts_with("BEGIN;") && block.trim_end().ends_with("COMMIT;"), "{block}");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the m0020 block does not run as written: {e}"));
}

/// Runs the SQL block of `#### m0019`. The README says that it runs before the block of an older migration.
async fn run_the_m0019_readme_block(db: &DatabaseConnection) {
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0019: the change numbers of the external agent routes").nth(1).expect("the m0019 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    assert!(block.starts_with("BEGIN;") && block.trim_end().ends_with("COMMIT;"), "{block}");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the m0019 block does not run as written: {e}"));
}

/// Runs the SQL block of `#### m0018`. The README says that it runs before the block of an older migration.
async fn run_the_m0018_readme_block(db: &DatabaseConnection) {
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0018: the probe work of the external agents").nth(1).expect("the m0018 section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the m0018 block does not run as written: {e}"));
}

/// The README section about the rollback of m0016. The test runs its SQL block on a database with a
/// hosted agent with an inbox and an external agent. After it, m0016 is as if it was never applied.
#[tokio::test]
async fn the_manual_rollback_of_m0016_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    two_inboxes(&db).await;
    db.execute_unprepared(&raw_external_sql(id(100), id(12), "ext")).await.expect("an external agent");
    let readme = include_str!("../README.md");
    // The section of m0016 says that the blocks of m0021, m0020, m0019, m0018 and m0017 run first.
    run_the_m0021_readme_block(&db).await;
    run_the_m0020_readme_block(&db).await;
    run_the_m0019_readme_block(&db).await;
    run_the_m0018_readme_block(&db).await;
    let first = readme.split("#### m0017: the credentials of the external agents").nth(1).expect("the m0017 section");
    let first = first.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    db.execute_unprepared(first).await.unwrap_or_else(|e| panic!("the m0017 block does not run as written: {e}"));
    let section = readme.split("#### m0016: the external agents").nth(1).expect("the m0016 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    assert!(block.starts_with("BEGIN;") && block.trim_end().ends_with("COMMIT;"), "{block}");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the README block does not run as written: {e}"));

    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0016_create_external_agent'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0016 row must be gone");
    let columns = "SELECT count(*) AS n FROM information_schema.columns WHERE (table_name, column_name) IN (('agent', 'kind'), ('inbox', 'agent_kind'))";
    assert_eq!(support::scalar_i64(&db, columns).await, 0, "the two columns must be gone");
    for table in ["agent_external", "agent_observation", "agent_change"] {
        assert!(support::scalar_bool(&db, &format!("SELECT to_regclass('{table}') IS NULL AS v")).await, "{table} must be gone");
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 2, "the hosted agents stay");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM inbox").await, 2, "the inboxes stay");
    Migrator::up(&db, None).await.expect("up applies m0016 to m0021 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
}

/// One external agent with its side row.
async fn insert_external_agent(db: &DatabaseConnection, org: Uuid, agent: Uuid) {
    db.execute_unprepared(&raw_external_sql(org, agent, "ext")).await.expect("an external agent");
    db.execute_unprepared(&format!(
        "INSERT INTO agent_external (org_id, agent_id, description, url, protocol) VALUES ('{org}', '{agent}', '', 'https://a.example.com/', 'ag_ui')"
    ))
    .await
    .expect("the side row");
}

/// SMA-1045 spec section 4: a new external agent has no credential and the generation 0. A blob has
/// 58 to 4153 bytes.
#[tokio::test]
async fn m0017_limits_the_length_of_a_credential_blob() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_external_agent(&db, id(100), id(12)).await;
    let new_row = "SELECT credential_blob IS NULL AND credential_generation = 0 AS v FROM agent_external";
    assert!(support::scalar_bool(&db, new_row).await, "a new row has no blob and the generation 0");

    let set = |bytes: usize| format!("UPDATE agent_external SET credential_blob = decode(repeat('00', {bytes}), 'hex')");
    for bytes in [58, 4153] {
        let done = db.execute_unprepared(&set(bytes)).await.unwrap_or_else(|e| panic!("{bytes} bytes: {e}"));
        assert_eq!(done.rows_affected(), 1, "{bytes} bytes");
    }
    for bytes in [0, 57, 4154] {
        let err = db.execute_unprepared(&set(bytes)).await.expect_err("a bad length");
        assert!(err.to_string().contains("agent_external_credential_blob_length"), "{bytes} bytes: {err}");
    }
}

/// The `down` of m0017 deletes the change rows of the credential operations and keeps the other
/// rows. It drops the two columns.
#[tokio::test]
async fn m0017_down_deletes_the_credential_change_rows_and_drops_the_columns() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_external_agent(&db, id(100), id(12)).await;
    for action in ["register", "set_credential", "clear_credential", "reseal_credential"] {
        db.execute_unprepared(&format!(
            "INSERT INTO agent_change (org_id, agent_id, action, caller_principal_id, credential_type, version) VALUES ('{}', '{}', '{action}', '{}', 'oidc', 1)",
            id(100),
            id(12),
            id(7)
        ))
        .await
        .expect("a change row");
    }

    Migrator::down(&db, Some(5)).await.expect("down of m0021, m0020, m0019, m0018 and m0017");

    let kept = "SELECT count(*) = 1 AND bool_and(action = 'register') AS v FROM agent_change";
    assert!(support::scalar_bool(&db, kept).await, "only the register row stays");
    let columns = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'agent_external' AND column_name IN ('credential_blob', 'credential_generation')";
    assert_eq!(support::scalar_i64(&db, columns).await, 0, "the two columns must be gone");
}

/// The README section about the rollback of m0017. The test runs its SQL block on a database with an
/// external agent that has a credential and one change row of each word. After it, m0017 is as if it
/// was never applied.
#[tokio::test]
async fn the_manual_rollback_of_m0017_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_external_agent(&db, id(100), id(12)).await;
    db.execute_unprepared("UPDATE agent_external SET credential_blob = decode(repeat('00', 58), 'hex'), credential_generation = 3")
        .await
        .expect("a credential");
    for action in ["register", "set_credential", "clear_credential", "reseal_credential"] {
        db.execute_unprepared(&format!(
            "INSERT INTO agent_change (org_id, agent_id, action, caller_principal_id, credential_type, version) VALUES ('{}', '{}', '{action}', '{}', 'oidc', 1)",
            id(100),
            id(12),
            id(7)
        ))
        .await
        .expect("a change row");
    }
    // The section of m0017 says that the blocks of m0021, m0020, m0019 and m0018 run first.
    run_the_m0021_readme_block(&db).await;
    run_the_m0020_readme_block(&db).await;
    run_the_m0019_readme_block(&db).await;
    run_the_m0018_readme_block(&db).await;
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0017: the credentials of the external agents").nth(1).expect("the m0017 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    assert!(block.starts_with("BEGIN;") && block.trim_end().ends_with("COMMIT;"), "{block}");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the README block does not run as written: {e}"));

    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0017_add_agent_credential'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0017 row must be gone");
    let columns = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'agent_external' AND column_name IN ('credential_blob', 'credential_generation')";
    assert_eq!(support::scalar_i64(&db, columns).await, 0, "the two columns must be gone");
    let kept = "SELECT count(*) = 1 AND bool_and(action = 'register') AS v FROM agent_change";
    assert!(support::scalar_bool(&db, kept).await, "only the register row stays");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_external").await, 1, "the agent stays");
    Migrator::up(&db, None).await.expect("up applies m0017 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    assert_eq!(support::scalar_i64(&db, columns).await, 2);
}

/// One external agent with its side row and its observation row. The label is `name`.
async fn insert_observed_agent(db: &DatabaseConnection, agent: Uuid, name: &str) {
    db.execute_unprepared(&raw_external_sql(id(100), agent, name)).await.expect("an external agent");
    db.execute_unprepared(&format!(
        "INSERT INTO agent_external (org_id, agent_id, description, url, protocol) VALUES ('{}', '{agent}', '', 'https://a.example.com/', 'ag_ui')",
        id(100)
    ))
    .await
    .expect("the side row");
    db.execute_unprepared(&format!("INSERT INTO agent_observation (org_id, agent_id) VALUES ('{}', '{agent}')", id(100)))
        .await
        .expect("the observation row");
}

const M0018_COLUMNS: &str = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'agent_observation' \
     AND column_name IN ('credential_result', 'credential_checked_at', 'health_due_at', 'health_claim_expires_at', 'health_claim_seq')";

/// SMA-1047 spec 5.1. An existing active agent is due at once. An archived one is never due.
#[tokio::test]
async fn m0018_makes_each_active_agent_due_and_no_archived_one() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(4)).await.expect("down of m0021, m0020, m0019 and m0018");
    for (agent, name) in [(12, "ext"), (13, "old")] {
        insert_observed_agent(&db, id(agent), name).await;
    }
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", id(13))).await.expect("archive");
    Migrator::up(&db, None).await.expect("up to m0021");
    let row = |agent: u128, due: &str| {
        format!(
            "SELECT credential_result = 'not_known' AND credential_checked_at IS NULL AND health_claim_expires_at IS NULL \
             AND health_claim_seq = 0 AND {due} AS v FROM agent_observation WHERE agent_id = '{}'",
            id(agent)
        )
    };
    assert!(support::scalar_bool(&db, &row(12, "health_due_at <= now()")).await, "the active agent is due");
    assert!(support::scalar_bool(&db, &row(13, "health_due_at = 'infinity'")).await, "the archived agent is never due");
    let err = db.execute_unprepared("UPDATE agent_observation SET credential_result = 'other'").await.expect_err("an unknown word");
    assert!(err.to_string().contains("agent_observation_credential_result_words"), "{err}");
    let index = "SELECT count(*) AS n FROM pg_indexes WHERE indexname = 'agent_observation_health_due'";
    assert_eq!(support::scalar_i64(&db, index).await, 1);
}

/// The README section about the rollback of m0018. The test runs its SQL block on a database with
/// an external agent. After it, m0018 is as if it was never applied, and `up` applies it again.
#[tokio::test]
async fn the_manual_rollback_of_m0018_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_observed_agent(&db, id(12), "ext").await;
    // The section of m0018 says that the blocks of m0021, m0020 and m0019 run first.
    run_the_m0021_readme_block(&db).await;
    run_the_m0020_readme_block(&db).await;
    run_the_m0019_readme_block(&db).await;
    let readme = include_str!("../README.md");
    let section = readme.split("#### m0018: the probe work of the external agents").nth(1).expect("the m0018 section");
    let section = section.split("\n#### ").next().expect("the end of the section");
    let block = section.split("```sql\n").nth(1).expect("the SQL block").split("```").next().expect("the end of the block");
    assert!(block.starts_with("BEGIN;") && block.trim_end().ends_with("COMMIT;"), "{block}");
    db.execute_unprepared(block).await.unwrap_or_else(|e| panic!("the README block does not run as written: {e}"));

    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0018_add_agent_probe_work'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0018 row must be gone");
    assert_eq!(support::scalar_i64(&db, M0018_COLUMNS).await, 0, "the five columns must be gone");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_external").await, 1, "the agent stays");
    Migrator::up(&db, None).await.expect("up applies m0018 to m0021 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    assert_eq!(support::scalar_i64(&db, M0018_COLUMNS).await, 5);
}

/// The README section about the rollback of m0019. After its block, m0019 is as if it was never
/// applied. `up` applies it again with a new epoch, so a gateway that holds the old one gets a reset.
#[tokio::test]
async fn the_manual_rollback_of_m0019_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_observed_agent(&db, id(12), "ext").await;
    db.execute_unprepared(&format!("INSERT INTO agent_route_org (org_id, seq, route_seq) VALUES ('{}', 1, 1)", id(100)))
        .await
        .expect("a changed org");
    db.execute_unprepared("CREATE TABLE old_head AS SELECT * FROM agent_route_head").await.expect("keep the old epoch");
    run_the_m0021_readme_block(&db).await;
    run_the_m0020_readme_block(&db).await;
    run_the_m0019_readme_block(&db).await;

    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0019_create_agent_route_feed'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0019 row must be gone");
    for table in ["agent_route_head", "agent_route_org"] {
        assert!(support::scalar_bool(&db, &format!("SELECT to_regclass('{table}') IS NULL AS v")).await, "{table} must be gone");
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_external").await, 1, "the agent stays");

    Migrator::up(&db, None).await.expect("up applies m0019 to m0021 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    let fresh = "SELECT count(*) AS n FROM agent_route_head h, old_head o WHERE h.epoch <> o.epoch AND h.seq = 0";
    assert_eq!(support::scalar_i64(&db, fresh).await, 1, "one head row with a new epoch");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_route_org").await, 0);
}

/// The head table can hold one row only.
#[tokio::test]
async fn m0019_permits_one_head_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    for sql in ["INSERT INTO agent_route_head DEFAULT VALUES", "INSERT INTO agent_route_head (only_row) VALUES (false)"] {
        assert!(db.execute_unprepared(sql).await.is_err(), "{sql}");
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_route_head").await, 1);
}

const M0020_COLUMNS: &str = "SELECT count(*) AS n FROM information_schema.columns WHERE column_name = 'declared_framework' \
     OR (table_name = 'agent_observation' AND column_name LIKE 'detected\\_%')";

/// SMA-1050. An agent from before m0020 has no framework value. The checks refuse a row that no host
/// writes.
#[tokio::test]
async fn m0020_keeps_each_agent_and_limits_the_framework_values() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(2)).await.expect("down of m0021, m0020");
    assert_eq!(support::scalar_i64(&db, M0020_COLUMNS).await, 0);
    insert_observed_agent(&db, id(12), "ext").await;
    Migrator::up(&db, None).await.expect("up to m0021");
    let empty = "SELECT x.declared_framework IS NULL AND o.detected_framework IS NULL AND o.detected_first_at IS NULL AND o.detected_last_at IS NULL \
         AND o.detected_evidence = '[]' AND o.detected_history = '[]' AS v FROM agent_external x JOIN agent_observation o USING (org_id, agent_id)";
    assert!(support::scalar_bool(&db, empty).await, "no value");
    for (sql, check) in [
        ("UPDATE agent_external SET declared_framework = ''", "agent_external_declared_framework_length"),
        ("UPDATE agent_external SET declared_framework = repeat('x', 65)", "agent_external_declared_framework_length"),
        ("UPDATE agent_observation SET detected_framework = 'strands'", "agent_observation_detection_times"),
        ("UPDATE agent_observation SET detected_last_at = now()", "agent_observation_detection_times"),
        ("UPDATE agent_observation SET detected_confidence = 'sure'", "agent_observation_confidence_words"),
        ("UPDATE agent_observation SET detected_evidence = '{}'", "detected_evidence"),
    ] {
        let err = db.execute_unprepared(sql).await.expect_err(sql);
        assert!(err.to_string().contains(check), "{sql}: {err}");
    }
}

/// An old replica can still run during the migration. A report holds `agent_observation` and then reads
/// `agent_external`. The migration waits for it and causes no deadlock.
#[tokio::test]
async fn m0020_waits_for_a_report_of_an_old_replica() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(2)).await.expect("down of m0021, m0020");
    insert_observed_agent(&db, id(12), "ext").await;
    let report = db.begin().await.expect("begin");
    report.execute_unprepared("SELECT 1 FROM agent_observation FOR UPDATE").await.expect("the lock of a report");
    let up = tokio::spawn({
        let db = db.clone();
        async move { Migrator::up(&db, None).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!up.is_finished(), "the migration waits for the report");
    report.execute_unprepared("SELECT 1 FROM agent_external").await.expect("the report reads the second table");
    report.commit().await.expect("commit");
    up.await.expect("the task").expect("up to m0021");
    assert_eq!(support::scalar_i64(&db, M0020_COLUMNS).await, 8);
}

/// The README section about the rollback of m0020. The block removes the change rows that an older host
/// cannot read, and no other one.
#[tokio::test]
async fn the_manual_rollback_of_m0020_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_observed_agent(&db, id(12), "ext").await;
    for (n, action) in [(1, "update"), (2, "set_declared_framework"), (3, "clear_declared_framework")] {
        db.execute_unprepared(&format!(
            "INSERT INTO agent_change (id, org_id, agent_id, action, caller_principal_id, credential_type, api_key_id, version, changed_fields) \
             VALUES ('{}', '{}', '{}', '{action}', '{}', 'api_key', 'k', 1, '{{}}')",
            id(n),
            id(100),
            id(12),
            id(9)
        ))
        .await
        .expect("a change row");
    }
    run_the_m0021_readme_block(&db).await;
    run_the_m0020_readme_block(&db).await;
    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0020_add_agent_framework'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0020 row must be gone");
    assert_eq!(support::scalar_i64(&db, M0020_COLUMNS).await, 0, "the eight columns must be gone");
    let left = "SELECT count(*) = 1 AND bool_and(action = 'update') AS v FROM agent_change";
    assert!(support::scalar_bool(&db, left).await, "only the rows of a declared value go");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent_external").await, 1, "the agent stays");
    Migrator::up(&db, None).await.expect("up applies m0020 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    assert_eq!(support::scalar_i64(&db, M0020_COLUMNS).await, 8);
}

const M0021_COLUMNS: &str = "SELECT count(*) AS n FROM information_schema.columns WHERE table_name = 'agent_observation' \
     AND column_name IN ('detection_due_at', 'detection_claim_expires_at', 'detection_claim_seq')";

/// SMA-1052. An existing active agent is due at once. An archived one is never due.
#[tokio::test]
async fn m0021_makes_each_active_agent_due_and_no_archived_one() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(1)).await.expect("down of m0021");
    assert_eq!(support::scalar_i64(&db, M0021_COLUMNS).await, 0);
    for (agent, name) in [(12, "ext"), (13, "old")] {
        insert_observed_agent(&db, id(agent), name).await;
    }
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", id(13))).await.expect("archive");
    Migrator::up(&db, None).await.expect("up to m0021");
    let row = |agent: u128, due: &str| {
        format!(
            "SELECT detection_claim_expires_at IS NULL AND detection_claim_seq = 0 AND {due} AS v FROM agent_observation WHERE agent_id = '{}'",
            id(agent)
        )
    };
    assert!(support::scalar_bool(&db, &row(12, "detection_due_at <= now()")).await, "the active agent is due");
    assert!(support::scalar_bool(&db, &row(13, "detection_due_at = 'infinity'")).await, "the archived agent is never due");
    let index = "SELECT count(*) AS n FROM pg_indexes WHERE indexname = 'agent_observation_detection_due'";
    assert_eq!(support::scalar_i64(&db, index).await, 1);
}

/// The README section about the rollback of m0021. The block loses the schedule and keeps the detection
/// results. After it, `up` applies m0021 again.
#[tokio::test]
async fn the_manual_rollback_of_m0021_in_the_readme_works() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping schema test: Docker unavailable");
        return;
    };
    insert_observed_agent(&db, id(12), "ext").await;
    db.execute_unprepared("UPDATE agent_observation SET detected_framework = 'helikon', detected_first_at = now(), detected_last_at = now()")
        .await
        .expect("a detection");
    run_the_m0021_readme_block(&db).await;
    let row = "SELECT count(*) AS n FROM agent_host_migrations WHERE version = 'm0021_add_agent_detection_work'";
    assert_eq!(support::scalar_i64(&db, row).await, 0, "the m0021 row must be gone");
    assert_eq!(support::scalar_i64(&db, M0021_COLUMNS).await, 0, "the three columns must be gone");
    let kept = "SELECT detected_framework = 'helikon' AS v FROM agent_observation";
    assert!(support::scalar_bool(&db, kept).await, "the detection stays");
    Migrator::up(&db, None).await.expect("up applies m0021 again");
    assert_eq!(support::scalar_i64(&db, row).await, 1);
    assert_eq!(support::scalar_i64(&db, M0021_COLUMNS).await, 3);
}
