// SPDX-License-Identifier: Apache-2.0

//! m0017 — the sealed credential of an external agent (SMA-1045, spec section 4).
//!
//! `agent_external` gets the column `credential_blob` with the sealed bearer credential and the
//! column `credential_generation`. NULL means that the agent has no credential. A blob has 58 to
//! 4153 bytes: the check `agent_external_credential_blob_length` holds it.
//!
//! `down` deletes the change rows with the words of the credential operations, because an older
//! host cannot read a list that holds them. Then it drops the two columns, so the credentials are
//! lost. The README block for an operator is `#### m0017: the credentials of the external agents`.
//! The egress-proxy sidecar waits for this migration
//! (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The one statement of `up`. The new columns need no rewrite of a row.
const UP: &str = "ALTER TABLE agent_external
    ADD COLUMN credential_blob bytea CONSTRAINT agent_external_credential_blob_length CHECK (octet_length(credential_blob) BETWEEN 58 AND 4153),
    ADD COLUMN credential_generation bigint NOT NULL DEFAULT 0";

/// The statements of `down`, in order.
const DOWN: [&str; 2] = [
    "DELETE FROM agent_change WHERE action IN ('set_credential', 'clear_credential', 'reseal_credential')",
    "ALTER TABLE agent_external DROP COLUMN credential_blob, DROP COLUMN credential_generation",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for sql in DOWN {
            manager.get_connection().execute_unprepared(sql).await?;
        }
        Ok(())
    }
}
