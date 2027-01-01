// SPDX-License-Identifier: Apache-2.0

//! The background task of the usage store (SMA-1148): it waits for the database, migrates, makes
//! the months and measures the health. The gateway boots and serves without the database, so no
//! error and no panic ends the task.
//!
//! The task holds one connection at a time: the ping keeps one raw connection, and the migration and
//! each maintenance tick use a pool of one connection that they close after use.
//!
//! No log line holds the text of a database error, because it can name the user or the server.

use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures::FutureExt;
use sea_orm::sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};
use sea_orm::sqlx::{ConnectOptions as _, Connection as _};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, SqlxPostgresConnector, Statement};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::TCP_CHECKS;
use super::health::StoreHealth;
use super::maintainer::{UsageRetention, tick};
use super::migration_lock::{MigrationLockError, migrate_under_lock};
use super::persistence::migration::{MIGRATION_TABLE, TABLES};
use super::sql_error::sqlstate;

/// The oldest server that has `NULLS NOT DISTINCT`, as `server_version_num`.
const MIN_SERVER_VERSION: u32 = 150_000;
/// The first delay before the task tries the start again.
const FIRST_START_DELAY: Duration = Duration::from_secs(1);
/// The longest delay between two tries of the start.
const MAX_START_DELAY: Duration = Duration::from_secs(30);
/// The time that the migration gets after the wait for its lock.
const MIGRATION_EXTRA: Duration = Duration::from_secs(120);
/// The longest time of one maintenance tick.
const TICK_LIMIT: Duration = Duration::from_secs(600);

/// The times of the task.
#[derive(Debug, Clone, Copy)]
pub struct StoreTaskTimes {
    /// The wait between two pings.
    pub ping: Duration,
    /// The limit of one ping, and of the connect of the start.
    pub ping_limit: Duration,
    /// The wait between two maintenance ticks.
    pub tick: Duration,
    /// The wait after a failed tick.
    pub retry: Duration,
}

impl Default for StoreTaskTimes {
    fn default() -> Self {
        StoreTaskTimes {
            ping: Duration::from_secs(15),
            ping_limit: Duration::from_secs(5),
            tick: Duration::from_secs(3600),
            retry: Duration::from_secs(60),
        }
    }
}

/// Why a try of the start failed. It holds no text of the server.
enum StartError {
    Timeout(&'static str),
    Connect(String),
    Version(String),
    Migration(&'static str, Option<String>),
    MissingTable,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Timeout(step) => write!(f, "the {step} took too long"),
            StartError::Connect(cause) => write!(f, "no connection ({cause})"),
            StartError::Version(text) => f.write_str(text),
            StartError::Migration(step, code) => write!(f, "{step} (sqlstate {})", code.as_deref().unwrap_or("none")),
            StartError::MissingTable => write!(f, "a table of the store is missing, and {MIGRATION_TABLE} says that the migration ran"),
        }
    }
}

/// What the connect error was, with no text of it.
fn cause(err: &sea_orm::sqlx::Error) -> String {
    match err {
        sea_orm::sqlx::Error::Io(e) => format!("io: {}", e.kind()),
        sea_orm::sqlx::Error::Tls(_) => "tls".to_owned(),
        sea_orm::sqlx::Error::Database(_) => format!("sqlstate {}", sqlstate(err).unwrap_or_default()),
        _ => "other".to_owned(),
    }
}

/// `server_version_num` of the server, checked.
fn check_version(version_num: &str) -> Result<(), String> {
    match version_num.trim().parse::<u32>() {
        Ok(version) if version >= MIN_SERVER_VERSION => Ok(()),
        Ok(version) => Err(format!("the usage store needs Postgres 15 or newer (server_version_num is {version})")),
        Err(_) => Err("the usage store needs Postgres 15 or newer (server_version_num is not a number)".to_owned()),
    }
}

/// The background task of one replica.
pub struct UsageStoreTask {
    options: PgConnectOptions,
    retention: UsageRetention,
    lock_wait: Duration,
    health: Arc<StoreHealth>,
    times: StoreTaskTimes,
}

