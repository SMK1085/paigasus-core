// SPDX-License-Identifier: Apache-2.0

//! The agent resolver of the worker (SMA-852 spec §6.2, §6.8): one query joins the inbox row to
//! its `agent` row. The row of an archived agent does not join, so the answer is `NotFound`.

use async_trait::async_trait;
use paigasus_agent_host_core::agent::{AgentDefinition, ResolvedAgent};
use paigasus_agent_host_core::context::{Compaction, ContextPolicy, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::{AgentResolver, RepositoryError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use uuid::Uuid;

/// The inbox, joined to the active agent of the same org. The join holds the org, so the same
/// UUID in another org is another agent.
const RESOLVE_SQL: &str = "SELECT a.id AS agent_id, a.name, a.model, a.instructions, a.tools, a.prompt_cache, a.overhead_budget_tokens, a.compaction, a.compact_at_tokens, a.verbatim_runs, a.summary_max_tokens, i.principal_id, \
     EXISTS (SELECT 1 FROM delivery_channel c WHERE c.org_id = i.org_id AND c.principal_id = i.principal_id AND c.enabled) AS has_delivery_channel \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id AND a.archived_at IS NULL \
     WHERE i.id = $1 AND i.org_id = $2";

/// Resolve an inbox to the stored definition of its agent.
pub struct PgAgentResolver {
    db: DatabaseConnection,
}

impl PgAgentResolver {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

fn store(e: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Store(e.to_string())
}

#[async_trait]
impl AgentResolver for PgAgentResolver {
    async fn resolve(&self, inbox: &InboxId) -> Result<ResolvedAgent, RepositoryError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, RESOLVE_SQL, [inbox.uuid().into(), inbox.org().into()]);
        let row = self.db.query_one_raw(stmt).await.map_err(store)?.ok_or(RepositoryError::NotFound)?;
        let agent: Uuid = row.try_get("", "agent_id").map_err(store)?;
        let principal: Uuid = row.try_get("", "principal_id").map_err(store)?;
        let prompt_cache: String = row.try_get("", "prompt_cache").map_err(store)?;
        let budget: i32 = row.try_get("", "overhead_budget_tokens").map_err(store)?;
        let compaction: String = row.try_get("", "compaction").map_err(store)?;
        let compact_at: Option<i64> = row.try_get("", "compact_at_tokens").map_err(store)?;
        let verbatim_runs: i32 = row.try_get("", "verbatim_runs").map_err(store)?;
        let summary_max: i64 = row.try_get("", "summary_max_tokens").map_err(store)?;
        let has_delivery_channel: bool = row.try_get("", "has_delivery_channel").map_err(store)?;
        Ok(ResolvedAgent {
            definition: AgentDefinition {
                id: AgentId::new(inbox.org(), agent),
                name: row.try_get("", "name").map_err(store)?,
                model_id: row.try_get("", "model").map_err(store)?,
                instructions: row.try_get("", "instructions").map_err(store)?,
                tool_names: row.try_get("", "tools").map_err(store)?,
                context: ContextPolicy {
                    prompt_cache: PromptCache::parse(&prompt_cache).ok_or_else(|| RepositoryError::Store(format!("unknown prompt_cache: {prompt_cache}")))?,
                    overhead_budget_tokens: u32::try_from(budget).map_err(|_| RepositoryError::Store(format!("overhead_budget_tokens out of range: {budget}")))?,
                    compaction: Compaction::parse(&compaction).ok_or_else(|| RepositoryError::Store(format!("unknown compaction: {compaction}")))?,
                    compact_at_tokens: compact_at
                        .map(|v| u32::try_from(v).map_err(|_| RepositoryError::Store(format!("compact_at_tokens out of range: {v}"))))
                        .transpose()?,
                    verbatim_runs: u32::try_from(verbatim_runs).map_err(|_| RepositoryError::Store(format!("verbatim_runs out of range: {verbatim_runs}")))?,
                    summary_max_tokens: u32::try_from(summary_max).map_err(|_| RepositoryError::Store(format!("summary_max_tokens out of range: {summary_max}")))?,
                },
            },
            principal: PrincipalId::from_uuid(principal),
            has_delivery_channel,
        })
    }
}
