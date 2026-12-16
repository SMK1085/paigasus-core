// SPDX-License-Identifier: Apache-2.0

//! The one database ping of IAM, and the monitor's own connection (SMA-937).
//!
//! `ping_database` sends the `SELECT 1` of `/readyz` on the request pool. The monitor uses
//! [`PgDatabasePing`], which owns one raw connection and no pool. A full request pool cannot
//! make the monitor report a failure, and the monitor cannot take a request connection.

use sea_orm::sqlx::postgres::{PgConnectOptions, PgConnection};
use sea_orm::sqlx::{ConnectOptions as _, Connection as _};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr, RuntimeErr, Statement};
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::adapters::db_health::{DatabasePing, PingFailure};

/// The `SELECT 1` of `/readyz`. `ping_readiness` sends it on the request pool.
pub async fn ping_database(db: &DatabaseConnection) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_string(db.get_database_backend(), "SELECT 1")).await.map(|_| ())
}

/// The monitor's own connection. The only constructor takes a URL, so no caller can hand it the
/// request pool.
///
/// Each ping takes the connection out of the slot, or opens a new one, and puts it back only
/// after a good `SELECT 1`. If the kept connection fails, the ping tries one new connection. A
/// ping that fails, or that the monitor cancels at `ping_timeout`, drops its connection. `PgConnection` has no `Drop` that does I/O (sqlx-postgres 0.9.1), so
/// the drop only closes the socket. A pool is not used on purpose (PR 645): sqlx returns a
/// cancelled pool connection with a ping that has no deadline and keeps the only permit. On a
/// black-holed socket every later ping then waited until TCP gave up.
pub struct PgDatabasePing {
    options: PgConnectOptions,
    connection: Mutex<Option<PgConnection>>,
}

impl PgDatabasePing {
    /// Parses the URL. No connection opens until the first ping.
    ///
    /// # Errors
    ///
    /// The URL is not a valid Postgres URL.
    pub fn connect_lazy(database_url: &str) -> Result<Self, DbErr> {
        let options = PgConnectOptions::from_str(database_url)
            .map_err(|err| DbErr::Conn(RuntimeErr::SqlxError(Arc::new(err))))?
            // The monitor logs its own failures. A SQL line every interval per replica is noise.
            .disable_statement_logging();
        Ok(Self {
            options,
            connection: Mutex::new(None),
        })
    }
}

/// The port returns only `Error`. The deadline is the monitor's own `timeout(ping_timeout)`
/// around each ping: it covers the connect and the `SELECT 1`, so a hung database always logs
/// `kind="timeout"`. A refused connection or a failed DNS lookup is not retried: it gives
/// `kind="error"` with the real cause.
#[async_trait::async_trait]
impl DatabasePing for PgDatabasePing {
    async fn ping(&self) -> Result<(), PingFailure> {
        let mut slot = self.connection.lock().await;
        // If the kept connection fails (the server can close an idle one), it is dropped here
        // and the ping tries one new connection before it reports a failure.
        if let Some(mut connection) = slot.take()
            && select_one(&mut connection).await.is_ok()
        {
            *slot = Some(connection);
            return Ok(());
        }
        let mut connection = PgConnection::connect_with(&self.options).await.map_err(|err| PingFailure::Error(err.to_string()))?;
        select_one(&mut connection).await.map_err(|err| PingFailure::Error(err.to_string()))?;
        *slot = Some(connection);
        Ok(())
    }
}

async fn select_one(connection: &mut PgConnection) -> Result<(), sea_orm::sqlx::Error> {
    sea_orm::sqlx::query("SELECT 1").execute(connection).await.map(|_| ())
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
        let ping = PgDatabasePing::connect_lazy(URL).expect("lazy");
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
        let ping = Arc::new(PgDatabasePing::connect_lazy(URL).expect("lazy"));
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
        // Port 1 refuses the connection at once. The monitor has no pool that retries, so the
        // log names the real cause, not a timeout (PR 645).
        assert!(not_serving.iter().any(|l| l.contains("kind=\"error\"") && l.contains("refused")), "{text}");
        assert!(!text.contains("hunter2") && !text.contains("postgres://"), "{text}");
    }
}
