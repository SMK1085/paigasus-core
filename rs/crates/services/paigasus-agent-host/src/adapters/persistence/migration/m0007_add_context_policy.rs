// SPDX-License-Identifier: Apache-2.0

//! m0007 — add the context policy of an agent and the cache-write tokens of a run (SMA-883).
//!
//! `agent.prompt_cache` is `off`, `5m` or `1h`. `agent.overhead_budget_tokens` is the token budget
//! for the instructions, the tools and the memory text of the run start. Both have a default, so an
//! existing row keeps working.
//! `run.cache_creation_input_tokens` is nullable, like the other token columns of `run`: a failed
//! run does not know its usage.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 3] = [
    "ALTER TABLE agent
        ADD COLUMN prompt_cache text NOT NULL DEFAULT '5m',
        ADD CONSTRAINT agent_prompt_cache_check CHECK (prompt_cache IN ('off', '5m', '1h'))",
    "ALTER TABLE agent
        ADD COLUMN overhead_budget_tokens integer NOT NULL DEFAULT 16000,
        ADD CONSTRAINT agent_overhead_budget_tokens_check CHECK (overhead_budget_tokens BETWEEN 1 AND 200000)",
    "ALTER TABLE run ADD COLUMN cache_creation_input_tokens bigint",
];

/// The statements of `down`, in order. Dropping a column drops its check constraint.
const DOWN: [&str; 3] = [
    "ALTER TABLE run DROP COLUMN cache_creation_input_tokens",
    "ALTER TABLE agent DROP COLUMN overhead_budget_tokens",
    "ALTER TABLE agent DROP COLUMN prompt_cache",
];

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
