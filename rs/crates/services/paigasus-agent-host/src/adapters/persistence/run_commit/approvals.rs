// SPDX-License-Identifier: Apache-2.0

//! Step 5b of the commit of a deferred run: one pending call row, one expiry timer and one
//! approval request for each deferred call.
//!
//! The step reads the database clock one time. The injected [`ApprovalIssuer`] makes every row,
//! timer, token and text from that one instant. The SQL then binds the values of the issuer, so no
//! statement of this step calls `now()` for them. The expiry timers do not go through the timer
//! workspace: the agent timer limits, caps and budget do not apply to a system timer.
//!
//! The file also holds the resolution step of a deferred thread at claim time (spec §6.11):
//! `PgRunCommitter::read_session_facts` (step 0) and `PgRunCommitter::resolve_thread` (steps 1
//! to 10).

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use paigasus_agent_host_core::deferral::ResolutionOutcome;
use paigasus_agent_host_core::deferral::approval::{ApprovalIssuer, DeferredCall, IssueInput};
use paigasus_agent_host_core::deferral::classify::{EventClass, Trigger};
use paigasus_agent_host_core::deferral::plan::{LiveRow, PlanVerdict, ResumeResolution, RowChange, SessionFacts, plan_resolution};
use paigasus_agent_host_core::ids::{AgentId, DeferralId, EventId, InboxId, OutboxMessageId, PendingCallId, RunId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::outbox::{ApprovalRequestPayload, OutboxKind, OutboxPayload};
use paigasus_agent_host_core::run::{CommitError, LeaseToken, RunStatus};
use paigasus_helikon::core::{SessionEvent, open_deferrals};
use paigasus_observability::names::LeaseLostOperation;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbErr, TransactionTrait};
use serde_json::Value;
use uuid::Uuid;

use super::outbox::{OutboxCounts, OutboxWrite, write_outbox};
use super::{PgRunCommitter, abort, check_handle, db_err, lock_lease, sqlstate, stmt};
use crate::adapters::approvals::hash::args_hash;
use crate::adapters::approvals::settled::{RowLog, Settled, ThreadClosed};
use crate::adapters::id::mint_uuid;
use crate::adapters::persistence::lease_store::{PARK_MIN_WAIT_SECS, commit_or_poison};
use crate::adapters::persistence::pending_calls::{apply_change, approvers, close_thread_with_cleanup, insert_pending_call, lock_live_rows};
use crate::adapters::persistence::scheduler::db_now_in;
use crate::adapters::persistence::session_store::read_session;
use crate::adapters::persistence::timer_store::insert_timer;
use crate::application::worker::resolution::{ResolutionRequest, ResolutionStep, ResumeCall};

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

/// Step 5b. It returns the counts of the approval requests that it wrote, and the identity of each
/// new row for the log line that the caller writes after the commit.
pub(super) async fn defer_step(txn: &DatabaseTransaction, issuer: &dyn ApprovalIssuer, facts: &DeferFacts, calls: &[DeferredCall]) -> Result<(OutboxCounts, Vec<RowLog>), CommitError> {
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
    let counts = write_outbox(txn, inbox, thread, facts.run.uuid(), &writes).await?;
    Ok((counts, issued.iter().map(|a| RowLog::new(a.row.id, a.row.deferral_id.clone(), &a.row.tool)).collect()))
}

/// A unique violation is a refusal. Every other error is a store error.
fn unique_or_store(e: DbErr) -> CommitError {
    if sqlstate(&e).as_deref() == Some(UNIQUE_VIOLATION) {
        CommitError::Refused(DUPLICATE_DEFERRAL.to_string())
    } else {
        db_err(e)
    }
}

// The resolution step of a deferred thread (spec §6.11 steps 0 to 10).
//
// Lock order of the transaction: the lease row (`lock_lease`), then the thread row `FOR NO KEY
// UPDATE`, then the live pending call rows `FOR UPDATE` in id order, then (only for a closed
// thread) the expiry timers, then the events of the run. The archive of an agent locks its
// deferred threads in one statement before their rows, timers and parked events, and takes no
// lease. The claim and the run commit hold the lease, so they never run at the same time as this
// step. The reply endpoint locks one row and then inserts one event, which takes only a key-share
// lock on the thread row, and `FOR NO KEY UPDATE` does not block it. So no two of these wait on
// each other in a cycle.

