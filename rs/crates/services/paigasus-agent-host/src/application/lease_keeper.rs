// SPDX-License-Identifier: Apache-2.0

//! The `LeaseKeeper` (spec §8.2, §8.6).
//!
//! The keeper owns one `LeaseHandle` behind one mutex. It is the only writer of the lease row of
//! that handle: the heartbeat, the claim with its token rotation, every run commit of the
//! `RunCommitter` (SMA-790 §6.8) and the release each hold the mutex for the whole call. So a
//! heartbeat never runs during a claim or a commit, and it always sends the current token. The
//! keeper, not the committer, clears the open claim of the handle after a commit that finished
//! the claim.
//!
//! The heartbeat runs in a task on absolute monotonic instants. The keeper cancels its token when
//! the lease is lost, or when its local deadline passes with no successful heartbeat. The local
//! deadline can only stop a worker early (AG4): the database clock still decides the lease.

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::ids::{RunId, ThreadId};
use paigasus_agent_host_core::lease::{ClaimError, HeartbeatError, LeaseHandle};
use paigasus_agent_host_core::ports::{ClaimRepository, LeaseRepository, RunCommitter, StoreError};
use paigasus_agent_host_core::run::{BackOff, CloseThread, CommitError, Committed, CompactionRecord, FlushRecord, GuardUpdate, LeaseToken, RunRecord, ScreenOut, ScreenResult};
use paigasus_observability::names::LeaseLostOperation;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use crate::application::worker::ports::ResolutionStore;
use crate::application::worker::resolution::{ResolutionRequest, ResolutionStep};

/// The timing of a keeper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeeperTiming {
    /// The time to live that each heartbeat sets.
    pub lease_ttl: Duration,
    /// The time between two heartbeats. It is also the margin of the local deadline and the
    /// timeout of one heartbeat call.
    pub heartbeat_interval: Duration,
}

/// The timing of a keeper is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeeperTimingError {
    /// The heartbeat interval is zero.
    #[error("the heartbeat interval is zero")]
    ZeroInterval,
    /// The lease ttl is shorter than three heartbeat intervals.
    #[error("the lease ttl is shorter than three heartbeat intervals")]
    TtlTooShort,
    /// The lease ttl is longer than `MAX_LEASE_TTL`.
    #[error("the lease ttl is longer than {MAX_LEASE_TTL:?}")]
    TtlTooLong,
}

/// The longest lease ttl (spec §8.7: `lease.ttl_secs` is at most 600). The bound also keeps the
/// instant arithmetic of the heartbeat loop far from an overflow.
pub const MAX_LEASE_TTL: Duration = Duration::from_secs(600);

impl KeeperTiming {
    /// Check the timing. The interval must not be zero, `ttl` must be at least three intervals,
    /// and `ttl` must be at most `MAX_LEASE_TTL`.
    pub fn new(lease_ttl: Duration, heartbeat_interval: Duration) -> Result<Self, KeeperTimingError> {
        if heartbeat_interval.is_zero() {
            return Err(KeeperTimingError::ZeroInterval);
        }
        if lease_ttl > MAX_LEASE_TTL {
            return Err(KeeperTimingError::TtlTooLong);
        }
        match heartbeat_interval.checked_mul(3) {
            Some(min) if lease_ttl >= min => Ok(Self { lease_ttl, heartbeat_interval }),
            _ => Err(KeeperTimingError::TtlTooShort),
        }
    }

    /// The time from a sent heartbeat to the local deadline: the ttl less one interval.
    fn deadline_after(&self) -> Duration {
        self.lease_ttl.saturating_sub(self.heartbeat_interval)
    }
}

/// The handle, shared between the keeper and its heartbeat task. `release` and
/// `release_after_shutdown` take it out.
type SharedHandle = Arc<Mutex<Option<LeaseHandle>>>;

/// The owner of one lease handle and its heartbeat. It is the guard of spec §8.6: dropping it
/// (also during a panic unwind) aborts the heartbeat task, so the lease expires.
pub struct LeaseKeeper {
    handle: SharedHandle,
    leases: Arc<dyn LeaseRepository>,
    claims: Arc<dyn ClaimRepository>,
    committer: Arc<dyn RunCommitter>,
    cancel: CancellationToken,
    heartbeat: JoinHandle<()>,
}

impl LeaseKeeper {
    /// Take ownership of a handle and start its heartbeat. The first local deadline counts from
    /// now. It needs a Tokio runtime.
    pub fn start(handle: LeaseHandle, leases: Arc<dyn LeaseRepository>, claims: Arc<dyn ClaimRepository>, committer: Arc<dyn RunCommitter>, timing: KeeperTiming) -> LeaseKeeper {
        let started = Instant::now();
        let shared: SharedHandle = Arc::new(Mutex::new(Some(handle)));
        let cancel = CancellationToken::new();
        let heartbeat = tokio::spawn(heartbeat_loop(shared.clone(), leases.clone(), timing, cancel.clone(), started));
        LeaseKeeper {
            handle: shared,
            leases,
            claims,
            committer,
            cancel,
            heartbeat,
        }
    }

