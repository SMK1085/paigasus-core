// SPDX-License-Identifier: Apache-2.0

//! m0024 - the model registry: credentials, models and grants (SMA-986).
//!
//! Each credential and each model has an owner scope: the organization (`team_id` and
//! `project_id` are both NULL), one team, or one project. A grant gives an organization model
//! or a team model to exactly one team or one project.
//!
//! The service checks that a model and its credential have the same owner scope (C21). A
//! composite foreign key does not enforce this, because a foreign key over a NULL column is not
//! checked.
//!
//! `model_credential.name_key` uses `lower(name COLLATE "C")`, as m0020 does, so the check is
//! ASCII on every locale. `model.name` keeps the exact case.
//!
//! `model.credential_id` is `ON DELETE RESTRICT`: the service refuses to delete a credential
//! that a model uses. A delete of an organization, team or project removes its rows.
//!
//! **Rollback hazard.** The `down` step drops the three tables. All credentials (with their
//! sealed secrets), models and grants are lost.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0015, m0016, m0018, m0019 and m0020.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &[&str] = &[
    r#"CREATE TABLE model_credential (
        id uuid PRIMARY KEY,
        org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
        team_id uuid NULL REFERENCES "team"(id) ON DELETE CASCADE,
        project_id uuid NULL REFERENCES "project"(id) ON DELETE CASCADE,
        name text NOT NULL,
        name_key text NOT NULL,
        provider text NOT NULL,
        base_url text NULL,
        state text NOT NULL,
        source_kind text NOT NULL,
        sealed_secret bytea NULL,
        source_ref jsonb NULL,
        secret_hint text NULL,
        generation bigint NOT NULL DEFAULT 1,
        created_at timestamptz NOT NULL,
        updated_at timestamptz NOT NULL,
        created_by text NOT NULL,
        updated_by text NOT NULL,
        CONSTRAINT model_credential_scope_check CHECK (num_nonnulls(team_id, project_id) <= 1),
        CONSTRAINT model_credential_name_check CHECK (name ~ '^[A-Za-z0-9_-]{1,64}$'),
        CONSTRAINT model_credential_name_key_check CHECK (name_key = lower(name COLLATE "C")),
        CONSTRAINT model_credential_provider_check CHECK (provider IN ('anthropic','openai','openai_compatible')),
        CONSTRAINT model_credential_state_check CHECK (state IN ('active','disabled')),
        CONSTRAINT model_credential_source_kind_check CHECK (source_kind IN ('sealed')),
        CONSTRAINT model_credential_sealed_check CHECK (source_kind <> 'sealed' OR sealed_secret IS NOT NULL),
        CONSTRAINT model_credential_base_url_required_check CHECK (provider <> 'openai_compatible' OR base_url IS NOT NULL),
        CONSTRAINT model_credential_base_url_len_check CHECK (base_url IS NULL OR octet_length(base_url) <= 2048),
        CONSTRAINT model_credential_generation_check CHECK (generation >= 1),
        CONSTRAINT model_credential_hint_check CHECK (secret_hint IS NULL OR char_length(secret_hint) <= 4)
    );"#,
    r#"CREATE TABLE model (
        id uuid PRIMARY KEY,
        org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
        team_id uuid NULL REFERENCES "team"(id) ON DELETE CASCADE,
        project_id uuid NULL REFERENCES "project"(id) ON DELETE CASCADE,
        name text NOT NULL,
        credential_id uuid NOT NULL REFERENCES model_credential(id) ON DELETE RESTRICT,
        vendor_model text NOT NULL,
        state text NOT NULL,
        max_output_tokens integer NOT NULL,
        context_window_tokens integer NOT NULL,
        price_input numeric(18,6) NULL,
        price_output numeric(18,6) NULL,
        price_cache_read numeric(18,6) NULL,
        price_cache_write numeric(18,6) NULL,
        created_at timestamptz NOT NULL,
        updated_at timestamptz NOT NULL,
        created_by text NOT NULL,
        updated_by text NOT NULL,
        CONSTRAINT model_scope_check CHECK (num_nonnulls(team_id, project_id) <= 1),
        CONSTRAINT model_name_check CHECK (name ~ '^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$' AND name <> 'scripted'),
        CONSTRAINT model_vendor_model_check CHECK (octet_length(vendor_model) BETWEEN 1 AND 256),
        CONSTRAINT model_state_check CHECK (state IN ('active','disabled')),
        CONSTRAINT model_max_output_check CHECK (max_output_tokens BETWEEN 1 AND 128000),
        CONSTRAINT model_context_window_check CHECK (context_window_tokens BETWEEN max_output_tokens + 2 AND 2000000),
        CONSTRAINT model_price_input_check CHECK (price_input IS NULL OR price_input >= 0),
        CONSTRAINT model_price_output_check CHECK (price_output IS NULL OR price_output >= 0),
        CONSTRAINT model_price_cache_read_check CHECK (price_cache_read IS NULL OR price_cache_read >= 0),
        CONSTRAINT model_price_cache_write_check CHECK (price_cache_write IS NULL OR price_cache_write >= 0)
    );"#,
    r#"CREATE TABLE model_grant (
        id uuid PRIMARY KEY,
        org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
        model_id uuid NOT NULL REFERENCES model(id) ON DELETE CASCADE,
        team_id uuid NULL REFERENCES "team"(id) ON DELETE CASCADE,
        project_id uuid NULL REFERENCES "project"(id) ON DELETE CASCADE,
        created_at timestamptz NOT NULL,
        created_by text NOT NULL,
        CONSTRAINT model_grant_grantee_check CHECK (num_nonnulls(team_id, project_id) = 1)
    );"#,
    "CREATE UNIQUE INDEX model_credential_org_name_key ON model_credential (org_id, name_key) WHERE team_id IS NULL AND project_id IS NULL;",
    "CREATE UNIQUE INDEX model_credential_team_name_key ON model_credential (team_id, name_key) WHERE team_id IS NOT NULL;",
    "CREATE UNIQUE INDEX model_credential_project_name_key ON model_credential (project_id, name_key) WHERE project_id IS NOT NULL;",
    "CREATE UNIQUE INDEX model_org_name ON model (org_id, name) WHERE team_id IS NULL AND project_id IS NULL;",
    "CREATE UNIQUE INDEX model_team_name ON model (team_id, name) WHERE team_id IS NOT NULL;",
    "CREATE UNIQUE INDEX model_project_name ON model (project_id, name) WHERE project_id IS NOT NULL;",
    "CREATE UNIQUE INDEX model_grant_team ON model_grant (model_id, team_id) WHERE team_id IS NOT NULL;",
    "CREATE UNIQUE INDEX model_grant_project ON model_grant (model_id, project_id) WHERE project_id IS NOT NULL;",
    "CREATE INDEX model_credential_org_idx ON model_credential (org_id);",
    "CREATE INDEX model_org_idx ON model (org_id);",
    "CREATE INDEX model_grant_org_idx ON model_grant (org_id);",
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
        conn.execute_unprepared("DROP TABLE IF EXISTS model_grant;").await?;
        conn.execute_unprepared("DROP TABLE IF EXISTS model;").await?;
        conn.execute_unprepared("DROP TABLE IF EXISTS model_credential;").await?;
        Ok(())
    }
}