/// The operation label of a lost lease in the resolution step.
const RESOLVE_OPERATION: LeaseLostOperation = LeaseLostOperation::Commit;

/// The kind of the session row of a deferred call.
const TOOL_DEFERRED: &str = "tool_deferred";

/// `$1` = thread, `$2` = inbox. Step 0: the thread has an open deferral and is not closed.
const DEFERRED_THREAD_SQL: &str = "SELECT open_deferral AND NOT closed AS v FROM thread WHERE id = $1 AND inbox_id = $2";

/// `$1` = thread, `$2` = inbox. The thread, locked before its rows, as the archive does.
const LOCK_THREAD_SQL: &str = "SELECT open_deferral AND NOT closed AS deferred FROM thread WHERE id = $1 AND inbox_id = $2 FOR NO KEY UPDATE";

/// `$1` = run, `$2` = token, `$3` = the status (`waiting` or `skipped`). No row means that the
/// lease is lost. The run made no model call, so it has no usage and no output.
const RUN_NO_MODEL_SQL: &str = "UPDATE run SET status = $3, finished_at = now() WHERE id = $1 AND status = 'running' AND lease_token = $2";

/// `$1` = run, `$2` = the triggers. Only the pending events of this run.
const TRIGGERS_DONE_SQL: &str = "UPDATE inbox_event SET status = 'done' WHERE id = ANY($2) AND claimed_run_id = $1 AND status = 'pending'";

/// `$1` = inbox, `$2` = thread, `$3` = the events, `$4` = run, `$5` = `PARK_MIN_WAIT_SECS`. Park
/// the other events of a waiting run on the thread again until the earliest `expires_at` of its
/// open rows, and at least `$5` seconds after the write (`clock_timestamp()`: the commit can wait
/// for a lock after its transaction starts) (Parking step 2, item 5). The run made no model call, so
/// each event gets back the attempt of the claim: a parked event keeps its attempts.
const REPARK_SQL: &str = "UPDATE inbox_event SET parked_on = $2, attempts = GREATEST(attempts - 1, 0), \
       not_before = GREATEST( \
         (SELECT min(p.expires_at) FROM pending_tool_call p WHERE p.inbox_id = $1 AND p.thread_id = $2 AND p.state = 'open'), \
         clock_timestamp() + ($5::bigint * interval '1 second')) \
     WHERE inbox_id = $1 AND id = ANY($3) AND claimed_run_id = $4 AND status = 'pending'";

/// `$1` = inbox, `$2` = thread, `$3` = run. The rows that `$3` marked `executing` go back to
/// `decided`: the run did not start, so no tool ran (see `release_markers_of`).
const RELEASE_MARKERS_SQL: &str = "UPDATE pending_tool_call SET state = 'decided', executing_run_id = NULL, executing_at = NULL \
     WHERE inbox_id = $1 AND thread_id = $2 AND executing_run_id = $3 AND state = 'executing'";

/// The error of a guarded update that changed no row. The row lock makes it a defect.
pub(super) const GUARD_MISMATCH: &str = "a pending call row did not have the expected state";

/// The error of a thread with live rows whose session step 0 did not read.
const NO_SESSION: &str = "the thread has live pending call rows, but step 0 found no open deferral";

/// What the transaction does at its end.
enum Ending {
    /// The step and the effects on the approval rows. The caller announces them after COMMIT.
    Commit(ResolutionStep, Box<Settled>),
    Rollback(ResolutionStep),
}

