// SPDX-License-Identifier: Apache-2.0

//! The monthly partitions of the usage tables (SMA-1148), in the pattern of the audit partitions of
//! IAM. All limits are UTC.
//!
//! A tick makes the current and the next month of `usage_record` and `usage_hourly`, then applies
//! the retention. The time of a tick is the time of the database, so that all replicas use one clock.
//! A tick deletes nothing when the clock of the replica differs from it by more than
//! [`CLOCK_LIMIT`]: one of the two is wrong, and a delete cannot be undone. Each change is one short transaction under the advisory lock
//! [`PARTITION_LOCK_KEY`], so that one replica changes the tables at a time. A `lock_timeout` makes
//! a change fail when it waits for a lock, and the next tick tries again. One failed change does not
//! stop the others.
//!
//! Each table has a default partition. Postgres refuses a new partition while the default partition
//! holds a row of its month, so a tick moves these rows into the new table before it attaches it.

use chrono::{DateTime, Datelike, TimeDelta, Utc};
use metrics::counter;
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement, TransactionTrait};

use super::migration_lock::PARTITION_LOCK_KEY;
use super::sql_error::{UNDEFINED_TABLE, db_sqlstate};

/// How many full months stay, besides the current month. `0` keeps each month.
#[derive(Debug, Clone, Copy)]
pub struct UsageRetention {
    pub record_months: u32,
    /// Also for `usage_loss`.
    pub rollup_months: u32,
}

/// What one tick did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    /// The number of new partitions.
    pub created: u64,
    /// The number of dropped partitions.
    pub dropped: u64,
    /// The number of rows that moved from a default partition into a new month.
    pub moved: u64,
    /// At least one change failed. The next tick tries again.
    pub failed: bool,
    /// A change met a table that does not exist. The task then runs the migration again.
    pub tables_lost: bool,
    /// The two clocks differ by more than [`CLOCK_LIMIT`], so the tick deleted nothing.
    pub blocked: bool,
}

/// The largest difference of the database clock and the replica clock with which a tick deletes.
const CLOCK_LIMIT: TimeDelta = TimeDelta::hours(1);

/// A month as the number of months from year 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Month(i32);

impl Month {
    fn new(year: i32, month: u32) -> Month {
        Month(year * 12 + i32::try_from(month).unwrap_or(1) - 1)
    }

    fn of(time: DateTime<Utc>) -> Month {
        Month::new(time.year(), time.month())
    }

    fn plus(self, months: i32) -> Month {
        Month(self.0 + months)
    }

    fn year(self) -> i32 {
        self.0.div_euclid(12)
    }

    fn month(self) -> i32 {
        self.0.rem_euclid(12) + 1
    }

    /// `usage_record_2026_12`.
    fn name(self, table: &str) -> String {
        format!("{table}_{:04}_{:02}", self.year(), self.month())
    }

    /// The month of a partition of `table`. Only a name of the exact form of [`Month::name`] is a
    /// month, so the default partition never is.
    fn parse(table: &str, name: &str) -> Option<Month> {
        let (year, month) = name.strip_prefix(table)?.strip_prefix('_')?.split_once('_')?;
        let digits = |text: &str, len: usize| text.len() == len && text.bytes().all(|b| b.is_ascii_digit());
        if !digits(year, 4) || !digits(month, 2) {
            return None;
        }
        let (year, month) = (year.parse().ok()?, month.parse().ok()?);
        (1..=12).contains(&month).then(|| Month::new(year, month))
    }

    /// The first moment of the month, as a `timestamptz` literal.
    fn start(self) -> String {
        format!("TIMESTAMPTZ '{:04}-{:02}-01 00:00:00+00'", self.year(), self.month())
    }
}

/// One partitioned table and its time column.
#[derive(Clone, Copy)]
struct Table {
    name: &'static str,
    column: &'static str,
}

const RECORDS: Table = Table {
    name: "usage_record",
    column: "occurred_at",
};
const ROLLUP: Table = Table { name: "usage_hourly", column: "hour" };

/// How long the id of a loss batch stays.
const LOSS_BATCH_DAYS: u32 = 30;

/// The statements that open each change.
///
/// `idle_in_transaction_session_timeout`: a change holds the partition lock and exclusive table
/// locks. A session whose network path dropped would keep them, and then no record arrives and no
/// tick makes a change. The server ends such a session after 10 s. The limit counts only the time
/// between two statements, so a long month move is not ended.
const SESSION: &str = "SET LOCAL TimeZone = 'UTC'; SET LOCAL lock_timeout = '5s'; SET LOCAL statement_timeout = '60s'; \
    SET LOCAL idle_in_transaction_session_timeout = '10s'";

