// SPDX-License-Identifier: Apache-2.0

pub mod agent_registry;
pub mod approval_store;
pub mod credential_store;
pub mod delivery_queue;
pub mod delivery_store;
pub mod external_agents;
pub mod inbox_repository;
pub mod lease_store;
pub mod memory;
pub mod migration;
pub mod migration_lock;
pub(crate) mod open_approval;
pub mod operator_store;
pub mod operator_timer_store;
pub mod pending_calls;
pub mod run_commit;
pub mod scheduler;
pub mod session_reader;
pub mod session_store;
pub(crate) mod thread_facts;
pub mod time;
pub(crate) mod timer_rows;
pub mod timer_store;

pub use migration::{MIGRATION_TABLE, Migrator};

#[cfg(test)]
mod tests {
    /// sea-orm has no aws-lc runtime feature. The direct `sqlx` line in Cargo.toml turns on
    /// `tls-rustls-aws-lc-rs`. Without it, `PgSslMode::Prefer` connects in plaintext (SMA-912 G6).
    #[test]
    fn sqlx_is_built_with_tls() {
        assert!(sqlx_core::net::tls::available(), "sqlx has no TLS: the direct sqlx line in Cargo.toml is missing its TLS feature");
    }
}
