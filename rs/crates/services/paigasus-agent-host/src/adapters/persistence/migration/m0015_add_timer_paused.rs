// SPDX-License-Identifier: Apache-2.0

//! m0015 — the `paused` status of a timer (the agent timers issue).
//!
//! A timer can now be `paused`. A live timer is `active` or `paused`. The migration replaces the
//! status CHECK `timer_status_check` with `timer_status_words`, which lists the five words. It
//! replaces the index `timer_inbox_active` with `timer_inbox_live`, and it adds the partial index
//! `timer_inbox_agent_listed` for the list of the agent timers of an inbox. The index
//! `timer_due` stays: it holds only `active` timers, so a `paused` timer never falls due.
//!
//! `down` moves every `paused` row to `cancelled`, because the old CHECK does not know `paused`.
//! It restores the old CHECK under the name `timer_status_check`, so that a second `up` finds it.
//! The README block for an operator is `#### m0015: the paused timer status`.
//! The egress-proxy sidecar waits for this migration
//! (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 5] = [
    "ALTER TABLE timer DROP CONSTRAINT timer_status_check",
    "ALTER TABLE timer ADD CONSTRAINT timer_status_words CHECK (status IN ('active', 'paused', 'done', 'cancelled', 'failed'))",
    "DROP INDEX timer_inbox_active",
    "CREATE INDEX timer_inbox_live ON timer (inbox_id) WHERE status IN ('active', 'paused')",
    "CREATE INDEX timer_inbox_agent_listed ON timer (inbox_id, created_at DESC, id DESC) WHERE origin = 'agent' AND status IN ('active', 'paused', 'failed')",
];

/// The statements of `down`, in order. The update comes first, so that the old CHECK accepts
/// every row.
const DOWN: [&str; 6] = [
    "UPDATE timer SET status = 'cancelled', updated_at = now() WHERE status = 'paused'",
    "DROP INDEX timer_inbox_agent_listed",
    "DROP INDEX timer_inbox_live",
    "CREATE INDEX timer_inbox_active ON timer (inbox_id) WHERE status = 'active'",
    "ALTER TABLE timer DROP CONSTRAINT timer_status_words",
    "ALTER TABLE timer ADD CONSTRAINT timer_status_check CHECK (status IN ('active', 'done', 'cancelled', 'failed'))",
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
