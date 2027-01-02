// SPDX-License-Identifier: Apache-2.0

//! m0020 — the framework of the external agents (SMA-1050, SMA-1038 spec part 1, sections 5.2 and 10.3).
//!
//! `agent_external.declared_framework` is the value that an admin set. The seven columns of
//! `agent_observation` hold the last detection result, its evidence, and a short history of the
//! earlier values. Each existing external agent has no value.
//!
//! `down` deletes the change rows of the declared value, because an older host cannot read a list that
//! holds their words. Then it drops the columns, so the declared values and the detection results are
//! lost. The README block for an operator is `#### m0020: the framework of the external agents`. The
//! egress-proxy sidecar waits for this migration
//! (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order. Each default is a constant, so Postgres rewrites no row.
const UP: [&str; 3] = [
    // An old replica can still run. Its reports lock `agent_observation` and then read `agent_external`. Its
    // reads lock the two in the other order. So no order of the two locks is safe. This block takes the two
    // together, or none of them: it waits with no lock on the two tables. After 30 s, the boot fails. All
    // pending migrations run in one transaction, so m0018 in the same boot already holds the first table. The
    // README says to stop the old pods for that upgrade.
    "DO $$ BEGIN
        FOR attempt IN 1..600 LOOP
            BEGIN
                LOCK TABLE agent_observation, agent_external IN ACCESS EXCLUSIVE MODE NOWAIT;
                RETURN;
            EXCEPTION WHEN lock_not_available THEN
                PERFORM pg_sleep(0.05);
            END;
        END LOOP;
        RAISE EXCEPTION 'm0020 did not get the locks on agent_observation and agent_external in 30 s';
    END $$",
    "ALTER TABLE agent_external
        ADD COLUMN declared_framework text CONSTRAINT agent_external_declared_framework_length CHECK (char_length(declared_framework) BETWEEN 1 AND 64)",
    "ALTER TABLE agent_observation
        ADD COLUMN detected_framework text CHECK (char_length(detected_framework) BETWEEN 1 AND 64),
        ADD COLUMN detected_version text CHECK (char_length(detected_version) BETWEEN 1 AND 64),
        ADD COLUMN detected_confidence text CONSTRAINT agent_observation_confidence_words CHECK (detected_confidence IN ('low', 'medium', 'high')),
        ADD COLUMN detected_first_at timestamptz,
        ADD COLUMN detected_last_at timestamptz,
        ADD COLUMN detected_evidence jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(detected_evidence) = 'array'),
        ADD COLUMN detected_history jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(detected_history) = 'array'),
        ADD CONSTRAINT agent_observation_detection_times CHECK ((detected_framework IS NULL) = (detected_first_at IS NULL) AND (detected_framework IS NULL) = (detected_last_at IS NULL))",
];

/// The statements of `down`, in order. The drop of a column also drops its checks.
const DOWN: [&str; 3] = [
    "DELETE FROM agent_change WHERE action IN ('set_declared_framework', 'clear_declared_framework')",
    "ALTER TABLE agent_observation DROP COLUMN detected_framework, DROP COLUMN detected_version, DROP COLUMN detected_confidence, DROP COLUMN detected_first_at, \
     DROP COLUMN detected_last_at, DROP COLUMN detected_evidence, DROP COLUMN detected_history",
    "ALTER TABLE agent_external DROP COLUMN declared_framework",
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
