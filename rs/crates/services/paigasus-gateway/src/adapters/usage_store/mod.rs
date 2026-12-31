// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the usage records (SMA-1148): the migration, the writer, the partition
//! maintainer and the background task. The store is behind the port
//! [`UsageBackend`](crate::domain::usage::UsageBackend). A fault of the database never changes an
//! answer of the gateway.

pub mod health;
pub mod maintainer;
pub mod migration_lock;
pub mod persistence;
mod sql_error;
pub mod task;
pub mod writer;

pub use health::StoreHealth;
pub use maintainer::{TickReport, UsageRetention, tick, tick_at};
pub use migration_lock::{MIGRATION_LOCK_KEY, PARTITION_LOCK_KEY, migrate_under_lock};
pub use persistence::migration::{MIGRATION_TABLE, Migrator};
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
