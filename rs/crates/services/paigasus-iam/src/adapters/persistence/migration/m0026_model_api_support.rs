// SPDX-License-Identifier: Apache-2.0

//! m0026 - the OpenAI APIs that a model supports (SMA-1029).
//!
//! `model.api_support` holds `chat_completions`, `responses` or `both`. NULL means that nothing
//! is stored, and `effective_api_support` in `paigasus-iam-core` gives the value that applies.
//! So there is no backfill: the rows of an older version need no change, and an older pod can
//! write a model during a rolling update.
//!
//! **Rollback hazard.** The `down` step drops the column. All stored values are lost. An older IAM
//! does not start on a database that holds this migration, so it is not safe to roll IAM back
//! alone. See `docs/ops/RUNBOOK-model-credentials.md`, section 4.6.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0024 and m0025.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            "ALTER TABLE model ADD COLUMN api_support text NULL \
             CONSTRAINT model_api_support_check CHECK (api_support IN ('chat_completions','responses','both'));",
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("ALTER TABLE model DROP COLUMN IF EXISTS api_support;").await?;
        Ok(())
    }
}
