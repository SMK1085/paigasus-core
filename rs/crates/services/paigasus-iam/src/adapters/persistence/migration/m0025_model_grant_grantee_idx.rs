// SPDX-License-Identifier: Apache-2.0

//! m0025 - `model_grant` indexes that start with the grantee (SMA-1014).
//!
//! The read of the model routes of one caller scope finds the grants by team or by project.
//! The indexes of m0024 start with `model_id` or `org_id`, so without these two indexes each
//! read scans all grants of the organization.
//!
//! `SET LOCAL lock_timeout` mirrors m0024.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &[&str] = &[
    "CREATE INDEX model_grant_team_idx ON model_grant (team_id) WHERE team_id IS NOT NULL;",
    "CREATE INDEX model_grant_project_idx ON model_grant (project_id) WHERE project_id IS NOT NULL;",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        for sql in UP {
            conn.execute_unprepared(sql).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("DROP INDEX IF EXISTS model_grant_team_idx;").await?;
        conn.execute_unprepared("DROP INDEX IF EXISTS model_grant_project_idx;").await?;
        Ok(())
    }
}