impl UsageStoreTask {
    /// Opens no connection.
    #[must_use]
    pub fn new(options: PgConnectOptions, retention: UsageRetention, lock_wait: Duration, health: Arc<StoreHealth>, times: StoreTaskTimes) -> Self {
        UsageStoreTask {
            options: options.disable_statement_logging(),
            retention,
            lock_wait,
            health,
            times,
        }
    }

    /// Returns only after the shutdown signal. No database error and no panic ends it.
    pub async fn run(self, mut shutdown: watch::Receiver<()>) {
        let work = async {
            loop {
                if AssertUnwindSafe(self.work()).catch_unwind().await.is_err() {
                    // Not the text of the panic.
                    tracing::error!("the usage store task panicked; it starts again");
                }
                sleep(FIRST_START_DELAY).await;
            }
        };
        tokio::select! {
            _ = shutdown.changed() => {}
            () = work => {}
        }
    }

    /// Returns when the tables are lost. [`Self::run`] then waits [`FIRST_START_DELAY`] and calls this
    /// again, so that a fault cannot make a tight loop.
    async fn work(&self) {
        // A panic of `watch` comes here with the migration done. The next tick then comes soon.
        let ticked = !self.health.migrated() && self.start().await;
        self.watch(if ticked { self.times.tick } else { self.times.retry }).await;
    }

    /// Tries until the server answers, is new enough and has the tables. `true` when the maintenance
    /// tick of the start made each change.
    async fn start(&self) -> bool {
        let cap = MAX_START_DELAY.min(self.times.retry);
        let mut delay = FIRST_START_DELAY.min(cap);
        // One warn for each change of the cause, not one for each try.
        let mut last = String::new();
        loop {
            match self.try_start().await {
                Ok(ticked) => return ticked,
                Err(e) => {
                    let text = e.to_string();
                    if text != last {
                        tracing::warn!(error = %text, "the usage store is not ready; the gateway tries again in the background");
                        last = text;
                    }
                }
            }
            sleep(delay).await;
            delay = delay.saturating_mul(2).min(cap);
        }
    }

    async fn try_start(&self) -> Result<bool, StartError> {
        let version = timeout(self.times.ping_limit, self.server_version())
            .await
            .map_err(|_| StartError::Timeout("connect"))?
            .map_err(|e| StartError::Connect(cause(&e)))?;
        check_version(&version).map_err(StartError::Version)?;
        let db = self.one_connection();
        let migrated = timeout(self.lock_wait + MIGRATION_EXTRA, migrate_under_lock(&db, self.lock_wait)).await;
        let outcome = match migrated {
            Err(_) => Err(StartError::Timeout("migration")),
            Ok(Err(MigrationLockError::Contended { .. })) => Err(StartError::Migration("the lock is held by another replica", None)),
            Ok(Err(MigrationLockError::Db(e))) => Err(StartError::Migration("the lock query failed", super::sql_error::db_sqlstate(&e))),
            Ok(Err(MigrationLockError::Migrate(e))) => Err(StartError::Migration("the migration failed", super::sql_error::db_sqlstate(&e))),
            Ok(Ok(outcome)) => Ok(outcome),
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(e) => {
                close(db).await;
                return Err(e);
            }
        };
        match timeout(self.times.ping_limit, all_tables(&db)).await {
            Ok(Ok(true)) => {}
            other => {
                close(db).await;
                return Err(match other {
                    Ok(Ok(_)) => StartError::MissingTable,
                    Ok(Err(e)) => StartError::Migration("the look for the tables failed", super::sql_error::db_sqlstate(&e)),
                    Err(_) => StartError::Timeout("look for the tables"),
                });
            }
        }
        tracing::info!(applied = outcome.migrations_applied, "the usage store is migrated");
        // The writer does not wait for the tick: the default partitions take its records, and a tick can run
        // for minutes. The server just answered, so the store is up from now.
        self.health.set_migrated();
        self.health.set_ping(true);
        // A failed tick must go again soon, because without the month partition each record goes into the
        // default partition.
        let report = timeout(TICK_LIMIT, tick(&db, Utc::now(), self.retention)).await;
        close(db).await;
        if report.as_ref().is_ok_and(|report| report.tables_lost) {
            self.health.lose_tables();
        }
        Ok(report.is_ok_and(|report| !report.failed))
    }