impl PgRunCommitter {
    /// Step 0 of §6.11: the open deferrals of the stored session and the hash of the stored args
    /// of each `ToolDeferred` row (C46). It holds no lock.
    pub(super) async fn read_session_facts(&self, inbox: &InboxId, thread: ThreadId) -> Result<Option<SessionFacts>, String> {
        let deferred = self
            .db
            .query_one_raw(stmt(DEFERRED_THREAD_SQL, [thread.uuid().into(), inbox.uuid().into()]))
            .await
            .map_err(|e| format!("the thread cannot be read: {e}"))?
            .map(|row| row.try_get::<bool>("", "v"))
            .transpose()
            .map_err(|e| format!("the thread cannot be read: {e}"))?
            .unwrap_or(false);
        if !deferred {
            return Ok(None);
        }
        let read = read_session(&self.db, thread.uuid(), None).await.map_err(|e| format!("the session cannot be read: {e}"))?;
        let mut events = Vec::with_capacity(read.rows.len());
        let mut stored_hashes = BTreeMap::new();
        for (_, _, kind, payload) in read.rows {
            if kind == TOOL_DEFERRED
                && let (Some(id), Some(args)) = (payload.get("deferral_id").and_then(Value::as_str), payload.get("args"))
            {
                let id = DeferralId::parse(id).map_err(|_| "a tool_deferred row has a deferral id that is not valid".to_owned())?;
                stored_hashes.insert(id, args_hash(args));
            }
            events.push(decode_session_event(payload)?);
        }
        let open_deferrals = open_deferrals(&events)
            .iter()
            .map(|call| DeferralId::parse(call.deferral_id()).map_err(|_| "an open deferral has a deferral id that is not valid".to_owned()))
            .collect::<Result<BTreeSet<_>, _>>()?;
        Ok(Some(SessionFacts { open_deferrals, stored_hashes }))
    }

    /// Steps 1 to 10 of §6.11 in one fenced transaction. A failed COMMIT is `OutcomeUnknown` and
    /// poisons the handle (C57).
    pub(super) async fn resolve_thread(&self, h: &mut LeaseHandle, req: ResolutionRequest<'_>) -> Result<ResolutionStep, CommitError> {
        check_handle(h, req.run, req.token, RESOLVE_OPERATION)?;
        let txn = self.db.begin().await.map_err(db_err)?;
        match resolve_in(&txn, h.inbox(), h.token(), &req).await {
            Ok(Ending::Rollback(step)) => {
                txn.rollback().await.map_err(db_err)?;
                Ok(step)
            }
            Ok(Ending::Commit(step, settled)) => {
                commit_or_poison(h, txn.commit()).await.map_err(|_| CommitError::OutcomeUnknown)?;
                // The commit succeeded, so the counters and the log lines run now.
                settled.announce(req.run.uuid());
                Ok(step)
            }
            Err(e) => Err(abort(txn, e, RESOLVE_OPERATION).await),
        }
    }
}

impl PgRunCommitter {
    /// Undo the marker of step 8 for a run that does not start (a shutdown after the marker
    /// commit). The transaction is fenced like the step: the lease, then the thread, then the rows.
    /// A failed COMMIT is `OutcomeUnknown` and poisons the handle.
    pub(super) async fn release_markers_of(&self, h: &mut LeaseHandle, run: &RunId, token: LeaseToken, thread: ThreadId) -> Result<u64, CommitError> {
        check_handle(h, run, token, RESOLVE_OPERATION)?;
        let txn = self.db.begin().await.map_err(db_err)?;
        match release_in(&txn, h.inbox(), h.token(), run, thread).await {
            Ok(released) => {
                commit_or_poison(h, txn.commit()).await.map_err(|_| CommitError::OutcomeUnknown)?;
                Ok(released)
            }
            Err(e) => Err(abort(txn, e, RESOLVE_OPERATION).await),
        }
    }
}

