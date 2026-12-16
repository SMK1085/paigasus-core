// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the reply endpoint (spec 6.10): read a `pending_tool_call` row with the
//! facts of its inbox, and record a decision with its inbox event in one transaction.
//!
//! The decision is a conditional update: `open → decided` only while the row is open, has no
//! decision and has not expired. The decision event goes through `insert_event_in` in the same
//! transaction, so the dedup rule of the inbox applies and a retry never writes a second event.

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::{ArgsHash, Decision, PendingToolCallState};
use paigasus_agent_host_core::ids::{CallId, DeferralId, EventId, InboxId, PendingCallId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::ports::{InsertOutcome, StoreError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, QueryResult, Statement, TransactionTrait};
use uuid::Uuid;

use super::inbox_repository::insert_event_in;
use super::time::from_micros;
use crate::adapters::approvals::decision_data::{DecisionFacts, build_decision_event};
use crate::adapters::id::mint_uuid;
use crate::application::approvals::{ApprovalRow, ApprovalStore, DecideResult, StoredApproval};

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

/// The row with the inbox principal, the agent name and the archive flag of the agent.
const LOAD_SQL: &str = concat!(
    "SELECT ",
    row_columns!(),
    ", i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM pending_tool_call p JOIN inbox i ON i.id = p.inbox_id \
     JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE p.id = $1"
);

/// Step 6 of spec 6.10. `$1` = id, `$2` = decision, `$3` = approver PRN. `decided_at` is the
/// `now()` of the transaction, which is also the `time` of the event.
const DECIDE_SQL: &str = concat!(
    "UPDATE pending_tool_call AS p SET state = 'decided', decision = $2, decided_at = now(), decided_by = $3 \
     FROM inbox i WHERE i.id = p.inbox_id AND p.id = $1 AND p.state = 'open' AND p.decision IS NULL AND p.expires_at > now() \
     RETURNING ",
    row_columns!()
);

/// The row after an update that changed nothing, with the expiry by the database clock.
const NOT_OPEN_SQL: &str = concat!(
    "SELECT ",
    row_columns!(),
    ", (p.expires_at <= now()) AS expired FROM pending_tool_call p JOIN inbox i ON i.id = p.inbox_id WHERE p.id = $1"
);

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

#[async_trait]
impl ApprovalStore for PgApprovalStore {
    async fn load(&self, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, LOAD_SQL, [id.uuid().into()]);
        let Some(r) = self.db.query_one_raw(stmt).await.map_err(store_err)? else {
            return Ok(None);
        };
        Ok(Some(StoredApproval {
            row: to_row(&r)?,
            inbox_principal: PrincipalId::from_uuid(get(&r, "principal_id")?),
            agent_archived: get(&r, "archived")?,
            agent_name: get(&r, "agent_name")?,
        }))
    }

    async fn decide(&self, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError> {
        let txn = self.db.begin().await.map_err(store_err)?;
        let update = Statement::from_sql_and_values(DatabaseBackend::Postgres, DECIDE_SQL, [id.uuid().into(), decision.as_str().into(), approver_prn.into()]);
        let Some(updated) = txn.query_one_raw(update).await.map_err(store_err)? else {
            // No row changed. READ COMMITTED: this read sees a winner that committed first.
            let read = Statement::from_sql_and_values(DatabaseBackend::Postgres, NOT_OPEN_SQL, [id.uuid().into()]);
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
}
