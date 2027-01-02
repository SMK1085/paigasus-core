// SPDX-License-Identifier: Apache-2.0

//! m0029 - the usage export target of an organization (SMA-1178).
//!
//! The table holds at most one target for each organization, so `org_id` is the primary key. A
//! delete of an organization removes its target. `sealed_secret` holds a blob that is sealed to the
//! gateway. Its size is more than 57 bytes, the size of the blob of an empty secret.
//!
//! Each CHECK has a name, so a later migration can replace it for a new kind.
//!
//! The table starts empty. There is no backfill.
//!
//! **Rollback hazard.** The `down` step drops the table. All targets are lost, and nobody can
//! recover a secret. An older IAM does not start on a database that holds this migration, so it is
//! not safe to roll IAM back alone. See `docs/ops/RUNBOOK-model-credentials.md`.
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0024, m0025, m0026 and m0028.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = r#"CREATE TABLE usage_export_target (
    org_id uuid PRIMARY KEY REFERENCES "organization"(id) ON DELETE CASCADE,
    target_id uuid NOT NULL CONSTRAINT usage_export_target_target_id_key UNIQUE,
    kind text NOT NULL,
    endpoint text NOT NULL,
    public_ref text NULL,
    state text NOT NULL,
    sealed_secret bytea NOT NULL,
    secret_hint text NULL,
    generation bigint NOT NULL,
    created_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL,
    created_by text NOT NULL,
    updated_by text NOT NULL,
    CONSTRAINT usage_export_target_kind_check CHECK (kind IN ('langfuse')),
    CONSTRAINT usage_export_target_endpoint_check CHECK (octet_length(endpoint) BETWEEN 1 AND 2048),
    CONSTRAINT usage_export_target_public_ref_check CHECK (
        (public_ref IS NULL OR octet_length(public_ref) BETWEEN 1 AND 200)
        AND (kind <> 'langfuse' OR public_ref IS NOT NULL)),
    CONSTRAINT usage_export_target_state_check CHECK (state IN ('active','disabled')),
    CONSTRAINT usage_export_target_sealed_secret_check CHECK (octet_length(sealed_secret) > 57),
    CONSTRAINT usage_export_target_secret_hint_check CHECK (secret_hint IS NULL OR char_length(secret_hint) <= 4),
    CONSTRAINT usage_export_target_generation_check CHECK (generation >= 1)
);"#;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("DROP TABLE IF EXISTS usage_export_target;").await?;
        Ok(())
    }
}
