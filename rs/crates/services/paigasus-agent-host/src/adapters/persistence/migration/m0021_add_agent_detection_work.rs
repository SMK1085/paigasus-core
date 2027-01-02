// SPDX-License-Identifier: Apache-2.0

//! m0021 — the detection work of the external agents (SMA-1052, SMA-1038 spec part 1, section 10.2).
//!
//! `agent_observation` gets three columns for the detection probe, as m0018 made them for the health
//! probe. `detection_due_at` is the time of the next probe. `detection_claim_expires_at` and
//! `detection_claim_seq` hold the claim of a gateway. Each existing active external agent is due at
//! once. An archived one is never due: its `detection_due_at` is `infinity`. The index
//! `agent_observation_detection_due` serves the claim of the due agents.
//!
//! `down` drops the three columns and the index. Only the schedule is lost. The detection results of
//! m0020 stay. The README block for an operator is
//! `#### m0021: the detection work of the external agents`. The egress-proxy sidecar waits for this
//! migration (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order. `now()` is stable, so the defaults need no rewrite of a row.
const UP: [&str; 3] = [
    "ALTER TABLE agent_observation
        ADD COLUMN detection_due_at timestamptz NOT NULL DEFAULT now(),
        ADD COLUMN detection_claim_expires_at timestamptz,
        ADD COLUMN detection_claim_seq bigint NOT NULL DEFAULT 0",
    "UPDATE agent_observation o SET detection_due_at = 'infinity' FROM agent a WHERE a.org_id = o.org_id AND a.id = o.agent_id AND a.kind = 'external' AND a.archived_at IS NOT NULL",
    "CREATE INDEX agent_observation_detection_due ON agent_observation (detection_due_at)",
];

/// The drop of a column also drops its index.
const DOWN: &str = "ALTER TABLE agent_observation DROP COLUMN detection_due_at, DROP COLUMN detection_claim_expires_at, DROP COLUMN detection_claim_seq";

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
