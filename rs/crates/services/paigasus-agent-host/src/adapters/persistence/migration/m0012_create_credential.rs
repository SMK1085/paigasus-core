// SPDX-License-Identifier: Apache-2.0

//! m0012 — create the credential vault and add `agent.egress_domains` (SMA-919).
//!
//! `credential` holds a sealed credential of a principal and the columns that an API answer shows.
//! `sealed` is the blob of the egress-proxy sidecar; the agent host never holds its key.
//! `generation` goes up by one at each new secret. A state change does not change it.
//! `credential_token` holds the sealed access token of an OAuth credential. A new secret deletes
//! the token row, and a delete of the credential deletes it too. The egress-proxy sidecar waits
//! for this migration (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order.
const UP: [&str; 4] = [
    "CREATE TABLE credential (
        id uuid PRIMARY KEY,
        org_id uuid NOT NULL,
        principal_id uuid NOT NULL,
        name text NOT NULL,
        kind text NOT NULL CHECK (kind IN ('static_header', 'basic', 'oauth_refresh', 'oauth_client_credentials')),
        generation bigint NOT NULL CHECK (generation >= 1),
        hosts text[] NOT NULL,
        allow_wildcard boolean NOT NULL,
        token_url text,
        scopes text[] NOT NULL DEFAULT '{}',
        placeholder_env text,
        allow_private_cidrs cidr[] NOT NULL DEFAULT '{}',
        state text NOT NULL CHECK (state IN ('active', 'disabled', 'needs_reauthorization', 'unreadable')),
        sealed bytea NOT NULL,
        key_id text NOT NULL,
        created_at timestamptz NOT NULL DEFAULT now(),
        created_by text NOT NULL,
        updated_at timestamptz NOT NULL DEFAULT now(),
        updated_by text NOT NULL,
        CONSTRAINT credential_org_principal_name UNIQUE (org_id, principal_id, name)
    )",
    "CREATE INDEX credential_org_principal ON credential (org_id, principal_id)",
    "CREATE TABLE credential_token (
        credential_id uuid PRIMARY KEY REFERENCES credential (id) ON DELETE CASCADE,
        generation bigint NOT NULL,
        sealed bytea NOT NULL,
        key_id text NOT NULL,
        expires_at timestamptz NOT NULL,
        refreshed_at timestamptz NOT NULL,
        last_error text
    )",
    "ALTER TABLE agent ADD COLUMN egress_domains text[] NOT NULL DEFAULT '{}'",
];

/// The statements of `down`, in order.
const DOWN: [&str; 3] = ["ALTER TABLE agent DROP COLUMN egress_domains", "DROP TABLE credential_token", "DROP TABLE credential"];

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