/// The statements of `release_markers_of` before COMMIT. The thread is locked before its rows, as
/// in the step and the archive.
async fn release_in(txn: &DatabaseTransaction, inbox: &InboxId, token: LeaseToken, run: &RunId, thread: ThreadId) -> Result<u64, CommitError> {
    if !lock_lease(txn, inbox.uuid(), token).await? {
        return Err(CommitError::LeaseLost);
    }
    txn.query_one_raw(stmt(LOCK_THREAD_SQL, [thread.uuid().into(), inbox.uuid().into()]))
        .await
        .map_err(db_err)?
        .ok_or_else(|| CommitError::Store("the thread of the run is missing".to_owned()))?;
    let done = txn
        .execute_raw(stmt(RELEASE_MARKERS_SQL, [inbox.uuid().into(), thread.uuid().into(), run.uuid().into()]))
        .await
        .map_err(db_err)?;
    Ok(done.rows_affected())
}

/// The statements before COMMIT.
async fn resolve_in(txn: &DatabaseTransaction, inbox: &InboxId, token: LeaseToken, req: &ResolutionRequest<'_>) -> Result<Ending, CommitError> {
    // Step 1: the lease.
    if !lock_lease(txn, inbox.uuid(), token).await? {
        return Err(CommitError::LeaseLost);
    }
    let thread = req.thread.uuid();
    let run = req.run.uuid();
    // Step 2: the thread, then its live rows in id order.
    let deferred: bool = txn
        .query_one_raw(stmt(LOCK_THREAD_SQL, [thread.into(), inbox.uuid().into()]))
        .await
        .map_err(db_err)?
        .ok_or_else(|| CommitError::Store("the thread of the run is missing".to_owned()))?
        .try_get("", "deferred")
        .map_err(db_err)?;
    let rows = if deferred { lock_live_rows(txn, inbox, thread).await.map_err(db_err)? } else { Vec::new() };
    log_stale_triggers(req, &rows);

    // F5 (C34, C21): with no live row there is nothing to resolve. A batch of only triggers is
    // `skipped`; any other batch runs as a normal run.
    if rows.is_empty() {
        if !req.others.is_empty() {
            return Ok(Ending::Rollback(ResolutionStep::NotDeferred));
        }
        finish_run(txn, req, token, RunStatus::Skipped).await?;
        return Ok(Ending::Commit(ResolutionStep::Skipped, Box::default()));
    }
    let session = req.session.ok_or_else(|| CommitError::Store(NO_SESSION.to_owned()))?;

    // Steps 3 to 9: one instant, then the pure planner.
    let now = db_now_in(txn).await.map_err(db_err)?;
    let plan = plan_resolution(&rows, req.batch, session, now, req.run.clone());
    match plan.verdict {
        // Step 6: the run waits. No model call, and `thread.last_run_at` does not change.
        PlanVerdict::Wait => {
            apply_changes(txn, &plan.changes, req.run, now).await?;
            finish_run(txn, req, token, RunStatus::Waiting).await?;
            if !req.others.is_empty() {
                let others: Vec<Uuid> = req.others.iter().map(EventId::uuid).collect();
                txn.execute_raw(stmt(REPARK_SQL, [inbox.uuid().into(), thread.into(), others.into(), run.into(), PARK_MIN_WAIT_SECS.into()]))
                    .await
                    .map_err(db_err)?;
            }
            let settled = Settled {
                moved: moved_logs(&rows, &plan.changes),
                ..Settled::default()
            };
            Ok(Ending::Commit(ResolutionStep::Waited, Box::new(settled)))
        }
        // Step 7: the rows do not agree with the session. The thread-close cleanup resolves every
        // live row (`refused` for a hash mismatch, `abandoned` for the others), cancels their
        // timers and unparks the parked events. No tool runs (A9).
        PlanVerdict::CloseThread => {
            let refused: Vec<PendingCallId> = plan.changes.iter().filter(|c| c.to.outcome == Some(ResolutionOutcome::Refused)).map(|c| c.id).collect();
            let counts = close_thread_with_cleanup(txn, inbox.uuid(), thread, &refused).await.map_err(db_err)?;
            let settled = Settled {
                mismatched: refused.iter().filter_map(|id| rows.iter().find(|r| r.id == *id)).map(row_log).collect(),
                cleanup: counts,
                closed: Some(ThreadClosed {
                    inbox: inbox.uuid(),
                    thread,
                    why: "the deferred tool calls do not agree with the session of the thread",
                }),
                ..Settled::default()
            };
            Ok(Ending::Commit(ResolutionStep::Close { refused }, Box::new(settled)))
        }
        // Step 8: the marker. Every approved call of the turn is `executing` by this run before
        // the run starts (D4, C29).
        PlanVerdict::Resume(resume) => {
            // A plan with no resolution for each row, in row order, is a defect of the planner.
            // It takes the path of step 7: no marker, and no tool runs.
            let row_ids: Vec<&DeferralId> = rows.iter().map(|r| &r.deferral_id).collect();
            let plan_ids: Vec<&DeferralId> = resume.iter().map(|(d, _, _)| d).collect();
            if !plan_fits_rows(&row_ids, &plan_ids) {
                let counts = close_thread_with_cleanup(txn, inbox.uuid(), thread, &[]).await.map_err(db_err)?;
                let settled = Settled {
                    cleanup: counts,
                    closed: Some(ThreadClosed {
                        inbox: inbox.uuid(),
                        thread,
                        why: "the resume plan does not give one resolution per row in row order",
                    }),
                    ..Settled::default()
                };
                return Ok(Ending::Commit(ResolutionStep::Close { refused: Vec::new() }, Box::new(settled)));
            }
            apply_changes(txn, &plan.changes, req.run, now).await?;
            let calls = resume_calls(txn, &rows, &plan.changes, resume).await?;
            let settled = Settled {
                moved: moved_logs(&rows, &plan.changes),
                ..Settled::default()
            };
            Ok(Ending::Commit(ResolutionStep::Resume { calls }, Box::new(settled)))
        }
    }
}

