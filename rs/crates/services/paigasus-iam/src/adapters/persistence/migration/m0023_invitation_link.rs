// SPDX-License-Identifier: Apache-2.0

//! m0023 - the invite link of an invitation (SMA-974).
//!
//! `link_hash` holds the keyed hash of the current link token. `link_created_at` holds the time
//! that the link was made. The check `ck_invitation_link_pair` keeps the two columns together:
//! both are null, or both are set. The partial unique index `uq_invitation_link_hash` makes a hash
//! find at most one row. A replaced link has no row any more, so it finds nothing.
//!
//! **The `failure` column stays.** The 0.7.0 service runs beside the new service during a rolling
//! update. The 0.7.0 first login writes `failure`, and the 0.7.0 list reads it. If this migration
//! dropped the column, the old pods would fail on every invitation statement. So the column stays,
//! and a later release drops it (spec section 7). The new service never writes `failure`.
//!
//! **The data fix.** `UPDATE invitation SET failure = NULL` clears the failure of every 0.7.0 row.
//! A failure was a result of the first-login match, and the new service has no such match. The row
//! is a pending invitation again, until it expires.
//!
//! **Rollback hazard.** The `down` step drops the link columns. All links are lost, and the
//! cleared failures do not come back.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0020 and m0022.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"ALTER TABLE invitation
                ADD COLUMN link_hash bytea NULL,
                ADD COLUMN link_created_at timestamptz NULL,
                ADD CONSTRAINT ck_invitation_link_pair CHECK ((link_hash IS NULL) = (link_created_at IS NULL));
            CREATE UNIQUE INDEX uq_invitation_link_hash ON invitation (link_hash) WHERE link_hash IS NOT NULL;
            UPDATE invitation SET failure = NULL WHERE failure IS NOT NULL;"#,
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"DROP INDEX IF EXISTS uq_invitation_link_hash;
            ALTER TABLE invitation
                DROP CONSTRAINT IF EXISTS ck_invitation_link_pair,
                DROP COLUMN IF EXISTS link_created_at,
                DROP COLUMN IF EXISTS link_hash;"#,
        )
        .await?;
        Ok(())
    }
}
