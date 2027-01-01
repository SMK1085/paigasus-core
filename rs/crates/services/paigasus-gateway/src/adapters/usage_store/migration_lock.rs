// SPDX-License-Identifier: Apache-2.0

//! Serialises `Migrator::up` across replicas that start at the same time (the copy of the agent
//! host module, SMA-559).
//!
//! `sea-orm-migration` does not serialise concurrent `up()`. On Postgres it runs the whole set in
//! one transaction, but two migrating transactions can deadlock, and the loser can fail on a
//! duplicate object. This module takes a transaction-scoped advisory lock on the transaction that
//! `Migrator::up` runs in, so Postgres releases it on commit or rollback.
//!
//! The key serialises migration runs against each other and nothing else. The maintainer takes
//! [`PARTITION_LOCK_KEY`] for its own changes.

use std::time::{Duration, Instant};

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement, TransactionTrait};
use sea_orm_migration::MigratorTrait;

use super::{MIGRATION_TABLE, Migrator};

/// Namespaces a whole migration run against another run. It must not collide with an advisory
/// lock key of another service on the same server.
pub const MIGRATION_LOCK_KEY: i64 = 5_581_148;

/// The advisory lock of one partition change of the maintainer.
pub const PARTITION_LOCK_KEY: i64 = 5_581_149;

/// The server ends the session that holds the migration lock after this time between two of its
/// statements, so that a replica whose network path dropped does not keep the lock.
///
/// This cannot let two replicas migrate at the same time. The lock and each statement of
/// `Migrator::up` are in one transaction of one connection (the transaction of a migration is a
/// savepoint in it), so the end of the session also rolls the whole migration back. A migration must
/// not run a statement on another connection. A migration that computes for longer than this
/// between two statements is ended and fails on each try.
const LOCK_SESSION: &str = "SET LOCAL idle_in_transaction_session_timeout = '30s'";

/// Fixed backoff between acquisition attempts. No jitter: every loser simply waits and then
/// finds nothing to do, so staggering them buys nothing.
pub const POLL_BACKOFF: Duration = Duration::from_secs(1);

/// At most one "still waiting" line per this interval.
pub const LOG_THROTTLE: Duration = Duration::from_secs(15);

/// What to do after a failed acquisition attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    /// Sleep this long, then try again. Already clamped to the remaining budget.
    Retry(Duration),
    /// The budget is spent.
    GiveUp,
}

/// The sole authority for backoff and give-up.
///
/// Extracted from the async loop so the timing decision is testable without Docker — the same
/// discipline of keeping a pure decision function apart from the I/O around it.
///
/// Note the do-while property ("always attempt at least once") is NOT expressed here: it belongs
/// to `migrate_under_lock`'s loop structure, because this function is only ever consulted AFTER
/// an attempt has already failed.
pub fn next_poll(elapsed: Duration, wait: Duration) -> Poll {
    let remaining = wait.saturating_sub(elapsed);
    if remaining.is_zero() {
        return Poll::GiveUp;
    }
    // Clamped, so the wait is honoured exactly rather than overshot by up to one interval.
    Poll::Retry(POLL_BACKOFF.min(remaining))
}

/// What a `migrate_under_lock` call actually did.
///
/// Returned rather than discarded because a `Result<(), _>` makes the wait unobservable: a test
/// measuring wall clock around the call cannot tell "waited for the lock" from "ran the
/// migration", so it would pass with the lock deleted. An advisory lock does not block DDL, so
/// that is not a theoretical concern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationLockOutcome {
    /// Time spent waiting for the lock, excluding the migration itself.
    pub waited: Duration,
    /// Failed acquisition attempts before the successful one. `0` = uncontended.
    pub polls: u32,
    /// Migrations actually applied. `0` on a warm boot.
    pub migrations_applied: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationLockError {
    #[error(
        "timed out after {waited:?} waiting for the migration advisory lock (key {key}); another \
         replica may still be migrating, or a lock may be stranded by a hard-killed pod — see \
         docs/ops/RUNBOOK-gateway-usage.md"
    )]
    Contended { waited: Duration, key: i64 },
    #[error("database error while acquiring the migration advisory lock: {0}")]
    Db(#[source] DbErr),
    #[error("migration failed under the advisory lock: {0}")]
    Migrate(#[source] DbErr),
}

/// How many migrations `gateway_usage_migrations` records, or `0` when the table does not exist yet.
///
/// Two statements rather than one `COALESCE`: Postgres plans a whole statement up front, so a
/// `SELECT count(*) FROM gateway_usage_migrations` guarded by a subquery still fails on a fresh database
/// where `Migrator::up`'s own `install()` has not run yet.
async fn applied_count<C: ConnectionTrait>(db: &C) -> Result<u64, DbErr> {
    let present = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT to_regclass('{MIGRATION_TABLE}') IS NOT NULL AS present"),
        ))
        .await?
        .and_then(|r| r.try_get::<bool>("", "present").ok())
        .unwrap_or(false);
    if !present {
        return Ok(0);
    }
    let row = db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("SELECT count(*)::bigint AS n FROM {MIGRATION_TABLE}")))
        .await?;
    Ok(row.and_then(|r| r.try_get::<i64>("", "n").ok()).unwrap_or(0).max(0) as u64)
}

