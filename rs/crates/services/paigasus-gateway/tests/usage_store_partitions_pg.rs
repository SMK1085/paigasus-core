// SPDX-License-Identifier: Apache-2.0

//! The monthly partitions of the usage tables on a real Postgres (SMA-1148): the new months, the
//! retention, the rows of a default partition, two replicas and a lock.

mod support;

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use paigasus_gateway::adapters::usage_store::{TickReport, UsageRetention, tick, tick_at};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use support::tcp_freeze::freeze_at;
use support::usage_pg::{self, connect, execute, scalar_i64, scalar_text};

const KEEP: UsageRetention = UsageRetention { record_months: 0, rollup_months: 0 };

fn at(text: &str) -> DateTime<Utc> {
    text.parse().expect("a time")
}

async fn exists(db: &DatabaseConnection, name: &str) -> bool {
    scalar_i64(db, &format!("SELECT (to_regclass('{name}') IS NOT NULL)::int::bigint AS n")).await == 1
}

async fn count(db: &DatabaseConnection, table: &str) -> i64 {
    scalar_i64(db, &format!("SELECT count(*)::bigint AS n FROM {table}")).await
}

/// One record row at `time`.
async fn record_at(db: &DatabaseConnection, time: &str) {
    execute(
        db,
        &format!(
            "INSERT INTO usage_record (id, occurred_at, kind, org_id, endpoint, stream, model_name, outcome, usage_source, usage_asked, \
             cost_status, duration_ms) VALUES (gen_random_uuid(), '{time}', 'model', '00000000-0000-0000-0000-000000000001', \
             'chat_completions', false, 'm', 'succeeded', 'none', false, 'no_tokens', 1)"
        ),
    )
    .await;
}

/// One loss row at `hour`.
async fn loss_at(db: &DatabaseConnection, hour: &str) {
    execute(
        db,
        &format!("INSERT INTO usage_loss VALUES ('00000000-0000-0000-0000-000000000001', '{hour}', 'store', 'queue_full', 1)"),
    )
    .await;
}

#[tokio::test]
async fn a_tick_makes_this_month_and_the_next_one() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    let report = tick_at(&db, at("2026-12-31T23:59:59Z"), KEEP).await;
    assert_eq!(report, TickReport { created: 4, ..TickReport::default() });
    for name in [
        "usage_record_2026_12",
        "usage_record_2027_01",
        "usage_hourly_2026_12",
        "usage_hourly_2027_01",
        "usage_record_2027_01_pkey",
    ] {
        assert!(exists(&db, name).await, "{name}");
    }
    assert_eq!(tick_at(&db, at("2026-12-31T23:59:59Z"), KEEP).await, TickReport::default());
    // The limits are UTC: the last moment of December goes into December.
    record_at(&db, "2026-12-31 23:59:59.999+00").await;
    record_at(&db, "2027-01-01 00:00:00+00").await;
    assert_eq!((count(&db, "usage_record_2026_12").await, count(&db, "usage_record_2027_01").await), (1, 1));
    assert_eq!(count(&db, "usage_record_default").await, 0);
}

#[tokio::test]
async fn retention_drops_only_older_months() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    for month in ["08", "09", "10", "11", "12"] {
        tick_at(&db, at(&format!("2026-{month}-05T00:00:00Z")), KEEP).await;
        record_at(&db, &format!("2026-{month}-05 00:00:00+00")).await;
    }
    loss_at(&db, "2024-10-31 23:00:00+00").await;
    loss_at(&db, "2024-11-01 00:00:00+00").await;
    let report = tick_at(&db, at("2026-12-15T00:00:00Z"), UsageRetention { record_months: 3, rollup_months: 25 }).await;
    assert_eq!((report.dropped, report.failed), (1, false), "{report:?}");
    assert!(!exists(&db, "usage_record_2026_08").await);
    assert!(exists(&db, "usage_record_2026_09").await);
    for month in ["08", "09", "10", "11", "12"] {
        assert!(exists(&db, &format!("usage_hourly_2026_{month}")).await, "{month}");
    }
    assert_eq!(count(&db, "usage_record").await, 4);
    assert_eq!(
        scalar_text(&db, "SELECT to_char(min(hour) AT TIME ZONE 'UTC', 'YYYY-MM') AS v FROM usage_loss").await.as_deref(),
        Some("2024-11")
    );
    assert_eq!(count(&db, "usage_loss").await, 1);
    // 0 keeps each month and each loss.
    loss_at(&db, "2000-01-01 00:00:00+00").await;
    let report = tick_at(&db, at("2030-01-01T00:00:00Z"), KEEP).await;
    assert_eq!((report.dropped, report.failed), (0, false));
    assert!(exists(&db, "usage_record_2026_09").await);
    assert_eq!(count(&db, "usage_loss").await, 2);
}

