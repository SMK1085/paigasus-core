// SPDX-License-Identifier: Apache-2.0

//! m0019 — the change numbers of the external agent routes (SMA-1175, spec section 5.1).
//!
//! `agent_route_head` has one row: the last number, and the epoch of the numbers. Each write that
//! adds a row to `agent_change` takes the next number in its transaction. `agent_route_org` has one
//! row for each organization that had such a write, with its last numbers. It does not grow with the
//! changes, so nothing prunes it. The migration makes no row in it.
//!
//! `down` drops the two tables. No value of an admin is lost. A later `up` makes a new epoch, so a
//! reader with a number of the old tables sees that the number is not valid. The README block for an
//! operator is `#### m0019: the change numbers of the external agent routes`. The egress-proxy
//! sidecar waits for this migration (`paigasus_egress_core::control::REQUIRED_MIGRATION`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The statements of `up`, in order. `seq` of an org is the number of its last change. `route_seq` is
/// the number of its last change that is not only a reseal.
const UP: [&str; 4] = [
    "CREATE TABLE agent_route_head (
        only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
        epoch uuid NOT NULL DEFAULT gen_random_uuid(),
        seq bigint NOT NULL DEFAULT 0
    )",
    "INSERT INTO agent_route_head DEFAULT VALUES",
    "CREATE TABLE agent_route_org (
        org_id uuid PRIMARY KEY,
        seq bigint NOT NULL,
        route_seq bigint NOT NULL
    )",
    "CREATE INDEX agent_route_org_seq ON agent_route_org (seq)",
];

/// The one statement of `down`. The drop of the table also drops the index.
const DOWN: &str = "DROP TABLE agent_route_org, agent_route_head";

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
