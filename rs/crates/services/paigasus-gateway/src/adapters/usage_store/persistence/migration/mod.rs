// SPDX-License-Identifier: Apache-2.0

//! The migrations of the usage database (SMA-1148). Each migration is additive: an old gateway
//! version must run on the new tables, because the two run at the same time in a rollout.
//!
//! The migrations make the parent tables and their default partitions only. The maintainer makes
//! each month (`maintainer.rs`).

use sea_orm_migration::prelude::*;

mod m0001_create_usage;

/// The migration bookkeeping table. It differs from the default name.
pub const MIGRATION_TABLE: &str = "gateway_usage_migrations";

/// Each table that the migrations make. The background task looks for them after the migration: the
/// migration table says only that a migration ran one time.
pub(crate) const TABLES: [&str; 7] = [
    "usage_record",
    "usage_record_default",
    "usage_hourly",
    "usage_hourly_default",
    "usage_label",
    "usage_loss",
    "usage_loss_batch",
];

/// The migrations of the usage database.
pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m0001_create_usage::Migration)]
    }

    fn migration_table_name() -> DynIden {
        Alias::new(MIGRATION_TABLE).into_iden()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_migrator_uses_its_own_table() {
        assert_eq!(Migrator::migration_table_name().to_string(), MIGRATION_TABLE);
        assert_ne!(MIGRATION_TABLE, "seaql_migrations");
    }
}
