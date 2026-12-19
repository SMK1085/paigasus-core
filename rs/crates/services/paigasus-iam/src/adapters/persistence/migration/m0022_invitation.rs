// SPDX-License-Identifier: Apache-2.0

//! m0022 - the invitation of a person by email before the first login (SMA-930).
//!
//! `invitation` holds one row for each invitation that an admin can still act on. A row goes
//! with its node (`ON DELETE CASCADE`, as in `membership`) and with its role. The role cascade
//! is deliberate: without it, an invitation would block `RetireSystemPolicy` with a backend
//! error, and an invitation for a retired role can never give access.
//!
//! The unique indexes lead with the node column, because `list` and the cascades filter by node.
//!
//! `email_key` is the email in ASCII lower case. The check pins it to `lower(email COLLATE "C")`,
//! the expression of the index on `"user"`. A query must use the same expression, or Postgres
//! does not use `ix_user_email_lower`.
//!
//! **Rollback hazard.** The `down` step drops the table. All open invitations are lost.
//!
//! `SET LOCAL lock_timeout` mirrors m0013 and m0020.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"CREATE TABLE invitation (
                id uuid PRIMARY KEY,
                email text NOT NULL,
                email_key text NOT NULL,
                org_id uuid NULL,
                team_id uuid NULL,
                project_id uuid NULL,
                role_key text NOT NULL,
                invited_by text NOT NULL,
                created_at timestamptz NOT NULL,
                expires_at timestamptz NOT NULL,
                failure text NULL,
                CONSTRAINT fk_invitation_org FOREIGN KEY (org_id) REFERENCES "organization"(id) ON DELETE CASCADE,
                CONSTRAINT fk_invitation_team FOREIGN KEY (team_id) REFERENCES "team"(id) ON DELETE CASCADE,
                CONSTRAINT fk_invitation_project FOREIGN KEY (project_id) REFERENCES "project"(id) ON DELETE CASCADE,
                CONSTRAINT fk_invitation_role FOREIGN KEY (role_key) REFERENCES "role"(key) ON DELETE CASCADE,
                CONSTRAINT ck_invitation_one_node CHECK (num_nonnulls(org_id, team_id, project_id) = 1),
                CONSTRAINT ck_invitation_email_key CHECK (email_key = lower(email COLLATE "C")),
                CONSTRAINT ck_invitation_failure CHECK (failure IS NULL OR failure IN
                    ('email_not_verified', 'email_verification_unknown', 'node_archived', 'inviter_not_permitted', 'internal'))
            );
            CREATE UNIQUE INDEX uq_invitation_org ON invitation (org_id, email_key) WHERE org_id IS NOT NULL;
            CREATE UNIQUE INDEX uq_invitation_team ON invitation (team_id, email_key) WHERE team_id IS NOT NULL;
            CREATE UNIQUE INDEX uq_invitation_project ON invitation (project_id, email_key) WHERE project_id IS NOT NULL;
            CREATE INDEX ix_invitation_email_key ON invitation (email_key);
            CREATE INDEX ix_user_email_lower ON "user" (lower(email COLLATE "C"));"#,
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("DROP INDEX IF EXISTS ix_user_email_lower; DROP TABLE IF EXISTS invitation;").await?;
        Ok(())
    }
}
