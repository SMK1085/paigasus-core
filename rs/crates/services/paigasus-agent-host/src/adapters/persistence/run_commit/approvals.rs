// SPDX-License-Identifier: Apache-2.0

//! Step 5b of the commit of a deferred run: one pending call row, one expiry timer and one
//! approval request for each deferred call.
//!
//! The step reads the database clock one time. The injected [`ApprovalIssuer`] makes every row,
//! timer, token and text from that one instant. The SQL then binds the values of the issuer, so no
//! statement of this step calls `now()` for them. The expiry timers do not go through the timer
//! workspace: the agent timer limits, caps and budget do not apply to a system timer.

use paigasus_agent_host_core::deferral::approval::{ApprovalIssuer, DeferredCall, IssueInput};
use paigasus_agent_host_core::ids::{AgentId, InboxId, OutboxMessageId, RunId, ThreadId};
use paigasus_agent_host_core::outbox::{ApprovalRequestPayload, OutboxKind, OutboxPayload};
use paigasus_agent_host_core::run::CommitError;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbErr};

use super::outbox::{OutboxCounts, OutboxWrite, write_outbox};
use super::{db_err, sqlstate, stmt};
use crate::adapters::id::mint_uuid;
use crate::adapters::persistence::pending_calls::insert_pending_call;
use crate::adapters::persistence::scheduler::db_now_in;
use crate::adapters::persistence::timer_store::insert_timer;

/// `$1` = inbox. The agent of the inbox: its id and its name.
const AGENT_SQL: &str = "SELECT a.id AS agent_id, a.org_id, a.name FROM inbox i JOIN agent a ON a.id = i.agent_id WHERE i.id = $1";

/// `$1` = thread, `$2` = inbox.
const OPEN_DEFERRAL_SQL: &str = "UPDATE thread SET open_deferral = true WHERE id = $1 AND inbox_id = $2";

/// The error text when the `open_deferral` update finds no thread row.
const NO_THREAD: &str = "the thread of the deferred run is missing";

/// The SQLSTATE of a unique violation.
const UNIQUE_VIOLATION: &str = "23505";

/// The refusal text of a deferral id that a row of the inbox has already.
pub(super) const DUPLICATE_DEFERRAL: &str = "a deferral id of the run is already in use in the inbox";

/// The owner of the deferred calls.
#[derive(Debug, Clone)]
pub(super) struct DeferFacts {
    pub inbox: InboxId,
    pub thread: ThreadId,
    pub run: RunId,
}

/// Step 5b. It returns the counts of the approval requests that it wrote.
pub(super) async fn defer_step(txn: &DatabaseTransaction, issuer: &dyn ApprovalIssuer, facts: &DeferFacts, calls: &[DeferredCall]) -> Result<OutboxCounts, CommitError> {
    let inbox = facts.inbox.uuid();
    let thread = facts.thread.uuid();
    let now = db_now_in(txn).await.map_err(db_err)?;
    let agent_row = txn
        .query_one_raw(stmt(AGENT_SQL, [inbox.into()]))
        .await
        .map_err(db_err)?
        .ok_or_else(|| CommitError::Store("the agent of the inbox is missing".to_string()))?;
    let agent = AgentId::new(agent_row.try_get("", "org_id").map_err(db_err)?, agent_row.try_get("", "agent_id").map_err(db_err)?);
    let agent_name: String = agent_row.try_get("", "name").map_err(db_err)?;
    let inbox_prn = facts.inbox.as_prn().canonical();
    let issued = issuer
        .issue(&IssueInput {
            now,
            inbox: facts.inbox.clone(),
            inbox_prn: &inbox_prn,
            agent: agent.clone(),
            agent_name: &agent_name,
            thread: facts.thread,
            run: facts.run.clone(),
            calls,
        })
        .map_err(|e| CommitError::Refused(e.to_string()))?;

    // 1. The rows. A unique violation on `(inbox_id, deferral_id)` is a defect: the commit rolls
    //    back, and it is not retried.
    for a in &issued {
        insert_pending_call(txn, &a.row, &a.token_nonce).await.map_err(unique_or_store)?;
    }
    // 2. The thread waits for the decisions.
    let marked = txn.execute_raw(stmt(OPEN_DEFERRAL_SQL, [thread.into(), inbox.into()])).await.map_err(db_err)?;
    if marked.rows_affected() != 1 {
        return Err(CommitError::Store(NO_THREAD.to_string()));
    }
    // 3. One system expiry timer for each call.
    for a in &issued {
        insert_timer(txn, &a.timer).await.map_err(db_err)?;
    }
    // 4. One exempt approval request for each call.
    let kind = OutboxKind::ApprovalRequest;
    let writes = issued
        .iter()
        .map(|a| {
            let payload = serde_json::to_value(OutboxPayload::ApprovalRequest(Box::new(ApprovalRequestPayload {
                pending_call: a.row.id,
                deferral_id: a.row.deferral_id.clone(),
                call_id: a.row.call_id.clone(),
                tool: a.row.tool.clone(),
                prompt: a.row.prompt.clone(),
                display_args: a.row.display_args.clone(),
                display_truncated: a.row.display_truncated,
                args_hash: a.row.args_hash,
                expires_at: a.row.expires_at,
                approval_url: a.approval_url.clone(),
                token: a.token.clone(),
                inbox_prn: inbox_prn.clone(),
                agent_id: agent.clone(),
                agent_name: agent_name.clone(),
            })))
            .map_err(|e| CommitError::Store(e.to_string()))?;
            Ok(OutboxWrite {
                id: OutboxMessageId::from_uuid(mint_uuid()),
                kind,
                subject: Some(&a.subject),
                body: &a.body,
                payload,
                pacing_exempt: kind.pacing_exempt(),
            })
        })
        .collect::<Result<Vec<_>, CommitError>>()?;
    write_outbox(txn, inbox, thread, facts.run.uuid(), &writes).await
}

/// A unique violation is a refusal. Every other error is a store error.
fn unique_or_store(e: DbErr) -> CommitError {
    if sqlstate(&e).as_deref() == Some(UNIQUE_VIOLATION) {
        CommitError::Refused(DUPLICATE_DEFERRAL.to_string())
    } else {
        db_err(e)
    }
}