/// Rows of months with no partition are in the default partitions, and the retention removes the
/// old ones there.
#[tokio::test]
async fn retention_removes_old_rows_of_the_default_partitions() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    record_at(&db, "2026-08-31 23:59:59.999+00").await;
    record_at(&db, "2026-09-01 00:00:00+00").await;
    let report = tick_at(&db, at("2026-12-15T00:00:00Z"), UsageRetention { record_months: 3, rollup_months: 25 }).await;
    assert!(!report.failed, "{report:?}");
    assert_eq!(count(&db, "usage_record_default").await, 1);
    assert_eq!(
        scalar_text(&db, "SELECT to_char(occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS v FROM usage_record_default")
            .await
            .as_deref(),
        Some("2026-09-01")
    );
}

#[tokio::test]
async fn rows_in_the_default_partition_move_into_the_new_month() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    for time in [
        "2027-02-01 00:00:00+00",
        "2027-02-10 00:00:00+00",
        "2027-02-28 23:59:59.999+00",
        "2027-05-01 00:00:00+00",
        "2027-05-02 00:00:00+00",
    ] {
        record_at(&db, time).await;
    }
    let report = tick_at(&db, at("2027-01-10T00:00:00Z"), KEEP).await;
    assert_eq!((report.moved, report.created, report.failed), (3, 4, false), "{report:?}");
    assert_eq!(count(&db, "usage_record_2027_02").await, 3);
    assert_eq!(count(&db, "usage_record_default").await, 2);
    assert_eq!(count(&db, "usage_record").await, 5);
}

#[tokio::test]
async fn two_ticks_at_the_same_time_make_each_month_once() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let other = connect(&url).await;
    let now = at("2026-12-10T00:00:00Z");
    let (a, b) = tokio::join!(tick_at(&db, now, KEEP), tick_at(&other, now, KEEP));
    assert!(!a.failed && !b.failed, "{a:?} {b:?}");
    assert_eq!(a.created + b.created, 4);
}

#[tokio::test]
async fn a_tick_that_waits_for_a_lock_fails_and_the_next_one_works() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let holder = connect(&url).await;
    let held = holder.begin().await.expect("begin");
    held.execute_unprepared("LOCK TABLE usage_record_default IN ACCESS SHARE MODE").await.expect("lock");
    let started = Instant::now();
    let report = tick_at(&db, at("2026-12-10T00:00:00Z"), KEEP).await;
    assert!(report.failed, "{report:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(exists(&db, "usage_hourly_2026_12").await && exists(&db, "usage_hourly_2027_01").await);
    held.rollback().await.expect("release");
    let report = tick_at(&db, at("2026-12-10T00:00:00Z"), KEEP).await;
    assert_eq!((report.failed, report.created), (false, 2), "{report:?}");
}

/// A tick removes the ids of old loss batches, also when the retention keeps all.
#[tokio::test]
async fn a_tick_removes_old_loss_batch_ids() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    execute(
        &db,
        "INSERT INTO usage_loss_batch (id, written_at) VALUES (gen_random_uuid(), now() - INTERVAL '31 days'), (gen_random_uuid(), now() - INTERVAL '29 days')",
    )
    .await;
    assert!(!tick(&db, Utc::now(), KEEP).await.failed);
    assert_eq!(count(&db, "usage_loss_batch").await, 1);
}