    /// A child of the token that the keeper cancels when the lease is lost. Give it to the run.
    /// A cancel of the lease reaches the child. A cancel of the child (by a tool, a handoff or a
    /// shutdown) does not reach the keeper, so only the keeper decides that the lease is lost.
    #[must_use]
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.child_token()
    }

    /// True after the keeper found the lease lost: a lost lease, a poisoned handle, a passed local
    /// deadline or a panic of the heartbeat task.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Claim a batch of events under the mutex. After the lease is lost, it gives `LeaseLost`
    /// with no store call. A claim that loses the lease or poisons the handle (a failed COMMIT,
    /// spec §8.4) cancels the run at once. The original error is returned. A caller that drops
    /// this future while the store poisons the handle also cancels the run (`LoseIfPoisoned`).
    pub async fn claim(&self, cfg: &ClaimConfig) -> Result<Option<Claim>, ClaimError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(ClaimError::LeaseLost);
        };
        let result = self.claims.claim(handle, cfg).await;
        if matches!(result, Err(ClaimError::LeaseLost)) {
            self.lose();
        }
        result
    }

    /// Commit the end of the run of the open claim under the mutex (spec §6.8). After the lease is
    /// lost, it gives `LeaseLost` with no store call. A commit that loses the lease or poisons the
    /// handle (`OutcomeUnknown`) cancels the run at once, also when the caller drops this future
    /// during the COMMIT (`LoseIfPoisoned`). After `Ok`, the claim is finished.
    pub async fn commit(&self, record: RunRecord) -> Result<Committed, CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.commit(handle, record).await;
        self.settle(handle, &result, result.is_ok());
        result
    }

    /// Close the events that the screen flagged, under the mutex (spec §6.3, §6.9). The rules of
    /// `commit` apply. Only `AllScreened` finishes the claim: after `Continue` the run goes on
    /// with the other events.
    pub async fn screen_out(&self, s: ScreenOut) -> Result<ScreenResult, CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.screen_out(handle, s).await;
        self.settle(handle, &result, result == Ok(ScreenResult::AllScreened));
        result
    }

    /// Fail the run and delay its events, under the mutex (spec §6.9). The rules of `commit`
    /// apply. After `Ok`, the claim is finished.
    pub async fn back_off(&self, b: BackOff) -> Result<(), CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.back_off(handle, b).await;
        self.settle(handle, &result, result.is_ok());
        result
    }

    /// Fail the run as `host_fault`, delay its events and give back their attempts, under the
    /// mutex (SMA-851 D1). The rules of `back_off` apply.
    pub async fn host_fault(&self, b: BackOff) -> Result<(), CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.host_fault(handle, b).await;
        self.settle(handle, &result, result.is_ok());
        result
    }

    /// Run the resolution step of a deferred thread under the mutex (spec §6.11). The rules of
    /// `commit` apply. A waiting or a skipped run finishes the claim. After the other steps the
    /// claim stays open: a normal or a resumed run follows, or the failure commit of a closed
    /// thread.
    pub async fn resolve(&self, store: &dyn ResolutionStore, req: ResolutionRequest<'_>) -> Result<ResolutionStep, CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = store.resolve(handle, req).await;
        let finished = matches!(result, Ok(ResolutionStep::Waited | ResolutionStep::Skipped));
        self.settle(handle, &result, finished);
        result
    }

    /// Undo the marker of the resolution step under the mutex, for a run that does not start. The
    /// claim stays open: the caller ends the lease with a shutdown.
    pub async fn release_markers(&self, store: &dyn ResolutionStore, run: &RunId, token: LeaseToken, thread: ThreadId) -> Result<u64, CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = store.release_markers(handle, run, token, thread).await;
        self.settle(handle, &result, false);
        result
    }

    /// Write the memory changes of a flush turn under the mutex (SMA-884). The claim is already
    /// finished, so the claim stays as it is. The rules of `commit` apply to a lost lease.
    pub async fn commit_flush(&self, r: FlushRecord) -> Result<(), CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.commit_flush(handle, r).await;
        self.settle(handle, &result, false);
        result
    }

    /// Write the summary row of a compaction under the mutex. The rules of `commit_flush` apply.
    pub async fn commit_compaction(&self, r: CompactionRecord) -> Result<(), CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.commit_compaction(handle, r).await;
        self.settle(handle, &result, false);
        result
    }

    /// Close the thread of a rotation under the mutex. The rules of `commit_flush` apply.
    pub async fn close_thread(&self, r: CloseThread) -> Result<(), CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.close_thread(handle, r).await;
        self.settle(handle, &result, false);
        result
    }

    /// Write the compaction guard of a thread under the mutex. It returns the failure count. The
    /// rules of `commit_flush` apply.
    pub async fn update_compaction_guard(&self, r: GuardUpdate) -> Result<u32, CommitError> {
        let mut guard = self.lock_handle().await;
        let Some(handle) = guard.slot.as_mut().filter(|_| !self.cancel.is_cancelled()) else {
            return Err(CommitError::LeaseLost);
        };
        let result = self.committer.update_compaction_guard(handle, r).await;
        self.settle(handle, &result, false);
        result
    }

    /// Stop the heartbeat, then release the lease under the mutex.
    pub async fn release(self) -> Result<(), StoreError> {
        self.heartbeat.abort();
        let mut guard = self.handle.lock().await;
        match guard.take() {
            Some(handle) => self.leases.release(handle).await,
            None => Ok(()),
        }
    }

    /// Stop the heartbeat, then release the lease after a shutdown under the mutex (spec §6.9): the
    /// open run is discarded and its attempts are refunded.
    pub async fn release_after_shutdown(self) -> Result<(), CommitError> {
        self.heartbeat.abort();
        let mut guard = self.handle.lock().await;
        match guard.take() {
            Some(handle) => self.committer.release_after_shutdown(handle).await,
            None => Ok(()),
        }
    }

    /// Take the mutex of the handle for one claim or commit.
    async fn lock_handle(&self) -> LoseIfPoisoned<'_> {
        LoseIfPoisoned {
            slot: self.handle.lock().await,
            keeper: self,
        }
    }

    /// After a committer call: a `LeaseLost` cancels the run, and a call that finished the claim
    /// clears the open claim of the handle.
    fn settle<T>(&self, handle: &mut LeaseHandle, result: &Result<T, CommitError>, finished: bool) {
        if matches!(result, Err(CommitError::LeaseLost)) {
            self.lose();
        }
        if finished {
            handle.record_complete();
        }
    }

    /// The lease is lost: cancel the run and stop the heartbeat. The caller holds the mutex, so
    /// a heartbeat that waits for it sees the cancellation first.
    fn lose(&self) {
        self.cancel.cancel();
        self.heartbeat.abort();
    }
}