/// Decode one stored session row. The error is a fixed text with the error category only: the
/// text of a serde error can quote the stored value, and session content must not reach the run
/// error, `last_error` or a log line (C50).
fn decode_session_event(payload: Value) -> Result<SessionEvent, String> {
    serde_json::from_value::<SessionEvent>(payload).map_err(|e| format!("a session row is not a session event ({:?} error)", e.classify()))
}

/// The identity of a live row for a log line.
fn row_log(row: &LiveRow) -> RowLog {
    RowLog::new(row.id, row.deferral_id.clone(), &row.tool)
}

/// The rows that the planned changes move, each with its new state.
fn moved_logs(rows: &[LiveRow], changes: &[RowChange]) -> Vec<(RowLog, &'static str)> {
    changes.iter().filter_map(|c| rows.iter().find(|r| r.id == c.id).map(|r| (row_log(r), c.to.state.as_str()))).collect()
}

/// The rows of the deferred turn after the marker, with their resolutions. The plan gives one
/// resolution per row, in the order of the rows (id order). An approved row gets the PRN of its
/// approver (C41).
async fn resume_calls(txn: &DatabaseTransaction, rows: &[LiveRow], changes: &[RowChange], resume: Vec<(DeferralId, ResumeResolution, ResolutionOutcome)>) -> Result<Vec<ResumeCall>, CommitError> {
    let approved: Vec<PendingCallId> = rows.iter().zip(&resume).filter(|(_, (_, r, _))| *r == ResumeResolution::Approved).map(|(row, _)| row.id).collect();
    let mut approvers = if approved.is_empty() {
        Default::default()
    } else {
        approvers(txn, &approved).await.map_err(db_err)?
    };
    rows.iter()
        .zip(resume)
        .map(|(row, (deferral_id, resolution, outcome))| {
            if deferral_id != row.deferral_id {
                return Err(CommitError::Store(PLAN_ORDER.to_owned()));
            }
            let state = changes.iter().find(|c| c.id == row.id).map_or(row.status.state, |c| c.to.state);
            Ok(ResumeCall {
                id: row.id,
                deferral_id,
                tool: row.tool.clone(),
                args_hash: row.args_hash,
                approver_prn: approvers.remove(&row.id.uuid()),
                state,
                resolution,
                outcome,
            })
        })
        .collect()
}

