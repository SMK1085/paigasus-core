// SPDX-License-Identifier: Apache-2.0

//! `PgSessionReader`: the read side of the session for compaction (SMA-791).

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{RunId, ThreadId};
use paigasus_agent_host_core::ports::{SessionReader, SessionTail, StoreError};
use paigasus_agent_host_core::run::{SessionRow, StoredRow, ThreadGuard};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};

use super::session_store::read_session;

/// The organization of a thread: the run id of a stored row carries it.
const ORG_SQL: &str = "SELECT i.org_id FROM thread t JOIN inbox i ON i.id = t.inbox_id WHERE t.id = $1";

const GUARD_SQL: &str = "SELECT compaction_failures, compacted_at_tokens, open_deferral, closed FROM thread WHERE id = $1";

/// The reader over the pool.
pub struct PgSessionReader {
    pub db: DatabaseConnection,
}

fn store(e: impl std::fmt::Display) -> StoreError {
    StoreError(e.to_string())
}

fn stored(org: uuid::Uuid, (sequence, run, kind, payload): (i64, uuid::Uuid, String, serde_json::Value)) -> StoredRow {
    StoredRow {
        sequence,
        run: RunId::new(org, run),
        row: SessionRow { kind, payload },
    }
}

#[async_trait]
impl SessionReader for PgSessionReader {
    async fn read_guard(&self, thread: &ThreadId) -> Result<ThreadGuard, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, GUARD_SQL, [thread.uuid().into()]);
        let row = self.db.query_one_raw(stmt).await.map_err(store)?.ok_or_else(|| StoreError("the thread does not exist".to_string()))?;
        let failures: i32 = row.try_get("", "compaction_failures").map_err(store)?;
        let mark: Option<i32> = row.try_get("", "compacted_at_tokens").map_err(store)?;
        Ok(ThreadGuard {
            failures: u32::try_from(failures).map_err(store)?,
            compacted_at_tokens: mark.map(u32::try_from).transpose().map_err(store)?,
            open_deferral: row.try_get("", "open_deferral").map_err(store)?,
            closed: row.try_get("", "closed").map_err(store)?,
        })
    }

    async fn read_tail(&self, thread: &ThreadId) -> Result<SessionTail, StoreError> {
        let org_row = Statement::from_sql_and_values(DatabaseBackend::Postgres, ORG_SQL, [thread.uuid().into()]);
        let org: uuid::Uuid = self
            .db
            .query_one_raw(org_row)
            .await
            .map_err(store)?
            .ok_or_else(|| StoreError("the thread does not exist".to_string()))?
            .try_get("", "org_id")
            .map_err(store)?;
        let read = read_session(&self.db, thread.uuid(), None).await.map_err(store)?;
        Ok(SessionTail {
            summary: read.summary_row.map(|r| stored(org, r)),
            covers_through: read.covers_through,
            rows: read.rows.into_iter().map(|r| stored(org, r)).collect(),
        })
    }
}