/// Holds the mutex of the handle for one claim or run commit. When it drops with a poisoned
/// handle, it cancels the run. It drops on every exit: a return, and also a caller that drops the
/// claim or commit future during the COMMIT (spec §8.4, SMA-790 §6.8). In that case the store's
/// `commit_or_poison` guard poisons the handle first, because the store future drops before this
/// guard. A handle that is not poisoned (a retryable store error, or a drop before the COMMIT)
/// does not cancel. `Drop::drop` runs before the fields drop, so the mutex is still held.
struct LoseIfPoisoned<'a> {
    slot: tokio::sync::MutexGuard<'a, Option<LeaseHandle>>,
    keeper: &'a LeaseKeeper,
}

impl Drop for LoseIfPoisoned<'_> {
    fn drop(&mut self) {
        if self.slot.as_ref().is_some_and(LeaseHandle::is_poisoned) {
            self.keeper.lose();
        }
    }
}

impl Drop for LeaseKeeper {
    fn drop(&mut self) {
        self.heartbeat.abort();
    }
}

/// The result of one heartbeat attempt.
enum Beat {
    /// The store extended the lease.
    Renewed,
    /// A store error or a timeout. The local deadline does not move.
    Failed,
    /// The lease is lost, or the handle is poisoned.
    Lost,
    /// The keeper stopped: cancelled or released.
    Stopped,
}

/// Cancels the token when the heartbeat task unwinds from a panic. Tokio catches the panic and
/// no one awaits the task, so without this guard the heartbeats would stop with no cancel. An
/// abort drops the task with no panic, so an abort does not cancel.
struct CancelOnPanic(CancellationToken);

impl Drop for CancelOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.cancel();
        }
    }
}

async fn heartbeat_loop(handle: SharedHandle, leases: Arc<dyn LeaseRepository>, timing: KeeperTiming, cancel: CancellationToken, started: Instant) {
    let _cancel_on_panic = CancelOnPanic(cancel.clone());
    let mut deadline = started + timing.deadline_after();
    let mut next = started + timing.heartbeat_interval;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            () = sleep_until(deadline) => return lose_at_deadline(&cancel),
            () = sleep_until(next) => {}
        }
        let sent = Instant::now();
        next = sent + timing.heartbeat_interval;
        // The wait for the mutex counts against the deadline too.
        let outcome = tokio::select! {
            biased;
            () = sleep_until(deadline) => return lose_at_deadline(&cancel),
            outcome = beat(&handle, leases.as_ref(), &timing, &cancel) => outcome,
        };
        match outcome {
            Beat::Renewed => deadline = sent + timing.deadline_after(),
            Beat::Failed => {}
            Beat::Lost => {
                cancel.cancel();
                return;
            }
            Beat::Stopped => return,
        }
    }
}

