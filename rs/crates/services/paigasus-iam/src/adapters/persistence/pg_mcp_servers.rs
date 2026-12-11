// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `McpServerRepository` (SeaORM). It stores the MCP servers of an organization.
//!
//! `list_in` takes `pg_advisory_xact_lock` on the organization and `FOR UPDATE` on its rows.
//! A writer calls it first. Two concurrent writers then run one after the other, so both cannot
//! pass a count limit. Database errors map through `persistence::map_err`.

use super::entities::mcp_server as rows;
use super::map_err;
use super::uow::recover_txn;
use async_trait::async_trait;
use paigasus_iam_core::tool_policy::{McpServer, McpServerRepository};
use paigasus_iam_core::{RepositoryError, Transaction};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Statement};
use uuid::Uuid;

/// Cheap to clone: `DatabaseConnection` is an `Arc`-backed pool handle.
#[derive(Clone)]
pub struct PgMcpServerRepository {
    db: DatabaseConnection,
}

impl PgMcpServerRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgMcpServerRepository { db }
    }
}

fn to_server(m: rows::Model) -> McpServer {
    McpServer {
        label: m.label,
        label_key: m.label_key,
        url: m.url,
        enabled: m.enabled,
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

#[async_trait]
impl McpServerRepository for PgMcpServerRepository {
    async fn list(&self, org: Uuid) -> Result<Vec<McpServer>, RepositoryError> {
        let found = rows::Entity::find()
            .filter(rows::Column::OrgId.eq(org))
            .order_by_asc(rows::Column::LabelKey)
            .all(&self.db)
            .await
            .map_err(map_err)?;
        Ok(found.into_iter().map(to_server).collect())
    }

    async fn list_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Vec<McpServer>, RepositoryError> {
        let txn = recover_txn(tx)?;
        // The advisory lock also covers an organization with no rows yet, where FOR UPDATE locks nothing.
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('mcp_server:' || $1::text, 0))",
            [org.to_string().into()],
        ))
        .await
        .map_err(map_err)?;
        let found = rows::Entity::find()
            .filter(rows::Column::OrgId.eq(org))
            .order_by_asc(rows::Column::LabelKey)
            .lock_exclusive()
            .all(txn)
            .await
            .map_err(map_err)?;
        Ok(found.into_iter().map(to_server).collect())
    }

    async fn upsert_in(&self, tx: &dyn Transaction, org: Uuid, server: &McpServer) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let row = rows::ActiveModel {
            org_id: Set(org),
            label_key: Set(server.label_key.clone()),
            label: Set(server.label.clone()),
            url: Set(server.url.clone()),
            enabled: Set(server.enabled),
            created_at: Set(server.created_at),
            updated_at: Set(server.updated_at),
        };
        // `created_at` is not in the update list: an upsert keeps the first time.
        rows::Entity::insert(row)
            .on_conflict(
                OnConflict::columns([rows::Column::OrgId, rows::Column::LabelKey])
                    .update_columns([rows::Column::Label, rows::Column::Url, rows::Column::Enabled, rows::Column::UpdatedAt])
                    .to_owned(),
            )
            .exec_without_returning(txn)
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn delete_in(&self, tx: &dyn Transaction, org: Uuid, label_key: &str) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let res = rows::Entity::delete_by_id((org, label_key.to_string())).exec(txn).await.map_err(map_err)?;
        Ok(res.rows_affected > 0)
    }
}
