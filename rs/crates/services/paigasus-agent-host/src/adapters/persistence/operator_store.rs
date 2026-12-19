// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the operator API (SMA-799).

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::RepositoryError;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use uuid::Uuid;

use crate::application::operator::{InboxFacts, OperatorStore};

/// The facts of an inbox of one org, with the name and the archive flag of its agent.
const INBOX_FACTS_SQL: &str = "SELECT i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, \
     (a.archived_at IS NOT NULL) AS archived \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE i.id = $1 AND i.org_id = $2";

fn store_err(e: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Store(e.to_string())
}

/// The Postgres [`OperatorStore`].
#[derive(Debug, Clone)]
pub struct PgOperatorStore {
    db: DatabaseConnection,
}

impl PgOperatorStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl OperatorStore for PgOperatorStore {
    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, RepositoryError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, INBOX_FACTS_SQL, [inbox.uuid().into(), inbox.org().into()]);
        let Some(row) = self.db.query_one_raw(stmt).await.map_err(store_err)? else {
            return Ok(None);
        };
        let org: Uuid = row.try_get("", "org_id").map_err(store_err)?;
        let agent: Uuid = row.try_get("", "agent_id").map_err(store_err)?;
        let principal: Uuid = row.try_get("", "principal_id").map_err(store_err)?;
        Ok(Some(InboxFacts {
            inbox: InboxId::new(org, inbox.uuid()),
            agent: AgentId::new(org, agent),
            agent_name: row.try_get("", "agent_name").map_err(store_err)?,
            agent_archived: row.try_get("", "archived").map_err(store_err)?,
            principal: PrincipalId::from_uuid(principal),
        }))
    }
}
