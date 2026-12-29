// SPDX-License-Identifier: Apache-2.0

//! m0016 — the external agents (SMA-1039, spec part 1, sections 5.2, 5.5 and 5.6).
//!
//! `agent` gets the column `kind`. Every existing row becomes `hosted` and keeps each value. An
//! external row has no model, no instructions, no tools and no egress domains: the check
//! `agent_external_is_empty` holds it. The label of an external agent is its `name`. The index
//! `agent_external_label_active` makes it unique among the active external agents of an org with no
//! regard to case. The index `agent_org_name_active` of m0006 stays, so a name is also unique among
//! the agents of the two kinds.
//!
//! `agent_external` holds the values that only an external agent has. `agent_observation` holds what
//! the gateway observed, one row for each external agent. `agent_change` is the change record. Its
//! column `seq` gives the order of the rows: a time can repeat.
//!
//! **Temporary, see part 2, 5.2:** `inbox` gets the constant column `agent_kind` and the foreign key
//! `inbox_hosted_agent_fk`, so an inbox of an external agent cannot exist. The worker has no run
//! kind for an external agent. The issue that builds the inbox path of an external agent removes the
//! column, its check and the key.
//!
//! `down` deletes every external agent with its change record. The README block for an operator is
//! `#### m0016: the external agents`. The egress-proxy sidecar waits for this migration
//! (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 8] = [
    // An old replica can still run. Its lease poll locks `inbox`, then `agent`, in one statement. This
    // migration takes the two locks in the same order before it changes a table, so the two cannot
    // wait on each other.
    "LOCK TABLE inbox, agent IN ACCESS EXCLUSIVE MODE",
    // The default is a constant, so Postgres rewrites no row.
    "ALTER TABLE agent
        ADD COLUMN kind text NOT NULL DEFAULT 'hosted',
        ADD CONSTRAINT agent_kind_words CHECK (kind IN ('hosted', 'external')),
        ADD CONSTRAINT agent_external_is_empty CHECK (kind <> 'external' OR (model = '' AND instructions = '' AND tools = '{}' AND egress_domains = '{}')),
        ADD CONSTRAINT agent_org_id_kind UNIQUE (org_id, id, kind)",
    "CREATE UNIQUE INDEX agent_external_label_active ON agent (org_id, lower(name)) WHERE kind = 'external' AND archived_at IS NULL",
    "CREATE TABLE agent_external (
        org_id uuid NOT NULL,
        agent_id uuid NOT NULL,
        agent_kind text NOT NULL DEFAULT 'external' CONSTRAINT agent_external_kind CHECK (agent_kind = 'external'),
        description text NOT NULL CHECK (char_length(description) <= 512),
        url text NOT NULL CHECK (octet_length(url) BETWEEN 1 AND 2048),
        protocol text NOT NULL CONSTRAINT agent_external_protocol_words CHECK (protocol IN ('ag_ui')),
        protocol_version text NOT NULL DEFAULT '',
        enabled boolean NOT NULL DEFAULT true,
        entry_paths text[] NOT NULL DEFAULT '{}' CHECK (entry_paths <@ ARRAY['interactive', 'agent_call', 'inbox']),
        allow_system_messages boolean NOT NULL DEFAULT false,
        health_path text CHECK (octet_length(health_path) BETWEEN 1 AND 256),
        route_generation bigint NOT NULL DEFAULT 1,
        PRIMARY KEY (org_id, agent_id),
        CONSTRAINT agent_external_agent_fk FOREIGN KEY (org_id, agent_id, agent_kind) REFERENCES agent (org_id, id, kind)
    )",
    "CREATE TABLE agent_observation (
        org_id uuid NOT NULL,
        agent_id uuid NOT NULL,
        reachability text NOT NULL DEFAULT 'not_checked' CHECK (reachability IN ('not_checked', 'reachable', 'not_reachable')),
        reachability_reason text NOT NULL DEFAULT '',
        last_check_at timestamptz,
        last_success_at timestamptz,
        PRIMARY KEY (org_id, agent_id),
        CONSTRAINT agent_observation_agent_fk FOREIGN KEY (org_id, agent_id) REFERENCES agent_external (org_id, agent_id)
    )",
    "CREATE TABLE agent_change (
        id uuid NOT NULL DEFAULT gen_random_uuid(),
        seq bigint GENERATED ALWAYS AS IDENTITY,
        org_id uuid NOT NULL,
        agent_id uuid NOT NULL,
        created_at timestamptz NOT NULL DEFAULT now(),
        action text NOT NULL,
        caller_principal_id uuid NOT NULL,
        credential_type text NOT NULL CHECK (credential_type IN ('api_key', 'oidc')),
        api_key_id text,
        version bigint NOT NULL,
        changed_fields text[] NOT NULL DEFAULT '{}',
        old_origin text,
        old_url_sha256 text,
        new_origin text,
        new_url_sha256 text,
        PRIMARY KEY (id),
        CONSTRAINT agent_change_key_id CHECK ((credential_type = 'api_key') = (api_key_id IS NOT NULL)),
        CONSTRAINT agent_change_agent_fk FOREIGN KEY (org_id, agent_id) REFERENCES agent_external (org_id, agent_id)
    )",
    "CREATE UNIQUE INDEX agent_change_by_agent ON agent_change (org_id, agent_id, seq DESC)",
    // Temporary, see part 2, 5.2.
    "ALTER TABLE inbox
        ADD COLUMN agent_kind text NOT NULL DEFAULT 'hosted' CONSTRAINT inbox_agent_kind_hosted CHECK (agent_kind = 'hosted'),
        ADD CONSTRAINT inbox_hosted_agent_fk FOREIGN KEY (org_id, agent_id, agent_kind) REFERENCES agent (org_id, id, kind)",
];

/// The statements of `down`, in order. The keys go before the constraint that they name, and the
/// external rows go before the column that marks them.
const DOWN: [&str; 7] = [
    "ALTER TABLE inbox DROP CONSTRAINT inbox_hosted_agent_fk, DROP COLUMN agent_kind",
    "DROP TABLE agent_change",
    "DROP TABLE agent_observation",
    "DROP TABLE agent_external",
    "DELETE FROM agent WHERE kind = 'external'",
    "DROP INDEX agent_external_label_active",
    "ALTER TABLE agent DROP CONSTRAINT agent_org_id_kind, DROP CONSTRAINT agent_external_is_empty, DROP CONSTRAINT agent_kind_words, DROP COLUMN kind",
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
