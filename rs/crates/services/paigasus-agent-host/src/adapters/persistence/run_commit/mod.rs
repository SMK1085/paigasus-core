// SPDX-License-Identifier: Apache-2.0

//! The Postgres run committer (spec §6.7, §6.8).
//!
//! Every write of a run end goes through one fenced transaction: the lease row is locked first,
//! then the run row is moved out of `running` with its token. Every COMMIT goes through
//! `commit_or_poison`. The `Drop` of a `DatabaseTransaction` can panic (see `migration_lock.rs`),
//! so every error path rolls back explicitly.

mod approvals;
mod back_off;
mod commit;
mod compaction;
mod host_fault;
mod outbox;
mod screen;
mod shutdown;

pub use compaction::prime_lost_metrics;
use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::approval::ApprovalIssuer;
use paigasus_agent_host_core::deferral::plan::SessionFacts;
use paigasus_agent_host_core::fault::FaultPoint;
use paigasus_agent_host_core::ids::{InboxId, RunId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::ports::RunCommitter;
use paigasus_agent_host_core::run::{
    BackOff, CloseThread, CommitError, Committed, CompactionRecord, EventDelay, FlushRecord, GuardUpdate, LeaseToken, RunRecord, RunUsage, ScreenOut, ScreenResult, UNENCODABLE_PREFIX,
};
use paigasus_agent_host_core::timer::TimerCaps;
use paigasus_observability::names::LeaseLostOperation;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, RuntimeErr, Statement, Value};
use uuid::Uuid;

use crate::adapters::memory_commit::MemoryCommit;
use crate::adapters::persistence::lease_store::{lock_live_lease, lost};
use crate::adapters::persistence::timer_store::PgTimerStore;
use crate::application::worker::ports::ResolutionStore;
use crate::application::worker::resolution::{ResolutionRequest, ResolutionStep};

/// The lock wait of one commit statement. A wait that ends with this timeout is a `Store` error.
const LOCK_TIMEOUT_SQL: &str = "SET LOCAL lock_timeout = '5s'";

/// The SQLSTATEs of a text that Postgres cannot store: `22P05` (untranslatable character) and
/// `22021` (a byte sequence that is not valid in the encoding).
const UNENCODABLE_CODES: [&str; 2] = ["22P05", "22021"];

/// `$1` = event, `$2` = run, `$3` = delay in microseconds, `$4` = error. The event stays pending.
const RETRY_SQL: &str = "UPDATE inbox_event SET not_before = clock_timestamp() + ($3::bigint * interval '1 microsecond'), last_error = $4 \
     WHERE id = $1 AND claimed_run_id = $2 AND status = 'pending'";

/// The run committer on a Postgres pool.
pub struct PgRunCommitter {
    db: DatabaseConnection,
    memory: MemoryCommit,
    caps: MemoryCaps,
    faults: Arc<dyn FaultPoint>,
    /// The issuer of the approval requests of a deferred run. `None` when `[approvals]` is not
    /// set: a deferred run then cannot commit.
    approvals: Option<Arc<dyn ApprovalIssuer>>,
    /// The timer store and the timer caps of step 5c. `None` when the host wires no timer store:
    /// a run with timer changes then cannot commit.
    timers: Option<(PgTimerStore, TimerCaps)>,
}

impl PgRunCommitter {
    /// Build a committer. `memory` decides how the memory changes of a run commit.
    #[must_use]
    pub fn new(db: DatabaseConnection, memory: MemoryCommit, caps: MemoryCaps, faults: Arc<dyn FaultPoint>) -> Self {
        PgRunCommitter {
            db,
            memory,
            caps,
            faults,
            approvals: None,
            timers: None,
        }
    }

    /// The same committer with the issuer of the approval requests (`[approvals]`).
    #[must_use]
    pub fn with_approvals(mut self, issuer: Arc<dyn ApprovalIssuer>) -> Self {
        self.approvals = Some(issuer);
        self
    }

    /// The same committer with the timer store and the timer caps of step 5c. `caps` must be the
    /// value that the timer tools of the run read, else a change that the tool accepted can fail
    /// the commit with `CapExceeded` at every attempt.
    #[must_use]
    pub fn with_timers(mut self, store: PgTimerStore, caps: TimerCaps) -> Self {
        self.timers = Some((store, caps));
        self
    }
}

#[async_trait]
impl RunCommitter for PgRunCommitter {
    async fn commit(&self, h: &mut LeaseHandle, r: RunRecord) -> Result<Committed, CommitError> {
        self.commit_record(h, r).await
    }

    async fn screen_out(&self, h: &mut LeaseHandle, s: ScreenOut) -> Result<ScreenResult, CommitError> {
        self.screen_out_events(h, s).await
    }

