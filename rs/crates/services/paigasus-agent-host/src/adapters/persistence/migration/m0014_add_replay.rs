// SPDX-License-Identifier: Apache-2.0

//! m0014 — the dead reason and the replay facts of an inbox event (SMA-799).
//!
//! `inbox_event.dead_reason` says why an event is `dead`: `max_attempts` (a claim moved it) or
//! `screened` (the screen flagged it). The column is nullable. NULL means "unknown", and it is
//! the value of every old dead row that has no usable `last_error`. `replay_count`,
//! `replayed_at` and `replayed_by` record the replays of an event. The migration also adds the
//! indexes for the lists of events and runs of an inbox.
//!
//! The backfill runs before the CHECK that ties `dead_reason` to the status `dead`. A row with
//! the error `rolled back` (the m0013 rollback block) or with no error gets NULL.
//! The egress-proxy sidecar waits for this migration
//! (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order. The backfill is before the table CHECK on purpose.
const UP: [&str; 8] = [
    "ALTER TABLE inbox_event
        ADD COLUMN dead_reason text CONSTRAINT inbox_event_dead_reason_words CHECK (dead_reason IN ('max_attempts', 'screened')),
        ADD COLUMN replay_count integer NOT NULL DEFAULT 0,
        ADD COLUMN replayed_at timestamptz,
        ADD COLUMN replayed_by text",
    "UPDATE inbox_event SET dead_reason = CASE
            WHEN last_error LIKE 'screened: %' THEN 'screened'
            WHEN last_error IS NULL OR last_error = 'rolled back' THEN NULL
            ELSE 'max_attempts'
        END
        WHERE status = 'dead'",
    "ALTER TABLE inbox_event ADD CONSTRAINT inbox_event_dead_reason_status CHECK (dead_reason IS NULL OR status = 'dead')",
    "CREATE INDEX inbox_event_by_status ON inbox_event (inbox_id, status, received_at DESC, id DESC)",
    "CREATE INDEX inbox_event_by_time ON inbox_event (inbox_id, received_at DESC, id DESC)",
    "CREATE INDEX inbox_event_dead ON inbox_event (inbox_id) WHERE status = 'dead'",
    "CREATE INDEX run_by_time ON run (inbox_id, started_at DESC, id DESC)",
    "CREATE INDEX run_event_by_event ON run_event (event_id)",
];

/// The statements of `down`, in order. The README block (`#### m0014: the dead reason and the
/// replay facts`) holds the same statements for an operator.
const DOWN: [&str; 7] = [
    "DROP INDEX run_event_by_event",
    "DROP INDEX run_by_time",
    "DROP INDEX inbox_event_dead",
    "DROP INDEX inbox_event_by_time",
    "DROP INDEX inbox_event_by_status",
    "ALTER TABLE inbox_event DROP CONSTRAINT inbox_event_dead_reason_status",
    "ALTER TABLE inbox_event DROP COLUMN dead_reason, DROP COLUMN replay_count, DROP COLUMN replayed_at, DROP COLUMN replayed_by",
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
