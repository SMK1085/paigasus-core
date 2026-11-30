// SPDX-License-Identifier: Apache-2.0

//! Integration tests for `PgPartitionMaintainer` (SMA-467): create-ahead is idempotent, and prune
//! is outcome-aware (drops aged denied leaves, keeps recent denied + all committed, never a
//! default), and prune runs even if create-ahead can't. Real Postgres via testcontainers.

mod support;

use chrono::{TimeZone, Utc};
use paigasus_iam::adapters::persistence::{PgPartitionMaintainer, RetentionPolicy};
use sea_orm::{ConnectionTrait, Statement};

async fn leaf_exists(db: &impl ConnectionTrait, name: &str) -> bool {
    let stmt = Statement::from_string(sea_orm::DatabaseBackend::Postgres, format!("SELECT 1 FROM pg_class WHERE relname = '{name}' AND relkind = 'r'"));
    db.query_one_raw(stmt).await.unwrap().is_some()
}

#[tokio::test]
async fn ensure_ahead_is_idempotent_and_creates_leaves() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let m = PgPartitionMaintainer::new(db.clone());
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 0, 0, 0).unwrap();
    let policy = RetentionPolicy {
        ahead_months: 2,
        denied_months: 3,
        committed_months: 0,
    };

    m.tick(now, policy).await;
    // Second run must not error (IF NOT EXISTS) AND must report zero NEW creations — every
    // target leaf already exists from the first tick, so `created` must accurately reflect
    // that (SMA-467 final-review fix: it used to unconditionally count every CREATE, even a
    // no-op against an already-existing leaf). The existence check now happens atomically
    // INSIDE the same advisory-locked transaction as the CREATE (CodeRabbit round 1: the prior
    // pre-fetch-then-create was racy across replicas), so this single-process assertion still
    // holds — it's just now proven race-free rather than merely correct in the no-race case.
    let report = m.tick(now, policy).await;
    assert_eq!(report.created, 0, "second tick must create nothing new (all leaves already exist)");

    for sub in ["committed", "denied", "allowed"] {
        for ym in ["2026_07", "2026_08", "2026_09"] {
            assert!(leaf_exists(&db, &format!("audit_log_{sub}_{ym}")).await, "leaf audit_log_{sub}_{ym} must exist");
        }
    }
}

#[tokio::test]
async fn prune_drops_aged_denied_keeps_committed_and_recent() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let m = PgPartitionMaintainer::new(db.clone());
    // Create old + recent leaves for both outcomes by ticking "as of" an old month first.
    let old = Utc.with_ymd_and_hms(2026, 1, 15, 0, 0, 0).unwrap();
    m.tick(
        old,
        RetentionPolicy {
            ahead_months: 1,
            denied_months: 0,
            committed_months: 0,
        },
    )
    .await;
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 0, 0, 0).unwrap();
    // denied_months = 3 → Jan/Feb denied leaves are older than 3 months from July and get dropped;
    // committed_months = 0 → no committed leaf is ever dropped.
    m.tick(
        now,
        RetentionPolicy {
            ahead_months: 1,
            denied_months: 3,
            committed_months: 0,
        },
    )
    .await;

    assert!(!leaf_exists(&db, "audit_log_denied_2026_01").await, "aged denied Jan leaf must be dropped");
    assert!(leaf_exists(&db, "audit_log_committed_2026_01").await, "committed leaf must NOT be dropped when committed_months = 0");
    assert!(leaf_exists(&db, "audit_log_denied_2026_07").await, "current denied leaf must be kept");
    assert!(leaf_exists(&db, "audit_log_denied_default").await, "the denied RANGE default must never be dropped");
}

#[tokio::test]
async fn ensure_ahead_creates_allowed_leaves() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let m = PgPartitionMaintainer::new(db.clone());
    let now = Utc.with_ymd_and_hms(2031, 11, 15, 0, 0, 0).unwrap();
    let policy = RetentionPolicy {
        ahead_months: 2,
        denied_months: 0,
        committed_months: 0,
    };

    let report = m.tick(now, policy).await;
    assert!(!report.errored, "tick must not error");
    // 3 months x 3 outcome subtrees, none of which exist for 2031 yet.
    assert_eq!(report.created, 9, "allowed leaves count with the other two subtrees");
    for ym in ["2031_11", "2031_12", "2032_01"] {
        assert!(leaf_exists(&db, &format!("audit_log_allowed_{ym}")).await, "leaf audit_log_allowed_{ym} must exist");
    }
}

#[tokio::test]
async fn prune_drops_aged_allowed_leaves_with_the_committed_retention() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let m = PgPartitionMaintainer::new(db.clone());
    // Create Mar..Apr leaves ("4 months old" and "3 months old" relative to July) by ticking as of March.
    m.tick(
        Utc.with_ymd_and_hms(2026, 3, 15, 0, 0, 0).unwrap(),
        RetentionPolicy {
            ahead_months: 0,
            denied_months: 0,
            committed_months: 0,
        },
    )
    .await;
    // And June ("1 month old").
    m.tick(
        Utc.with_ymd_and_hms(2026, 6, 15, 0, 0, 0).unwrap(),
        RetentionPolicy {
            ahead_months: 0,
            denied_months: 0,
            committed_months: 0,
        },
    )
    .await;
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 0, 0, 0).unwrap();

    // committed_months = 0 -> never drop allowed.
    let report = m
        .tick(
            now,
            RetentionPolicy {
                ahead_months: 0,
                denied_months: 0,
                committed_months: 0,
            },
        )
        .await;
    assert_eq!(report.dropped_allowed, 0);
    assert!(leaf_exists(&db, "audit_log_allowed_2026_03").await, "committed_months = 0 must keep every allowed leaf");

    // committed_months = 2 -> cutoff May: March goes, June stays.
    let report = m
        .tick(
            now,
            RetentionPolicy {
                ahead_months: 0,
                denied_months: 0,
                committed_months: 2,
            },
        )
        .await;
    assert!(!report.errored);
    assert_eq!(report.dropped_allowed, 1, "only the 4-month-old allowed leaf is aged out");
    assert_eq!(report.dropped_committed, 1, "committed uses the same retention");
    assert!(!leaf_exists(&db, "audit_log_allowed_2026_03").await, "aged allowed leaf must be dropped");
    assert!(leaf_exists(&db, "audit_log_allowed_2026_06").await, "recent allowed leaf must be kept");
    assert!(leaf_exists(&db, "audit_log_allowed_default").await, "the allowed RANGE default must never be dropped");
}