    async fn back_off(&self, h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError> {
        self.back_off_run(h, b).await
    }

    async fn host_fault(&self, h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError> {
        self.host_fault_run(h, b).await
    }

    async fn release_after_shutdown(&self, h: LeaseHandle) -> Result<(), CommitError> {
        self.release_shutdown(h).await
    }

    async fn commit_flush(&self, h: &mut LeaseHandle, r: FlushRecord) -> Result<(), CommitError> {
        self.flush_memory(h, r).await
    }

    async fn commit_compaction(&self, h: &mut LeaseHandle, r: CompactionRecord) -> Result<(), CommitError> {
        self.compact_thread(h, r).await
    }

    async fn close_thread(&self, h: &mut LeaseHandle, r: CloseThread) -> Result<(), CommitError> {
        self.close_thread_of(h, r).await
    }

    async fn update_compaction_guard(&self, h: &mut LeaseHandle, r: GuardUpdate) -> Result<u32, CommitError> {
        self.write_guard(h, r).await
    }
}

#[async_trait]
impl ResolutionStore for PgRunCommitter {
    async fn session_facts(&self, inbox: &InboxId, thread: ThreadId) -> Result<Option<SessionFacts>, String> {
        self.read_session_facts(inbox, thread).await
    }

    async fn resolve(&self, h: &mut LeaseHandle, req: ResolutionRequest<'_>) -> Result<ResolutionStep, CommitError> {
        self.resolve_thread(h, req).await
    }

    async fn release_markers(&self, h: &mut LeaseHandle, run: &RunId, token: LeaseToken, thread: ThreadId) -> Result<u64, CommitError> {
        self.release_markers_of(h, run, token, thread).await
    }
}

/// The check of a handle before a fenced write of `operation`. A poisoned handle sends no SQL and
/// counts nothing. A run or a token that is not the open claim of the handle is a lost lease.
fn check_handle(h: &LeaseHandle, run: &RunId, token: LeaseToken, operation: LeaseLostOperation) -> Result<(), CommitError> {
    if h.is_poisoned() {
        return Err(CommitError::LeaseLost);
    }
    if h.open_claim().as_ref() != Some(run) || h.token() != token {
        lost(operation);
        return Err(CommitError::LeaseLost);
    }
    Ok(())
}

/// Step 1 of every fenced transaction: set the lock wait, then lock the lease row of the token
/// and check the expiry after the lock is held (`lock_live_lease`). `false` means that the lease
/// is lost.
async fn lock_lease(txn: &DatabaseTransaction, inbox: Uuid, token: LeaseToken) -> Result<bool, CommitError> {
    txn.execute_unprepared(LOCK_TIMEOUT_SQL).await.map_err(db_err)?;
    lock_live_lease(txn, inbox, token).await.map_err(db_err)
}

/// Roll back after a failed step of `operation`, and return its error. A `LeaseLost` counts one
/// lost lease.
async fn abort(txn: DatabaseTransaction, e: CommitError, operation: LeaseLostOperation) -> CommitError {
    let _ = txn.rollback().await;
    if matches!(e, CommitError::LeaseLost) {
        lost(operation);
    }
    e
}

/// The back-off of each event of `retry`: it stays pending, is due after its delay and keeps
/// `error` as its `last_error`.
async fn retry_events(txn: &DatabaseTransaction, run: Uuid, retry: &[EventDelay], error: &str) -> Result<(), CommitError> {
    for delay in retry {
        let micros = i64::try_from(delay.delay.as_micros()).unwrap_or(i64::MAX);
        txn.execute_raw(stmt(RETRY_SQL, [delay.event.uuid().into(), run.into(), micros.into(), error.into()]))
            .await
            .map_err(db_err)?;
    }
    Ok(())
}

/// The five token values of a run, in the column order of `RUN_DONE_SQL`: input, output, cached
/// input, reasoning, cache creation. Every SQL string that writes the usage lists its columns in
/// this order. `None` gives five SQL `NULL` values.
pub(super) fn usage_values(usage: Option<&RunUsage>) -> [Value; 5] {
    let big = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    match usage {
        None => [
            Option::<i64>::None.into(),
            Option::<i64>::None.into(),
            Option::<i64>::None.into(),
            Option::<i64>::None.into(),
            Option::<i64>::None.into(),
        ],
        Some(u) => [
            big(u.input_tokens).into(),
            big(u.output_tokens).into(),
            big(u.cached_input_tokens).into(),
            big(u.reasoning_tokens).into(),
            big(u.cache_creation_input_tokens).into(),
        ],
    }
}

fn stmt(sql: &str, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

/// The SQLSTATE of a database error, when the error has one.
fn sqlstate(err: &DbErr) -> Option<String> {
    let (DbErr::Query(RuntimeErr::SqlxError(e)) | DbErr::Exec(RuntimeErr::SqlxError(e))) = err else {
        return None;
    };
    e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned())
}

/// A database error as a commit error. A text that the store cannot encode gets the
/// `UNENCODABLE_PREFIX` and its SQLSTATE, so the caller can tell it from a transient error.
fn db_err(err: DbErr) -> CommitError {
    match sqlstate(&err) {
        Some(code) if UNENCODABLE_CODES.contains(&code.as_str()) => CommitError::Store(format!("{UNENCODABLE_PREFIX}{code}")),
        _ => CommitError::Store(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prime_sets_every_lost_series_to_zero() {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, prime_lost_metrics);
        let series: Vec<(String, u64)> = recorder
            .snapshotter()
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                DebugValue::Counter(n) => Some((
                    format!("{}{:?}", key.key().name(), key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect::<Vec<_>>()),
                    n,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(series.len(), 12, "{series:?}");
        let every = [
            "heartbeat",
            "claim",
            "commit",
            "screen_out",
            "back_off",
            "host_fault",
            "release_after_shutdown",
            "deadline",
            "flush",
            "compaction",
            "close_thread",
            "compaction_guard",
        ];
        for operation in every {
            let key = format!("{}[\"operation={operation}\"]", paigasus_observability::names::AGENT_HOST_LEASE_LOST_TOTAL);
            assert!(series.contains(&(key.clone(), 0)), "{key} in {series:?}");
        }
    }

    #[test]
    fn an_error_with_no_sqlstate_is_a_plain_store_error() {
        let e = db_err(DbErr::Custom("connection reset".into()));
        assert_eq!(e, CommitError::Store("Custom Error: connection reset".into()));
        assert!(!e.is_unencodable());
    }
}
