// SPDX-License-Identifier: Apache-2.0

//! The `pending_tool_call` store: the rows of the deferred tool calls.
//!
//! A row holds no raw argument and no token. It holds the redacted display copy, the args hash and
//! the token nonce.

use std::collections::BTreeSet;

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::{ArgsHash, PendingToolCall};
use paigasus_agent_host_core::ids::{InboxId, PendingCallId, ThreadId};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, Statement, Value};
use uuid::Uuid;

use super::timer_store::cancel_deferral_timers_in;
use crate::adapters::helikon::permissions::log_tool_name;
use crate::application::worker::ports::{ApprovalFacts, ApprovalFactsSource};

/// `$1` = id, `$2` = inbox, `$3` = thread, `$4` = run, `$5` = deferral id, `$6` = call id,
/// `$7` = tool, `$8` = handoff path, `$9` = prompt, `$10` = display args, `$11` = display truncated,
/// `$12` = args hash, `$13` = token nonce, `$14` = state, `$15` = `expires_at` in Unix seconds.
const INSERT_SQL: &str = "INSERT INTO pending_tool_call (id, inbox_id, thread_id, run_id, deferral_id, call_id, tool, handoff_path, prompt, \
     display_args, display_truncated, args_hash, token_nonce, state, expires_at) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, to_timestamp($15::bigint))";

/// Insert one row in the transaction of the defer commit. A second row with the same
/// `(inbox_id, deferral_id)` fails with a unique violation, and the caller rolls back.
pub(crate) async fn insert_pending_call(txn: &DatabaseTransaction, row: &PendingToolCall, token_nonce: &[u8; 16]) -> Result<(), DbErr> {
    let values: Vec<Value> = vec![
        row.id.uuid().into(),
        row.inbox.uuid().into(),
        row.thread.uuid().into(),
        row.run.uuid().into(),
        row.deferral_id.as_str().into(),
        row.call_id.as_str().into(),
        row.tool.clone().into(),
        row.handoff_path.clone().into(),
        row.prompt.clone().into(),
        row.display_args.clone().into(),
        row.display_truncated.into(),
        row.args_hash.as_bytes().to_vec().into(),
        token_nonce.to_vec().into(),
        row.status.state.as_str().into(),
        row.expires_at.as_second().into(),
    ];
    txn.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, INSERT_SQL, values)).await?;
    Ok(())
}

/// The open rows of an inbox. The partial index `pending_tool_call_open_inbox` serves it.
const OPEN_COUNT_SQL: &str = "SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = $1 AND state = 'open'";

/// The pairs of the rows of a thread that resolved with an unknown outcome.
const OUTCOME_UNKNOWN_SQL: &str = "SELECT DISTINCT tool, args_hash FROM pending_tool_call WHERE thread_id = $1 AND state = 'resolved' AND outcome = 'outcome_unknown'";

/// The number of open approval requests of `inbox` (spec §6.3, the limit row).
pub async fn open_count(db: &DatabaseConnection, inbox: Uuid) -> Result<u32, DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, OPEN_COUNT_SQL, [inbox.into()]))
        .await?
        .ok_or_else(|| DbErr::RecordNotFound("the open count".to_owned()))?;
    let n: i64 = row.try_get("", "n")?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The `(tool, args_hash)` pairs of the rows of `thread` with the outcome `outcome_unknown`
/// (spec §6.3, C53).
pub async fn outcome_unknown_pairs(db: &DatabaseConnection, thread: Uuid) -> Result<BTreeSet<(String, ArgsHash)>, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, OUTCOME_UNKNOWN_SQL, [thread.into()]))
        .await?;
    rows.into_iter()
        .map(|row| {
            let tool: String = row.try_get("", "tool")?;
            let bytes: Vec<u8> = row.try_get("", "args_hash")?;
            let hash = <[u8; 32]>::try_from(bytes).map_err(|_| DbErr::Type("an args hash is not 32 bytes".to_owned()))?;
            Ok((tool, ArgsHash::from_bytes(hash)))
        })
        .collect()
}

/// The Postgres source of the store facts of the deferral preconditions.
pub struct PgApprovalFacts {
    db: DatabaseConnection,
}

