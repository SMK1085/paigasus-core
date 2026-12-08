// SPDX-License-Identifier: Apache-2.0

//! m0009 — create the outbox: the delivery settings of a principal, its delivery channels, the
//! outbox messages and their deliveries, and add `run.report` (SMA-792 spec §5.14).
//!
//! `outbox_message.seq` is a global identity and gives the send order. `outbox_delivery.channel_id`
//! is set to NULL when a channel is deleted, so the delivery row stays. `delivery_channel.fault_until`
//! and `fault_count` hold the back-off of a faulty channel (spec §5.5). `outbox_delivery.claim_seq`
//! is the claim token of the record guard: each claim raises it, and no other write lowers it (a
//! redrive resets `attempts`, not `claim_seq`). `run.report` is `message` or `silent`, and only a
//! `completed` or `stopped` run has one.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 9] = [
    "CREATE TABLE delivery_settings (
        org_id uuid NOT NULL,
        principal_id uuid NOT NULL,
        time_zone text NOT NULL DEFAULT 'UTC',
        quiet_start time,
        quiet_end time,
        updated_at timestamptz NOT NULL DEFAULT now(),
        updated_by text NOT NULL,
        PRIMARY KEY (org_id, principal_id),
        CONSTRAINT delivery_settings_quiet_check CHECK ((quiet_start IS NULL) = (quiet_end IS NULL))
    )",
    "CREATE TABLE delivery_channel (
        id uuid PRIMARY KEY,
        org_id uuid NOT NULL,
        principal_id uuid NOT NULL,
        kind text NOT NULL CONSTRAINT delivery_channel_kind_check CHECK (kind IN ('webhook', 'email')),
        target text NOT NULL,
        enabled boolean NOT NULL DEFAULT true,
        rate_limit_per_hour integer NOT NULL DEFAULT 10 CONSTRAINT delivery_channel_rate_check CHECK (rate_limit_per_hour BETWEEN 1 AND 120),
        secret_ciphertext bytea,
        secret_key_id text,
        previous_secret_ciphertext bytea,
        previous_secret_expires_at timestamptz,
        paced_until timestamptz,
        fault_until timestamptz,
        fault_count integer NOT NULL DEFAULT 0,
        created_at timestamptz NOT NULL DEFAULT now(),
        updated_at timestamptz NOT NULL DEFAULT now(),
        updated_by text NOT NULL,
        CONSTRAINT delivery_channel_one_per_kind UNIQUE (org_id, principal_id, kind),
        CONSTRAINT delivery_channel_secret_check CHECK ((kind = 'webhook') = (secret_ciphertext IS NOT NULL)),
        FOREIGN KEY (org_id, principal_id) REFERENCES delivery_settings (org_id, principal_id)
    )",
    "CREATE INDEX delivery_channel_principal_idx ON delivery_channel (org_id, principal_id) WHERE enabled",
    "CREATE TABLE outbox_message (
        id uuid PRIMARY KEY,
        seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
        org_id uuid NOT NULL,
        inbox_id uuid NOT NULL REFERENCES inbox (id),
        thread_id uuid NOT NULL,
        run_id uuid NOT NULL REFERENCES run (id),
        principal_id uuid NOT NULL,
        kind text NOT NULL CONSTRAINT outbox_message_kind_check CHECK (kind IN ('message', 'approval_request')),
        subject text,
        body text NOT NULL,
        payload jsonb NOT NULL,
        pacing_exempt boolean NOT NULL,
        created_at timestamptz NOT NULL DEFAULT now(),
        CONSTRAINT outbox_message_exempt_check CHECK (kind <> 'message' OR NOT pacing_exempt)
    )",
    "CREATE TABLE outbox_delivery (
        id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
        message_id uuid NOT NULL REFERENCES outbox_message (id),
        channel_id uuid REFERENCES delivery_channel (id) ON DELETE SET NULL,
        inbox_id uuid NOT NULL,
        exempt boolean NOT NULL,
        seq bigint NOT NULL,
        state text NOT NULL DEFAULT 'pending'
            CONSTRAINT outbox_delivery_state_check CHECK (state IN ('pending', 'sending', 'sent', 'dead', 'digested')),
        attempts integer NOT NULL DEFAULT 0,
        claim_seq bigint NOT NULL DEFAULT 0,
        not_before timestamptz NOT NULL DEFAULT now(),
        claim_expires_at timestamptz,
        sent_at timestamptz,
        digest_id uuid,
        held boolean NOT NULL DEFAULT false,
        redriven_at timestamptz,
        last_error text,
        provider_id text,
        CONSTRAINT outbox_delivery_claim_check CHECK ((state = 'sending') = (claim_expires_at IS NOT NULL)),
        UNIQUE (message_id, channel_id)
    )",
    "CREATE INDEX outbox_delivery_lane_idx ON outbox_delivery (channel_id, inbox_id, exempt, seq) WHERE state NOT IN ('sent', 'dead', 'digested')",
    "CREATE INDEX outbox_delivery_ready_idx ON outbox_delivery (not_before) WHERE state = 'pending'",
    "CREATE INDEX outbox_delivery_sent_idx ON outbox_delivery (channel_id, exempt, sent_at) WHERE state = 'sent'",
    "CREATE INDEX outbox_delivery_dead_idx ON outbox_delivery (channel_id, id) WHERE state = 'dead'",
];

/// The report column is a separate statement list so that the order of `UP` stays readable.
const UP_RUN: &str = "ALTER TABLE run ADD COLUMN report text,
    ADD CONSTRAINT run_report_check CHECK (report IS NULL OR (report IN ('message', 'silent') AND status IN ('completed', 'stopped')))";

/// The statements of `down`, in order. Dropping a column drops its check constraint.
const DOWN: [&str; 5] = [
    "ALTER TABLE run DROP COLUMN report",
    "DROP TABLE outbox_delivery",
    "DROP TABLE outbox_message",
    "DROP TABLE delivery_channel",
    "DROP TABLE delivery_settings",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for sql in UP.into_iter().chain([UP_RUN]) {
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