#[tokio::test]
async fn default_partition_gauge_counts_the_allowed_default() {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_observability::names;

    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    // A row far outside every leaf lands in `audit_log_allowed_default`.
    db.execute_unprepared("INSERT INTO audit_log (id, occurred_at, action, outcome) VALUES (gen_random_uuid(), TIMESTAMPTZ '2001-01-15 00:00:00+00', 'GetProject', 'allowed')")
        .await
        .expect("insert into the allowed default");

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    // Current-thread runtime (`#[tokio::test]` default): the tick runs on this thread.
    let _guard = metrics::set_default_local_recorder(&recorder);

    let m = PgPartitionMaintainer::new(db.clone());
    let now = Utc.with_ymd_and_hms(2031, 11, 15, 0, 0, 0).unwrap();
    let report = m
        .tick(
            now,
            RetentionPolicy {
                ahead_months: 0,
                denied_months: 0,
                committed_months: 0,
            },
        )
        .await;
    assert!(!report.errored);

    let snapshot = snapshotter.snapshot().into_vec();
    let gauge = snapshot
        .iter()
        .find(|(key, _, _, _)| key.key().name() == names::IAM_AUDIT_DEFAULT_PARTITION_ROWS)
        .expect("the default-partition-rows gauge must be emitted");
    assert!(
        matches!(gauge.3, DebugValue::Gauge(v) if (v.into_inner() - 1.0).abs() < f64::EPSILON),
        "expected 1 row, got {:?}",
        gauge.3
    );
}

/// A row in the denied default blocks the create of the denied leaf for its month: Postgres
/// refuses to attach a range that the default already holds a row for. The two other leaves of
/// the month must still be created, and the tick must report the error.
#[tokio::test]
async fn ensure_ahead_creates_the_other_leaves_after_one_leaf_fails() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    db.execute_unprepared("INSERT INTO audit_log (id, occurred_at, action, outcome) VALUES (gen_random_uuid(), TIMESTAMPTZ '2031-11-15 00:00:00+00', 'GetProject', 'denied')")
        .await
        .expect("insert into the denied default");

    let m = PgPartitionMaintainer::new(db.clone());
    let now = Utc.with_ymd_and_hms(2031, 11, 15, 0, 0, 0).unwrap();
    let report = m
        .tick(
            now,
            RetentionPolicy {
                ahead_months: 0,
                denied_months: 0,
                committed_months: 0,
            },
        )
        .await;

    assert!(report.errored, "the failed denied leaf must mark the tick as errored");
    assert_eq!(report.created, 2, "the committed and the allowed leaf are still created");
    assert!(leaf_exists(&db, "audit_log_committed_2031_11").await, "the leaf before the failed one must exist");
    assert!(leaf_exists(&db, "audit_log_allowed_2031_11").await, "the leaf after the failed one must exist");
    assert!(!leaf_exists(&db, "audit_log_denied_2031_11").await, "the blocked denied leaf must not exist");
}

/// A view that depends on the aged denied leaf makes its `DROP TABLE` fail. The aged committed
/// and allowed leaves must still be dropped, and the tick must report the error.
#[tokio::test]
async fn prune_drops_the_other_leaves_after_one_drop_fails() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let m = PgPartitionMaintainer::new(db.clone());
    let no_retention = RetentionPolicy {
        ahead_months: 0,
        denied_months: 0,
        committed_months: 0,
    };
    m.tick(Utc.with_ymd_and_hms(2026, 3, 15, 0, 0, 0).unwrap(), no_retention).await;
    db.execute_unprepared("CREATE VIEW blocks_denied_drop AS SELECT id FROM audit_log_denied_2026_03")
        .await
        .expect("create the dependent view");

    let report = m
        .tick(
            Utc.with_ymd_and_hms(2026, 7, 15, 0, 0, 0).unwrap(),
            RetentionPolicy {
                ahead_months: 0,
                denied_months: 2,
                committed_months: 2,
            },
        )
        .await;

    assert!(report.errored, "the failed drop must mark the tick as errored");
    assert_eq!(report.dropped_denied, 0, "the blocked denied leaf is not dropped");
    assert_eq!(report.dropped_committed, 1, "the committed leaf is still dropped");
    assert_eq!(report.dropped_allowed, 1, "the allowed leaf is still dropped");
    assert!(leaf_exists(&db, "audit_log_denied_2026_03").await);
    assert!(!leaf_exists(&db, "audit_log_committed_2026_03").await);
    assert!(!leaf_exists(&db, "audit_log_allowed_2026_03").await);
}
