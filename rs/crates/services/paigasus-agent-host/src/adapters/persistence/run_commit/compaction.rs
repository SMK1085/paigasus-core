// SPDX-License-Identifier: Apache-2.0

//! The fenced writes of a compaction: the flush, the summary row, the thread close and the guard
//! (SMA-884).
//!
//! The run commit already finished the claim, so none of these writes needs an open claim. Each
//! one is one transaction in this order:
//!
//! 1. the handle is not poisoned and holds the token of the record (no store call otherwise);
//! 2. lock the lease row, then check its expiry in a new statement (`lock_lease`);
//! 3. lock the thread row of the run and check it: an open deferral or a closed thread is
//!    `NotCompactable`, a missing row is `LeaseLost`;
//! 4. the write;
//! 5. the `BeforeCommit` fault point, then COMMIT through `commit_or_poison`.
//!
//! A `Store` error before COMMIT retries the transaction. `LeaseLost` and `OutcomeUnknown` go to
//! the caller. A failed write leaves the thread as it was.

use paigasus_agent_host_core::fault::FaultStage;
use paigasus_agent_host_core::ids::ThreadId;
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::MemoryCommitSet;
use paigasus_agent_host_core::ports::MemoryApplyError;
use paigasus_agent_host_core::run::{CloseThread, CommitError, CompactionRecord, FlushRecord, GuardUpdate, GuardWrite, LeaseToken, SessionRow};
use paigasus_observability::names::{self, LeaseLostOperation};
use sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use uuid::Uuid;

use super::commit::STORE_ATTEMPTS;
use super::{PgRunCommitter, abort, db_err, lock_lease, stmt};
use crate::adapters::persistence::lease_store::{commit_or_poison, lost};
use crate::adapters::persistence::pending_calls::{CleanupCounts, close_thread_with_cleanup};
use crate::adapters::persistence::session_store::{append_compacted, prepare_rows};

/// `$1` = thread, `$2` = inbox, `$3` = run, `$4` = token. Locks the thread row. No row means that
/// the run does not hold this token on this thread.
const THREAD_FENCE_SQL: &str = "SELECT t.open_deferral, t.closed FROM thread t JOIN run r ON r.thread_id = t.id AND r.inbox_id = t.inbox_id \
     WHERE t.id = $1 AND t.inbox_id = $2 AND r.id = $3 AND r.lease_token = $4 FOR UPDATE OF t";

/// `$1` = thread, `$2` = the cut. A row means that a summary covers the cut or more.
const NEWER_SUMMARY_SQL: &str = "SELECT 1 AS one FROM session_event WHERE thread_id = $1 AND kind = 'compacted' AND covers_through_sequence >= $2 LIMIT 1";

/// `$1` = thread, `$2` = inbox, `$3` = context tokens.
const SET_GUARD_SQL: &str = "UPDATE thread SET compacted_at_tokens = $3, compaction_failures = 0 WHERE id = $1 AND inbox_id = $2";

/// `$1` = thread, `$2` = inbox. Returns the new count.
const FAILED_SQL: &str = "UPDATE thread SET compaction_failures = compaction_failures + 1 WHERE id = $1 AND inbox_id = $2 RETURNING compaction_failures";

/// `$1` = thread, `$2` = inbox.
const CLEAR_MARK_SQL: &str = "UPDATE thread SET compacted_at_tokens = NULL WHERE id = $1 AND inbox_id = $2 RETURNING compaction_failures";

/// Sets the lost-lease series of every operation to 0, so that the first loss of each is visible
/// to `increase()`. The list of operations is `LeaseLostOperation::ALL`.
pub fn prime_lost_metrics() {
    LeaseLostOperation::prime_all();
}

/// What one fenced write does after the fence.
enum Write<'a> {
    Flush(&'a MemoryCommitSet),
    Compaction { summary: &'a SessionRow, covers_through: i64, context_tokens: u32 },
    Close,
    Guard(GuardWrite),
}

impl Write<'_> {
    /// The label of a lost lease.
    fn operation(&self) -> LeaseLostOperation {
        match self {
            Write::Flush(_) => LeaseLostOperation::Flush,
            Write::Compaction { .. } => LeaseLostOperation::Compaction,
            Write::Close => LeaseLostOperation::CloseThread,
            Write::Guard(_) => LeaseLostOperation::CompactionGuard,
        }
    }
}

impl PgRunCommitter {
    pub(super) async fn flush_memory(&self, h: &mut LeaseHandle, r: FlushRecord) -> Result<(), CommitError> {
        self.fenced(h, &r.run, r.token, r.thread, Write::Flush(&r.memory)).await.map(|_| ())
    }

    pub(super) async fn compact_thread(&self, h: &mut LeaseHandle, r: CompactionRecord) -> Result<(), CommitError> {
        let write = Write::Compaction {
            summary: &r.summary,
            covers_through: r.covers_through,
            context_tokens: r.context_tokens,
        };
        self.fenced(h, &r.run, r.token, r.thread, write).await.map(|_| ())
    }

    pub(super) async fn close_thread_of(&self, h: &mut LeaseHandle, r: CloseThread) -> Result<(), CommitError> {
        self.fenced(h, &r.run, r.token, r.thread, Write::Close).await.map(|_| ())
    }

