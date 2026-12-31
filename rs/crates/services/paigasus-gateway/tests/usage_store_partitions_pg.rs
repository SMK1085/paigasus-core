// SPDX-License-Identifier: Apache-2.0

//! The monthly partitions of the usage tables on a real Postgres (SMA-1148): the new months, the
//! retention, the rows of a default partition, two replicas and a lock.

mod support;

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use paigasus_gateway::adapters::usage_store::{TickReport, UsageRetention, tick};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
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
    let report = tick(&db, at("2026-12-31T23:59:59Z"), KEEP).await;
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
    assert_eq!(tick(&db, at("2026-12-31T23:59:59Z"), KEEP).await, TickReport::default());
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
        tick(&db, at(&format!("2026-{month}-05T00:00:00Z")), KEEP).await;
        record_at(&db, &format!("2026-{month}-05 00:00:00+00")).await;
    }
    loss_at(&db, "2024-10-31 23:00:00+00").await;
    loss_at(&db, "2024-11-01 00:00:00+00").await;
    let report = tick(&db, at("2026-12-15T00:00:00Z"), UsageRetention { record_months: 3, rollup_months: 25 }).await;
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
    let report = tick(&db, at("2030-01-01T00:00:00Z"), KEEP).await;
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
    let report = tick(&db, at("2026-12-15T00:00:00Z"), UsageRetention { record_months: 3, rollup_months: 25 }).await;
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
    let report = tick(&db, at("2027-01-10T00:00:00Z"), KEEP).await;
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
    let (a, b) = tokio::join!(tick(&db, now, KEEP), tick(&other, now, KEEP));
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
    let report = tick(&db, at("2026-12-10T00:00:00Z"), KEEP).await;
    assert!(report.failed, "{report:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(exists(&db, "usage_hourly_2026_12").await && exists(&db, "usage_hourly_2027_01").await);
    held.rollback().await.expect("release");
    let report = tick(&db, at("2026-12-10T00:00:00Z"), KEEP).await;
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
