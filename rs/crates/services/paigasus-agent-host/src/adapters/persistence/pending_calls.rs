// SPDX-License-Identifier: Apache-2.0

//! The `pending_tool_call` store: the rows of the deferred tool calls.
//!
//! A row holds no raw argument and no token. It holds the redacted display copy, the args hash and
//! the token nonce.

use std::collections::{BTreeSet, HashMap};

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::deferral::plan::{LiveRow, RowChange};
use paigasus_agent_host_core::deferral::{ArgsHash, CallStatus, Decision, PendingToolCall, PendingToolCallState, ResolutionOutcome};
use paigasus_agent_host_core::ids::{DeferralId, InboxId, PendingCallId, RunId, ThreadId};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, Statement, Value};
use uuid::Uuid;

use super::timer_store::cancel_deferral_timers_in;
use crate::adapters::approvals::metrics::count_resolutions;
use crate::adapters::approvals::settled::RowLog;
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

/// The pairs of the rows of a thread that resolved with an unknown outcome. The partial index
/// `pending_tool_call_outcome_unknown` serves it.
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
/// the outcome `refused`. `abandoned_rows` names the abandoned rows for the log line that
/// [`CleanupCounts::record`] writes after the commit. `unparsable` names the abandoned rows whose
/// stored deferral id is not valid: they count, but they have no `RowLog`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanupCounts {
    pub abandoned: u64,
    pub refused: u64,
    pub abandoned_rows: Vec<RowLog>,
    pub unparsable: Vec<PendingCallId>,
}

impl CleanupCounts {
    /// Add the counts of another cleanup.
    pub fn add(&mut self, other: Self) {
        self.abandoned += other.abandoned;
        self.refused += other.refused;
        self.abandoned_rows.extend(other.abandoned_rows);
        self.unparsable.extend(other.unparsable);
    }

    /// Count the rows in the resolutions counter and write one `error` line for each abandoned
    /// row. Call it only after the transaction of the cleanup committed: a rolled-back cleanup
    /// resolved nothing. `run` is the run of the commit, when the commit has one.
    pub fn record(self, run: Option<Uuid>) {
        count_resolutions(ResolutionOutcome::Refused, self.refused);
        count_resolutions(ResolutionOutcome::Abandoned, self.abandoned);
        for row in &self.abandoned_rows {
            match run {
                Some(run) => tracing::error!(
                    row = %row.id.uuid(),
                    deferral_id = row.deferral_id.as_str(),
                    run = %run,
                    tool = log_tool_name(&row.tool),
                    "a deferred tool call is abandoned because its thread closed"
                ),
                None => tracing::error!(
                    row = %row.id.uuid(),
                    deferral_id = row.deferral_id.as_str(),
                    tool = log_tool_name(&row.tool),
                    "a deferred tool call is abandoned because its thread closed"
                ),
            }
        }
        // The row id finds the row. The stored deferral id is not valid, so it is not logged.
        for id in &self.unparsable {
            tracing::error!(row = %id.uuid(), "a deferred tool call with a deferral id that is not valid is abandoned because its thread closed");
        }
    }
}

/// The thread-close cleanup (spec §6.12, C35): close one thread and end its deferral, in the
/// transaction of the caller. Every commit that closes a thread calls it.
///
/// In order: close the thread and clear `open_deferral`; resolve every live row of the thread,
/// with the outcome `refused` for the ids in `refused` and `abandoned` for all others; cancel the
/// active expiry timers of those rows through the timer store; unpark the events parked on the
/// thread. It logs nothing and counts nothing: the caller calls [`CleanupCounts::record`] after the
/// commit.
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
            // A bad stored id must not fail the cleanup: the claim runs the cleanup, and a failed
            // claim would block every event of the inbox.
            match DeferralId::parse(&deferral_id) {
                Ok(parsed) => counts.abandoned_rows.push(RowLog::new(PendingCallId::from_uuid(id), parsed, &tool)),
                Err(_) => counts.unparsable.push(PendingCallId::from_uuid(id)),
            }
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

/// `$1` = inbox, `$2` = thread. The live rows of the thread, locked in id order (spec §6.11 step
/// 2). The partial index `pending_tool_call_live` serves it.
const LOCK_LIVE_SQL: &str = "SELECT id, deferral_id, tool, args_hash, state, decision, outcome, \
       EXTRACT(EPOCH FROM expires_at)::bigint AS expires_secs, executing_run_id \
     FROM pending_tool_call WHERE inbox_id = $1 AND thread_id = $2 AND state <> 'resolved' ORDER BY id FOR UPDATE";

