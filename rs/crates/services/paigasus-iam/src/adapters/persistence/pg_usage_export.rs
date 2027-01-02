// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `UsageExportRepository` (SeaORM), for the table `usage_export_target`.
//!
//! `lock_org` takes `pg_advisory_xact_lock` with a key of its own, so a write of a target does not
//! block a write of the model registry. A writer calls it first and then reads the row with
//! `FOR UPDATE`.

use super::entities::usage_export_target as target;
use super::map_err;
use super::uow::recover_txn;
use async_trait::async_trait;
use paigasus_iam_core::model_registry::RecordState;
use paigasus_iam_core::{ExportBackend, RepositoryError, Transaction, UsageExportRepository, UsageExportRow};
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Statement};
use uuid::Uuid;

/// Cheap to clone: `DatabaseConnection` is an `Arc`-backed pool handle.
#[derive(Clone)]
pub struct PgUsageExportRepository {
    db: DatabaseConnection,
}

impl PgUsageExportRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgUsageExportRepository { db }
    }
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("stored usage export target is not valid: {what}"))))
}

/// A kind that this build does not know is an error, and never Langfuse.
fn to_row(m: target::Model) -> Result<UsageExportRow, RepositoryError> {
    let backend = match (m.kind.as_str(), m.public_ref) {
        ("langfuse", Some(public_key)) => ExportBackend::Langfuse { public_key },
        ("langfuse", None) => return Err(corrupt("no public key")),
        _ => return Err(corrupt("kind")),
    };
    Ok(UsageExportRow {
        org: m.org_id,
        target_id: m.target_id,
        endpoint: m.endpoint,
        backend,
        state: RecordState::parse(&m.state).ok_or_else(|| corrupt("state"))?,
        sealed: m.sealed_secret,
        secret_hint: m.secret_hint,
        generation: m.generation,
        created_at: m.created_at,
        updated_at: m.updated_at,
        created_by: m.created_by,
        updated_by: m.updated_by,
    })
}

/// A blob that does not start with `header`. `substring` gives a short blob whole, so a short blob
/// is never equal to the header.
fn other_header(header: &[u8; 9]) -> sea_orm::sea_query::SimpleExpr {
    Expr::cust_with_values("substring(sealed_secret from 1 for 9) <> $1", [header.to_vec()])
}

#[async_trait]
impl UsageExportRepository for PgUsageExportRepository {
    async fn target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError> {
        let found = target::Entity::find_by_id(org).one(&self.db).await.map_err(map_err)?;
        found.map(to_row).transpose()
    }

    async fn live_target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError> {
        // One statement, so the state and the archive status come from one snapshot.
        let found = target::Entity::find_by_id(org)
            .filter(target::Column::State.eq(RecordState::Active.as_str()))
            .filter(Expr::cust(
                r#"EXISTS (SELECT 1 FROM "organization" o WHERE o.id = usage_export_target.org_id AND o.status <> 'archived')"#,
            ))
            .one(&self.db)
            .await
            .map_err(map_err)?;
        found.map(to_row).transpose()
    }

    async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('usage_export:' || $1::text, 0))",
            [org.to_string().into()],
        ))
        .await
        .map_err(map_err)?;
        Ok(())
    }

    async fn target_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let found = target::Entity::find_by_id(org).lock_exclusive().one(txn).await.map_err(map_err)?;
        found.map(to_row).transpose()
    }

    async fn upsert_in(&self, tx: &dyn Transaction, row: &UsageExportRow) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let active = target::ActiveModel {
            org_id: Set(row.org),
            target_id: Set(row.target_id),
            kind: Set(row.backend.kind().to_owned()),
            endpoint: Set(row.endpoint.clone()),
            public_ref: Set(row.backend.public_ref().map(str::to_owned)),
            state: Set(row.state.as_str().to_owned()),
            sealed_secret: Set(row.sealed.clone()),
            secret_hint: Set(row.secret_hint.clone()),
            generation: Set(row.generation),
            created_at: Set(row.created_at),
            updated_at: Set(row.updated_at),
            created_by: Set(row.created_by.clone()),
            updated_by: Set(row.updated_by.clone()),
        };
        // The org and the creation stamp are not in the update list.
        target::Entity::insert(active)
            .on_conflict(
                OnConflict::column(target::Column::OrgId)
                    .update_columns([
                        target::Column::TargetId,
                        target::Column::Kind,
                        target::Column::Endpoint,
                        target::Column::PublicRef,
                        target::Column::State,
                        target::Column::SealedSecret,
                        target::Column::SecretHint,
                        target::Column::Generation,
                        target::Column::UpdatedAt,
                        target::Column::UpdatedBy,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(txn)
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn delete_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let res = target::Entity::delete_by_id(org).exec(txn).await.map_err(map_err)?;
        Ok(res.rows_affected > 0)
    }

    async fn reseal_candidates(&self, header: &[u8; 9], cursor: Option<Uuid>, limit: u32) -> Result<Vec<UsageExportRow>, RepositoryError> {
        let mut query = target::Entity::find().filter(other_header(header));
        if let Some(cursor) = cursor {
            query = query.filter(target::Column::OrgId.gt(cursor));
        }
        let found = query.order_by_asc(target::Column::OrgId).limit(u64::from(limit)).all(&self.db).await.map_err(map_err)?;
        found.into_iter().map(to_row).collect()
    }

    async fn has_reseal_candidate(&self, header: &[u8; 9]) -> Result<bool, RepositoryError> {
        // The id only: this answer must not depend on the other columns of a row.
        let found: Option<Uuid> = target::Entity::find()
            .select_only()
            .column(target::Column::OrgId)
            .filter(other_header(header))
            .limit(1)
            .into_tuple()
            .one(&self.db)
            .await
            .map_err(map_err)?;
        Ok(found.is_some())
    }
}