/// The error of a plan whose resolutions are not in the order of the rows. It is a defect.
const PLAN_ORDER: &str = "the resume plan does not follow the order of the rows";

/// True when the plan gives exactly one resolution per row, in the order of the rows.
fn plan_fits_rows(rows: &[&DeferralId], plan: &[&DeferralId]) -> bool {
    rows == plan
}

/// Apply each change with the guarded update. A row count other than 1 is a defect: the caller
/// rolls back, and the worker drops the claim.
async fn apply_changes(txn: &DatabaseTransaction, changes: &[RowChange], run: &RunId, now: Timestamp) -> Result<(), CommitError> {
    for change in changes {
        let n = apply_change(txn, change, run, now).await.map_err(db_err)?;
        if n != 1 {
            tracing::error!(
                run = %run.uuid(),
                pending_call = %change.id.uuid(),
                expected = change.expected.as_str(),
                rows = n,
                "a guarded pending call update changed no row; the resolution step rolls back"
            );
            return Err(CommitError::Store(GUARD_MISMATCH.to_owned()));
        }
    }
    Ok(())
}

/// A run with no model call: move it to `status` (fenced by its token) and mark the triggers
/// `done`.
async fn finish_run(txn: &DatabaseTransaction, req: &ResolutionRequest<'_>, token: LeaseToken, status: RunStatus) -> Result<(), CommitError> {
    let run = req.run.uuid();
    let moved = txn.execute_raw(stmt(RUN_NO_MODEL_SQL, [run.into(), token.0.into(), status.as_str().into()])).await.map_err(db_err)?;
    if moved.rows_affected() == 0 {
        return Err(CommitError::LeaseLost);
    }
    let triggers: Vec<Uuid> = req.triggers.iter().map(EventId::uuid).collect();
    txn.execute_raw(stmt(TRIGGERS_DONE_SQL, [run.into(), triggers.into()])).await.map_err(db_err)?;
    Ok(())
}

/// Step 9: a trigger that names no live row is stale. The classification already removed it from
/// the input, so the step only logs it.
fn log_stale_triggers(req: &ResolutionRequest<'_>, rows: &[LiveRow]) {
    for class in req.batch {
        let deferral = match class {
            EventClass::Trigger(Trigger::Decision { deferral: Some(d) } | Trigger::Expiry { deferral: d }) => d,
            _ => continue,
        };
        if !rows.iter().any(|r| &r.deferral_id == deferral) {
            tracing::debug!(run = %req.run.uuid(), thread = %req.thread.uuid(), deferral_id = %deferral.as_str(), "a trigger names no live pending call row; it is stale");
        }
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::ids::DeferralId;
    use serde_json::json;

    use super::{decode_session_event, plan_fits_rows};

    /// C50: a stored row that does not decode gives an error with no stored value in it.
    #[test]
    fn a_bad_session_row_gives_an_error_with_no_session_content() {
        const SECRET: &str = "SECRET-USER-TEXT-4711";
        for payload in [json!(SECRET), json!({"kind": SECRET}), json!({"kind": "user_message", "content": SECRET}), json!([SECRET, 1])] {
            let e = decode_session_event(payload.clone()).expect_err("not a session event");
            assert!(!e.contains(SECRET), "{payload}: {e}");
            assert!(e.starts_with("a session row is not a session event"), "{e}");
        }
    }

    fn d(s: &str) -> DeferralId {
        DeferralId::parse(s).expect("a deferral id")
    }

    #[test]
    fn a_plan_fits_only_one_resolution_per_row_in_row_order() {
        let (a, b) = (d("d1"), d("d2"));
        assert!(plan_fits_rows(&[&a, &b], &[&a, &b]));
        assert!(!plan_fits_rows(&[&a, &b], &[&a]), "a row with no resolution");
        assert!(!plan_fits_rows(&[&a], &[&a, &b]), "a resolution with no row");
        assert!(!plan_fits_rows(&[&a, &b], &[&b, &a]), "the order of the rows");
        assert!(!plan_fits_rows(&[&a, &b], &[]), "no resolution");
    }
}
