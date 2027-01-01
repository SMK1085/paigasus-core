// SPDX-License-Identifier: Apache-2.0

//! m0018 — the probe work of the external agents (SMA-1047, spec section 5.1).
//!
//! `agent_observation` gets five columns. `credential_result` says if the agent accepted its
//! credential, and `credential_checked_at` holds the time of that observation. `health_due_at` is
//! the time of the next health probe. `health_claim_expires_at` and `health_claim_seq` hold the
//! claim of a gateway on a probe. Each existing active external agent is due at once. An archived
//! one is never due: its `health_due_at` is `infinity`. The index `agent_observation_health_due`
//! serves the claim of the due agents.
//!
//! `down` drops the five columns and the index, so the credential results and the probe schedule
//! are lost. No value of an admin is lost. The README block for an operator is
//! `#### m0018: the probe work of the external agents`. The egress-proxy sidecar waits for this
//! migration (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order. `now()` is stable, so the defaults need no rewrite of a row.
const UP: [&str; 3] = [
    "ALTER TABLE agent_observation
        ADD COLUMN credential_result text NOT NULL DEFAULT 'not_known' CONSTRAINT agent_observation_credential_result_words CHECK (credential_result IN ('not_known', 'accepted', 'refused')),
        ADD COLUMN credential_checked_at timestamptz,
        ADD COLUMN health_due_at timestamptz NOT NULL DEFAULT now(),
        ADD COLUMN health_claim_expires_at timestamptz,
        ADD COLUMN health_claim_seq bigint NOT NULL DEFAULT 0",
    "UPDATE agent_observation o SET health_due_at = 'infinity' FROM agent a WHERE a.org_id = o.org_id AND a.id = o.agent_id AND a.kind = 'external' AND a.archived_at IS NOT NULL",
    "CREATE INDEX agent_observation_health_due ON agent_observation (health_due_at)",
];

/// The one statement of `down`. The drop of `health_due_at` also drops the index.
const DOWN: &str = "ALTER TABLE agent_observation DROP COLUMN credential_result, DROP COLUMN credential_checked_at, \
    DROP COLUMN health_due_at, DROP COLUMN health_claim_expires_at, DROP COLUMN health_claim_seq";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for sql in UP {
            manager.get_connection().execute_unprepared(sql).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }
}
