// SPDX-License-Identifier: Apache-2.0

//! m0008 — add the compaction policy of an agent, the compaction guard of a thread and the cover
//! of a `compacted` session event (SMA-884).
//!
//! `agent.compaction` is `summarize`, `rotate` or `off`. `agent.compact_at_tokens` is empty or
//! above zero. It has no upper limit, because the limit depends on the model, and `off` or a model
//! without limits sets none. `agent.summary_max_tokens` has no upper limit for the same reason.
//! The agent columns have a default, so an existing row keeps working.
//! `thread.compaction_failures` counts the failed compactions in a row. `thread.compacted_at_tokens`
//! is the context size at the last compaction.
//! `session_event.covers_through_sequence` is set for a `compacted` event and for no other event.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 6] = [
    "ALTER TABLE agent
        ADD COLUMN compaction text NOT NULL DEFAULT 'summarize',
        ADD CONSTRAINT agent_compaction_check CHECK (compaction IN ('summarize', 'rotate', 'off'))",
    "ALTER TABLE agent
        ADD COLUMN compact_at_tokens bigint,
        ADD CONSTRAINT agent_compact_at_tokens_check CHECK (compact_at_tokens IS NULL OR compact_at_tokens > 0)",
    "ALTER TABLE agent
        ADD COLUMN verbatim_runs integer NOT NULL DEFAULT 2,
        ADD CONSTRAINT agent_verbatim_runs_check CHECK (verbatim_runs BETWEEN 0 AND 10),
        ADD COLUMN summary_max_tokens bigint NOT NULL DEFAULT 4096,
        ADD CONSTRAINT agent_summary_max_tokens_check CHECK (summary_max_tokens >= 256)",
    "ALTER TABLE thread
        ADD COLUMN compaction_failures integer NOT NULL DEFAULT 0,
        ADD COLUMN compacted_at_tokens integer",
    "ALTER TABLE session_event
        ADD COLUMN covers_through_sequence bigint,
        ADD CONSTRAINT session_event_covers_check CHECK ((kind = 'compacted') = (covers_through_sequence IS NOT NULL))",
    // The index finds the latest `compacted` event of a thread.
    "CREATE INDEX session_event_compacted_idx ON session_event (thread_id, sequence DESC) WHERE kind = 'compacted'",
];

/// The statements of `down`, in order. Dropping a column drops its check constraint.
const DOWN: [&str; 5] = [
    "DROP INDEX session_event_compacted_idx",
    "ALTER TABLE session_event DROP COLUMN covers_through_sequence",
    "ALTER TABLE thread DROP COLUMN compacted_at_tokens, DROP COLUMN compaction_failures",
    "ALTER TABLE agent DROP COLUMN summary_max_tokens, DROP COLUMN verbatim_runs",
    "ALTER TABLE agent DROP COLUMN compact_at_tokens, DROP COLUMN compaction",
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
