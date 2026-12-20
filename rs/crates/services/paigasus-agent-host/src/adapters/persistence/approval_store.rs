// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the reply endpoint (spec 6.10): read a `pending_tool_call` row with the
//! facts of its inbox, and record a decision with its inbox event in one transaction.
//!
//! The decision is a conditional update: `open → decided` only while the row is open, has no
//! decision and has not expired. The decision event goes through `insert_event_in` in the same
//! transaction, so the dedup rule of the inbox applies and a retry never writes a second event.
//!
//! A query for a row by id binds the inbox too (SMA-799), except `load` of the email path. There
//! the MAC of the token takes the place of the inbox bind: it covers the inbox, the thread and the
//! row id, so a token of one row never reads another row. The list of the queue reads no private
//! column.

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::{ArgsHash, Decision, PendingToolCallState};
use paigasus_agent_host_core::ids::{AgentId, CallId, DeferralId, EventId, InboxId, PendingCallId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::ports::{InsertOutcome, StoreError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, QueryResult, Statement, TransactionTrait};
use uuid::Uuid;

use super::inbox_repository::insert_event_in;
use super::operator_store::beyond_cursor;
use super::time::from_micros;
use crate::adapters::approvals::decision_data::{DecisionFacts, build_decision_event};
use crate::adapters::id::mint_uuid;
use crate::application::approvals::{ApprovalRow, ApprovalStore, DecideResult, PendingQuery, PendingRow, StoredApproval};
use crate::application::operator::InboxFacts;

/// The columns of a row and the org of its inbox. `p` is `pending_tool_call`, `i` is `inbox`.
/// Times cross the boundary as epoch microseconds.
macro_rules! row_columns {
    () => {
        "p.id, p.inbox_id, i.org_id, p.thread_id, p.run_id, p.deferral_id, p.call_id, p.tool, p.prompt, p.display_args, \
         p.display_truncated, p.args_hash, p.token_nonce, p.state, p.decision, p.decided_by, \
         (EXTRACT(EPOCH FROM p.expires_at) * 1000000)::bigint AS expires_us, \
         (EXTRACT(EPOCH FROM p.created_at) * 1000000)::bigint AS created_us, \
         (EXTRACT(EPOCH FROM p.decided_at) * 1000000)::bigint AS decided_us"
    };
}

/// The row with the inbox principal, the agent name and the archive flag of the agent. `$1` = id.
const LOAD_SQL: &str = concat!(
    "SELECT ",
    row_columns!(),
    ", i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM pending_tool_call p JOIN inbox i ON i.id = p.inbox_id \
     JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE p.id = $1"
);

/// The same row of one inbox. `$1` = id, `$2` = inbox, `$3` = org of the inbox.
const LOAD_IN_SQL: &str = concat!(
    "SELECT ",
    row_columns!(),
    ", i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM pending_tool_call p JOIN inbox i ON i.id = p.inbox_id \
     JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE p.id = $1 AND p.inbox_id = $2 AND i.org_id = $3"
);

/// The rows of many (inbox, id) pairs. `$1` = ids, `$2` = inbox ids (the same length: `unnest` reads
/// the two arrays together, so the pair at one place stays a pair), `$3` = org.
const LOAD_BATCH_SQL: &str = concat!(
    "SELECT ",
    row_columns!(),
    ", i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM unnest($1::uuid[], $2::uuid[]) AS k(id, inbox_id) \
     JOIN pending_tool_call p ON p.id = k.id AND p.inbox_id = k.inbox_id \
     JOIN inbox i ON i.id = p.inbox_id \
     JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE i.org_id = $3"
);

/// The principal of an inbox. It does not touch `pending_tool_call`. `$1` = inbox, `$2` = org.
const INBOX_PRINCIPAL_SQL: &str = "SELECT principal_id FROM inbox WHERE id = $1 AND org_id = $2";

/// The facts of an inbox. `$1` = inbox, `$2` = org.
const INBOX_FACTS_SQL: &str = "SELECT i.id, i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE i.id = $1 AND i.org_id = $2";

/// Step 6 of spec 6.10. `$1` = id, `$2` = decision, `$3` = approver PRN, `$4` = inbox, `$5` = org.
/// `decided_at` is the `now()` of the transaction, which is also the `time` of the event.
const DECIDE_SQL: &str = concat!(
    "UPDATE pending_tool_call AS p SET state = 'decided', decision = $2, decided_at = now(), decided_by = $3 \
     FROM inbox i WHERE i.id = p.inbox_id AND p.id = $1 AND p.inbox_id = $4 AND i.org_id = $5 \
     AND p.state = 'open' AND p.decision IS NULL AND p.expires_at > now() \
     RETURNING ",
    row_columns!()
);

/// The row after an update that changed nothing, with the expiry by the database clock.
/// `$1` = id, `$2` = inbox, `$3` = org.
const NOT_OPEN_SQL: &str = concat!(
    "SELECT ",
    row_columns!(),
    ", (p.expires_at <= now()) AS expired FROM pending_tool_call p JOIN inbox i ON i.id = p.inbox_id \
     WHERE p.id = $1 AND p.inbox_id = $2 AND i.org_id = $3"
);

/// The columns of a page of the queue: no private column. `$1` = org, `$2` = inbox or NULL,
/// `$3` = principal or NULL.
const PENDING_COLUMNS: &str = "p.id AS approval_id, i.id, i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived, \
     (EXTRACT(EPOCH FROM p.created_at) * 1000000)::bigint AS created_us, (EXTRACT(EPOCH FROM p.expires_at) * 1000000)::bigint AS expires_us";

/// A page of the queue. The row is open and not expired by the clock of the statement, and its
/// agent is not archived. The order is the earliest expiry first. With a cursor, `$4` is the time
/// in microseconds, `$5` the id, and `$6` the limit. Without one, `$4` is the limit. It is public
/// so that a test can run `EXPLAIN` on the exact text.
#[must_use]
pub fn list_pending_sql(cursor: bool) -> String {
    let mut sql = format!(
        "SELECT {PENDING_COLUMNS} FROM pending_tool_call p JOIN inbox i ON i.id = p.inbox_id \
         JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
         WHERE i.org_id = $1 AND ($2::uuid IS NULL OR p.inbox_id = $2) AND ($3::uuid IS NULL OR i.principal_id = $3) \
         AND p.state = 'open' AND p.expires_at > statement_timestamp() AND a.archived_at IS NULL"
    );
    let limit = if cursor {
        sql.push_str(" AND ");
        sql.push_str(&beyond_cursor("p", "expires_at", ">", 4, 5));
        6
    } else {
        4
    };
    sql.push_str(&format!(" ORDER BY p.expires_at, p.id LIMIT ${limit}"));
    sql
}

fn store_err(e: impl std::fmt::Display) -> StoreError {
    StoreError(e.to_string())
}

/// Read a column of the row, or a [`StoreError`] that names only the column.
fn get<T: sea_orm::TryGetable>(row: &QueryResult, column: &str) -> Result<T, StoreError> {
    row.try_get("", column).map_err(|e: DbErr| StoreError(format!("the column {column} cannot be read: {e}")))
}

/// Map a row with the `row_columns!()`.
fn to_row(r: &QueryResult) -> Result<ApprovalRow, StoreError> {
    let org: Uuid = get(r, "org_id")?;
    let state: String = get(r, "state")?;
    let decision: Option<String> = get(r, "decision")?;
    let hash: Vec<u8> = get(r, "args_hash")?;
    let nonce: Vec<u8> = get(r, "token_nonce")?;
    let decided_us: Option<i64> = get(r, "decided_us")?;
    Ok(ApprovalRow {
        id: PendingCallId::from_uuid(get(r, "id")?),
        inbox: InboxId::new(org, get(r, "inbox_id")?),
        thread: ThreadId::from_uuid(get(r, "thread_id")?),
        run: RunId::new(org, get(r, "run_id")?),
        deferral_id: DeferralId::parse(&get::<String>(r, "deferral_id")?).map_err(store_err)?,
        call_id: CallId::parse(&get::<String>(r, "call_id")?).map_err(store_err)?,
        tool: get(r, "tool")?,
        prompt: get(r, "prompt")?,
        display_args: get(r, "display_args")?,
        display_truncated: get(r, "display_truncated")?,
        args_hash: ArgsHash::from_bytes(<[u8; 32]>::try_from(hash).map_err(|_| StoreError("an args hash is not 32 bytes".to_owned()))?),
        token_nonce: <[u8; 16]>::try_from(nonce).map_err(|_| StoreError("a token nonce is not 16 bytes".to_owned()))?,
        state: PendingToolCallState::parse(&state).ok_or_else(|| StoreError(format!("unknown pending call state {state:?}")))?,
        decision: decision.map(|d| Decision::parse(&d).ok_or_else(|| StoreError(format!("unknown decision {d:?}")))).transpose()?,
        expires_at: from_micros(get(r, "expires_us")?)?,
        created_at: from_micros(get(r, "created_us")?)?,
        decided_at: decided_us.map(from_micros).transpose()?,
        decided_by: get(r, "decided_by")?,
    })
}

/// The Postgres [`ApprovalStore`].
#[derive(Debug, Clone)]
pub struct PgApprovalStore {
    db: DatabaseConnection,
}

impl PgApprovalStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

fn to_stored(r: &QueryResult) -> Result<StoredApproval, StoreError> {
    Ok(StoredApproval {
        row: to_row(r)?,
        inbox_principal: PrincipalId::from_uuid(get(r, "principal_id")?),
        agent_archived: get(r, "archived")?,
        agent_name: get(r, "agent_name")?,
    })
}

/// The facts of an inbox from a row with the columns `id`, `org_id`, `agent_id`, `principal_id`,
/// `agent_name` and `archived`.
fn to_facts(r: &QueryResult) -> Result<InboxFacts, StoreError> {
    let org: Uuid = get(r, "org_id")?;
    Ok(InboxFacts {
        inbox: InboxId::new(org, get(r, "id")?),
        agent: AgentId::new(org, get(r, "agent_id")?),
        agent_name: get(r, "agent_name")?,
        agent_archived: get(r, "archived")?,
        principal: PrincipalId::from_uuid(get(r, "principal_id")?),
    })
}

#[async_trait]
impl ApprovalStore for PgApprovalStore {
    async fn load(&self, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, LOAD_SQL, [id.uuid().into()]);
        self.db.query_one_raw(stmt).await.map_err(store_err)?.as_ref().map(to_stored).transpose()
    }

    async fn load_in(&self, inbox: &InboxId, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, LOAD_IN_SQL, [id.uuid().into(), inbox.uuid().into(), inbox.org().into()]);
        self.db.query_one_raw(stmt).await.map_err(store_err)?.as_ref().map(to_stored).transpose()
    }

    async fn load_batch(&self, org: Uuid, keys: &[(InboxId, PendingCallId)]) -> Result<Vec<StoredApproval>, StoreError> {
        let ids: Vec<Uuid> = keys.iter().map(|(_, id)| id.uuid()).collect();
        let inboxes: Vec<Uuid> = keys.iter().map(|(inbox, _)| inbox.uuid()).collect();
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, LOAD_BATCH_SQL, [ids.into(), inboxes.into(), org.into()]);
        self.db.query_all_raw(stmt).await.map_err(store_err)?.iter().map(to_stored).collect()
    }

    async fn inbox_principal(&self, inbox: &InboxId) -> Result<Option<PrincipalId>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, INBOX_PRINCIPAL_SQL, [inbox.uuid().into(), inbox.org().into()]);
        let Some(r) = self.db.query_one_raw(stmt).await.map_err(store_err)? else {
            return Ok(None);
        };
        Ok(Some(PrincipalId::from_uuid(get(&r, "principal_id")?)))
    }

    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, INBOX_FACTS_SQL, [inbox.uuid().into(), inbox.org().into()]);
        self.db.query_one_raw(stmt).await.map_err(store_err)?.as_ref().map(to_facts).transpose()
    }

    async fn decide(&self, inbox: &InboxId, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError> {
        let txn = self.db.begin().await.map_err(store_err)?;
        let update = Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            DECIDE_SQL,
            [id.uuid().into(), decision.as_str().into(), approver_prn.into(), inbox.uuid().into(), inbox.org().into()],
        );
        let Some(updated) = txn.query_one_raw(update).await.map_err(store_err)? else {
            // No row changed. READ COMMITTED: this read sees a winner that committed first.
            let read = Statement::from_sql_and_values(DatabaseBackend::Postgres, NOT_OPEN_SQL, [id.uuid().into(), inbox.uuid().into(), inbox.org().into()]);
            let r = txn.query_one_raw(read).await.map_err(store_err)?.ok_or_else(|| StoreError("the approval row is gone".to_owned()))?;
            let result = DecideResult::NotOpen {
                row: to_row(&r)?,
                expired: get(&r, "expired")?,
            };
            txn.rollback().await.map_err(store_err)?;
            return Ok(result);
        };
        let row = to_row(&updated)?;
        let decided_at = row.decided_at.ok_or_else(|| StoreError("the update wrote no decision time".to_owned()))?;
        let event = build_decision_event(
            &DecisionFacts {
                row: row.id,
                inbox: &row.inbox,
                thread: row.thread,
                deferral_id: &row.deferral_id,
                decision,
                approver_prn,
                decided_at,
            },
            EventId::from_uuid(mint_uuid()),
        )
        .map_err(store_err)?;
        match insert_event_in(&txn, &event).await.map_err(store_err)? {
            InsertOutcome::Inserted { .. } => {
                txn.commit().await.map_err(store_err)?;
                Ok(DecideResult::Recorded(row))
            }
            InsertOutcome::AgentArchived => {
                txn.rollback().await.map_err(store_err)?;
                Ok(DecideResult::Archived)
            }
            InsertOutcome::Duplicate { .. } => {
                // The update wins once per row, and the `ce_id` is fixed per row. So a stored
                // decision event with an open row is a defect.
                txn.rollback().await.map_err(store_err)?;
                tracing::error!(row = %row.id.uuid(), "a decision event exists for an open approval row");
                Err(StoreError("a decision event exists for an open approval row".to_owned()))
            }
        }
    }

    async fn list_pending(&self, query: &PendingQuery) -> Result<Vec<PendingRow>, StoreError> {
        let mut values: Vec<sea_orm::Value> = vec![query.org.into(), query.inbox.into(), query.principal.into()];
        if let Some(after) = query.after {
            values.push(after.micros.into());
            values.push(after.id.into());
        }
        values.push(i64::from(query.limit).into());
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, list_pending_sql(query.after.is_some()), values);
        let rows = self.db.query_all_raw(stmt).await.map_err(store_err)?;
        rows.iter()
            .map(|r| {
                Ok(PendingRow {
                    id: PendingCallId::from_uuid(get(r, "approval_id")?),
                    facts: to_facts(r)?,
                    created_at: from_micros(get(r, "created_us")?)?,
                    expires_at: from_micros(get(r, "expires_us")?)?,
                })
            })
            .collect()
    }
}
