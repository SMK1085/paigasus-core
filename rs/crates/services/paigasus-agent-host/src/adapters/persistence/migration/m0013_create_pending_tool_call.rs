// SPDX-License-Identifier: Apache-2.0

//! m0013 — create `pending_tool_call` for deferred tool call approvals.
//!
//! A row is one tool call that waits for a human decision. The row holds the redacted display
//! copy, the hash of the raw arguments and the nonce of the approval token. It holds no token
//! and no raw arguments. The migration also adds `timer.deferral_id` (the expiry timer of a
//! call), `inbox_event.parked_on` (an event that waits for a deferred thread) and it lets a run
//! report the status `deferred`. The state, decision and outcome words equal the `as_str` words
//! of `PendingToolCallState`, `Decision` and `ResolutionOutcome` in `paigasus-agent-host-core`.
//! The egress-proxy sidecar waits for this migration
//! (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 9] = [
    "CREATE TABLE pending_tool_call (
        id uuid PRIMARY KEY,
        inbox_id uuid NOT NULL REFERENCES inbox (id),
        thread_id uuid NOT NULL,
        run_id uuid NOT NULL,
        deferral_id text NOT NULL CHECK (char_length(deferral_id) BETWEEN 1 AND 64),
        call_id text NOT NULL CHECK (char_length(call_id) BETWEEN 1 AND 256),
        tool text NOT NULL,
        handoff_path text[] NOT NULL,
        prompt text NOT NULL,
        display_args text NOT NULL,
        display_truncated boolean NOT NULL,
        args_hash bytea NOT NULL CHECK (octet_length(args_hash) = 32),
        token_nonce bytea NOT NULL CHECK (octet_length(token_nonce) = 16),
        state text NOT NULL CHECK (state IN ('open', 'decided', 'expired', 'superseded', 'executing', 'resolved')),
        decision text CHECK (decision IN ('approve', 'deny')),
        outcome text CHECK (outcome IN ('executed', 'denied', 'expired', 'superseded', 'outcome_unknown', 'refused', 'abandoned')),
        expires_at timestamptz NOT NULL CHECK (isfinite(expires_at) AND expires_at = date_trunc('second', expires_at)),
        decided_at timestamptz,
        decided_by text,
        executing_run_id uuid,
        executing_at timestamptz,
        resolved_run_id uuid,
        resolved_at timestamptz,
        created_at timestamptz NOT NULL DEFAULT now(),
        UNIQUE (inbox_id, deferral_id),
        FOREIGN KEY (thread_id, inbox_id) REFERENCES thread (id, inbox_id),
        FOREIGN KEY (run_id, inbox_id) REFERENCES run (id, inbox_id),
        CHECK ((state = 'resolved') = (outcome IS NOT NULL)),
        CHECK ((decision IS NULL) = (decided_by IS NULL)),
        CHECK ((decision IS NOT NULL) <= (decided_at IS NOT NULL)),
        CHECK ((state = 'decided') <= (decision IS NOT NULL)),
        CHECK (state <> 'executing' OR (coalesce(decision = 'approve', false) AND executing_run_id IS NOT NULL))
    )",
    "CREATE INDEX pending_tool_call_live ON pending_tool_call (thread_id) WHERE state <> 'resolved'",
    "CREATE INDEX pending_tool_call_open_inbox ON pending_tool_call (inbox_id) WHERE state = 'open'",
    "CREATE INDEX pending_tool_call_open_age ON pending_tool_call (created_at) WHERE state = 'open'",
    "CREATE INDEX pending_tool_call_outcome_unknown ON pending_tool_call (thread_id) WHERE state = 'resolved' AND outcome = 'outcome_unknown'",
    "ALTER TABLE timer ADD COLUMN deferral_id text,
        ADD CONSTRAINT timer_deferral_id_check CHECK (deferral_id IS NULL OR (origin = 'system' AND kind = 'follow_up'))",
    "CREATE INDEX timer_deferral_active ON timer (inbox_id, deferral_id) WHERE deferral_id IS NOT NULL AND status = 'active'",
    "ALTER TABLE inbox_event ADD COLUMN parked_on uuid",
    "CREATE INDEX inbox_event_parked ON inbox_event (inbox_id, parked_on) WHERE parked_on IS NOT NULL AND status = 'pending'",
];

/// The report check of a run, with the status `deferred`. It replaces the check of m0009.
const UP_REPORT: [&str; 2] = [
    "ALTER TABLE run DROP CONSTRAINT run_report_check",
    "ALTER TABLE run ADD CONSTRAINT run_report_check CHECK (report IS NULL OR (report IN ('message', 'silent') AND status IN ('completed', 'stopped', 'deferred')))",
];

/// The statements of `down`, in order. It does less than the README block: it does not close a
/// thread, unpark an event or cancel a timer, because only tests call it. Operators use the
/// README block (`#### m0013: pending tool calls`). A report of a deferred run must go first, because the
/// check of m0009 does not allow it.
const DOWN: [&str; 8] = [
    "UPDATE run SET report = NULL WHERE status = 'deferred'",
    "ALTER TABLE run DROP CONSTRAINT run_report_check",
    "ALTER TABLE run ADD CONSTRAINT run_report_check CHECK (report IS NULL OR (report IN ('message', 'silent') AND status IN ('completed', 'stopped')))",
    "DROP INDEX inbox_event_parked",
    "ALTER TABLE inbox_event DROP COLUMN parked_on",
    "DROP INDEX timer_deferral_active",
    "ALTER TABLE timer DROP COLUMN deferral_id",
    "DROP TABLE pending_tool_call",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for sql in UP.into_iter().chain(UP_REPORT) {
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
