// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `AgentPolicyRepository` (SMA-793). It stores the versions of the agent
//! policy set of an organization in `agent_policy_set` (migration m0019).
//!
//! A writer supersedes the old live row and then inserts the new live row, in the transaction
//! of the caller. The primary key `(org_id, version)` decides a race: the second of two writers
//! gets a unique violation. The adapter maps it to the version conflict. The adapter does not
//! write to the outbox. The service that calls the port does that.

use super::map_err;
use super::uow::recover_txn;
use async_trait::async_trait;
use paigasus_iam_core::agent_policy::{AgentPolicyRepository, AgentPolicyVersion};
use paigasus_iam_core::{ConflictKind, RepositoryError, Transaction};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, SqlErr, Statement};
use uuid::Uuid;

/// Cheap to clone: `DatabaseConnection` is an `Arc`-backed pool handle.
#[derive(Clone)]
pub struct PgAgentPolicyRepository {
    db: DatabaseConnection,
}

impl PgAgentPolicyRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgAgentPolicyRepository { db }
    }
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("agent policy storage: {what}"))))
}

fn to_i64(v: u64) -> Result<i64, RepositoryError> {
    i64::try_from(v).map_err(|_| corrupt("a version does not fit in a BIGINT"))
}

#[async_trait]
impl AgentPolicyRepository for PgAgentPolicyRepository {
    async fn live(&self, org: Uuid) -> Result<Option<AgentPolicyVersion>, RepositoryError> {
        let stmt = Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT version, source, cedar, schema_revision, created_by, created_at FROM agent_policy_set WHERE org_id = $1 AND status = 'live'",
            [org.into()],
        );
        let Some(row) = self.db.query_one_raw(stmt).await.map_err(map_err)? else {
            return Ok(None);
        };
        let version: i64 = row.try_get("", "version").map_err(map_err)?;
        let schema_revision: i32 = row.try_get("", "schema_revision").map_err(map_err)?;
        Ok(Some(AgentPolicyVersion {
            org,
            version: u64::try_from(version).map_err(|_| corrupt("a stored version is negative"))?,
            source: row.try_get("", "source").map_err(map_err)?,
            cedar: row.try_get("", "cedar").map_err(map_err)?,
            schema_revision: u32::try_from(schema_revision).map_err(|_| corrupt("a stored schema_revision is negative"))?,
            created_by: row.try_get("", "created_by").map_err(map_err)?,
            created_at: row.try_get("", "created_at").map_err(map_err)?,
        }))
    }

    async fn insert_live_in(&self, tx: &dyn Transaction, expected: u64, v: &AgentPolicyVersion) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        // The new version must follow the expected one. Anything else is a stale writer.
        if expected.checked_add(1) != Some(v.version) {
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        if expected > 0 {
            let superseded = txn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "UPDATE agent_policy_set SET status = 'superseded' WHERE org_id = $1 AND version = $2 AND status = 'live'",
                    [v.org.into(), to_i64(expected)?.into()],
                ))
                .await
                .map_err(map_err)?;
            if superseded.rows_affected() == 0 {
                return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
            }
        }
        let inserted = txn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO agent_policy_set (org_id, version, source, cedar, schema_revision, status, created_by, created_at) VALUES ($1, $2, $3, $4, $5, 'live', $6, $7)",
                [
                    v.org.into(),
                    to_i64(v.version)?.into(),
                    v.source.clone().into(),
                    v.cedar.clone().into(),
                    i32::try_from(v.schema_revision).map_err(|_| corrupt("schema_revision does not fit in an INTEGER"))?.into(),
                    v.created_by.clone().into(),
                    v.created_at.into(),
                ],
            ))
            .await;
        match inserted {
            Ok(_) => Ok(()),
            // A racing writer made the same version first.
            Err(e) if matches!(e.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)),
            Err(e) => Err(map_err(e)),
        }
    }
}