async fn exists<C: ConnectionTrait>(db: &C, name: &str) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT to_regclass($1) IS NOT NULL AS present",
            [name.into()],
        ))
        .await?;
    row.map_or(Ok(false), |r| r.try_get("", "present"))
}

/// The names of the partitions of `table`.
async fn partitions(db: &DatabaseConnection, table: Table) -> Result<Vec<String>, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT c.relname::text AS name FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid WHERE i.inhparent = to_regclass($1) ORDER BY 1",
            [table.name.into()],
        ))
        .await?;
    rows.iter().map(|r| r.try_get("", "name")).collect()
}

/// Runs `statements` in one transaction under the lock, when `needed` still says so below the lock.
/// `None` when it did not. Else the rows that each statement changed.
async fn change(db: &DatabaseConnection, needed: Option<(&str, bool)>, statements: &[String]) -> Result<Option<Vec<u64>>, DbErr> {
    let txn = db.begin().await?;
    let run = async {
        txn.execute_unprepared(SESSION).await?;
        txn.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({PARTITION_LOCK_KEY})")).await?;
        if let Some((name, want)) = needed
            && exists(&txn, name).await? != want
        {
            return Ok(None);
        }
        let mut rows = Vec::with_capacity(statements.len());
        for statement in statements {
            rows.push(txn.execute_unprepared(statement).await?.rows_affected());
        }
        Ok::<_, DbErr>(Some(rows))
    };
    // The rollback and the commit are explicit: the drop of an open transaction can panic.
    match run.await {
        Ok(rows) => {
            txn.commit().await?;
            Ok(rows)
        }
        Err(e) => {
            let _ = txn.rollback().await;
            Err(e)
        }
    }
}

/// Makes the partition of `month`, and moves the rows of the month out of the default partition.
/// `None` when the partition exists. Else the number of moved rows.
async fn make_month(db: &DatabaseConnection, table: Table, month: Month) -> Result<Option<u64>, DbErr> {
    let (parent, column, name) = (table.name, table.column, month.name(table.name));
    if exists(db, &name).await? {
        return Ok(None);
    }
    let (from, to) = (month.start(), month.plus(1).start());
    let statements = [
        format!("LOCK TABLE {parent}_default IN ACCESS EXCLUSIVE MODE"),
        format!("CREATE TABLE {name} (LIKE {parent} INCLUDING DEFAULTS INCLUDING CONSTRAINTS)"),
        format!("WITH moved AS (DELETE FROM {parent}_default WHERE {column} >= {from} AND {column} < {to} RETURNING *) INSERT INTO {name} SELECT * FROM moved"),
        // ATTACH makes the primary key and the indexes of the parent on the new table.
        format!("ALTER TABLE {parent} ATTACH PARTITION {name} FOR VALUES FROM ({from}) TO ({to})"),
    ];
    Ok(change(db, Some((&name, false)), &statements).await?.map(|rows| rows.get(2).copied().unwrap_or(0)))
}

fn failed(report: &mut TickReport, table: &str, month: Option<Month>, error: &DbErr) {
    report.failed = true;
    report.tables_lost |= db_sqlstate(error).as_deref() == Some(UNDEFINED_TABLE);
    let month = month.map(|m| format!("{:04}-{:02}", m.year(), m.month()));
    // The SQLSTATE only: a message of Postgres can hold data of a record.
    tracing::warn!(table, month, sqlstate = db_sqlstate(error), "a change of the usage partitions failed; the next tick tries again");
}

/// Drops the months of `table` before `limit`, and deletes the rows before it in the default
/// partition.
async fn retain(db: &DatabaseConnection, table: Table, limit: Month, report: &mut TickReport) {
    let names = match partitions(db, table).await {
        Ok(names) => names,
        Err(e) => return failed(report, table.name, None, &e),
    };
    for name in names {
        let Some(month) = Month::parse(table.name, &name) else { continue };
        if month >= limit {
            continue;
        }
        match change(db, Some((&name, true)), &[format!("DROP TABLE {name}")]).await {
            Ok(Some(_)) => report.dropped += 1,
            Ok(None) => {}
            Err(e) => failed(report, table.name, Some(month), &e),
        }
    }
    let delete = format!("DELETE FROM {}_default WHERE {} < {}", table.name, table.column, limit.start());
    if let Err(e) = change(db, None, &[delete]).await {
        failed(report, table.name, None, &e);
    }
}

