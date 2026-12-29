// SPDX-License-Identifier: Apache-2.0

//! The Postgres adapter of `AgentRegistry` (SMA-852, spec §6.3 and §6.4).

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::context::{Compaction, ContextPolicy, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::inbox::Inbox;
use paigasus_agent_host_core::ports::{AgentRegistry, RunCapabilities};
use paigasus_agent_host_core::registry::{AgentFields, AgentRecord, AgentWrite, FieldsCheck, GatewayModels, InboxRecord, PAGE_SIZE_DEFAULT, Page, PageRequest, RegistryError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, QueryResult, SqlErr, Statement, TransactionTrait, Value};
use uuid::Uuid;

use super::pending_calls::{CleanupCounts, close_thread_with_cleanup};
use super::time::from_micros;

/// The name of the partial unique index on the name of an active agent.
pub(super) const NAME_INDEX: &str = "agent_org_name_active";

/// The columns that `row_to_agent` reads. Times cross the boundary as epoch microseconds.
macro_rules! agent_columns {
    () => {
        "id, org_id, name, model, instructions, tools, prompt_cache, overhead_budget_tokens, compaction, compact_at_tokens, verbatim_runs, summary_max_tokens, egress_domains, version, \
         (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_us, \
         (EXTRACT(EPOCH FROM updated_at) * 1000000)::bigint AS updated_us, \
         (EXTRACT(EPOCH FROM archived_at) * 1000000)::bigint AS archived_us"
    };
}

const INSERT_AGENT_SQL: &str = concat!(
    "INSERT INTO agent (id, org_id, name, model, instructions, tools, prompt_cache, overhead_budget_tokens, compaction, compact_at_tokens, verbatim_runs, summary_max_tokens, egress_domains) VALUES ($2, $1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING ",
    agent_columns!()
);

// Every statement of this file that reads `agent` and does not go through an inbox names the kind
// (SMA-1039 spec 5.5). An external agent has no model and no inbox, and `AgentService` treats it as
// an unknown id. `tests/agent_kind_pg.rs` has one test for each filter. A statement is `pub` when
// that test must run it alone.

pub const GET_AGENT_SQL: &str = concat!("SELECT ", agent_columns!(), " FROM agent WHERE id = $1 AND kind = 'hosted'");

pub const LOCK_AGENT_ROW_SQL: &str = concat!("SELECT ", agent_columns!(), " FROM agent WHERE org_id = $1 AND id = $2 AND kind = 'hosted' FOR UPDATE");

const LIST_AGENTS_SQL: &str = concat!(
    "SELECT ",
    agent_columns!(),
    " FROM agent WHERE org_id = $1 AND kind = 'hosted' AND ($2 OR archived_at IS NULL) AND ($3::uuid IS NULL OR id > $3) ORDER BY id LIMIT $4"
);

pub const UPDATE_AGENT_SQL: &str = concat!(
    "UPDATE agent SET name = $4, model = $5, instructions = $6, tools = $7, prompt_cache = $8, overhead_budget_tokens = $9, compaction = $10, compact_at_tokens = $11, verbatim_runs = $12, summary_max_tokens = $13, egress_domains = $14, version = version + 1, updated_at = now() \
     WHERE org_id = $1 AND id = $2 AND kind = 'hosted' AND version = $3 AND archived_at IS NULL RETURNING ",
    agent_columns!()
);

const ARCHIVE_AGENT_SQL: &str = concat!(
    "UPDATE agent SET archived_at = COALESCE(archived_at, now()) WHERE org_id = $1 AND id = $2 AND kind = 'hosted' RETURNING ",
    agent_columns!()
);

/// `$1` = org, `$2` = name. Does an active external agent hold the name? It runs after a conflict on
/// `NAME_INDEX`, only to choose the text of the answer. The conflict check itself covers the two
/// kinds on purpose, so the insert and the update of an agent have no filter for it.
const NAME_HELD_BY_EXTERNAL_SQL: &str = "SELECT EXISTS (SELECT 1 FROM agent WHERE org_id = $1 AND name = $2 AND kind = 'external' AND archived_at IS NULL) AS held";

/// Cancels the live (`active` or `paused`) timers of every origin of the agent's inboxes. The
/// subquery locks the rows in id order, the same order as `apply_in`, so the two cannot deadlock.
const CANCEL_TIMERS_SQL: &str = "UPDATE timer SET status = 'cancelled', updated_at = now() \
     WHERE id IN (SELECT t.id FROM timer t JOIN inbox i ON i.id = t.inbox_id \
     WHERE i.org_id = $1 AND i.agent_id = $2 AND t.status IN ('active', 'paused') ORDER BY t.id FOR UPDATE OF t)";

/// `$1` = org, `$2` = agent. The threads of the agent's inboxes with an open deferral, locked in
/// id order. `FOR NO KEY UPDATE` does not block the key-share lock of an event insert on the
/// thread, so a reply that holds a pending call row can still insert its event and commit.
const DEFERRED_THREADS_SQL: &str = "SELECT t.id, t.inbox_id FROM thread t JOIN inbox i ON i.id = t.inbox_id \
     WHERE i.org_id = $1 AND i.agent_id = $2 AND t.open_deferral ORDER BY t.id FOR NO KEY UPDATE OF t";

const LOCK_AGENT_SQL: &str = "SELECT archived_at IS NOT NULL AS archived FROM agent WHERE org_id = $1 AND id = $2 AND kind = 'hosted' FOR SHARE";

/// A conflict on `(agent_id, principal_id)` writes nothing, so the transaction stays usable and
/// the code can read the existing inbox. A conflict on the primary key still raises an error.
const INSERT_INBOX_SQL: &str = "INSERT INTO inbox (id, org_id, agent_id, principal_id) VALUES ($1, $2, $3, $4) \
     ON CONFLICT (agent_id, principal_id) DO NOTHING \
     RETURNING (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_us";

const EXISTING_INBOX_SQL: &str = "SELECT id FROM inbox WHERE agent_id = $1 AND principal_id = $2";

/// The select of `row_to_inbox`.
macro_rules! inbox_select {
    () => {
        "SELECT i.id, i.org_id, i.agent_id, i.principal_id, \
         (EXTRACT(EPOCH FROM i.created_at) * 1000000)::bigint AS created_us, \
         (EXTRACT(EPOCH FROM a.archived_at) * 1000000)::bigint AS archived_us \
         FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id "
    };
}

const GET_INBOX_SQL: &str = concat!(inbox_select!(), "WHERE i.id = $1");

const LIST_INBOXES_SQL: &str = concat!(inbox_select!(), "WHERE i.org_id = $1 AND i.agent_id = $2 AND ($3::uuid IS NULL OR i.id > $3) ORDER BY i.id LIMIT $4");

/// The key of the transaction-scoped advisory lock that serializes every agent write on a gateway
/// model (SMA-851 D3). It must not be the key of another lock: the migration lock of this host is
/// 5_580_786, and IAM has 5_580_559, 5_580_467 and 5_580_781.
pub const GATEWAY_ORG_LOCK_KEY: i64 = 5_580_851;

const GATEWAY_ORG_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock($1)";

/// The organizations of the active agents on a gateway model, the agent of the write excluded.
pub const GATEWAY_ORGS_SQL: &str = "SELECT DISTINCT org_id FROM agent WHERE kind = 'hosted' AND archived_at IS NULL AND model = ANY($1) AND id <> $2";

/// Is an active agent of another organization on a gateway model?
const GATEWAY_ORG_TAKEN_SQL: &str = "SELECT EXISTS (SELECT 1 FROM agent WHERE kind = 'hosted' AND archived_at IS NULL AND model = ANY($1) AND org_id <> $2) AS taken";

const ACTIVE_MODELS_SQL: &str = "SELECT id, org_id, model FROM agent WHERE kind = 'hosted' AND archived_at IS NULL ORDER BY id";

/// The agent registry on a Postgres pool.
#[derive(Debug, Clone)]
pub struct PgAgentRegistry {
    db: DatabaseConnection,
}

impl PgAgentRegistry {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// The error of a conflict on `NAME_INDEX`. The failed statement ended its transaction, so this
    /// read runs on the pool. A holder that is archived in between gives the general answer.
    async fn name_taken(&self, org: Uuid, name: &str) -> RegistryError {
        let held = match self.db.query_one_raw(stmt(NAME_HELD_BY_EXTERNAL_SQL, vec![org.into(), name.into()])).await {
            Ok(row) => row.is_some_and(|row| row.try_get("", "held").unwrap_or(false)),
            Err(e) => return store(e),
        };
        if held { RegistryError::NameTakenByExternal } else { RegistryError::NameTaken }
    }

    /// The active hosted agents with their model ids, for the boot warning.
    pub async fn active_models(&self) -> Result<Vec<(AgentId, String)>, RegistryError> {
        let stmt = Statement::from_string(DatabaseBackend::Postgres, ACTIVE_MODELS_SQL.to_string());
        let rows = self.db.query_all_raw(stmt).await.map_err(store)?;
        rows.iter()
            .map(|row| {
                let id: Uuid = row.try_get("", "id").map_err(store)?;
                let org: Uuid = row.try_get("", "org_id").map_err(store)?;
                let model: String = row.try_get("", "model").map_err(store)?;
                Ok((AgentId::new(org, id), model))
            })
            .collect()
    }
}

/// The boot warning (SMA-852 spec §6.7): one `warn!` for each active agent whose model is not in
/// `caps`. The boot goes on: such an agent is not served until a host binds its model. It returns
/// the number of warnings.
pub async fn warn_unknown_models(registry: &PgAgentRegistry, caps: &dyn RunCapabilities) -> Result<usize, RegistryError> {
    let mut warned = 0;
    for (id, model) in registry.active_models().await? {
        if !caps.has_model(&model) {
            tracing::warn!(agent = %id.as_prn().canonical(), model = %model, "an active agent names a model that this host does not serve; its events wait");
            warned += 1;
        }
    }
    Ok(warned)
}

/// Take the lock of the gateway writes in `tx`. Postgres releases it at the commit or the
/// rollback. Under `READ COMMITTED` each later statement of `tx` sees every write that committed
/// before the lock was free, so the check after the write sees the agent of a concurrent writer.
async fn lock_gateway_writes(tx: &DatabaseTransaction) -> Result<(), RegistryError> {
    tx.query_one_raw(stmt(GATEWAY_ORG_LOCK_SQL, vec![GATEWAY_ORG_LOCK_KEY.into()])).await.map_err(store)?;
    Ok(())
}

/// The one-organization rule after the write of `id`, in the same transaction (SMA-851 D3). The
/// rule itself is [`GatewayModels::check_one_org`].
async fn check_gateway_org(tx: &DatabaseTransaction, gateway: &GatewayModels, id: &AgentId) -> Result<(), RegistryError> {
    let rows = tx.query_all_raw(stmt(GATEWAY_ORGS_SQL, vec![gateway.names().to_vec().into(), id.uuid().into()])).await.map_err(store)?;
    let others = rows.iter().map(|row| row.try_get::<Uuid>("", "org_id").map_err(store)).collect::<Result<Vec<_>, _>>()?;
    GatewayModels::check_one_org(id.org(), &others)
}

pub(super) fn store(e: impl std::fmt::Display) -> RegistryError {
    RegistryError::Store(e.to_string())
}

pub(super) fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

/// True when the error is a unique violation of the index or constraint `name`.
pub(super) fn is_unique_violation(e: &DbErr, name: &str) -> bool {
    matches!(e.sql_err(), Some(SqlErr::UniqueConstraintViolation(msg)) if msg.contains(name))
}

/// The budget as the `integer` column takes it. The caller checks the range before the write, so
/// an overflow is a defect of the caller and not a database error.
fn policy_budget(fields: &AgentFields) -> Result<i32, RegistryError> {
    i32::try_from(fields.context.overhead_budget_tokens).map_err(|_| RegistryError::Invalid("overhead_budget_tokens"))
}

/// `verbatim_runs` as the `integer` column takes it. The caller checks the range before the write.
fn policy_verbatim_runs(fields: &AgentFields) -> Result<i32, RegistryError> {
    i32::try_from(fields.context.verbatim_runs).map_err(|_| RegistryError::Invalid("verbatim_runs"))
}

/// `compact_at_tokens` as the `bigint` column takes it.
fn policy_compact_at(fields: &AgentFields) -> Option<i64> {
    fields.context.compact_at_tokens.map(i64::from)
}

pub(super) fn opt_time(us: Option<i64>) -> Result<Option<Timestamp>, RegistryError> {
    us.map(|us| from_micros(us).map_err(store)).transpose()
}

fn row_to_agent(row: &QueryResult) -> Result<AgentRecord, RegistryError> {
    let id: Uuid = row.try_get("", "id").map_err(store)?;
    let org: Uuid = row.try_get("", "org_id").map_err(store)?;
    let version: i64 = row.try_get("", "version").map_err(store)?;
    let prompt_cache: String = row.try_get("", "prompt_cache").map_err(store)?;
    let budget: i32 = row.try_get("", "overhead_budget_tokens").map_err(store)?;
    let compaction: String = row.try_get("", "compaction").map_err(store)?;
    let compact_at: Option<i64> = row.try_get("", "compact_at_tokens").map_err(store)?;
    let verbatim_runs: i32 = row.try_get("", "verbatim_runs").map_err(store)?;
    let summary_max: i64 = row.try_get("", "summary_max_tokens").map_err(store)?;
    Ok(AgentRecord {
        definition: AgentDefinition {
            id: AgentId::new(org, id),
            name: row.try_get("", "name").map_err(store)?,
            model_id: row.try_get("", "model").map_err(store)?,
            instructions: row.try_get("", "instructions").map_err(store)?,
            tool_names: row.try_get("", "tools").map_err(store)?,
            context: ContextPolicy {
                prompt_cache: PromptCache::parse(&prompt_cache).ok_or_else(|| RegistryError::Store(format!("unknown prompt_cache: {prompt_cache}")))?,
                overhead_budget_tokens: u32::try_from(budget).map_err(|_| RegistryError::Store(format!("overhead_budget_tokens out of range: {budget}")))?,
                compaction: Compaction::parse(&compaction).ok_or_else(|| RegistryError::Store(format!("unknown compaction: {compaction}")))?,
                compact_at_tokens: compact_at
                    .map(|v| u32::try_from(v).map_err(|_| RegistryError::Store(format!("compact_at_tokens out of range: {v}"))))
                    .transpose()?,
                verbatim_runs: u32::try_from(verbatim_runs).map_err(|_| RegistryError::Store(format!("verbatim_runs out of range: {verbatim_runs}")))?,
                summary_max_tokens: u32::try_from(summary_max).map_err(|_| RegistryError::Store(format!("summary_max_tokens out of range: {summary_max}")))?,
            },
        },
        egress_domains: row.try_get("", "egress_domains").map_err(store)?,
        version: u64::try_from(version).map_err(|_| RegistryError::Store(format!("version out of range: {version}")))?,
        created_at: from_micros(row.try_get("", "created_us").map_err(store)?).map_err(store)?,
        updated_at: from_micros(row.try_get("", "updated_us").map_err(store)?).map_err(store)?,
        archived_at: opt_time(row.try_get("", "archived_us").map_err(store)?)?,
    })
}

fn row_to_inbox(row: &QueryResult) -> Result<InboxRecord, RegistryError> {
    let id: Uuid = row.try_get("", "id").map_err(store)?;
    let org: Uuid = row.try_get("", "org_id").map_err(store)?;
    let agent: Uuid = row.try_get("", "agent_id").map_err(store)?;
    let principal: Uuid = row.try_get("", "principal_id").map_err(store)?;
    let created_at = from_micros(row.try_get("", "created_us").map_err(store)?).map_err(store)?;
    let inbox = Inbox::new(InboxId::new(org, id), AgentId::new(org, agent), PrincipalId::from_uuid(principal), created_at).map_err(store)?;
    Ok(InboxRecord {
        inbox,
        agent_archived_at: opt_time(row.try_get("", "archived_us").map_err(store)?)?,
    })
}

/// The size of a page, and the SQL limit: one more row than the page, to see whether a next page
/// exists.
pub(super) fn page_limit(page: PageRequest) -> (usize, i64) {
    let size = if page.size == 0 { PAGE_SIZE_DEFAULT } else { page.size };
    (size as usize, i64::from(size) + 1)
}

/// Cut the extra row off and set `next_after` to the id of the last returned row.
pub(super) fn finish_page<T>(mut items: Vec<T>, size: usize, id_of: impl Fn(&T) -> Uuid) -> Page<T> {
    let next_after = if items.len() > size {
        items.truncate(size);
        items.last().map(id_of)
    } else {
        None
    };
    Page { items, next_after }
}

#[async_trait]
impl AgentRegistry for PgAgentRegistry {
    async fn create(&self, id: &AgentId, fields: &AgentFields, gateway: Option<&GatewayModels>) -> Result<AgentRecord, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        if gateway.is_some() {
            lock_gateway_writes(&tx).await?;
        }
        let values = vec![
            id.org().into(),
            id.uuid().into(),
            fields.name.clone().into(),
            fields.model_id.clone().into(),
            fields.instructions.clone().into(),
            fields.tool_names.clone().into(),
            fields.context.prompt_cache.as_str().into(),
            policy_budget(fields)?.into(),
            fields.context.compaction.as_str().into(),
            policy_compact_at(fields).into(),
            policy_verbatim_runs(fields)?.into(),
            i64::from(fields.context.summary_max_tokens).into(),
            fields.egress_domains.clone().into(),
        ];
        let record = match tx.query_one_raw(stmt(INSERT_AGENT_SQL, values)).await {
            Ok(Some(row)) => row_to_agent(&row)?,
            Ok(None) => return Err(RegistryError::Store("the insert of an agent returned no row".to_string())),
            Err(e) if is_unique_violation(&e, NAME_INDEX) => {
                drop(tx);
                return Err(self.name_taken(id.org(), &fields.name).await);
            }
            Err(e) => return Err(store(e)),
        };
        // A refusal drops `tx`, so the insert rolls back.
        if let Some(gateway) = gateway {
            check_gateway_org(&tx, gateway, id).await?;
        }
        tx.commit().await.map_err(store)?;
        Ok(record)
    }

    async fn get(&self, id: Uuid) -> Result<Option<AgentRecord>, RegistryError> {
        let row = self.db.query_one_raw(stmt(GET_AGENT_SQL, vec![id.into()])).await.map_err(store)?;
        row.as_ref().map(row_to_agent).transpose()
    }

    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<AgentRecord>, RegistryError> {
        let (size, limit) = page_limit(page);
        let rows = self
            .db
            .query_all_raw(stmt(LIST_AGENTS_SQL, vec![org.into(), include_archived.into(), page.after.into(), limit.into()]))
            .await
            .map_err(store)?;
        let items = rows.iter().map(row_to_agent).collect::<Result<Vec<_>, _>>()?;
        Ok(finish_page(items, size, |a| a.definition.id.uuid()))
    }

    async fn update(&self, id: &AgentId, version: u64, write: &AgentWrite, gateway: Option<&GatewayModels>, check: FieldsCheck<'_>) -> Result<AgentRecord, RegistryError> {
        let version = i64::try_from(version).map_err(|_| RegistryError::Invalid("version"))?;
        let tx = self.db.begin().await.map_err(store)?;
        if gateway.is_some() {
            lock_gateway_writes(&tx).await?;
        }
        // Lock the row. A concurrent update waits here, so the merge below reads the policy that
        // is stored at the time of the write. A return before the commit drops `tx` and rolls back.
        let row = tx.query_one_raw(stmt(LOCK_AGENT_ROW_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
        let current = row.as_ref().map(row_to_agent).transpose()?.ok_or(RegistryError::NotFound)?;
        if current.archived_at.is_some() {
            return Err(RegistryError::Archived);
        }
        let current_version = i64::try_from(current.version).map_err(|_| RegistryError::Invalid("version"))?;
        if current_version != version {
            return Err(RegistryError::VersionMismatch { current: current.version });
        }
        let fields = write.clone().resolve(&current.definition.context, &current.egress_domains);
        check(&fields)?;
        let values = vec![
            id.org().into(),
            id.uuid().into(),
            version.into(),
            fields.name.clone().into(),
            fields.model_id.clone().into(),
            fields.instructions.clone().into(),
            fields.tool_names.clone().into(),
            fields.context.prompt_cache.as_str().into(),
            policy_budget(&fields)?.into(),
            fields.context.compaction.as_str().into(),
            policy_compact_at(&fields).into(),
            policy_verbatim_runs(&fields)?.into(),
            i64::from(fields.context.summary_max_tokens).into(),
            fields.egress_domains.clone().into(),
        ];
        let record = match tx.query_one_raw(stmt(UPDATE_AGENT_SQL, values)).await {
            Ok(Some(row)) => row_to_agent(&row)?,
            Ok(None) => return Err(RegistryError::Store("the update of a locked agent matched no row".to_string())),
            Err(e) if is_unique_violation(&e, NAME_INDEX) => {
                drop(tx);
                return Err(self.name_taken(id.org(), &fields.name).await);
            }
            Err(e) => return Err(store(e)),
        };
        if let Some(gateway) = gateway {
            check_gateway_org(&tx, gateway, id).await?;
        }
        tx.commit().await.map_err(store)?;
        Ok(record)
    }

    async fn gateway_org_taken(&self, org: Uuid, gateway: &GatewayModels) -> Result<bool, RegistryError> {
        let statement = stmt(GATEWAY_ORG_TAKEN_SQL, vec![gateway.names().to_vec().into(), org.into()]);
        let row = self
            .db
            .query_one_raw(statement)
            .await
            .map_err(store)?
            .ok_or_else(|| RegistryError::Store("the gateway read gave no row".to_owned()))?;
        row.try_get("", "taken").map_err(store)
    }

    async fn archive(&self, id: &AgentId) -> Result<AgentRecord, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let row = tx.query_one_raw(stmt(ARCHIVE_AGENT_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
        let Some(row) = row else {
            return Err(RegistryError::NotFound);
        };
        let record = row_to_agent(&row)?;
        // The thread-close cleanup of every deferred thread (C43) comes before the timer cancel.
        // So the lock order is the thread row, the pending call rows, then the timer rows, as in
        // the run commit. The other order can deadlock with a run commit that closes the thread.
        let threads = tx.query_all_raw(stmt(DEFERRED_THREADS_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
        let mut cleanup = CleanupCounts::default();
        for t in threads {
            let thread: Uuid = t.try_get("", "id").map_err(store)?;
            let inbox: Uuid = t.try_get("", "inbox_id").map_err(store)?;
            cleanup.add(close_thread_with_cleanup(&tx, inbox, thread, &[]).await.map_err(store)?);
        }
        tx.execute_raw(stmt(CANCEL_TIMERS_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        // The archive committed, so the rows that the cleanup resolved count now.
        cleanup.record(None);
        Ok(record)
    }

    async fn create_inbox(&self, id: &InboxId, agent: &AgentId, principal: &PrincipalId) -> Result<InboxRecord, RegistryError> {
        // The org check of `Inbox::new` runs before any SQL.
        Inbox::new(id.clone(), agent.clone(), principal.clone(), Timestamp::UNIX_EPOCH).map_err(|_| RegistryError::Invalid("org"))?;
        let tx = self.db.begin().await.map_err(store)?;
        // FOR SHARE conflicts with the archive UPDATE, so a bind cannot commit after an archive.
        let locked = tx.query_one_raw(stmt(LOCK_AGENT_SQL, vec![agent.org().into(), agent.uuid().into()])).await.map_err(store)?;
        let Some(locked) = locked else {
            return Err(RegistryError::NotFound);
        };
        if locked.try_get::<bool>("", "archived").map_err(store)? {
            return Err(RegistryError::Archived);
        }
        let values = vec![id.uuid().into(), agent.org().into(), agent.uuid().into(), principal.uuid().into()];
        let Some(row) = tx.query_one_raw(stmt(INSERT_INBOX_SQL, values)).await.map_err(store)? else {
            let existing = tx.query_one_raw(stmt(EXISTING_INBOX_SQL, vec![agent.uuid().into(), principal.uuid().into()])).await.map_err(store)?;
            let existing: Uuid = existing
                .ok_or_else(|| RegistryError::Store("the inbox of a conflicting bind is gone".to_string()))?
                .try_get("", "id")
                .map_err(store)?;
            return Err(RegistryError::InboxExists(InboxId::new(agent.org(), existing)));
        };
        let created_at = from_micros(row.try_get("", "created_us").map_err(store)?).map_err(store)?;
        tx.commit().await.map_err(store)?;
        let inbox = Inbox::new(id.clone(), agent.clone(), principal.clone(), created_at).map_err(store)?;
        Ok(InboxRecord { inbox, agent_archived_at: None })
    }

    async fn get_inbox(&self, id: Uuid) -> Result<Option<InboxRecord>, RegistryError> {
        let row = self.db.query_one_raw(stmt(GET_INBOX_SQL, vec![id.into()])).await.map_err(store)?;
        row.as_ref().map(row_to_inbox).transpose()
    }

    async fn list_inboxes(&self, agent: &AgentId, page: PageRequest) -> Result<Page<InboxRecord>, RegistryError> {
        let (size, limit) = page_limit(page);
        let rows = self
            .db
            .query_all_raw(stmt(LIST_INBOXES_SQL, vec![agent.org().into(), agent.uuid().into(), page.after.into(), limit.into()]))
            .await
            .map_err(store)?;
        let items = rows.iter().map(row_to_inbox).collect::<Result<Vec<_>, _>>()?;
        Ok(finish_page(items, size, |r| r.inbox.id().uuid()))
    }
}
