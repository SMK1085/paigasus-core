// SPDX-License-Identifier: Apache-2.0

//! m0010 — add a partial index for the `sending` rows of `outbox_delivery` (SMA-792).
//!
//! The pacing count runs under the channel lock on every claim. Its `sending` branch filters on
//! `channel_id` and `exempt`. The lane index covers every row that is not final, so a large
//! `pending` backlog (for example in an outage) was read on each claim. This index holds only the
//! `sending` rows, which are few.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 1] = ["CREATE INDEX outbox_delivery_sending_idx ON outbox_delivery (channel_id, exempt) WHERE state = 'sending'"];

/// The statements of `down`, in order.
const DOWN: [&str; 1] = ["DROP INDEX outbox_delivery_sending_idx"];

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
