// SPDX-License-Identifier: Apache-2.0

//! m0027 - a role grant can have the scope of one agent (SMA-1073).
//!
//! It replaces the two CHECK constraints of m0004 with the same names. `scope_kind` can be `agent`.
//! For such a row the three `scope_*_id` columns are NULL, because IAM stores no agent. The
//! organization is only in `scope_node_prn`. It is not in `scope_org_id` on purpose: each query that
//! reads `scope_org_id` would then take a grant at one agent for a grant at the organization.
//!
//! **Rollback hazard.** The `down` step deletes all grants with the scope of an agent, because the
//! old constraints refuse these rows and an older IAM cannot read them. An older IAM does not start on
//! a database that holds this migration, so it is not safe to roll IAM back alone. See
//! `docs/ops/RUNBOOK-agent-permissions.md`.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0024, m0025 and m0026.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"ALTER TABLE "role_grant"
                DROP CONSTRAINT ck_role_grant_scope_kind,
                DROP CONSTRAINT ck_role_grant_scope,
                ADD CONSTRAINT ck_role_grant_scope_kind
                    CHECK (scope_kind IN ('root', 'organization', 'team', 'project', 'agent')),
                ADD CONSTRAINT ck_role_grant_scope
                    CHECK (
                        (scope_kind = 'root' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
                        OR (scope_kind = 'organization' AND scope_org_id IS NOT NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
                        OR (scope_kind = 'team' AND scope_org_id IS NULL AND scope_team_id IS NOT NULL AND scope_project_id IS NULL)
                        OR (scope_kind = 'project' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NOT NULL)
                        OR (scope_kind = 'agent' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
                    );"#,
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(r#"DELETE FROM "role_grant" WHERE scope_kind = 'agent';"#).await?;
        conn.execute_unprepared(
            r#"ALTER TABLE "role_grant"
                DROP CONSTRAINT ck_role_grant_scope_kind,
                DROP CONSTRAINT ck_role_grant_scope,
                ADD CONSTRAINT ck_role_grant_scope_kind
                    CHECK (scope_kind IN ('root', 'organization', 'team', 'project')),
                ADD CONSTRAINT ck_role_grant_scope
                    CHECK (
                        (scope_kind = 'root' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
                        OR (scope_kind = 'organization' AND scope_org_id IS NOT NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
                        OR (scope_kind = 'team' AND scope_org_id IS NULL AND scope_team_id IS NOT NULL AND scope_project_id IS NULL)
                        OR (scope_kind = 'project' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NOT NULL)
                    );"#,
        )
        .await?;
        Ok(())
    }
}
