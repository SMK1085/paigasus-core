// SPDX-License-Identifier: Apache-2.0

//! m0018 - the judge opt-in flag of a tenant (SMA-857).
//!
//! `tool_policy_settings.judge` is a boolean. The default `false` gives every existing row no
//! opt-in.
//!
//! **Rollback hazard (spec D16).** The `down` step drops the column. After a rollback, a tenant
//! that opted in to the judge loses that opt-in. The gateway then stops sending its calls to
//! the judge. Re-apply the flag by hand after the next `up`.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0015 and m0016.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(r#"ALTER TABLE "tool_policy_settings" ADD COLUMN judge BOOLEAN NOT NULL DEFAULT false;"#)
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(r#"ALTER TABLE "tool_policy_settings" DROP COLUMN IF EXISTS judge;"#).await?;
        Ok(())
    }
}
