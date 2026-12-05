// SPDX-License-Identifier: Apache-2.0

//! m0019 - the agent policy set of an organization (SMA-793).
//!
//! `agent_policy_set` holds the versions of the agent policy set. One row is one version. The
//! partial unique index `agent_policy_set_one_live` allows one live row for each organization.
//!
//! **Rollback hazard.** The `down` step drops the table. All stored agent policy versions are
//! lost. Publish the agent policy again after the next `up`.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0015, m0016 and m0018.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"CREATE TABLE agent_policy_set (
                org_id uuid NOT NULL,
                version bigint NOT NULL CHECK (version > 0),
                source text NOT NULL,
                cedar text NOT NULL,
                schema_revision integer NOT NULL,
                status text NOT NULL CHECK (status IN ('live', 'superseded')),
                created_by text NOT NULL,
                created_at timestamptz NOT NULL,
                PRIMARY KEY (org_id, version)
            );"#,
        )
        .await?;
        conn.execute_unprepared("CREATE UNIQUE INDEX agent_policy_set_one_live ON agent_policy_set (org_id) WHERE status = 'live';")
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("DROP TABLE IF EXISTS agent_policy_set;").await?;
        Ok(())
    }
}
