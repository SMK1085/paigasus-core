// SPDX-License-Identifier: Apache-2.0

//! m0001: the usage records, their hourly sums, the names and the losses (SMA-1148).
//!
//! `usage_record` and `usage_hourly` are partitioned by month, in UTC. Each has a default partition,
//! so that a month with no partition never rejects a record. The maintainer moves those rows when it
//! makes the month.
//!
//! The token sums are `numeric(38,0)`: two large numbers of a vendor overflow a `bigint` sum, and
//! the row then rejects each later record.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 14] = [
    "CREATE TABLE usage_record (
        id uuid NOT NULL,
        occurred_at timestamptz NOT NULL,
        kind text NOT NULL CONSTRAINT usage_record_kind CHECK (kind IN ('model', 'judge', 'mcp', 'agent')),
        parent_id uuid,
        org_id uuid NOT NULL,
        team_id uuid,
        project_id uuid,
        principal_prn text,
        api_key_id uuid,
        endpoint text NOT NULL CONSTRAINT usage_record_endpoint CHECK (endpoint IN ('chat_completions', 'responses', 'messages')),
        stream boolean NOT NULL,
        model_name text NOT NULL,
        model_id uuid,
        model_credential_id uuid,
        credential_generation bigint,
        provider text,
        vendor_model text,
        outcome text NOT NULL CONSTRAINT usage_record_outcome CHECK (outcome IN ('succeeded', 'upstream_error', 'gateway_error', 'cancelled', 'refused')),
        http_status smallint,
        error_code text,
        usage_source text NOT NULL CONSTRAINT usage_record_source CHECK (usage_source IN ('reported', 'estimated', 'none')),
        usage_asked boolean NOT NULL,
        input_tokens bigint,
        output_tokens bigint,
        cache_read_tokens bigint,
        cache_write_tokens bigint,
        price_input numeric(18,6),
        price_output numeric(18,6),
        price_cache_read numeric(18,6),
        price_cache_write numeric(18,6),
        cost_usd numeric(30,12),
        cost_status text NOT NULL CONSTRAINT usage_record_cost_status CHECK (cost_status IN ('priced', 'no_price', 'no_tokens')),
        duration_ms bigint NOT NULL,
        first_byte_ms bigint,
        request_id uuid,
        correlation_id uuid,
        CONSTRAINT usage_record_pkey PRIMARY KEY (id, occurred_at)
    ) PARTITION BY RANGE (occurred_at)",
    "CREATE TABLE usage_record_default PARTITION OF usage_record DEFAULT",
    "CREATE INDEX usage_record_org_time ON usage_record (org_id, occurred_at DESC, id DESC)",
    "CREATE INDEX usage_record_org_team_time ON usage_record (org_id, team_id, occurred_at DESC, id DESC)",
    "CREATE INDEX usage_record_org_project_time ON usage_record (org_id, project_id, occurred_at DESC, id DESC)",
    "CREATE INDEX usage_record_org_key_time ON usage_record (org_id, api_key_id, occurred_at DESC, id DESC)",
    "CREATE INDEX usage_record_org_principal_time ON usage_record (org_id, principal_prn, occurred_at DESC, id DESC)",
    "CREATE INDEX usage_record_org_request ON usage_record (org_id, request_id)",
    "CREATE TABLE usage_hourly (
        hour timestamptz NOT NULL,
        kind text NOT NULL CONSTRAINT usage_hourly_kind CHECK (kind IN ('model', 'judge', 'mcp', 'agent')),
        org_id uuid NOT NULL,
        team_id uuid,
        project_id uuid,
        principal_prn text,
        api_key_id uuid,
        model_name text NOT NULL,
        model_id uuid,
        provider text,
        requests bigint NOT NULL,
        succeeded bigint NOT NULL,
        upstream_error bigint NOT NULL,
        gateway_error bigint NOT NULL,
        cancelled bigint NOT NULL,
        refused bigint NOT NULL,
        estimated_requests bigint NOT NULL,
        priced_requests bigint NOT NULL,
        no_price_requests bigint NOT NULL,
        input_tokens numeric(38,0) NOT NULL,
        output_tokens numeric(38,0) NOT NULL,
        cache_read_tokens numeric(38,0) NOT NULL,
        cache_write_tokens numeric(38,0) NOT NULL,
        cost_usd numeric(38,12) NOT NULL,
        estimated_cost_usd numeric(38,12) NOT NULL,
        CONSTRAINT usage_hourly_key UNIQUE NULLS NOT DISTINCT
            (hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider)
    ) PARTITION BY RANGE (hour)",
    "CREATE TABLE usage_hourly_default PARTITION OF usage_hourly DEFAULT",
    "CREATE INDEX usage_hourly_org_hour ON usage_hourly (org_id, hour)",
    "CREATE TABLE usage_label (
        org_id uuid NOT NULL,
        kind text NOT NULL CONSTRAINT usage_label_kind CHECK (kind IN ('team', 'project', 'service_account', 'api_key')),
        id text NOT NULL,
        name text NOT NULL,
        seen_at timestamptz NOT NULL,
        CONSTRAINT usage_label_pkey PRIMARY KEY (org_id, kind, id)
    )",
    // `reason` has no CHECK, because a later export adds reasons.
    "CREATE TABLE usage_loss (
        org_id uuid NOT NULL,
        hour timestamptz NOT NULL,
        sink text NOT NULL CONSTRAINT usage_loss_sink CHECK (sink IN ('store', 'langfuse')),
        reason text NOT NULL,
        records bigint NOT NULL,
        CONSTRAINT usage_loss_pkey PRIMARY KEY (org_id, hour, sink, reason)
    )",
    // The loss batches that are in `usage_loss`, so that a batch counts one time. It holds no
    // organization. The maintainer removes old rows.
    "CREATE TABLE usage_loss_batch (
        id uuid NOT NULL,
        written_at timestamptz NOT NULL DEFAULT now(),
        CONSTRAINT usage_loss_batch_pkey PRIMARY KEY (id)
    )",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for statement in UP {
            manager.get_connection().execute_unprepared(statement).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["usage_loss_batch", "usage_loss", "usage_label", "usage_hourly", "usage_record"] {
            manager.get_connection().execute_unprepared(&format!("DROP TABLE IF EXISTS {table}")).await?;
        }
        Ok(())
    }
}
