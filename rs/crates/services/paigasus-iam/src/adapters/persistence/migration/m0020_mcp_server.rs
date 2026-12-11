// SPDX-License-Identifier: Apache-2.0

//! m0020 - the MCP server registry of an organization (SMA-926).
//!
//! `mcp_server` holds one row for each registered MCP server. The key is the organization and
//! the lower-case label. The rows go with the organization (`ON DELETE CASCADE`).
//!
//! **Rollback hazard.** The `down` step drops the table. All registered servers are lost.
//!
//! The label key check lowers the label with `COLLATE "C"`. Then the check is ASCII, as
//! `name_key` is, also on a database with another locale (a Turkish locale lowers `I` to `ı`).
//!
//! `SET LOCAL lock_timeout` mirrors m0013, m0015, m0016, m0018 and m0019.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared(
            r#"CREATE TABLE mcp_server (
                org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
                label_key text NOT NULL,
                label text NOT NULL,
                url text NOT NULL,
                enabled boolean NOT NULL,
                created_at timestamptz NOT NULL,
                updated_at timestamptz NOT NULL,
                PRIMARY KEY (org_id, label_key),
                CONSTRAINT mcp_server_label_check CHECK (label ~ '^[A-Za-z0-9_-]{1,64}$'),
                CONSTRAINT mcp_server_label_key_check CHECK (label_key = lower(label COLLATE "C")),
                CONSTRAINT mcp_server_url_check CHECK (octet_length(url) <= 2048)
            );"#,
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("SET LOCAL lock_timeout = '5s';").await?;
        conn.execute_unprepared("DROP TABLE IF EXISTS mcp_server;").await?;
        Ok(())
    }
}
