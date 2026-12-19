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
//! **No `CONCURRENTLY`, as in m0012.** Production runs every pending migration in one outer
//! transaction (`migrate_under_lock`), and `CREATE INDEX CONCURRENTLY` cannot run in a
//! transaction. The build of `ix_user_email_lower` holds a SHARE lock on `"user"` until that
//! transaction commits: first logins, user creates and email changes wait, reads continue.
//! `SET LOCAL lock_timeout` bounds the wait for the lock, not the build.
//!
//! **Four more locks.** The four foreign keys of `CREATE TABLE invitation` take a SHARE ROW
//! EXCLUSIVE lock on `organization`, `team`, `project` and `role`. Postgres holds each lock until
//! the commit. So writes to these four tables also wait while `ix_user_email_lower` builds. With a
//! pre-built index there is no build and no such wait.
//!
//! **A large `"user"` table.** Before the deploy, an operator builds the index with this command,
//! outside a transaction. It does not need the new version:
//!
//! ```sql
//! CREATE INDEX CONCURRENTLY ix_user_email_lower ON "user" (lower(email COLLATE "C"));
//! ```
//!
//! `IF NOT EXISTS` then makes this migration only check the index. Postgres still takes the SHARE
//! lock, but there is no build under it.
//!
//! **The index on `"user"` comes last.** Postgres releases a lock only at the end of the
//! transaction, so each statement after the index would make the lock on `"user"` longer. The
//! table `invitation` is new and nobody waits for it, so it comes first. A refused index rolls the
//! table back too. The `down` step has the same order, because `DROP INDEX` also locks `"user"`.
//!
//! **An INVALID index, or one with another definition, fails the migration.** A failed
//! `CREATE INDEX CONCURRENTLY` leaves an INVALID index with this name, and the planner ignores it.
//! A valid index without `COLLATE "C"` does not match the queries. `IF NOT EXISTS` accepts both. So
//! the migration reads the index back and compares `pg_get_indexdef`, byte for byte, with the
//! definition that this migration makes.
//!
//! **Rollback hazard.** The `down` step drops the table. All open invitations are lost.
//!
//! `SET LOCAL lock_timeout` mirrors m0013 and m0020.

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::{DbBackend, Statement};

const INDEX: &str = "ix_user_email_lower";

/// The exact text that `pg_get_indexdef` of Postgres 16 returns for the index of this migration.
/// Measured on `postgres:16-alpine`.
fn expected_indexdef() -> String {
    format!(r#"CREATE INDEX {INDEX} ON public."user" USING btree (lower((email COLLATE "C")))"#)
}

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
            CREATE INDEX ix_invitation_email_key ON invitation (email_key);"#,
        )
        .await?;
        // Last, so that the lock on `"user"` is as short as possible (module docs).
        conn.execute_unprepared(&format!(r#"CREATE INDEX IF NOT EXISTS {INDEX} ON "user" (lower(email COLLATE "C"));"#)).await?;
        let row = conn
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                format!("SELECT i.indisvalid, pg_get_indexdef(i.indexrelid) AS def FROM pg_index i WHERE i.indexrelid = to_regclass('public.{INDEX}')"),
            ))
            .await?;
        let valid = match &row {
            Some(row) => row.try_get::<bool>("", "indisvalid")?,
            None => false,
        };
        let Some(row) = row.filter(|_| valid) else {
            return Err(DbErr::Migration(format!(
                "m0022: index {INDEX} is INVALID or missing (a failed CREATE INDEX CONCURRENTLY leaves an INVALID index). Run `DROP INDEX {INDEX};`, then run the migration again."
            )));
        };
        let def = row.try_get::<String>("", "def")?;
        let expected = expected_indexdef();
        if def != expected {
            return Err(DbErr::Migration(format!(
                "m0022: index {INDEX} exists but its definition does not match. Found: {def}. Expected: {expected}. Drop the index, then run the migration again."
            )));
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(&format!("DROP TABLE IF EXISTS invitation; DROP INDEX IF EXISTS {INDEX};")).await?;
        Ok(())
    }
}
