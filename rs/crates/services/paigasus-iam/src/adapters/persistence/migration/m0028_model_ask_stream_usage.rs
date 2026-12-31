// SPDX-License-Identifier: Apache-2.0

//! m0028 - the model setting "ask for usage in chat streams" (SMA-1124).
//!
//! `model.ask_stream_usage` is `false` when nobody set it. The column default gives that value to the
//! rows of an older version, and to the rows that an older pod writes during a rolling update. So
//! there is no backfill. `effective_ask_stream_usage` in `paigasus-iam-core` gives the value that
//! applies.
//!
//! **Rollback hazard.** The `down` step drops the column. All stored values are lost. An older IAM
//! does not start on a database that holds this migration, so it is not safe to roll IAM back
//! alone. See `docs/ops/RUNBOOK-model-credentials.md`, section 4.7.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0024, m0025 and m0026.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("ALTER TABLE model ADD COLUMN ask_stream_usage boolean NOT NULL DEFAULT false;").await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("ALTER TABLE model DROP COLUMN IF EXISTS ask_stream_usage;").await?;
        Ok(())
    }
}