async fn database_now(db: &DatabaseConnection) -> Result<DateTime<Utc>, DbErr> {
    let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, "SELECT now() AS now")).await?;
    row.ok_or_else(|| DbErr::Custom("no row".to_owned()))?.try_get("", "now")
}

/// Makes the months and applies the retention, at the time of the database. `replica_now` is the clock of
/// this process: it only decides if the tick can delete.
pub async fn tick(db: &DatabaseConnection, replica_now: DateTime<Utc>, retention: UsageRetention) -> TickReport {
    let mut report = TickReport::default();
    let now = match database_now(db).await {
        Ok(now) => now,
        Err(e) => {
            failed(&mut report, "usage_record", None, &e);
            return report;
        }
    };
    let skew = (replica_now - now).abs();
    if skew > CLOCK_LIMIT {
        report.blocked = true;
        counter!(names::GATEWAY_USAGE_RETENTION_BLOCKED_TOTAL).increment(1);
        tracing::warn!(
            skew_seconds = skew.num_seconds(),
            "the clock of the gateway and the clock of the usage database differ; the gateway deletes no usage data until they agree"
        );
    }
    maintain(db, now, retention, report).await
}

/// [`tick`] at a time that the caller trusts, with no look at a clock. The tests use it to choose the month.
#[doc(hidden)]
pub async fn tick_at(db: &DatabaseConnection, now: DateTime<Utc>, retention: UsageRetention) -> TickReport {
    maintain(db, now, retention, TickReport::default()).await
}

async fn maintain(db: &DatabaseConnection, now: DateTime<Utc>, retention: UsageRetention, mut report: TickReport) -> TickReport {
    let current = Month::of(now);
    for month in [current, current.plus(1)] {
        for table in [RECORDS, ROLLUP] {
            match make_month(db, table, month).await {
                Ok(Some(moved)) => {
                    report.created += 1;
                    report.moved += moved;
                }
                Ok(None) => {}
                Err(e) => failed(&mut report, table.name, Some(month), &e),
            }
        }
    }
    // Each delete by time is below this line.
    if report.blocked {
        return summary(report);
    }
    // With N months, the current month and the N months before it stay.
    let limit = |months: u32| current.plus(-i32::try_from(months).unwrap_or(i32::MAX / 2));
    if retention.record_months > 0 {
        retain(db, RECORDS, limit(retention.record_months), &mut report).await;
    }
    if retention.rollup_months > 0 {
        let limit = limit(retention.rollup_months);
        retain(db, ROLLUP, limit, &mut report).await;
        let delete = format!("DELETE FROM usage_loss WHERE hour < {}", limit.start());
        if let Err(e) = change(db, None, &[delete]).await {
            failed(&mut report, "usage_loss", None, &e);
        }
    }
    // A batch of losses goes again after an error only, and the worker tries each 30 s. So an id this old
    // is not used again.
    let delete = format!("DELETE FROM usage_loss_batch WHERE written_at < now() - INTERVAL '{LOSS_BATCH_DAYS} days'");
    if let Err(e) = change(db, None, &[delete]).await {
        failed(&mut report, "usage_loss_batch", None, &e);
    }
    summary(report)
}

fn summary(report: TickReport) -> TickReport {
    if (report.created, report.dropped, report.moved, report.failed) != (0, 0, 0, false) {
        tracing::info!(
            created = report.created,
            dropped = report.dropped,
            moved = report.moved,
            failed = report.failed,
            "the usage partition maintenance changed the tables"
        );
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_month_has_a_name_and_the_name_has_that_month() {
        let month = Month::new(2026, 12);
        assert_eq!(month.name("usage_record"), "usage_record_2026_12");
        assert_eq!(Month::parse("usage_record", "usage_record_2026_12"), Some(month));
        assert_eq!(Month::new(2027, 1).name("usage_hourly"), "usage_hourly_2027_01");
        for other in [
            "usage_record_default",
            "usage_record_2026_1",
            "usage_record_2026_13",
            "usage_record_2026_00",
            "usage_hourly_2026_12",
            "usage_record_+026_12",
            "usage_record2026_12",
        ] {
            assert_eq!(Month::parse("usage_record", other), None, "{other}");
        }
    }

    #[test]
    fn month_arithmetic_crosses_the_year() {
        assert_eq!(Month::new(2026, 12).plus(1), Month::new(2027, 1));
        assert_eq!(Month::new(2027, 1).plus(-3), Month::new(2026, 10));
        assert_eq!(Month::new(2027, 1).start(), "TIMESTAMPTZ '2027-01-01 00:00:00+00'");
    }
}
