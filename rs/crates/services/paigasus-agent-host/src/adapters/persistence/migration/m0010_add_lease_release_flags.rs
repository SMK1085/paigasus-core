// SPDX-License-Identifier: Apache-2.0

//! m0010 — add the release flags of the inbox lease (SMA-910).
//!
//! `inbox_lease.released` is true when the holder gave the lease back. `inbox_lease.taken_over` is
//! true when a new holder took the lease while the old lease was still unreleased and expired.
//! Both flags tell a takeover from a normal hand-over. The default of `released` is `true`: a
//! lease that was released before the deploy must not count as a takeover. The default of
//! `taken_over` is `false` for the same reason.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 1] = ["ALTER TABLE inbox_lease
        ADD COLUMN released boolean NOT NULL DEFAULT true,
        ADD COLUMN taken_over boolean NOT NULL DEFAULT false"];

/// The statements of `down`, in order.
const DOWN: [&str; 1] = ["ALTER TABLE inbox_lease DROP COLUMN taken_over, DROP COLUMN released"];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for sql in UP {
            manager.get_connection().execute_unprepared(sql).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for sql in DOWN {
            manager.get_connection().execute_unprepared(sql).await?;
        }
        Ok(())
    }
}
