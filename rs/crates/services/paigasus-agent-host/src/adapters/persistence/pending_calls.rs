// SPDX-License-Identifier: Apache-2.0

//! The `pending_tool_call` store: the rows of the deferred tool calls.
//!
//! A row holds no raw argument and no token. It holds the redacted display copy, the args hash and
//! the token nonce.

use paigasus_agent_host_core::deferral::PendingToolCall;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseTransaction, DbErr, Statement, Value};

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
