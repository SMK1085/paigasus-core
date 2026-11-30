// SPDX-License-Identifier: Apache-2.0

//! m0017 - give the `allowed` audit outcome its own LIST partition (SMA-802).
//!
//! `audit_log_allowed` is a LIST partition (`outcome = 'allowed'`), itself partitioned by RANGE
//! on `occurred_at`. It has a RANGE default and monthly leaves for the current and the next
//! month. Before this migration an `allowed` row fell into the LIST default `audit_log_other`.
//!
//! **Order matters.** Postgres refuses to create a LIST partition while the default partition
//! holds a row that the new partition would take. So `up` first moves every `allowed` row out of
//! `audit_log_other` into a staging table. It then creates the partition and its leaves, and
//! last it inserts the rows again. They route into the new leaves.
//!
//! **Rollback.** `down` moves every row of `audit_log_allowed` to a staging table and drops the
//! partition with its leaves. It then inserts the rows again. They route to `audit_log_other`,
//! so the m0008 `down` still finds every row.
//!
//! Both steps run in one transaction under `pg_advisory_xact_lock(AUDIT_PARTITION_LOCK_KEY)`,
//! the same lock as m0008 and the partition maintainer. All bounds are UTC.

use chrono::{Datelike, Utc};
use sea_orm_migration::prelude::*;

use super::m0008_partition_audit_log::{AUDIT_PARTITION_LOCK_KEY, month_leaf_ddl};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The shared column list. Never `SELECT *`.
const COLS: &str = "id, occurred_at, actor_prn, action, resource_prn, outcome, determining_policies, detail, correlation_id";

/// Block every writer of `audit_log` (and its leaves) until the transaction ends.
///
/// Race this closes: each statement runs under READ COMMITTED. A writer can commit an `allowed`
/// row after the staging copy took its snapshot and before `DROP TABLE` gets its ACCESS
/// EXCLUSIVE lock. The `DROP` then deletes that row with no error. `SHARE ROW EXCLUSIVE` conflicts
/// with the ROW EXCLUSIVE lock of an INSERT, and `LOCK TABLE` on the parent also locks the leaves.
/// `lock_timeout` bounds the wait, so `up` fails at once and not at the first `CREATE`.
async fn lock_audit_log_against_writers(db: &impl sea_orm::ConnectionTrait) -> Result<(), DbErr> {
    db.execute_unprepared("LOCK TABLE audit_log IN SHARE ROW EXCLUSIVE MODE;").await?;
    Ok(())
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("SET LOCAL TimeZone = 'UTC';").await?;
        db.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        db.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({AUDIT_PARTITION_LOCK_KEY});")).await?;
        lock_audit_log_against_writers(db).await?;

        // 1. Move the allowed rows out of the LIST default.
        db.execute_unprepared("CREATE TABLE audit_log_allowed_staging (LIKE audit_log INCLUDING DEFAULTS);").await?;
        db.execute_unprepared(&format!("INSERT INTO audit_log_allowed_staging ({COLS}) SELECT {COLS} FROM audit_log_other WHERE outcome = 'allowed';"))
            .await?;
        db.execute_unprepared("DELETE FROM audit_log_other WHERE outcome = 'allowed';").await?;

        // 2. The LIST partition, RANGE by month.
        db.execute_unprepared("CREATE TABLE audit_log_allowed PARTITION OF audit_log FOR VALUES IN ('allowed') PARTITION BY RANGE (occurred_at);")
            .await?;

        // 3. The RANGE default and the monthly leaves for the current and the next month.
        db.execute_unprepared("CREATE TABLE audit_log_allowed_default PARTITION OF audit_log_allowed DEFAULT;").await?;
        let now = Utc::now();
        let (y, m) = (now.year(), now.month());
        let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        db.execute_unprepared(&month_leaf_ddl("allowed", y, m)).await?;
        db.execute_unprepared(&month_leaf_ddl("allowed", ny, nm)).await?;

        // 4. Put the rows back. They route into the new leaves.
        db.execute_unprepared(&format!("INSERT INTO audit_log ({COLS}) SELECT {COLS} FROM audit_log_allowed_staging;")).await?;
        db.execute_unprepared("DROP TABLE audit_log_allowed_staging;").await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("SET LOCAL TimeZone = 'UTC';").await?;
        db.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        db.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({AUDIT_PARTITION_LOCK_KEY});")).await?;
        lock_audit_log_against_writers(db).await?;

        db.execute_unprepared("CREATE TABLE audit_log_allowed_staging (LIKE audit_log INCLUDING DEFAULTS);").await?;
        db.execute_unprepared(&format!("INSERT INTO audit_log_allowed_staging ({COLS}) SELECT {COLS} FROM audit_log_allowed;"))
            .await?;
        db.execute_unprepared("DROP TABLE audit_log_allowed;").await?; // the leaves go with it
        db.execute_unprepared(&format!("INSERT INTO audit_log ({COLS}) SELECT {COLS} FROM audit_log_allowed_staging;")).await?;
        db.execute_unprepared("DROP TABLE audit_log_allowed_staging;").await?;
        Ok(())
    }
}