/// Run `Migrator::up` under a transaction-scoped advisory lock, waiting up to `wait` to acquire it.
///
/// Production code calls this function, and never `Migrator::up` bare.
///
/// The loop is do-while: an attempt always happens before any give-up decision, so even the
/// smallest legal `wait` still asks Postgres once.
pub async fn migrate_under_lock(db: &DatabaseConnection, wait: Duration) -> Result<MigrationLockOutcome, MigrationLockError> {
    let start = Instant::now();
    let mut polls: u32 = 0;
    let mut last_log = start;

    loop {
        // A failure here aborts boot rather than counting against the budget: it means the pool
        // is unusable, which no amount of waiting fixes.
        let txn = db.begin().await.map_err(MigrationLockError::Db)?;

        // Rollback is EXPLICIT on every path we own, starting here. `DatabaseTransaction::Drop`
        // calls `start_rollback().expect(..)`, which panics if the connection mutex is
        // contended — turning a migration error into a panic in the composition root.
        // (sea-orm-migration drops its own inner savepoint transaction on error; that residual
        // is not ours.)
        let lock = async {
            txn.execute_unprepared(LOCK_SESSION).await?;
            txn.query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("SELECT pg_try_advisory_xact_lock({MIGRATION_LOCK_KEY}) AS locked"),
            ))
            .await
        };
        let acquired = match lock.await {
            Ok(row) => row.and_then(|r| r.try_get::<bool>("", "locked").ok()).unwrap_or(false),
            Err(e) => {
                let _ = txn.rollback().await;
                return Err(MigrationLockError::Db(e));
            }
        };

        if acquired {
            // Captured now, before the migration runs: `waited` is documented as
            // excluding the migration itself. A test uses it to prove that a waiter genuinely
            // waited. If it also counted the migration time, that test would prove nothing.
            let waited = start.elapsed();
            let before = match applied_count(&txn).await {
                Ok(n) => n,
                Err(e) => {
                    let _ = txn.rollback().await;
                    return Err(MigrationLockError::Db(e));
                }
            };
            if let Err(e) = Migrator::up(&txn, None).await {
                let _ = txn.rollback().await;
                return Err(MigrationLockError::Migrate(e));
            }
            let after = match applied_count(&txn).await {
                Ok(n) => n,
                Err(e) => {
                    let _ = txn.rollback().await;
                    return Err(MigrationLockError::Db(e));
                }
            };
            txn.commit().await.map_err(MigrationLockError::Db)?;
            return Ok(MigrationLockOutcome {
                waited,
                polls,
                migrations_applied: after.saturating_sub(before),
            });
        }

        let _ = txn.rollback().await;

        match next_poll(start.elapsed(), wait) {
            Poll::GiveUp => {
                let waited = start.elapsed();
                // `main.rs` surfaces a boot error only through a bare `eprintln!`, which bypasses
                // `paigasus_logging` — without this the structured pipeline gets the waiting
                // lines and then silence at the moment that actually matters.
                tracing::error!(?waited, polls, key = MIGRATION_LOCK_KEY, "gave up waiting for the migration advisory lock");
                return Err(MigrationLockError::Contended { waited, key: MIGRATION_LOCK_KEY });
            }
            Poll::Retry(backoff) => {
                if last_log.elapsed() >= LOG_THROTTLE || polls == 0 {
                    tracing::info!(
                        elapsed = ?start.elapsed(),
                        remaining = ?wait.saturating_sub(start.elapsed()),
                        key = MIGRATION_LOCK_KEY,
                        "another replica is migrating; waiting for the migration advisory lock"
                    );
                    last_log = Instant::now();
                }
                polls = polls.saturating_add(1);
                tokio::time::sleep(backoff).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_is_clamped_to_the_budget() {
        assert_eq!(next_poll(Duration::ZERO, Duration::from_secs(1)), Poll::Retry(Duration::from_secs(1)));
        assert_eq!(next_poll(Duration::from_millis(900), Duration::from_secs(1)), Poll::Retry(Duration::from_millis(100)));
        assert_eq!(next_poll(Duration::from_secs(1), Duration::from_secs(1)), Poll::GiveUp);
        assert_eq!(next_poll(Duration::from_secs(2), Duration::from_secs(1)), Poll::GiveUp);
    }

    #[test]
    fn the_two_keys_differ_from_the_other_keys_of_the_repository() {
        for other in [5_580_467, 5_580_559, 5_580_781, 5_580_786, 5_580_851] {
            assert!(MIGRATION_LOCK_KEY != other && PARTITION_LOCK_KEY != other);
        }
        assert_ne!(MIGRATION_LOCK_KEY, PARTITION_LOCK_KEY);
    }
}
