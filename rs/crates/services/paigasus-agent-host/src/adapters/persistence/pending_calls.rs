// SPDX-License-Identifier: Apache-2.0

//! The `pending_tool_call` store: the rows of the deferred tool calls.
//!
//! A row holds no raw argument and no token. It holds the redacted display copy, the args hash and
//! the token nonce.

use std::collections::BTreeSet;

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::{ArgsHash, PendingToolCall};
use paigasus_agent_host_core::ids::{InboxId, ThreadId};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, Statement, Value};
use uuid::Uuid;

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