/// `$1` = id, `$2` = the expected state, `$3` = the new state, `$4` = the run, `$5` = the instant
/// of the step in microseconds since the Unix epoch. The guarded update of spec §6.2: it changes
/// the row only when the row still has the expected state. Only the move to `executing` writes the
/// run and the instant (the marker, D4).
const GUARDED_UPDATE_SQL: &str = "UPDATE pending_tool_call SET state = $3, \
       executing_run_id = CASE WHEN $3 = 'executing' THEN $4 ELSE executing_run_id END, \
       executing_at = CASE WHEN $3 = 'executing' THEN to_timestamp($5::bigint / 1000000.0) ELSE executing_at END \
     WHERE id = $1 AND state = $2";

/// The live rows (`state <> 'resolved'`) of `thread`, locked `FOR UPDATE` in id order, in the
/// transaction of the resolution step. The caller holds the lease row and the thread row first.
pub(crate) async fn lock_live_rows(txn: &DatabaseTransaction, inbox: &InboxId, thread: Uuid) -> Result<Vec<LiveRow>, DbErr> {
    let bad = |e: &str| DbErr::Type(format!("a pending call row has {e}"));
    let rows = txn.query_all_raw(stmt(LOCK_LIVE_SQL, [inbox.uuid().into(), thread.into()])).await?;
    rows.into_iter()
        .map(|row| {
            let id: Uuid = row.try_get("", "id")?;
            let deferral_id: String = row.try_get("", "deferral_id")?;
            let bytes: Vec<u8> = row.try_get("", "args_hash")?;
            let state: String = row.try_get("", "state")?;
            let decision: Option<String> = row.try_get("", "decision")?;
            let outcome: Option<String> = row.try_get("", "outcome")?;
            let expires_secs: i64 = row.try_get("", "expires_secs")?;
            let executing_run: Option<Uuid> = row.try_get("", "executing_run_id")?;
            Ok(LiveRow {
                id: PendingCallId::from_uuid(id),
                deferral_id: DeferralId::parse(&deferral_id).map_err(|_| bad("a deferral id that is not valid"))?,
                tool: row.try_get("", "tool")?,
                args_hash: ArgsHash::from_bytes(<[u8; 32]>::try_from(bytes).map_err(|_| bad("an args hash that is not 32 bytes"))?),
                status: CallStatus {
                    state: PendingToolCallState::parse(&state).ok_or_else(|| bad("an unknown state"))?,
                    decision: decision.as_deref().map(|d| Decision::parse(d).ok_or_else(|| bad("an unknown decision"))).transpose()?,
                    outcome: outcome.as_deref().map(|o| ResolutionOutcome::parse(o).ok_or_else(|| bad("an unknown outcome"))).transpose()?,
                },
                expires_at: Timestamp::from_second(expires_secs).map_err(|_| bad("an expiry that is out of range"))?,
                executing_run: executing_run.map(|r| RunId::new(inbox.org(), r)),
            })
        })
        .collect()
}

/// Apply one planned change with the guarded update (spec §6.2): `WHERE id = $1 AND state =
/// <expected>`. It returns the number of rows that changed: 1, or 0 when the row no longer has
/// the expected state. The caller rolls back on any other count than 1. A change to a state that
/// the resolution step never writes (`open`, `decided`, `resolved`) is a defect and gives an error
/// with no SQL: only the thread-close cleanup resolves a row in this step.
pub async fn apply_change(txn: &DatabaseTransaction, change: &RowChange, run: &RunId, now: Timestamp) -> Result<u64, DbErr> {
    use PendingToolCallState::{Executing, Expired, Superseded};
    if !matches!(change.to.state, Expired | Superseded | Executing) {
        return Err(DbErr::Custom(format!("the resolution step cannot move a row to {}", change.to.state.as_str())));
    }
    let values = [
        change.id.uuid().into(),
        change.expected.as_str().into(),
        change.to.state.as_str().into(),
        run.uuid().into(),
        now.as_microsecond().into(),
    ];
    Ok(txn.execute_raw(stmt(GUARDED_UPDATE_SQL, values)).await?.rows_affected())
}

/// `$1` = the row ids. The approver PRN of each decided row. The caller holds the row locks.
const APPROVERS_SQL: &str = "SELECT id, decided_by FROM pending_tool_call WHERE id = ANY($1) AND decided_by IS NOT NULL";

