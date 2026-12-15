// SPDX-License-Identifier: Apache-2.0

//! The one database ping of IAM, and the monitor's own pool (SMA-937).
//!
//! `ping_database` sends the `SELECT 1`. `/readyz` and the health monitor both call it. The
//! monitor uses [`PgDatabasePing`], which owns a pool of one connection. A full request pool
//! cannot make the monitor report a failure, and the monitor cannot take a request connection.

use std::time::Duration;

use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbErr, Statement};

use crate::adapters::db_health::{DatabasePing, PingFailure};

/// The one `SELECT 1` of IAM. `ping_readiness` and the monitor both send it.
pub async fn ping_database(db: &DatabaseConnection) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_string(db.get_database_backend(), "SELECT 1")).await.map(|_| ())
}

/// The monitor's own pool. The only constructor takes a URL, so no caller can hand it the
/// request pool.
pub struct PgDatabasePing {
    db: DatabaseConnection,
}

impl PgDatabasePing {
    /// Builds a pool of at most one connection. The pool opens no connection until the first ping.
    pub async fn connect_lazy(database_url: &str, ping_timeout: Duration) -> Result<Self, DbErr> {
        let mut options = ConnectOptions::new(database_url.to_owned());
        // sea-orm feeds both setters into the sqlx pool's acquire timeout (`sqlx_common.rs:68-75`).
        // The margin makes the monitor's own `timeout(ping_timeout)` fire first, so a hung or
        // refused connection always logs `kind="timeout"` and never races with a pool error.
        let pool_deadline = ping_timeout + Duration::from_secs(1);
        options
            .max_connections(1)
            .min_connections(0)
            .connect_timeout(pool_deadline)
            .acquire_timeout(pool_deadline)
            .connect_lazy(true)
            // The monitor logs its own failures. A SQL line every interval per replica is noise.
            .sqlx_logging(false);
        Ok(Self {
            db: Database::connect(options).await?,
        })
    }
}

#[async_trait::async_trait]
impl DatabasePing for PgDatabasePing {
    async fn ping(&self) -> Result<(), PingFailure> {
        ping_database(&self.db).await.map_err(|err| PingFailure::Error(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::adapters::db_health::{DatabasePing, DbHealth, DbHealthMonitor, DbHealthSettings, HealthStatusSink, PingFailure};

    const URL: &str = "postgres://probe:hunter2@127.0.0.1:1/db";

    #[tokio::test]
    async fn an_unreachable_database_gives_an_error_without_the_credentials() {
        let ping = PgDatabasePing::connect_lazy(URL, Duration::from_millis(500)).await.expect("lazy");
        let Err(PingFailure::Error(text)) = ping.ping().await else { panic!("expected an error") };
        assert!(!text.contains("hunter2") && !text.contains("postgres://"), "{text}");
    }

    #[derive(Default)]
    struct Sink(Mutex<Vec<DbHealth>>);

    #[async_trait::async_trait]
    impl HealthStatusSink for Sink {
        async fn set(&self, status: DbHealth) {
            self.0.lock().unwrap().push(status);
        }
    }

    #[tokio::test]
    async fn the_monitor_logs_no_credentials_for_a_real_failing_ping() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let ping = Arc::new(PgDatabasePing::connect_lazy(URL, Duration::from_millis(500)).await.expect("lazy"));
        let sink = Arc::new(Sink::default());
        let settings = DbHealthSettings {
            interval: Duration::from_secs(1),
            ping_timeout: Duration::from_millis(500),
            failure_threshold: 1,
        };
        let monitor = DbHealthMonitor::new(ping, sink.clone(), settings);
        let (stop, rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(monitor.run(async move {
            let _ = rx.await;
        }));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while sink.0.lock().unwrap().is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "no state change in 10 s");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let _ = stop.send(());
        let _ = handle.await;
        assert_eq!(sink.0.lock().unwrap().as_slice(), &[DbHealth::NotServing]);
        let text = logs.text();
        let not_serving: Vec<&str> = text.lines().filter(|l| l.contains("gRPC health is NOT_SERVING")).collect();
        assert!(!not_serving.is_empty(), "{text}");
        assert!(not_serving.iter().any(|l| l.contains("kind=\"timeout\"")), "{text}");
        assert!(!text.contains("hunter2") && !text.contains("postgres://"), "{text}");
    }
}
