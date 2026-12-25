// SPDX-License-Identifier: Apache-2.0

//! The Postgres adapter of `InboxSampler` (SMA-910 spec §5.3). One statement reads the lag, the
//! pending count and the archived-pending count. It shares the agent filter of `acquire_next`
//! (`active_agent_join!`), so the lag and the pending count cover the inboxes that this binary
//! can take.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_agent_host_core::registry::{ServedModels, ServedOrg};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement, TransactionTrait};
use uuid::Uuid;

use crate::application::inbox_sampler::{InboxSample, InboxSampler, PENDING_CAP, ROLLBACK_MARGIN};

/// `$1` = the model ids that this binary serves, `$2` = `PENDING_CAP`, `$3` = the served org (NULL
/// for every org, SMA-986). Each sub-select is not
/// correlated, so Postgres runs it once (an InitPlan).
///
/// - `lag`: the age in seconds, on the database clock, of the oldest due pending event of an
///   inbox of an active agent with a served model, or 0. The base time is
///   `GREATEST(received_at, not_before)`, the time when the event became due. It has no lease
///   and no lock filter: an event in a leased inbox counts, so a backlog behind a long or stuck
///   run shows.
/// - `pending`: the pending events of the same inboxes, due or not, at most `$2`. An event that a
///   run holds stays `pending` until the run commit, so it counts.
/// - `archived_pending`: the pending events of the inboxes whose agent is archived.
const SAMPLE_SQL: &str = concat!(
    "SELECT \
     (SELECT COALESCE(EXTRACT(EPOCH FROM now() - min(GREATEST(e.received_at, e.not_before)))::float8, 0) \
        FROM inbox_event e JOIN inbox j ON j.id = e.inbox_id ",
    active_agent_join!("j", "$1", "$3"),
    " WHERE e.status = 'pending' AND e.not_before <= now()) AS lag, \
     (SELECT count(*) FROM (SELECT 1 FROM inbox_event e JOIN inbox j ON j.id = e.inbox_id ",
    active_agent_join!("j", "$1", "$3"),
    " WHERE e.status = 'pending' LIMIT $2) p)::bigint AS pending, ",
    archived_pending_select!(),
    " AS archived_pending"
);

/// The inbox sampler on a Postgres pool.
#[derive(Debug, Clone)]
pub struct PgInboxSampler {
    db: DatabaseConnection,
    models: Arc<dyn ServedModels>,
    timeout: Duration,
}

impl PgInboxSampler {
    /// `models` are the model ids that this binary serves; an empty list reads lag 0 and pending
    /// 0, and still reads the archived-pending count. `timeout` is the statement timeout and the
    /// client deadline of one read. The sampler reads `models` at each sample (SMA-986).
    #[must_use]
    pub fn new(db: DatabaseConnection, models: Arc<dyn ServedModels>, timeout: Duration) -> Self {
        Self { db, models, timeout }
    }
}

#[async_trait]
impl InboxSampler for PgInboxSampler {
    async fn sample(&self) -> Result<InboxSample, RepositoryError> {
        // The shape of `PgScheduler::due_lag`. The read runs in a short transaction with a
        // statement timeout. The statement timeout is a server-side limit and does not bound a
        // stalled connection, so every step also has a client-side deadline. The transaction
        // stays outside each timed step, so a timeout ends in an explicit rollback and never in a
        // drop of an open transaction.
        let deadline = tokio::time::Instant::now() + self.timeout;
        let timed_out = || RepositoryError::Store(format!("the inbox sample took longer than {} ms", self.timeout.as_millis()));
        let store_err = |e: DbErr| RepositoryError::Store(e.to_string());
        let txn = tokio::time::timeout_at(deadline, self.db.begin()).await.map_err(|_| timed_out())?.map_err(store_err)?;
        let ms = self.timeout.as_millis().max(1);
        let cap = i64::try_from(PENDING_CAP).unwrap_or(i64::MAX);
        // SMA-986 C13: the same inboxes as the take. An unknown org serves nothing.
        let (models, org): (Vec<String>, Option<Uuid>) = match self.models.org() {
            ServedOrg::Any => (self.models.names().to_vec(), None),
            ServedOrg::Only(org) => (self.models.names().to_vec(), Some(org)),
            ServedOrg::Unknown => (Vec::new(), None),
        };
        let read = tokio::time::timeout_at(deadline, async {
            txn.execute_unprepared(&format!("SET LOCAL statement_timeout = '{ms}ms'")).await?;
            txn.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, SAMPLE_SQL, [models.into(), cap.into(), org.into()]))
                .await
        })
        .await;
        let row = match read {
            Ok(Ok(Some(row))) => row,
            other => {
                let error = match other {
                    Ok(Ok(_)) => RepositoryError::Store("the inbox sample returned no row".to_string()),
                    Ok(Err(e)) => store_err(e),
                    Err(_) => timed_out(),
                };
                // Its error does not change the answer.
                let _ = tokio::time::timeout(ROLLBACK_MARGIN, txn.rollback()).await;
                return Err(error);
            }
        };
        tokio::time::timeout_at(deadline, txn.commit()).await.map_err(|_| timed_out())?.map_err(store_err)?;
        let count = |column: &str| -> Result<u64, RepositoryError> {
            let n: i64 = row.try_get("", column).map_err(store_err)?;
            Ok(u64::try_from(n).unwrap_or(0))
        };
        Ok(InboxSample {
            lag_secs: row.try_get("", "lag").map_err(store_err)?,
            pending: count("pending")?,
            archived_pending: count("archived_pending")?,
        })
    }
}