/// The approver PRN of each row of `ids` that has a decision, in the transaction of the caller.
pub(crate) async fn approvers(txn: &DatabaseTransaction, ids: &[PendingCallId]) -> Result<HashMap<Uuid, String>, DbErr> {
    let ids: Vec<Uuid> = ids.iter().map(PendingCallId::uuid).collect();
    let rows = txn.query_all_raw(stmt(APPROVERS_SQL, [ids.into()])).await?;
    rows.into_iter().map(|row| Ok((row.try_get("", "id")?, row.try_get("", "decided_by")?))).collect()
}

/// `$1` = id, `$2` = the expected state, `$3` = the outcome, `$4` = the run, `$5` = inbox,
/// `$6` = thread. The resolving commit of a resuming run (spec §6.11): the guarded update of
/// spec §6.2 to `resolved`. It returns the tool for the log line of the caller.
const RESOLVE_ONE_SQL: &str = "UPDATE pending_tool_call SET state = 'resolved', outcome = $3, resolved_run_id = $4, resolved_at = now() \
     WHERE id = $1 AND state = $2 AND inbox_id = $5 AND thread_id = $6 RETURNING tool";

/// `$1` = thread, `$2` = inbox. The thread has no open deferral any more.
const CLEAR_DEFERRAL_SQL: &str = "UPDATE thread SET open_deferral = false WHERE id = $1 AND inbox_id = $2";

/// The result of [`resolve_calls`].
#[derive(Debug, Default)]
pub(crate) struct ResolveReport {
    /// The rows whose guarded update changed no row. The caller rolls back when it is not empty.
    pub stale: Vec<PendingCallId>,
    /// The rows that reached `resolved`, with their outcome. The caller counts them after the
    /// commit.
    pub resolved: Vec<(RowLog, ResolutionOutcome)>,
}

/// The resolving step of the full commit of a resuming run (spec §6.11), in the transaction of
/// the caller. The caller holds the lease row and the thread row.
///
/// In order: each row goes to `resolved` with its outcome through the guarded update, in id
/// order (so the row locks are taken in id order); the expiry timers of the rows are cancelled
/// through the timer store; `open_deferral` is cleared; the events parked on the thread are
/// unparked. The report lists the rows whose guarded update changed no row. The caller rolls back
/// when that list is not empty. The caller counts `resolved` only after the commit.
pub(crate) async fn resolve_calls(txn: &DatabaseTransaction, inbox: Uuid, thread: Uuid, run: Uuid, calls: &[paigasus_agent_host_core::run::ResolvedCall]) -> Result<ResolveReport, DbErr> {
    let mut sorted: Vec<_> = calls.iter().collect();
    sorted.sort_by_key(|c| c.id.uuid());
    let mut report = ResolveReport::default();
    for call in &sorted {
        let values = [
            call.id.uuid().into(),
            call.expected.as_str().into(),
            call.outcome.as_str().into(),
            run.into(),
            inbox.into(),
            thread.into(),
        ];
        match txn.query_one_raw(stmt(RESOLVE_ONE_SQL, values)).await? {
            Some(row) => {
                let tool: String = row.try_get("", "tool")?;
                report.resolved.push((RowLog::new(call.id, call.deferral_id.clone(), &tool), call.outcome));
            }
            None => report.stale.push(call.id),
        }
    }
    if !report.stale.is_empty() {
        return Ok(report);
    }
    let deferral_ids: Vec<String> = sorted.iter().map(|c| c.deferral_id.as_str().to_owned()).collect();
    cancel_deferral_timers_in(txn, inbox, &deferral_ids).await?;
    txn.execute_raw(stmt(CLEAR_DEFERRAL_SQL, [thread.into(), inbox.into()])).await?;
    unpark(txn, inbox, thread).await?;
    Ok(report)
}

/// `$1` = nothing. The open rows and the age of the oldest one, by the database clock.
const OPEN_STATS_SQL: &str = "SELECT count(*) AS n, COALESCE(EXTRACT(EPOCH FROM now() - min(created_at)), 0)::float8 AS oldest_secs \
     FROM pending_tool_call WHERE state = 'open'";

/// The number of rows in the state `open` and the age in seconds of the oldest one (0 when none
/// is open), by the database clock (spec §6.15). The partial index `pending_tool_call_open_age`
/// serves it.
pub async fn open_stats(db: &DatabaseConnection) -> Result<(u64, f64), DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, OPEN_STATS_SQL, []))
        .await?
        .ok_or_else(|| DbErr::RecordNotFound("the open stats".to_owned()))?;
    let n: i64 = row.try_get("", "n")?;
    let oldest: f64 = row.try_get("", "oldest_secs")?;
    Ok((u64::try_from(n).unwrap_or(0), oldest.max(0.0)))
}

fn stmt<const N: usize>(sql: &str, values: [Value; N]) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}