    pub(super) async fn write_guard(&self, h: &mut LeaseHandle, r: GuardUpdate) -> Result<u32, CommitError> {
        self.fenced(h, &r.run, r.token, r.thread, Write::Guard(r.write)).await
    }

    /// Step 1, then up to `STORE_ATTEMPTS` transactions.
    async fn fenced(&self, h: &mut LeaseHandle, run: &paigasus_agent_host_core::ids::RunId, token: LeaseToken, thread: ThreadId, write: Write<'_>) -> Result<u32, CommitError> {
        let operation = write.operation();
        if h.is_poisoned() {
            return Err(CommitError::LeaseLost);
        }
        if h.token() != token {
            lost(operation);
            return Err(CommitError::LeaseLost);
        }
        let mut attempt = 1;
        loop {
            match self.fenced_once(h, run.uuid(), token, thread.uuid(), &write).await {
                Err(e @ CommitError::Store(_)) if !e.is_unencodable() && attempt < STORE_ATTEMPTS => attempt += 1,
                other => return other,
            }
        }
    }

    async fn fenced_once(&self, h: &mut LeaseHandle, run: Uuid, token: LeaseToken, thread: Uuid, write: &Write<'_>) -> Result<u32, CommitError> {
        let operation = write.operation();
        let txn = self.db.begin().await.map_err(db_err)?;
        let (count, cleanup) = match self.write_in(&txn, h.inbox().uuid(), run, token, thread, write).await {
            Ok(out) => out,
            Err(e) => {
                if matches!(e, CommitError::MemoryRejected(MemoryApplyError::Conflict { .. })) {
                    metrics::counter!(names::AGENT_HOST_COMMIT_MEMORY_CONFLICTS_TOTAL).increment(1);
                }
                return Err(abort(txn, e, operation).await);
            }
        };
        self.faults.reach(FaultStage::BeforeCommit).await;
        commit_or_poison(h, txn.commit()).await.map_err(|_| CommitError::OutcomeUnknown)?;
        // The commit succeeded, so the rows that the cleanup resolved count now.
        cleanup.record(Some(run));
        Ok(count)
    }

    /// Steps 2 to 4 in the open transaction.
    async fn write_in(&self, txn: &DatabaseTransaction, inbox: Uuid, run: Uuid, token: LeaseToken, thread: Uuid, write: &Write<'_>) -> Result<(u32, CleanupCounts), CommitError> {
        if !lock_lease(txn, inbox, token).await? {
            return Err(CommitError::LeaseLost);
        }
        let fence = txn
            .query_one_raw(stmt(THREAD_FENCE_SQL, [thread.into(), inbox.into(), run.into(), token.0.into()]))
            .await
            .map_err(db_err)?;
        let Some(fence) = fence else {
            return Err(CommitError::LeaseLost);
        };
        let open_deferral: bool = fence.try_get("", "open_deferral").map_err(db_err)?;
        let closed: bool = fence.try_get("", "closed").map_err(db_err)?;
        if open_deferral || closed {
            return Err(CommitError::NotCompactable);
        }
        match write {
            Write::Flush(set) => {
                self.apply_memory(txn, inbox, set).await?;
                Ok((0, CleanupCounts::default()))
            }
            Write::Compaction {
                summary,
                covers_through,
                context_tokens,
            } => {
                let newer = txn.query_one_raw(stmt(NEWER_SUMMARY_SQL, [thread.into(), (*covers_through).into()])).await.map_err(db_err)?;
                if newer.is_some() {
                    return Err(CommitError::NotCompactable);
                }
                let payload = prepare_rows(std::slice::from_ref(*summary), "").remove(0).payload;
                append_compacted(txn, inbox, thread, run, *covers_through, &payload).await.map_err(db_err)?;
                let tokens = i32::try_from(*context_tokens).unwrap_or(i32::MAX);
                txn.execute_raw(stmt(SET_GUARD_SQL, [thread.into(), inbox.into(), tokens.into()])).await.map_err(db_err)?;
                Ok((0, CleanupCounts::default()))
            }
            Write::Close => {
                // A guard only: the fence above refuses a thread with an open deferral, so the
                // cleanup finds no live row here. Every close goes through the one helper (C35),
                // and its counts are recorded after the commit like those of every other site.
                let cleanup = close_thread_with_cleanup(txn, inbox, thread, &[]).await.map_err(db_err)?;
                Ok((0, cleanup))
            }
            Write::Guard(GuardWrite::Failed) => count_of(txn.query_one_raw(stmt(FAILED_SQL, [thread.into(), inbox.into()])).await.map_err(db_err)?).map(|n| (n, CleanupCounts::default())),
            Write::Guard(GuardWrite::ClearMark) => count_of(txn.query_one_raw(stmt(CLEAR_MARK_SQL, [thread.into(), inbox.into()])).await.map_err(db_err)?).map(|n| (n, CleanupCounts::default())),
        }
    }
}

/// The `compaction_failures` of a `RETURNING` row.
fn count_of(row: Option<sea_orm::QueryResult>) -> Result<u32, CommitError> {
    let row = row.ok_or(CommitError::LeaseLost)?;
    let count: i32 = row.try_get("", "compaction_failures").map_err(db_err)?;
    Ok(u32::try_from(count).unwrap_or(0))
}
