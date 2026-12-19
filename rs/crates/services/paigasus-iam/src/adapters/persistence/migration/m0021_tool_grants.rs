// SPDX-License-Identifier: Apache-2.0

//! m0021 - the tool grants of an organization (SMA-917).
//!
//! Five new tables. The `tool_policy_*` tables do not change.
//!
//! - `tool_grant_state`: one row for each organization. It holds the live grants version and the
//!   revision counters.
//! - `tool_grant`: one row for each subject (a team, a project or a key group).
//! - `tool_grant_entry`: the tool names of one grant.
//! - `tool_grant_set_version`: the generated Cedar text of each grants version.
//! - `tool_catalog_first_seen`: the catalog revision at which a tool name first appeared. The
//!   backfill gives every existing tool the revision 0.
//!
//! All rows go with the organization (`ON DELETE CASCADE`).
//!
//! **Pre-flight check.** The `@id` prefix `grant/` is reserved for generated rules. The `up` step
//! refuses to run when the live tenant set of an organization already uses that prefix. The
//! error names the organization.
//!
//! **Rollback hazard.** The `down` step drops the five tables. All grants and all generated
//! versions are lost.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0015, m0016, m0018, m0019 and m0020.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"DO $$
            DECLARE
                bad_org uuid;
            BEGIN
                SELECT org_id INTO bad_org
                FROM tool_policy_set_version
                WHERE kind = 'tenant' AND status = 'live' AND source ~ '@id\s*\(\s*"grant/'
                ORDER BY org_id
                LIMIT 1;
                IF FOUND THEN
                    RAISE EXCEPTION 'tool grants (m0021): the live tenant set of organization % uses the reserved @id prefix "grant/"; rename that policy and save the set before you upgrade', bad_org;
                END IF;
            END
            $$;"#,
        )
        .await?;
        conn.execute_unprepared(
            r#"CREATE TABLE tool_grant_state (
                org_id uuid PRIMARY KEY REFERENCES "organization"(id) ON DELETE CASCADE,
                live_version bigint NOT NULL DEFAULT 0
                    CONSTRAINT tool_grant_state_live_version_check CHECK (live_version >= 0 AND live_version < 4294967296),
                next_revision bigint NOT NULL DEFAULT 0,
                generator_revision integer NOT NULL DEFAULT 0
            );"#,
        )
        .await?;
        conn.execute_unprepared(
            r#"CREATE TABLE tool_grant (
                org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
                subject_kind text NOT NULL
                    CONSTRAINT tool_grant_subject_kind_check CHECK (subject_kind IN ('team','project','key')),
                subject_id uuid NOT NULL,
                revision bigint NOT NULL,
                set_by text NOT NULL,
                set_at_level text NOT NULL
                    CONSTRAINT tool_grant_set_at_level_check CHECK (set_at_level IN ('org','team','project')),
                catalog_revision bigint NOT NULL,
                updated_at timestamptz NOT NULL,
                PRIMARY KEY (org_id, subject_kind, subject_id)
            );"#,
        )
        .await?;
        conn.execute_unprepared(
            r#"CREATE TABLE tool_grant_entry (
                org_id uuid NOT NULL,
                subject_kind text NOT NULL,
                subject_id uuid NOT NULL,
                name_key text NOT NULL,
                PRIMARY KEY (org_id, subject_kind, subject_id, name_key),
                FOREIGN KEY (org_id, subject_kind, subject_id)
                    REFERENCES tool_grant (org_id, subject_kind, subject_id) ON DELETE CASCADE
            );"#,
        )
        .await?;
        conn.execute_unprepared(
            r#"CREATE TABLE tool_grant_set_version (
                org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
                version bigint NOT NULL
                    CONSTRAINT tool_grant_set_version_version_check CHECK (version > 0 AND version < 4294967296),
                cedar text NOT NULL,
                bytes integer NOT NULL,
                origin text NOT NULL
                    CONSTRAINT tool_grant_set_version_origin_check
                    CHECK (origin IN ('grant_change','catalog_change','tenancy_change','regenerate')),
                created_at timestamptz NOT NULL,
                created_by text NOT NULL,
                PRIMARY KEY (org_id, version)
            );"#,
        )
        .await?;
        conn.execute_unprepared(
            r#"CREATE TABLE tool_catalog_first_seen (
                org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
                name_key text NOT NULL,
                catalog_revision bigint NOT NULL,
                PRIMARY KEY (org_id, name_key)
            );"#,
        )
        .await?;
        conn.execute_unprepared("INSERT INTO tool_catalog_first_seen (org_id, name_key, catalog_revision) SELECT org_id, name_key, 0 FROM tool_catalog_entry;")
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        for table in ["tool_catalog_first_seen", "tool_grant_set_version", "tool_grant_entry", "tool_grant", "tool_grant_state"] {
            conn.execute_unprepared(&format!("DROP TABLE IF EXISTS {table};")).await?;
        }
        Ok(())
    }
}