/// SMA-1148: a gateway with a clock that is 6 months ahead deletes nothing. The months and the retention
/// follow the clock of the database.
#[tokio::test]
async fn a_replica_clock_that_is_ahead_deletes_nothing() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    let now = Utc::now();
    let ago = now - chrono::Duration::days(70);
    tick_at(&db, ago, KEEP).await;
    record_at(&db, &ago.to_rfc3339()).await;
    record_at(&db, "2000-01-01 00:00:00+00").await;
    loss_at(&db, "2000-01-01 00:00:00+00").await;
    execute(&db, "INSERT INTO usage_loss_batch (id, written_at) VALUES (gen_random_uuid(), now() - INTERVAL '31 days')").await;
    let metrics = paigasus_observability::init("test-gateway-usage-clock");
    let retention = UsageRetention { record_months: 1, rollup_months: 25 };
    for days in [183, -183] {
        let report = tick(&db, now + chrono::Duration::days(days), retention).await;
        assert_eq!((report.blocked, report.dropped, report.failed), (true, 0, false), "{report:?}");
    }
    assert_eq!(count(&db, "usage_record").await, 2);
    assert_eq!(count(&db, "usage_loss").await, 1);
    assert_eq!(count(&db, "usage_loss_batch").await, 1);
    let text = metrics.render();
    let blocked = text.lines().find(|line| line.starts_with("gateway_usage_retention_blocked_total"));
    assert!(blocked.is_some_and(|line| line.ends_with(" 2")), "{text}");
    // The months are those of the database.
    assert!(exists(&db, &format!("usage_record_{}", now.format("%Y_%m"))).await);
    assert!(!exists(&db, &format!("usage_record_{}", (now + chrono::Duration::days(183)).format("%Y_%m"))).await);
}

/// A tick with a gateway clock near the database clock applies the retention.
#[tokio::test]
async fn a_tick_with_a_near_clock_drops_the_expired_month() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    let now = Utc::now();
    let old = now - chrono::Duration::days(200);
    tick_at(&db, old, KEEP).await;
    record_at(&db, &old.to_rfc3339()).await;
    record_at(&db, "2000-01-01 00:00:00+00").await;
    let retention = UsageRetention { record_months: 3, rollup_months: 25 };
    let report = tick(&db, now + chrono::Duration::minutes(59), retention).await;
    assert!(!report.blocked && !report.failed && report.dropped > 0, "{report:?}");
    assert!(!exists(&db, &format!("usage_record_{}", old.format("%Y_%m"))).await);
    assert!(exists(&db, &format!("usage_record_{}", now.format("%Y_%m"))).await);
    assert_eq!(count(&db, "usage_record").await, 0);
}

/// The sessions of this database that hold the partition lock.
const PARTITION_LOCKS: &str = "SELECT count(*)::bigint AS n FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
    WHERE a.datname = current_database() AND l.locktype = 'advisory' AND l.objid = 5581149 AND l.granted";

/// SMA-1156: the network path drops with no reset inside a change of a tick. The server ends the
/// session, so the partition lock and the table locks go, and the next tick makes each month.
#[tokio::test]
async fn a_maintainer_session_lost_in_a_change_ends_on_the_server() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, frozen) = freeze_at(&url, "ATTACH PARTITION").await;
    let lost = connect(&gate).await;
    let tick = tokio::spawn(async move { tick_at(&lost, at("2026-12-05T00:00:00Z"), KEEP).await });
    let deadline = Instant::now() + Duration::from_secs(20);
    while scalar_i64(&db, PARTITION_LOCKS).await != 1 || frozen.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        assert!(Instant::now() < deadline, "the tick holds the lock");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while scalar_i64(&db, PARTITION_LOCKS).await != 0 {
        assert!(Instant::now() < deadline, "the server ends the lost session");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tick.abort();
    assert_eq!(tick_at(&db, at("2026-12-05T00:00:00Z"), KEEP).await, TickReport { created: 4, ..TickReport::default() });
}

/// SMA-1156: the idle limit counts idle time only. A statement of the month move that runs longer
/// than the idle limit and the TCP user timeout is not ended.
#[tokio::test]
async fn a_long_statement_of_a_change_is_not_ended() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    record_at(&db, "2026-12-05 00:00:00+00").await;
    execute(&db, "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(17); RETURN OLD; END $$").await;
    execute(&db, "CREATE TRIGGER slow BEFORE DELETE ON usage_record_default FOR EACH ROW EXECUTE FUNCTION slow()").await;
    assert_eq!(
        tick_at(&db, at("2026-12-05T00:00:00Z"), KEEP).await,
        TickReport {
            created: 4,
            moved: 1,
            ..TickReport::default()
        }
    );
}
