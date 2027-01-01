// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the usage records (SMA-1148): the migration, the writer, the partition
//! maintainer, the background task and the reader. The writes are behind the port
//! [`UsageBackend`](crate::domain::usage::UsageBackend), and the reads behind
//! [`UsageReader`](crate::domain::usage_read::UsageReader). A fault of the database never changes an
//! answer of the gateway.

/// The checks of the TCP path of a session, for each connection to the store: a first probe after
/// 30 s of silence, then each 10 s, and 3 lost probes end the session. Data that the client does not
/// acknowledge in 15 s also ends it. `tcp_user_timeout` counts only that data, not the time of a
/// statement, so a long statement is not ended. Without these checks a server with the Linux
/// defaults keeps a dead session for more than 2 hours.
///
/// A macro, because a session text is one constant.
macro_rules! tcp_checks {
    () => {
        "SET tcp_keepalives_idle = 30; SET tcp_keepalives_interval = 10; SET tcp_keepalives_count = 3; SET tcp_user_timeout = '15s'"
    };
}

/// [`tcp_checks`] as a value.
const TCP_CHECKS: &str = tcp_checks!();

pub mod health;
pub mod maintainer;
pub mod migration_lock;
pub mod persistence;
pub mod reader;
mod sql_error;
pub mod task;
pub mod writer;

pub use health::StoreHealth;
pub use maintainer::{TickReport, UsageRetention, tick, tick_at};
pub use migration_lock::{MIGRATION_LOCK_KEY, PARTITION_LOCK_KEY, migrate_under_lock};
pub use persistence::migration::{MIGRATION_TABLE, Migrator};
pub use reader::{PgUsageReader, READ_ACQUIRE_TIMEOUT, READ_CONNECTIONS, READ_STATEMENT_TIMEOUT};
pub use task::{StoreTaskTimes, UsageStoreTask};
pub use writer::{PgUsageWriter, WRITE_LIMIT};

#[cfg(test)]
mod tests {
    /// sea-orm has no aws-lc runtime feature. The direct `sqlx` line in Cargo.toml turns on
    /// `tls-rustls-aws-lc-rs`. Without it, `PgSslMode::Prefer` connects in plaintext (SMA-912 G6).
    #[test]
    fn sqlx_is_built_with_tls() {
        assert!(sqlx_core::net::tls::available(), "sqlx has no TLS: the direct sqlx line in Cargo.toml is missing its TLS feature");
    }
}