/// One heartbeat. It holds the mutex for the whole call.
async fn beat(handle: &SharedHandle, leases: &dyn LeaseRepository, timing: &KeeperTiming, cancel: &CancellationToken) -> Beat {
    let guard = handle.lock().await;
    // A claim or a commit that lost the lease cancels while it holds this mutex.
    if cancel.is_cancelled() {
        return Beat::Stopped;
    }
    let Some(handle) = guard.as_ref() else {
        return Beat::Stopped;
    };
    if handle.is_poisoned() {
        return Beat::Lost;
    }
    match timeout(timing.heartbeat_interval, leases.heartbeat(handle, timing.lease_ttl)).await {
        Ok(Ok(())) => Beat::Renewed,
        Ok(Err(HeartbeatError::LeaseLost)) => Beat::Lost,
        Ok(Err(HeartbeatError::Store(e))) => {
            tracing::warn!(inbox = %handle.inbox().uuid(), error = %e, "a lease heartbeat failed; the local deadline stays");
            Beat::Failed
        }
        Err(_) => {
            tracing::warn!(inbox = %handle.inbox().uuid(), "a lease heartbeat timed out; the local deadline stays");
            Beat::Failed
        }
    }
}

/// The local deadline passed with no successful heartbeat.
fn lose_at_deadline(cancel: &CancellationToken) {
    LeaseLostOperation::Deadline.count();
    cancel.cancel();
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::lease::HeartbeatError;
    use paigasus_agent_host_core::memory::{MemoryChangeSet, MemoryCommitSet, MemoryScope};
    use paigasus_agent_host_core::run::{LeaseToken, RunClass, RunUsage};
    use paigasus_observability::names;
    use uuid::Uuid;

    const TTL: Duration = Duration::from_secs(30);
    const INTERVAL: Duration = Duration::from_secs(10);

    /// What the fake claim does.
    #[derive(Clone, Copy)]
    enum ClaimMode {
        /// Hold the call for this long, with `in_claim` set.
        Hold(Duration),
        /// Rotate the token from 1 to 2.
        Rotate,
        /// Check the handle as the store does, then open the run of `a_claim`.
        Open,
        /// Poison the handle and return a store error.
        Poison,
        /// Return `LeaseLost`.
        Lost,
        /// Return a store error and leave the handle valid.
        StoreError,
        /// Wait forever under a guard that poisons the handle when the call drops, as the
        /// store's `commit_or_poison` does during a COMMIT.
        HangThenPoisonOnDrop,
    }

    /// Poisons the handle on drop, as `commit_or_poison` does for a COMMIT that the caller drops.
    struct PoisonOnDrop<'a>(&'a mut LeaseHandle);

    impl Drop for PoisonOnDrop<'_> {
        fn drop(&mut self) {
            self.0.poison();
        }
    }

    /// A fake of the three ports. It records each heartbeat, and the open claim of the handle at
    /// the start of each committer call.
    struct Fake {
        heartbeat_error: Option<HeartbeatError>,
        heartbeat_sleep: Duration,
        claim_mode: ClaimMode,
        commit_lost: bool,
        /// The commit fails at its COMMIT: it poisons the handle and gives `OutcomeUnknown`.
        commit_poisons: bool,
        /// The commit waits forever and poisons the handle when the call drops.
        commit_hangs: bool,
        heartbeat_panics: bool,
        open_claims: StdMutex<Vec<Option<RunId>>>,
        shutdowns: AtomicUsize,
        heartbeats: AtomicUsize,
        claims: AtomicUsize,
        tokens: StdMutex<Vec<i64>>,
        in_claim: AtomicBool,
        overlap: AtomicBool,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                heartbeat_error: None,
                heartbeat_sleep: Duration::ZERO,
                claim_mode: ClaimMode::Rotate,
                commit_lost: false,
                commit_poisons: false,
                commit_hangs: false,
                heartbeat_panics: false,
                open_claims: StdMutex::new(Vec::new()),
                shutdowns: AtomicUsize::new(0),
                heartbeats: AtomicUsize::new(0),
                claims: AtomicUsize::new(0),
                tokens: StdMutex::new(Vec::new()),
                in_claim: AtomicBool::new(false),
                overlap: AtomicBool::new(false),
            }
        }

        fn heartbeats(&self) -> usize {
            self.heartbeats.load(Ordering::SeqCst)
        }

        fn see(&self, handle: &LeaseHandle) {
            self.open_claims.lock().expect("open claims").push(handle.open_claim());
        }
    }

    #[async_trait]
    impl LeaseRepository for Fake {
        async fn acquire_next(&self, _holder: &str, _ttl: Duration) -> Result<Option<LeaseHandle>, StoreError> {
            unreachable!("the keeper never acquires")
        }

        async fn acquire(&self, _inbox: &InboxId, _holder: &str, _ttl: Duration) -> Result<Option<LeaseHandle>, StoreError> {
            unreachable!("the keeper never acquires")
        }

        async fn heartbeat(&self, handle: &LeaseHandle, _ttl: Duration) -> Result<(), HeartbeatError> {
            if self.in_claim.load(Ordering::SeqCst) {
                self.overlap.store(true, Ordering::SeqCst);
            }
            self.heartbeats.fetch_add(1, Ordering::SeqCst);
            self.tokens.lock().expect("tokens").push(handle.token().0);
            assert!(!self.heartbeat_panics, "the fake heartbeat panics");
            if !self.heartbeat_sleep.is_zero() {
                tokio::time::sleep(self.heartbeat_sleep).await;
            }
            match &self.heartbeat_error {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }

        async fn release(&self, _handle: LeaseHandle) -> Result<(), StoreError> {
            Ok(())
        }
    }

    #[async_trait]
    impl ClaimRepository for Fake {
        async fn claim(&self, handle: &mut LeaseHandle, _cfg: &ClaimConfig) -> Result<Option<Claim>, ClaimError> {
            self.claims.fetch_add(1, Ordering::SeqCst);
            match self.claim_mode {
                ClaimMode::Hold(d) => {
                    self.in_claim.store(true, Ordering::SeqCst);
                    tokio::time::sleep(d).await;
                    self.in_claim.store(false, Ordering::SeqCst);
                    Ok(None)
                }
                ClaimMode::Rotate => {
                    handle.record_claim(LeaseToken(2), None);
                    Ok(None)
                }
                ClaimMode::Open => {
                    handle.check_claim()?;
                    let claim = a_claim();
                    handle.record_claim(claim.lease_token, Some(claim.run.clone()));
                    Ok(Some(claim))
                }
                ClaimMode::Poison => {
                    handle.poison();
                    Err(ClaimError::Store("commit failed".into()))
                }
                ClaimMode::Lost => Err(ClaimError::LeaseLost),
                ClaimMode::StoreError => Err(ClaimError::Store("connection reset".into())),
                ClaimMode::HangThenPoisonOnDrop => {
                    let _guard = PoisonOnDrop(handle);
                    std::future::pending().await
                }
            }
        }
    }

    #[async_trait]
    impl RunCommitter for Fake {
        async fn commit(&self, handle: &mut LeaseHandle, r: RunRecord) -> Result<Committed, CommitError> {
            self.see(handle);
            if self.commit_hangs {
                let _guard = PoisonOnDrop(handle);
                return std::future::pending().await;
            }
            if self.commit_poisons {
                handle.poison();
                return Err(CommitError::OutcomeUnknown);
            }
            if self.commit_lost {
                return Err(CommitError::LeaseLost);
            }
            Ok(Committed {
                run: r.run,
                done: Vec::new(),
                agent_archived: false,
            })
        }

        async fn screen_out(&self, handle: &mut LeaseHandle, s: ScreenOut) -> Result<ScreenResult, CommitError> {
            self.see(handle);
            Ok(if s.all { ScreenResult::AllScreened } else { ScreenResult::Continue })
        }

        async fn back_off(&self, handle: &mut LeaseHandle, _b: BackOff) -> Result<(), CommitError> {
            self.see(handle);
            Ok(())
        }

        async fn host_fault(&self, handle: &mut LeaseHandle, _b: BackOff) -> Result<(), CommitError> {
            self.see(handle);
            Ok(())
        }

        async fn commit_flush(&self, handle: &mut LeaseHandle, _r: FlushRecord) -> Result<(), CommitError> {
            self.see(handle);
            Ok(())
        }

        async fn commit_compaction(&self, handle: &mut LeaseHandle, _r: CompactionRecord) -> Result<(), CommitError> {
            self.see(handle);
            Ok(())
        }

        async fn close_thread(&self, handle: &mut LeaseHandle, _r: CloseThread) -> Result<(), CommitError> {
            self.see(handle);
            Ok(())
        }

        async fn update_compaction_guard(&self, handle: &mut LeaseHandle, _r: GuardUpdate) -> Result<u32, CommitError> {
            self.see(handle);
            Ok(0)
        }

        async fn release_after_shutdown(&self, handle: LeaseHandle) -> Result<(), CommitError> {
            self.see(&handle);
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn handle() -> LeaseHandle {
        LeaseHandle::new(InboxId::new(u(1), u(2)), LeaseToken(1), "w".into())
    }

    fn cfg() -> ClaimConfig {
        ClaimConfig {
            batch_limit: 20,
            max_attempts: 5,
            thread_ttl: Duration::from_secs(86400),
        }
    }

    fn a_claim() -> Claim {
        Claim {
            run: RunId::new(u(1), u(3)),
            thread: ThreadId::from_uuid(u(4)),
            lease_token: LeaseToken(1),
            fresh_thread: true,
            events: Vec::new(),
        }
    }

    fn a_record() -> RunRecord {
        let claim = a_claim();
        RunRecord {
            run: claim.run,
            token: claim.lease_token,
            passed: Vec::new(),
            class: RunClass::Completed {
                output: None,
                usage: RunUsage::default(),
            },
            session: Vec::new(),
            nonce: "n".into(),
            close_thread: false,
            memory: MemoryCommitSet::new(MemoryScope::new(AgentId::new(u(1), u(5)), PrincipalId::from_uuid(u(6))), MemoryChangeSet::new()),
            outbox: Vec::new(),
            resolved: Vec::new(),
            timers: paigasus_agent_host_core::timer::TimerChanges::default(),
        }
    }

    fn a_screen_out(all: bool) -> ScreenOut {
        ScreenOut {
            run: a_claim().run,
            token: LeaseToken(1),
            flagged: Vec::new(),
            all,
        }
    }

    fn a_back_off() -> BackOff {
        BackOff {
            run: a_claim().run,
            token: LeaseToken(1),
            error: "model unavailable".into(),
            retry: Vec::new(),
            usage: None,
        }
    }

    fn start(fake: &Arc<Fake>) -> LeaseKeeper {
        let timing = KeeperTiming::new(TTL, INTERVAL).expect("timing");
        LeaseKeeper::start(handle(), fake.clone(), fake.clone(), fake.clone(), timing)
    }

    async fn sleep_ms(ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn deadline_count(recorder: &DebuggingRecorder) -> u64 {
        recorder
            .snapshotter()
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, v)| {
                let DebugValue::Counter(n) = v else { return None };
                (key.key().name() == names::AGENT_HOST_LEASE_LOST_TOTAL && key.key().labels().any(|l| l.key() == "operation" && l.value() == "deadline")).then_some(n)
            })
            .sum()
    }

    #[test]
    fn the_keeper_token_is_the_helikon_token() {
        // Compiles only while the two paths name one type.
        fn same(t: tokio_util::sync::CancellationToken) -> paigasus_helikon::core::CancellationToken {
            t
        }
        let t = CancellationToken::new();
        assert!(!same(t).is_cancelled());
    }

    #[test]
    fn keeper_timing_needs_three_intervals_in_the_ttl() {
        assert!(KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).is_ok());
        assert_eq!(KeeperTiming::new(Duration::from_secs(29), Duration::from_secs(10)), Err(KeeperTimingError::TtlTooShort));
        assert_eq!(KeeperTiming::new(Duration::from_secs(30), Duration::ZERO), Err(KeeperTimingError::ZeroInterval));
        assert!(KeeperTiming::new(MAX_LEASE_TTL, Duration::from_secs(200)).is_ok());
        assert_eq!(KeeperTiming::new(MAX_LEASE_TTL + Duration::from_millis(1), Duration::from_secs(10)), Err(KeeperTimingError::TtlTooLong));
        // `Instant + Duration::MAX` would panic in the heartbeat task.
        assert_eq!(KeeperTiming::new(Duration::MAX, Duration::from_secs(10)), Err(KeeperTimingError::TtlTooLong));
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicking_heartbeat_cancels() {
        let fake = Arc::new(Fake {
            heartbeat_panics: true,
            ..Fake::new()
        });
        let keeper = start(&fake);
        sleep_ms(9_900).await;
        assert!(!keeper.cancellation().is_cancelled());
        sleep_ms(200).await;
        assert_eq!(fake.heartbeats(), 1);
        assert!(keeper.cancellation().is_cancelled(), "a panic in the heartbeat task must cancel");
        assert_eq!(keeper.claim(&cfg()).await, Err(ClaimError::LeaseLost));
        assert_eq!(fake.claims.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_run_token_does_not_stop_the_keeper() {
        let fake = Arc::new(Fake::new());
        let keeper = start(&fake);
        let run_token = keeper.cancellation();
        run_token.cancel();
        sleep_ms(30_100).await;
        assert_eq!(fake.heartbeats(), 3, "the heartbeats must go on");
        assert!(!keeper.cancellation().is_cancelled());
        assert_eq!(keeper.claim(&cfg()).await, Ok(None));
        assert_eq!(fake.claims.load(Ordering::SeqCst), 1, "the claim must reach the store");
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_lost_heartbeat_cancels() {
        let fake = Arc::new(Fake {
            heartbeat_error: Some(HeartbeatError::LeaseLost),
            ..Fake::new()
        });
        let keeper = start(&fake);
        sleep_ms(9_900).await;
        assert!(!keeper.cancellation().is_cancelled());
        sleep_ms(200).await;
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(fake.heartbeats(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn store_errors_cancel_at_the_local_deadline_not_before() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let fake = Arc::new(Fake {
            heartbeat_error: Some(HeartbeatError::Store("down".into())),
            ..Fake::new()
        });
        let keeper = start(&fake);
        // ttl 30 s, margin one 10 s interval: the deadline is 20 s after the start.
        sleep_ms(19_900).await;
        assert!(!keeper.cancellation().is_cancelled());
        sleep_ms(200).await;
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(deadline_count(&recorder), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_heartbeat_counts_against_the_deadline() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let fake = Arc::new(Fake {
            heartbeat_sleep: Duration::from_secs(25),
            ..Fake::new()
        });
        let keeper = start(&fake);
        sleep_ms(19_900).await;
        assert!(!keeper.cancellation().is_cancelled());
        sleep_ms(200).await;
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(deadline_count(&recorder), 1);
        assert_eq!(fake.heartbeats(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_heartbeat_never_runs_during_a_claim() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::Hold(Duration::from_secs(15)),
            ..Fake::new()
        });
        let keeper = start(&fake);
        sleep_ms(1_000).await;
        // The claim holds the handle from 1 s to 16 s. The heartbeat at 10 s must wait.
        assert_eq!(keeper.claim(&cfg()).await, Ok(None));
        sleep_ms(1_000).await;
        assert!(fake.heartbeats() >= 1, "the waiting heartbeat must run after the claim");
        assert!(!fake.overlap.load(Ordering::SeqCst), "a heartbeat ran during the claim");
        assert!(!keeper.cancellation().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_heartbeat_sends_the_token_after_a_rotation() {
        let fake = Arc::new(Fake::new());
        let keeper = start(&fake);
        sleep_ms(10_100).await;
        assert_eq!(keeper.claim(&cfg()).await, Ok(None));
        sleep_ms(10_000).await;
        assert_eq!(*fake.tokens.lock().expect("tokens"), vec![1, 2]);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_keeper_stops_the_heartbeats() {
        let fake = Arc::new(Fake::new());
        let keeper = start(&fake);
        sleep_ms(10_100).await;
        let before = fake.heartbeats();
        assert_eq!(before, 1);
        drop(keeper);
        sleep_ms(100_000).await;
        assert_eq!(fake.heartbeats(), before);
    }

    #[tokio::test(start_paused = true)]
    async fn a_poisoned_handle_stops_the_heartbeats_and_cancels() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::Poison,
            ..Fake::new()
        });
        let keeper = start(&fake);
        assert!(matches!(keeper.claim(&cfg()).await, Err(ClaimError::Store(_))));
        sleep_ms(10_100).await;
        assert_eq!(fake.heartbeats(), 0);
        assert!(keeper.cancellation().is_cancelled());
    }

    /// A claim that poisons the handle cancels the run at once, not at the next heartbeat. The
    /// error stays the store error.
    #[tokio::test(start_paused = true)]
    async fn a_poisoning_claim_cancels_the_keeper_at_once() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::Poison,
            ..Fake::new()
        });
        let keeper = start(&fake);
        assert!(matches!(keeper.claim(&cfg()).await, Err(ClaimError::Store(_))));
        assert!(keeper.cancellation().is_cancelled());
    }

    /// The same for a run commit whose COMMIT fails.
    #[tokio::test(start_paused = true)]
    async fn a_poisoning_commit_cancels_the_keeper_at_once() {
        let fake = Arc::new(Fake { commit_poisons: true, ..Fake::new() });
        let keeper = start(&fake);
        assert_eq!(keeper.commit(a_record()).await, Err(CommitError::OutcomeUnknown));
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(keeper.claim(&cfg()).await, Err(ClaimError::LeaseLost));
    }

    /// A caller drops a claim while the store poisons the handle (a COMMIT in flight). The keeper
    /// cancels the run at once: the test keeps the keeper and does not advance time to a
    /// heartbeat before it checks the token.
    #[tokio::test(start_paused = true)]
    async fn a_claim_dropped_while_it_poisons_cancels_the_keeper_at_once() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::HangThenPoisonOnDrop,
            ..Fake::new()
        });
        let keeper = start(&fake);
        let dropped = timeout(Duration::from_millis(100), keeper.claim(&cfg())).await;
        assert!(dropped.is_err(), "the fake claim never ends, so the timeout drops it");
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(fake.heartbeats(), 0, "no heartbeat ran, so the keeper cancelled the run itself");
        assert_eq!(keeper.claim(&cfg()).await, Err(ClaimError::LeaseLost));
    }

    /// The same for a run commit that the caller drops during its COMMIT.
    #[tokio::test(start_paused = true)]
    async fn a_commit_dropped_while_it_poisons_cancels_the_keeper_at_once() {
        let fake = Arc::new(Fake { commit_hangs: true, ..Fake::new() });
        let keeper = start(&fake);
        let dropped = timeout(Duration::from_millis(100), keeper.commit(a_record())).await;
        assert!(dropped.is_err(), "the fake commit never ends, so the timeout drops it");
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(fake.heartbeats(), 0, "no heartbeat ran, so the keeper cancelled the run itself");
    }

    /// A caller that drops a claim that leaves the handle valid does not cancel the run.
    #[tokio::test(start_paused = true)]
    async fn a_claim_dropped_with_a_valid_handle_does_not_cancel() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::Hold(Duration::from_secs(60)),
            ..Fake::new()
        });
        let keeper = start(&fake);
        assert!(timeout(Duration::from_millis(100), keeper.claim(&cfg())).await.is_err());
        assert!(!keeper.cancellation().is_cancelled());
    }

    /// A store error that leaves the handle valid does not cancel.
    #[tokio::test(start_paused = true)]
    async fn a_retryable_store_error_does_not_cancel() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::StoreError,
            ..Fake::new()
        });
        let keeper = start(&fake);
        assert!(matches!(keeper.claim(&cfg()).await, Err(ClaimError::Store(_))));
        assert!(!keeper.cancellation().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_lost_claim_cancels_the_keeper_at_once() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::Lost,
            ..Fake::new()
        });
        let keeper = start(&fake);
        assert_eq!(keeper.claim(&cfg()).await, Err(ClaimError::LeaseLost));
        assert!(keeper.cancellation().is_cancelled());
        // The keeper serves the dead handle no more: no heartbeat and no store call.
        assert_eq!(keeper.commit(a_record()).await, Err(CommitError::LeaseLost));
        assert!(fake.open_claims.lock().expect("open claims").is_empty(), "a lost keeper called the committer");
        sleep_ms(100_000).await;
        assert_eq!(fake.heartbeats(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_lost_commit_cancels_the_keeper_at_once() {
        let fake = Arc::new(Fake { commit_lost: true, ..Fake::new() });
        let keeper = start(&fake);
        assert_eq!(keeper.commit(a_record()).await, Err(CommitError::LeaseLost));
        assert!(keeper.cancellation().is_cancelled());
        assert_eq!(keeper.claim(&cfg()).await, Err(ClaimError::LeaseLost));
        sleep_ms(100_000).await;
        assert_eq!(fake.heartbeats(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_on_a_cancelled_keeper_is_lease_lost() {
        let fake = Arc::new(Fake { commit_lost: true, ..Fake::new() });
        let keeper = start(&fake);
        assert_eq!(keeper.commit(a_record()).await, Err(CommitError::LeaseLost));
        assert!(keeper.is_lost());
        assert_eq!(keeper.host_fault(a_back_off()).await, Err(CommitError::LeaseLost));
        assert_eq!(fake.open_claims.lock().expect("open claims").len(), 1, "a cancelled keeper called the committer");
    }

    #[tokio::test(start_paused = true)]
    async fn release_stops_the_heartbeats() {
        let fake = Arc::new(Fake::new());
        let keeper = start(&fake);
        sleep_ms(10_100).await;
        keeper.release().await.expect("release");
        sleep_ms(100_000).await;
        assert_eq!(fake.heartbeats(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn is_lost_is_false_until_the_lease_is_lost() {
        let fake = Arc::new(Fake { commit_lost: true, ..Fake::new() });
        let keeper = start(&fake);
        assert!(!keeper.is_lost());
        assert_eq!(keeper.commit(a_record()).await, Err(CommitError::LeaseLost));
        assert!(keeper.is_lost());
    }

    /// A `Continue` screen-out keeps the open claim. A back-off, a screen-out of every event and a
    /// commit each clear it, so the next claim passes the check of the handle and opens a run.
    #[tokio::test(start_paused = true)]
    async fn only_a_finished_claim_clears_the_open_claim() {
        let fake = Arc::new(Fake {
            claim_mode: ClaimMode::Open,
            ..Fake::new()
        });
        let keeper = start(&fake);
        let run = a_claim().run;
        assert_eq!(keeper.claim(&cfg()).await, Ok(Some(a_claim())));
        assert_eq!(keeper.screen_out(a_screen_out(false)).await, Ok(ScreenResult::Continue));
        assert_eq!(keeper.claim(&cfg()).await, Err(ClaimError::ClaimOpen), "a Continue screen-out cleared the open claim");
        assert_eq!(keeper.back_off(a_back_off()).await, Ok(()));
        assert_eq!(keeper.claim(&cfg()).await, Ok(Some(a_claim())), "a back-off did not clear the open claim");
        assert_eq!(keeper.screen_out(a_screen_out(true)).await, Ok(ScreenResult::AllScreened));
        assert_eq!(keeper.claim(&cfg()).await, Ok(Some(a_claim())), "a screen-out of every event did not clear the open claim");
        assert!(keeper.commit(a_record()).await.is_ok());
        assert_eq!(keeper.claim(&cfg()).await, Ok(Some(a_claim())), "a commit did not clear the open claim");
        // Each committer call saw the open run.
        assert_eq!(*fake.open_claims.lock().expect("open claims"), vec![Some(run.clone()), Some(run.clone()), Some(run.clone()), Some(run)]);
        assert_eq!(fake.claims.load(Ordering::SeqCst), 5);
        assert!(!keeper.is_lost());
    }

    #[tokio::test(start_paused = true)]
    async fn release_after_shutdown_stops_the_heartbeats() {
        let fake = Arc::new(Fake::new());
        let keeper = start(&fake);
        sleep_ms(10_100).await;
        keeper.release_after_shutdown().await.expect("release after shutdown");
        assert_eq!(fake.shutdowns.load(Ordering::SeqCst), 1);
        sleep_ms(100_000).await;
        assert_eq!(fake.heartbeats(), 1);
    }
}