impl PgApprovalFacts {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl ApprovalFactsSource for PgApprovalFacts {
    async fn read(&self, inbox: &InboxId, thread: ThreadId) -> Result<ApprovalFacts, String> {
        let open = open_count(&self.db, inbox.uuid()).await.map_err(|e| format!("the open approval requests cannot be read: {e}"))?;
        let unknown_pairs = outcome_unknown_pairs(&self.db, thread.uuid())
            .await
            .map_err(|e| format!("the approval outcomes of the thread cannot be read: {e}"))?;
        Ok(ApprovalFacts { open, unknown_pairs })
    }
}

/// `$1` = thread, `$2` = inbox. Close the thread and end its deferral in one statement. The update
/// changes no key column, so it takes a `FOR NO KEY UPDATE` row lock. That lock does not block the
/// key-share lock of an event insert on the thread (the reply endpoint).
const CLOSE_THREAD_SQL: &str = "UPDATE thread SET closed = true, open_deferral = false WHERE id = $1 AND inbox_id = $2";

/// `$1` = thread, `$2` = inbox, `$3` = the ids that get the outcome `refused`. Every live row of
/// the thread goes to `resolved`. The partial index `pending_tool_call_live` serves it.
const RESOLVE_LIVE_SQL: &str = "UPDATE pending_tool_call SET state = 'resolved', \
     outcome = CASE WHEN id = ANY($3) THEN 'refused' ELSE 'abandoned' END, resolved_at = now() \
     WHERE thread_id = $1 AND inbox_id = $2 AND state <> 'resolved' RETURNING id, deferral_id, tool, outcome";

/// `$1` = inbox, `$2` = thread. The index `inbox_event_parked` serves it.
const UNPARK_SQL: &str = "UPDATE inbox_event SET not_before = now(), parked_on = NULL WHERE inbox_id = $1 AND parked_on = $2 AND status = 'pending'";

/// What the thread-close cleanup resolved: the rows with the outcome `abandoned` and the rows with
/// the outcome `refused`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CleanupCounts {
    pub abandoned: u64,
    pub refused: u64,
}

/// The thread-close cleanup (spec §6.12, C35): close one thread and end its deferral, in the
/// transaction of the caller. Every commit that closes a thread calls it.
///
/// In order: close the thread and clear `open_deferral`; resolve every live row of the thread,
/// with the outcome `refused` for the ids in `refused` and `abandoned` for all others; cancel the
/// active expiry timers of those rows through the timer store; unpark the events parked on the
/// thread. It logs one `error` line for each abandoned row.
///
/// Lock order: the thread row, then the rows of the thread, then their timers, then the parked
/// events. The run commit holds the lease row before it calls this function. The reply endpoint
/// locks one row and then inserts one event, which takes only a key-share lock on the thread row.
pub async fn close_thread_with_cleanup(txn: &DatabaseTransaction, inbox: Uuid, thread: Uuid, refused: &[PendingCallId]) -> Result<CleanupCounts, DbErr> {
    txn.execute_raw(stmt(CLOSE_THREAD_SQL, [thread.into(), inbox.into()])).await?;

    let refused: Vec<Uuid> = refused.iter().map(PendingCallId::uuid).collect();
    let rows = txn.query_all_raw(stmt(RESOLVE_LIVE_SQL, [thread.into(), inbox.into(), refused.into()])).await?;
    let mut counts = CleanupCounts::default();
    let mut deferral_ids = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("", "id")?;
        let deferral_id: String = row.try_get("", "deferral_id")?;
        let outcome: String = row.try_get("", "outcome")?;
        if outcome == "refused" {
            counts.refused += 1;
        } else {
            counts.abandoned += 1;
            let tool: String = row.try_get("", "tool")?;
            tracing::error!(
                pending_call = %id,
                deferral_id = %deferral_id,
                tool = log_tool_name(&tool),
                "a deferred tool call is abandoned because its thread closed"
            );
        }
        deferral_ids.push(deferral_id);
    }

    cancel_deferral_timers_in(txn, inbox, &deferral_ids).await?;
    unpark(txn, inbox, thread).await?;
    Ok(counts)
}

/// Unpark the events parked on `thread` (spec §6.11, C33): they are due now. It returns the
/// number of events.
pub(crate) async fn unpark(txn: &DatabaseTransaction, inbox: Uuid, thread: Uuid) -> Result<u64, DbErr> {
    Ok(txn.execute_raw(stmt(UNPARK_SQL, [inbox.into(), thread.into()])).await?.rows_affected())
}

fn stmt<const N: usize>(sql: &str, values: [Value; N]) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}
