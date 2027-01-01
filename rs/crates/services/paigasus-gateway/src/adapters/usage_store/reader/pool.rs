// SPDX-License-Identifier: Apache-2.0

//! The read pool of the usage store (SMA-1156): at most [`READ_CONNECTIONS`] sessions that cannot
//! write. It is apart from the connection of the writer, so a slow report never stops a write.
//!
//! The network or the server can end a connection that waits in the pool at any time. So the pool
//! checks each one, with a time limit, before it gives it out, and opens a new one in place of a
//! dead one in the same call. A read does not fail for that reason.

use std::time::Duration;

use sea_orm::sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sea_orm::sqlx::{AssertSqlSafe, ConnectOptions as _, Connection as _};

/// The most read connections of one replica.
pub const READ_CONNECTIONS: u32 = 4;

/// The longest time of one statement of a read. The server stops it.
pub const READ_STATEMENT_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest wait for a connection, with the connect.
pub const READ_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);

/// The longest wait for the answer of a connection that was idle. A live server answers in
/// milliseconds. It is below [`READ_ACQUIRE_TIMEOUT`], so a new connection still has time.
const PROBE_LIMIT: Duration = Duration::from_secs(1);

/// An older connection is not used again, so that a change of the address of the server reaches the
/// reader.
const LIFETIME_LIMIT: Duration = Duration::from_secs(30 * 60);

/// A connection that goes back to the pool can still wait for the statement of a read that the
/// caller dropped. The server ends that statement after its timeout. This is the time on top.
const RELEASE_MARGIN: Duration = Duration::from_secs(2);

/// The server ends a session that stays this long in a transaction. A read needs milliseconds
/// between two of its statements. Without it, a session whose network path dropped keeps its
/// snapshot and its locks, so no partition of the usage tables can be dropped.
const IDLE_IN_TRANSACTION_LIMIT: &str = "10s";

/// The server ends a session that is idle this long. It is above the idle limit of the pool, so
/// the reader does not use a session that the server ended.
const IDLE_SESSION_LIMIT: &str = "120s";

/// The server checks the TCP path of a session: a first probe after 30 s of silence, then each
/// 10 s, and 3 lost probes end it. Data that the client does not acknowledge in 15 s also ends it.
const TCP_CHECKS: &str = "SET tcp_keepalives_idle = 30; SET tcp_keepalives_interval = 10; SET tcp_keepalives_count = 3; \
    SET tcp_user_timeout = '15s'";

/// Makes the pool. It opens no connection.
pub(super) fn read_pool(options: PgConnectOptions, statement_timeout: Duration, idle_limit: Duration) -> PgPool {
    let session = format!(
        "SET TIME ZONE 'UTC'; SET default_transaction_read_only = on; SET application_name = 'paigasus-gateway-usage-read'; \
         SET statement_timeout = '{}ms'; SET idle_in_transaction_session_timeout = '{IDLE_IN_TRANSACTION_LIMIT}'; \
         SET idle_session_timeout = '{IDLE_SESSION_LIMIT}'; {TCP_CHECKS}",
        statement_timeout.as_millis()
    );
    let release_limit = statement_timeout + RELEASE_MARGIN;
    PgPoolOptions::new()
        .max_connections(READ_CONNECTIONS)
        .min_connections(0)
        .acquire_timeout(READ_ACQUIRE_TIMEOUT)
        // No background task of sqlx: it puts an idle connection back as new, so the idle time of
        // a connection is then never long. `before_acquire` ends old connections.
        .idle_timeout(None)
        .max_lifetime(None)
        // The ping of sqlx has no time limit of its own. `before_acquire` does the check.
        .test_before_acquire(false)
        .after_connect(move |connection, _| {
            // The text holds no value from outside the gateway.
            let session = AssertSqlSafe(session.clone());
            Box::pin(async move {
                // sqlx logs this error. So it must not hold a message of the server.
                sea_orm::sqlx::raw_sql(session)
                    .execute(connection)
                    .await
                    .map_err(|_| sea_orm::sqlx::Error::Protocol("the session of the read connection was not set".to_owned()))?;
                Ok(())
            })
        })
        .before_acquire(move |connection, meta| {
            Box::pin(async move {
                if meta.idle_for >= idle_limit || meta.age >= LIFETIME_LIMIT {
                    return Ok(false);
                }
                let alive = matches!(tokio::time::timeout(PROBE_LIMIT, connection.ping()).await, Ok(Ok(())));
                if !alive {
                    tracing::info!("an idle read connection to the usage store was lost; the reader opens a new one");
                }
                Ok(alive)
            })
        })
        // The connection of a dropped read waits here until the server ended its statement, so the
        // server never has more than the sessions of the pool. A connection with no answer closes.
        .after_release(move |connection, _| Box::pin(async move { Ok(matches!(tokio::time::timeout(release_limit, connection.ping()).await, Ok(Ok(())))) }))
        // A statement log could hold a filter value.
        .connect_lazy_with(options.disable_statement_logging())
}