    async fn server_version(&self) -> Result<String, sea_orm::sqlx::Error> {
        let mut connection = PgConnection::connect_with(&self.options).await?;
        sea_orm::sqlx::query_scalar::<_, String>("SELECT current_setting('server_version_num')")
            .fetch_one(&mut connection)
            .await
    }

    /// A pool of one connection, which opens at its first use.
    fn one_connection(&self) -> DatabaseConnection {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(self.times.ping_limit)
            .after_connect(|connection, _| Box::pin(check_path(connection)))
            .connect_lazy_with(self.options.clone());
        SqlxPostgresConnector::from_sqlx_postgres_pool(pool)
    }

    /// The pings and the ticks, until the tables are lost. The first tick is after `first_tick`.
    async fn watch(&self, first_tick: Duration) {
        let mut connection: Option<PgConnection> = None;
        let mut next_ping = Instant::now();
        let mut next_tick = Instant::now() + first_tick;
        loop {
            tokio::select! {
                () = sleep_until(next_ping) => {
                    let ok = matches!(timeout(self.times.ping_limit, self.ping(&mut connection)).await, Ok(true));
                    self.health.set_ping(ok);
                    next_ping = Instant::now() + self.times.ping;
                }
                () = sleep_until(next_tick) => {
                    // The tick uses a connection of its own.
                    connection = None;
                    let db = self.one_connection();
                    let report = timeout(TICK_LIMIT, tick(&db, Utc::now(), self.retention)).await;
                    close(db).await;
                    if report.as_ref().is_ok_and(|r| r.tables_lost) {
                        self.health.lose_tables();
                    }
                    let failed = report.map_or(true, |r| r.failed);
                    next_tick = Instant::now() + if failed { self.times.retry } else { self.times.tick };
                }
            }
            // The writer or the tick saw that a table is gone.
            if !self.health.migrated() {
                return;
            }
        }
    }

    /// The kept connection, or a new one. A ping that fails or is cancelled drops its connection.
    async fn ping(&self, slot: &mut Option<PgConnection>) -> bool {
        // Half of the limit at most: a connection that the network dropped with no reset must leave time
        // for a new one, so that one ping does not show a healthy store as down.
        if let Some(mut connection) = slot.take()
            && matches!(timeout(self.times.ping_limit / 2, connection.ping()).await, Ok(Ok(())))
        {
            *slot = Some(connection);
            return true;
        }
        let Ok(mut connection) = PgConnection::connect_with(&self.options).await else { return false };
        if check_path(&mut connection).await.is_err() || connection.ping().await.is_err() {
            return false;
        }
        *slot = Some(connection);
        true
    }
}

/// Sets the checks of the TCP path on a session of the ping or of the migration and the ticks.
async fn check_path(connection: &mut PgConnection) -> Result<(), sea_orm::sqlx::Error> {
    // sqlx logs an error of `after_connect`. So it must not hold a message of the server.
    sea_orm::sqlx::raw_sql(TCP_CHECKS)
        .execute(connection)
        .await
        .map(drop)
        .map_err(|_| sea_orm::sqlx::Error::Protocol("the session of the store connection was not set".to_owned()))
}

/// Each table of the migrations exists.
async fn all_tables(db: &DatabaseConnection) -> Result<bool, DbErr> {
    for table in TABLES {
        let row = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT to_regclass($1) IS NOT NULL AS present",
                [table.into()],
            ))
            .await?;
        if !row.map_or(Ok(false), |r| r.try_get::<bool>("", "present"))? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn close(db: DatabaseConnection) {
    let _ = db.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_server_is_not_accepted() {
        assert!(check_version("140010").unwrap_err().contains("15"));
        assert!(check_version("149999").is_err());
        assert!(check_version("x").is_err());
        assert_eq!(check_version("150000"), Ok(()));
        assert_eq!(check_version("170002"), Ok(()));
    }

    #[test]
    fn the_default_times_are_those_of_the_plan() {
        let t = StoreTaskTimes::default();
        assert_eq!((t.ping.as_secs(), t.ping_limit.as_secs(), t.tick.as_secs(), t.retry.as_secs()), (15, 5, 3600, 60));
    }
}
