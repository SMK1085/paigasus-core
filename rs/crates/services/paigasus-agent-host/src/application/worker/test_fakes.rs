// SPDX-License-Identifier: Apache-2.0

//! Fakes of every port of the run worker, for the unit tests of `worker::run` (and of the pool).

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host_core::agent::{AgentDefinition, ResolvedAgent};
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::context::{ContextPolicy, ModelLimits};
use paigasus_agent_host_core::ids::{AgentId, EventId, InboxId, PrincipalId, ThreadId};
use paigasus_agent_host_core::inbox::InboxEvent;
use paigasus_agent_host_core::lease::{ClaimError, HeartbeatError, LeaseHandle};
use paigasus_agent_host_core::memory::fake::InMemoryMemoryStore;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryCommitSet, MemoryDir, MemoryPath, MemoryScope, MemoryVersion};
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{
    AgentResolver, ClaimRepository, LeaseRepository, MemoryApplyError, MemoryEntry, MemoryFile, MemoryStore, MemoryStoreError, MemoryUsage, RepositoryError, RunCapabilities, RunCommitter,
    SessionReader, SessionTail, StoreError,
};
use paigasus_agent_host_core::run::{BackOff, CloseThread, CommitError, Committed, CompactionRecord, FlushRecord, GuardUpdate, RunRecord, ScreenOut, ScreenResult, ThreadGuard};
use paigasus_agent_host_core::screen::{EventScreen, ScreenError, ScreenVerdict};
use tokio::sync::{Notify, Semaphore};

use crate::adapters::sandbox::SandboxTooling;
use crate::application::sandbox::{SandboxOpen, SandboxOpenError, SandboxProvider, SandboxRun};

use super::ports::{AgentRunner, FlushEnd, FlushSpec, RunEnd, RunLimits, RunOutput, RunSpec, Summarizer, SummaryEnd, SummarySpec, UserTurn};

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The lease store. Each heartbeat gives `heartbeat`. `acquire_next` logs its holder and gives
/// the next handle of its queue (an empty queue gives `None`). `acquire` gives `None`.
pub(crate) struct FakeLeases {
    pub heartbeat: Result<(), HeartbeatError>,
    releases: AtomicUsize,
    next: StdMutex<VecDeque<LeaseHandle>>,
    holders: StdMutex<Vec<String>>,
}

/// A shared log of the order of the calls of several fakes.
pub(crate) type CallLog = Arc<StdMutex<Vec<&'static str>>>;

impl FakeLeases {
    pub fn new(heartbeat: Result<(), HeartbeatError>) -> Self {
        Self {
            heartbeat,
            releases: AtomicUsize::new(0),
            next: StdMutex::new(VecDeque::new()),
            holders: StdMutex::new(Vec::new()),
        }
    }

    /// A store whose `acquire_next` gives these handles, one per call, in order.
    pub fn with_next(self, handles: Vec<LeaseHandle>) -> Self {
        *lock(&self.next) = handles.into();
        self
    }

    /// The holder of each `acquire_next` call, in call order.
    pub fn holders(&self) -> Vec<String> {
        lock(&self.holders).clone()
    }

    /// The number of `release` calls.
    pub fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LeaseRepository for FakeLeases {
    async fn acquire_next(&self, holder: &str, _ttl: Duration) -> Result<Option<LeaseHandle>, StoreError> {
        lock(&self.holders).push(holder.to_owned());
        Ok(lock(&self.next).pop_front())
    }

    async fn acquire(&self, _inbox: &InboxId, _holder: &str, _ttl: Duration) -> Result<Option<LeaseHandle>, StoreError> {
        Ok(None)
    }

    async fn heartbeat(&self, _handle: &LeaseHandle, _ttl: Duration) -> Result<(), HeartbeatError> {
        self.heartbeat.clone()
    }

    async fn release(&self, _handle: LeaseHandle) -> Result<(), StoreError> {
        self.releases.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// The claim store: a queue of claim results. An empty queue gives `Ok(None)`.
pub(crate) struct FakeClaims {
    queue: StdMutex<VecDeque<Result<Option<Claim>, ClaimError>>>,
}

impl FakeClaims {
    pub fn new(claims: Vec<Claim>) -> Self {
        Self {
            queue: StdMutex::new(claims.into_iter().map(|c| Ok(Some(c))).collect()),
        }
    }
}

#[async_trait]
impl ClaimRepository for FakeClaims {
    async fn claim(&self, _handle: &mut LeaseHandle, _cfg: &ClaimConfig) -> Result<Option<Claim>, ClaimError> {
        lock(&self.queue).pop_front().unwrap_or(Ok(None))
    }
}

/// One call of the committer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CommitterCall {
    Commit(Box<RunRecord>),
    ScreenOut(ScreenOut),
    BackOff(BackOff),
    HostFault(BackOff),
    ReleaseAfterShutdown,
    Flush(FlushRecord),
    Compaction(CompactionRecord),
    CloseThread(CloseThread),
    Guard(GuardUpdate),
}

/// The committer. It records every call. `commit` takes its results from a queue (an empty queue
/// gives `Ok`). `screen_out` gives `AllScreened` when `all` is set, else `Continue`, unless
/// `screen_out_result` is set. With a gate, `commit` signals `entered` and waits for one permit.
#[derive(Default)]
pub(crate) struct FakeCommitter {
    calls: StdMutex<Vec<CommitterCall>>,
    pub commit_results: StdMutex<VecDeque<Result<Committed, CommitError>>>,
    pub screen_out_result: Option<Result<ScreenResult, CommitError>>,
    pub back_off_result: Option<Result<(), CommitError>>,
    pub host_fault_result: Option<Result<(), CommitError>>,
    /// The results of the next compaction writes (flush, compaction, close, guard), in call order.
    /// An empty queue gives `Ok`; a guard write then gives a count of 0.
    pub compaction_results: StdMutex<VecDeque<Result<u32, CommitError>>>,
    pub gate: Option<Semaphore>,
    pub entered: Notify,
    /// When set, `commit` applies the memory changes of the record to this store, as the real
    /// commit does.
    pub memory_sink: Option<Arc<TestMemoryStore>>,
    /// When set, `commit`, `back_off` and `host_fault` push `"commit"`, `"back_off"` and
    /// `"host_fault"` into it, so that a test can read the order with other fakes.
    pub log: Option<CallLog>,
}

impl FakeCommitter {
    pub fn with_commit_results(results: Vec<Result<Committed, CommitError>>) -> Self {
        Self {
            commit_results: StdMutex::new(results.into()),
            ..Self::default()
        }
    }

    /// A committer whose compaction writes give `results` in order, and whose `commit` applies the
    /// run memory to `memory_sink` when it is set.
    pub fn for_compaction(results: Vec<Result<u32, CommitError>>, memory_sink: Option<Arc<TestMemoryStore>>) -> Self {
        Self {
            compaction_results: StdMutex::new(results.into()),
            memory_sink,
            ..Self::default()
        }
    }

    /// A committer that pushes its run writes into `log`.
    pub fn with_log(log: CallLog) -> Self {
        Self { log: Some(log), ..Self::default() }
    }

    /// A committer whose `commit` waits for `open_gate`.
    pub fn gated() -> Self {
        Self {
            gate: Some(Semaphore::new(0)),
            ..Self::default()
        }
    }

    fn next_compaction_result(&self) -> Result<u32, CommitError> {
        lock(&self.compaction_results).pop_front().unwrap_or(Ok(0))
    }

    pub fn open_gate(&self) {
        self.gate.as_ref().expect("a gated committer").add_permits(1);
    }

    pub fn calls(&self) -> Vec<CommitterCall> {
        lock(&self.calls).clone()
    }

    pub fn commits(&self) -> Vec<RunRecord> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                CommitterCall::Commit(r) => Some(*r),
                _ => None,
            })
            .collect()
    }

    pub fn back_offs(&self) -> Vec<BackOff> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                CommitterCall::BackOff(b) => Some(b),
                _ => None,
            })
            .collect()
    }

    pub fn host_faults(&self) -> Vec<BackOff> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                CommitterCall::HostFault(b) => Some(b),
                _ => None,
            })
            .collect()
    }

    pub fn screen_outs(&self) -> Vec<ScreenOut> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                CommitterCall::ScreenOut(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    fn record(&self, call: CommitterCall) {
        if let Some(log) = &self.log {
            let name = match &call {
                CommitterCall::Commit(_) => Some("commit"),
                CommitterCall::BackOff(_) => Some("back_off"),
                CommitterCall::HostFault(_) => Some("host_fault"),
                _ => None,
            };
            if let Some(name) = name {
                lock(log).push(name);
            }
        }
        lock(&self.calls).push(call);
    }
}

#[async_trait]
impl RunCommitter for FakeCommitter {
    async fn commit(&self, _h: &mut LeaseHandle, r: RunRecord) -> Result<Committed, CommitError> {
        let run = r.run.clone();
        let done = r.passed.clone();
        let result = lock(&self.commit_results).pop_front().unwrap_or(Ok(Committed { run, done, agent_archived: false }));
        // A commit that succeeds applies the run memory, as the real commit does. A failed commit
        // applies nothing, but the attempt is still recorded.
        if let (Ok(_), Some(sink)) = (&result, &self.memory_sink) {
            sink.apply(&r.memory, &MemoryCaps::default()).await.expect("the memory sink applies the run memory");
        }
        self.record(CommitterCall::Commit(Box::new(r)));
        if let Some(gate) = &self.gate {
            self.entered.notify_one();
            gate.acquire().await.expect("the gate is open").forget();
        }
        result
    }

    async fn screen_out(&self, _h: &mut LeaseHandle, s: ScreenOut) -> Result<ScreenResult, CommitError> {
        let all = s.all;
        self.record(CommitterCall::ScreenOut(s));
        self.screen_out_result.clone().unwrap_or(Ok(if all { ScreenResult::AllScreened } else { ScreenResult::Continue }))
    }

    async fn back_off(&self, _h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError> {
        self.record(CommitterCall::BackOff(b));
        self.back_off_result.clone().unwrap_or(Ok(()))
    }

    async fn host_fault(&self, _h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError> {
        self.record(CommitterCall::HostFault(b));
        self.host_fault_result.clone().unwrap_or(Ok(()))
    }

    async fn release_after_shutdown(&self, _h: LeaseHandle) -> Result<(), CommitError> {
        self.record(CommitterCall::ReleaseAfterShutdown);
        Ok(())
    }

    async fn commit_flush(&self, _h: &mut LeaseHandle, r: FlushRecord) -> Result<(), CommitError> {
        let result = self.next_compaction_result().map(|_| ());
        // A flush commit that succeeds applies its memory changes, as the real commit does.
        if let (Ok(()), Some(sink)) = (&result, &self.memory_sink) {
            sink.apply(&r.memory, &MemoryCaps::default()).await.expect("the memory sink applies the flush memory");
        }
        self.record(CommitterCall::Flush(r));
        result
    }

    async fn commit_compaction(&self, _h: &mut LeaseHandle, r: CompactionRecord) -> Result<(), CommitError> {
        self.record(CommitterCall::Compaction(r));
        self.next_compaction_result().map(|_| ())
    }

    async fn close_thread(&self, _h: &mut LeaseHandle, r: CloseThread) -> Result<(), CommitError> {
        self.record(CommitterCall::CloseThread(r));
        self.next_compaction_result().map(|_| ())
    }

    async fn update_compaction_guard(&self, _h: &mut LeaseHandle, r: GuardUpdate) -> Result<u32, CommitError> {
        self.record(CommitterCall::Guard(r));
        self.next_compaction_result()
    }
}

/// The resolver: one fixed result, or a read that never ends.
pub(crate) struct FakeResolver {
    result: Result<ResolvedAgent, RepositoryError>,
    /// Each `resolve` call hangs and never returns, as a read that waits on a lock.
    pub blocks: bool,
}

impl FakeResolver {
    pub fn new(result: Result<ResolvedAgent, RepositoryError>) -> Self {
        Self { result, blocks: false }
    }
}

#[async_trait]
impl AgentResolver for FakeResolver {
    async fn resolve(&self, _inbox: &InboxId) -> Result<ResolvedAgent, RepositoryError> {
        if self.blocks {
            std::future::pending::<()>().await;
        }
        self.result.clone()
    }
}

/// The screen: it flags the chosen events, or fails for every event. With `delay`, each screen
/// call waits that long first.
#[derive(Default)]
pub(crate) struct FakeScreen {
    pub flag: HashSet<EventId>,
    pub fail: bool,
    pub delay: Option<Duration>,
}

#[async_trait]
impl EventScreen for FakeScreen {
    async fn screen(&self, event: &InboxEvent) -> Result<ScreenVerdict, ScreenError> {
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        if self.fail {
            return Err(ScreenError("the detector is down".into()));
        }
        Ok(if self.flag.contains(&event.id) {
            ScreenVerdict::Flag {
                detector: "pii".into(),
                reason: "an email".into(),
            }
        } else {
            ScreenVerdict::Pass
        })
    }
}

/// The runner. It counts its calls and keeps each user turn. It writes `write` into the workspace
/// (when set), waits for the run token (when `wait_for_cancel` is set), and then gives `output`.
/// With `panics_once`, its first call panics (after the count) and every later call runs as above.
pub(crate) struct FakeRunner {
    pub output: RunOutput,
    pub wait_for_cancel: bool,
    pub write: Option<(&'static str, &'static str)>,
    /// The messages that the run queues into the outbox: a subject and a body each.
    pub messages: Vec<(Option<&'static str>, &'static str)>,
    /// Set by the run before it ends. A `TestMemoryStore` with the same flag then shows another
    /// version of every file, as a write by another party.
    pub drift: Option<Arc<AtomicBool>>,
    /// A path that the run removes from the workspace.
    pub delete: Option<&'static str>,
    /// A second memory write of the run.
    pub also_write: Option<(&'static str, &'static str)>,
    calls: AtomicUsize,
    turns: StdMutex<Vec<UserTurn>>,
    /// The deferral gate of each run, in order.
    gates: StdMutex<Vec<Arc<crate::adapters::approvals::gate::RunDeferGate>>>,
    /// For each run, in order: true when the run got sandbox tooling.
    sandboxes: StdMutex<Vec<bool>>,
    panic_next: AtomicBool,
    /// The outputs of the next calls, in order. The last one repeats. Empty: `output` repeats.
    sequence: StdMutex<VecDeque<RunOutput>>,
    /// A delay of the first call, which starts after the call took its output.
    first_call_delay: StdMutex<Option<Duration>>,
    /// The ends of the next flush turns, in order. The last one repeats. Empty: `Done`.
    flush_ends: StdMutex<VecDeque<FlushEnd>>,
    /// The memory write of each flush turn.
    flush_write: Option<(&'static str, &'static str)>,
    flushes: StdMutex<Vec<FlushSummary>>,
    /// A delay of each flush turn, after its write.
    flush_delay: Option<Duration>,
    /// Each flush turn waits for its cancel token, then ends as its end says (a cancelled turn can
    /// end as `Done`, as runtime-tokio can).
    flush_waits_for_cancel: bool,
}

/// What a test reads of a flush call: the agent, the user turn and the limits. The real runner
/// does not read `turn.events`, so a test must not treat it as what the model saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlushSummary {
    pub agent: AgentId,
    /// The call index that the flush turn took from its counter (one tool call per turn).
    pub call_index: u64,
    pub turn: UserTurn,
    pub limits: RunLimits,
}

impl FakeRunner {
    pub fn new(output: RunOutput) -> Self {
        Self {
            output,
            wait_for_cancel: false,
            write: None,
            messages: Vec::new(),
            drift: None,
            delete: None,
            also_write: None,
            calls: AtomicUsize::new(0),
            turns: StdMutex::new(Vec::new()),
            gates: StdMutex::new(Vec::new()),
            sandboxes: StdMutex::new(Vec::new()),
            panic_next: AtomicBool::new(false),
            sequence: StdMutex::new(VecDeque::new()),
            first_call_delay: StdMutex::new(None),
            flush_ends: StdMutex::new(VecDeque::new()),
            flush_write: None,
            flushes: StdMutex::new(Vec::new()),
            flush_delay: None,
            flush_waits_for_cancel: false,
        }
    }

    /// The same runner, but each flush turn takes `delay`.
    pub fn with_flush_delay(mut self, delay: Duration) -> Self {
        self.flush_delay = Some(delay);
        self
    }

    /// The same runner, but each flush turn waits for its cancel token.
    pub fn with_flush_waiting_for_cancel(mut self) -> Self {
        self.flush_waits_for_cancel = true;
        self
    }

    /// The same runner, but its flush turns end with these ends in order. The last end repeats.
    pub fn with_flush_ends(self, ends: Vec<FlushEnd>) -> Self {
        *lock(&self.flush_ends) = ends.into();
        self
    }

    /// The same runner, but each flush turn writes `text` to `path` of the workspace first.
    pub fn with_flush_write(mut self, path: &'static str, text: &'static str) -> Self {
        self.flush_write = Some((path, text));
        self
    }

    /// The flush calls so far, in order.
    pub fn flush_specs(&self) -> Vec<FlushSummary> {
        lock(&self.flushes).clone()
    }

    /// The same runner, but the first call ends after `delay`. The call takes its output first.
    pub fn with_first_call_delay(self, delay: Duration) -> Self {
        *lock(&self.first_call_delay) = Some(delay);
        self
    }

    /// A runner that ends with these ends in order, with no session rows. The last end repeats.
    pub fn sequence(ends: Vec<RunEnd>) -> Self {
        let outputs: VecDeque<RunOutput> = ends.into_iter().map(RunOutput::of_end).collect();
        let first = outputs.front().expect("a sequence has at least one end").clone();
        let runner = Self::new(first);
        *lock(&runner.sequence) = outputs;
        runner
    }

    /// The same runner, but its first call panics.
    pub fn panics_once(self) -> Self {
        self.panic_next.store(true, Ordering::SeqCst);
        self
    }

    /// A runner that ends with `end` and no session rows.
    pub fn ending(end: RunEnd) -> Self {
        Self::new(RunOutput::of_end(end))
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn turns(&self) -> Vec<UserTurn> {
        lock(&self.turns).clone()
    }

    /// The deferral gate of each run so far, in order.
    pub fn gates(&self) -> Vec<Arc<crate::adapters::approvals::gate::RunDeferGate>> {
        lock(&self.gates).clone()
    }

    /// For each run so far, in order: true when the run got sandbox tooling.
    pub fn sandboxes(&self) -> Vec<bool> {
        lock(&self.sandboxes).clone()
    }
}

#[async_trait]
impl AgentRunner for FakeRunner {
    async fn run(&self, spec: RunSpec) -> RunOutput {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // One tool call of the run, so that a flush after it continues at index 1.
        spec.calls.next();
        // No lock is held here, so the panic poisons no mutex.
        assert!(!self.panic_next.swap(false, Ordering::SeqCst), "the fake runner panics once");
        lock(&self.turns).push(spec.turn.clone());
        lock(&self.gates).push(Arc::clone(&spec.defer));
        lock(&self.sandboxes).push(spec.sandbox.is_some());
        if let Some((path, content)) = self.write {
            let path = MemoryPath::parse(path).expect("a test path");
            spec.workspace.lock().await.write(&path, content.to_owned()).await.expect("the workspace write");
        }
        if let Some((path, content)) = self.also_write {
            let path = MemoryPath::parse(path).expect("a test path");
            spec.workspace.lock().await.write(&path, content.to_owned()).await.expect("the workspace write");
        }
        if let Some(path) = self.delete {
            let path = MemoryPath::parse(path).expect("a test path");
            spec.workspace.lock().await.remove(&path).await.expect("the workspace remove");
        }
        for (subject, body) in &self.messages {
            let queued = spec.outbox.lock().await.queue(subject.map(str::to_owned), (*body).to_owned(), jiff::Timestamp::now());
            queued.expect("the test message is queued");
        }
        if let Some(drift) = &self.drift {
            drift.store(true, Ordering::SeqCst);
        }
        if self.wait_for_cancel {
            spec.cancel.cancelled().await;
        }
        let output = {
            let mut sequence = lock(&self.sequence);
            match sequence.len() {
                0 => self.output.clone(),
                1 => sequence[0].clone(),
                _ => sequence.pop_front().expect("a non-empty queue"),
            }
        };
        let delay = lock(&self.first_call_delay).take();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        output
    }

    async fn flush(&self, spec: FlushSpec) -> FlushEnd {
        lock(&self.flushes).push(FlushSummary {
            agent: spec.agent.id,
            call_index: spec.calls.next(),
            turn: spec.turn.clone(),
            limits: spec.limits,
        });
        if let Some((path, content)) = self.flush_write {
            let path = MemoryPath::parse(path).expect("a test path");
            spec.workspace.lock().await.write(&path, content.to_owned()).await.expect("the workspace write");
        }
        if let Some(delay) = self.flush_delay {
            tokio::time::sleep(delay).await;
        }
        if self.flush_waits_for_cancel {
            spec.cancel.cancelled().await;
        }
        let mut ends = lock(&self.flush_ends);
        match ends.len() {
            0 => FlushEnd::Done,
            1 => ends[0].clone(),
            _ => ends.pop_front().expect("a non-empty queue"),
        }
    }
}

/// A memory store over `InMemoryMemoryStore` whose `get` can sleep first, or fail.
#[derive(Default)]
pub(crate) struct TestMemoryStore {
    pub inner: InMemoryMemoryStore,
    pub get_delay: Duration,
    pub get_fails: bool,
    /// When set, `get_delay` applies only after the first `apply`: the run start read is fast, and
    /// the flush read after the run commit is slow.
    pub delay_after_apply: bool,
    pub applied: std::sync::atomic::AtomicBool,
    /// The count of `get` calls.
    pub gets: AtomicUsize,
    /// Each `get` call hangs and never returns, after `delay_after_apply` as for `get_delay`.
    pub get_blocks: bool,
    /// When set, `get` shows every file with another version (see `FakeRunner::drift`).
    pub drift: Option<Arc<AtomicBool>>,
}

#[async_trait]
impl MemoryStore for TestMemoryStore {
    async fn get(&self, scope: &MemoryScope, path: &MemoryPath) -> Result<Option<MemoryFile>, MemoryStoreError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        let applied = self.applied.load(std::sync::atomic::Ordering::SeqCst);
        if !self.get_delay.is_zero() && (applied || !self.delay_after_apply) {
            tokio::time::sleep(self.get_delay).await;
        }
        if self.get_blocks && (applied || !self.delay_after_apply) {
            std::future::pending::<()>().await;
        }
        if self.get_fails {
            return Err(MemoryStoreError::Store("connection reset".into()));
        }
        let mut file = self.inner.get(scope, path).await?;
        if self.drift.as_ref().is_some_and(|d| d.load(Ordering::SeqCst))
            && let Some(f) = file.as_mut()
        {
            f.version = MemoryVersion::new(format!("{}+drift", f.version.as_str()));
        }
        Ok(file)
    }

    async fn list(&self, scope: &MemoryScope, dir: &MemoryDir) -> Result<Vec<MemoryEntry>, MemoryStoreError> {
        self.inner.list(scope, dir).await
    }

    async fn usage(&self, scope: &MemoryScope) -> Result<MemoryUsage, MemoryStoreError> {
        self.inner.usage(scope).await
    }

    async fn apply(&self, set: &MemoryCommitSet, caps: &MemoryCaps) -> Result<(), MemoryApplyError> {
        self.applied.store(true, std::sync::atomic::Ordering::SeqCst);
        self.inner.apply(set, caps).await
    }

    async fn delete_scope(&self, scope: &MemoryScope) -> Result<(), MemoryStoreError> {
        self.inner.delete_scope(scope).await
    }
}

/// The sandbox port. It keeps each open request and counts the closes of its runs. With a gate,
/// `open` waits for the gate first. With a hook, `open` calls it, with no await, just before it
/// returns. With a log, each close pushes `"close"` into it.
pub(crate) struct FakeSandbox {
    opens: StdMutex<Vec<SandboxOpen>>,
    closes: Arc<AtomicUsize>,
    result: Result<(), SandboxOpenError>,
    gate: Option<Arc<Notify>>,
    log: Option<CallLog>,
    on_open: Option<Box<dyn Fn() + Send + Sync>>,
}

impl FakeSandbox {
    fn with_result(result: Result<(), SandboxOpenError>) -> Self {
        Self {
            opens: StdMutex::new(Vec::new()),
            closes: Arc::new(AtomicUsize::new(0)),
            result,
            gate: None,
            log: None,
            on_open: None,
        }
    }

    /// A port whose `open` succeeds.
    pub fn ok() -> Self {
        Self::with_result(Ok(()))
    }

    /// A port whose `open` fails with `e`.
    pub fn failing(e: SandboxOpenError) -> Self {
        Self::with_result(Err(e))
    }

    /// A port whose `open` waits for the returned gate, then succeeds.
    pub fn gated() -> (Self, Arc<Notify>) {
        let gate = Arc::new(Notify::new());
        (
            Self {
                gate: Some(gate.clone()),
                ..Self::ok()
            },
            gate,
        )
    }

    /// The same port, but each close pushes `"close"` into `log`.
    pub fn with_log(mut self, log: CallLog) -> Self {
        self.log = Some(log);
        self
    }

    /// The same port, but `open` calls `hook` just before it returns, with no await between.
    pub fn on_open(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_open = Some(Box::new(hook));
        self
    }

    /// The number of `open` calls.
    pub fn opens(&self) -> usize {
        lock(&self.opens).len()
    }

    /// The request of each `open` call, in order.
    pub fn requests(&self) -> Vec<SandboxOpen> {
        lock(&self.opens).clone()
    }

    /// The number of closes of the runs that this port opened.
    pub fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl SandboxProvider for FakeSandbox {
    async fn open(&self, req: &SandboxOpen) -> Result<Box<dyn SandboxRun>, SandboxOpenError> {
        lock(&self.opens).push(req.clone());
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        if let Some(hook) = &self.on_open {
            hook();
        }
        self.result.clone()?;
        Ok(Box::new(FakeSandboxRun {
            closes: self.closes.clone(),
            log: self.log.clone(),
        }))
    }
}

/// One open run of [`FakeSandbox`].
struct FakeSandboxRun {
    closes: Arc<AtomicUsize>,
    log: Option<CallLog>,
}

#[async_trait]
impl SandboxRun for FakeSandboxRun {
    fn tooling(&self) -> SandboxTooling {
        SandboxTooling {
            backend: Arc::new(FakeBackend),
            description: Arc::from("the fake sandbox"),
        }
    }

    async fn close(self: Box<Self>) {
        if let Some(log) = &self.log {
            lock(log).push("close");
        }
        self.closes.fetch_add(1, Ordering::SeqCst);
    }
}

/// A backend that the fake runner never calls.
struct FakeBackend;

#[async_trait]
impl paigasus_helikon::tools::ExecutionBackend for FakeBackend {
    async fn run(&self, _req: paigasus_helikon::tools::ExecRequest) -> Result<paigasus_helikon::tools::ExecOutput, paigasus_helikon::core::ToolError> {
        Ok(paigasus_helikon::tools::ExecOutput::new(String::new(), String::new(), Some(0), false, false))
    }

    fn guarantees(&self) -> paigasus_helikon::tools::SandboxGuarantees {
        paigasus_helikon::tools::SandboxGuarantees::new(
            paigasus_helikon::tools::Isolation::OsKernel,
            paigasus_helikon::tools::Isolation::Proxied,
            paigasus_helikon::tools::Isolation::OsKernel,
            "fake",
        )
    }
}

/// A resolved agent with no tools, on the model `scripted`.
pub(crate) fn resolved_agent(agent: AgentId, principal: PrincipalId) -> ResolvedAgent {
    resolved_agent_on(agent, principal, "scripted")
}

/// A resolved agent with no tools, on `model`.
pub(crate) fn resolved_agent_on(agent: AgentId, principal: PrincipalId, model: &str) -> ResolvedAgent {
    ResolvedAgent {
        definition: AgentDefinition {
            id: agent,
            name: "triage".into(),
            model_id: model.into(),
            instructions: "Be brief.".into(),
            tool_names: Vec::new(),
            context: ContextPolicy::default(),
        },
        principal,
        has_delivery_channel: false,
    }
}

/// One snapshot of the counters of a recorder. A snapshot of a `DebuggingRecorder` resets every
/// counter to 0. So a test that reads two counters of one run must read both from one snapshot.
pub(crate) struct Counters(Vec<CounterValue>);

/// One counter series of a snapshot: its name, its labels and its value.
struct CounterValue {
    name: String,
    labels: Vec<(String, String)>,
    value: u64,
}

impl Counters {
    /// Take one snapshot. This resets every counter of `recorder`.
    pub fn take(recorder: &DebuggingRecorder) -> Self {
        let counters = recorder
            .snapshotter()
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, v)| {
                let DebugValue::Counter(n) = v else { return None };
                let labels = key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
                Some(CounterValue {
                    name: key.key().name().to_owned(),
                    labels,
                    value: n,
                })
            })
            .collect();
        Self(counters)
    }

    /// The sum of the series of a counter that have every label of `labels`.
    pub fn series(&self, name: &str, labels: &[(&str, &str)]) -> u64 {
        self.0
            .iter()
            .filter(|c| c.name == name && labels.iter().all(|(k, want)| c.labels.iter().any(|(lk, lv)| lk == k && lv == want)))
            .map(|c| c.value)
            .sum()
    }

    /// The sum of a counter, with one label value or with any label.
    pub fn get(&self, name: &str, label: Option<(&str, &str)>) -> u64 {
        self.0
            .iter()
            .filter(|c| c.name == name && label.is_none_or(|(k, want)| c.labels.iter().any(|(lk, lv)| lk == k && lv == want)))
            .map(|c| c.value)
            .sum()
    }
}

/// The sum of a counter, with one label value or with any label. It takes a new snapshot, so it
/// resets every counter: read two counters with one `Counters::take`.
pub(crate) fn counter(recorder: &DebuggingRecorder, name: &str, label: Option<(&str, &str)>) -> u64 {
    Counters::take(recorder).get(name, label)
}

/// The value of a gauge with no label, or `None` when it was never set.
///
/// Each call takes a new snapshot, and a snapshot of a `DebuggingRecorder` resets every gauge to
/// 0. So a second read in one test gives 0 also when nothing set the gauge: an assertion of 0
/// there cannot fail. Read several gauges at one point with [`gauges`]. To check a later value,
/// install a new recorder after the first read: there an unset gauge is `None`.
pub(crate) fn gauge(recorder: &DebuggingRecorder, name: &str) -> Option<f64> {
    recorder.snapshotter().snapshot().into_vec().into_iter().find_map(|(key, _, _, v)| match v {
        DebugValue::Gauge(g) if key.key().name() == name => Some(g.into_inner()),
        _ => None,
    })
}

/// The values of gauges with no label, from one snapshot. A snapshot of a `DebuggingRecorder`
/// resets every gauge to 0, so a test that reads two gauges at one point must read them here.
pub(crate) fn gauges<const N: usize>(recorder: &DebuggingRecorder, names: [&str; N]) -> [Option<f64>; N] {
    let snapshot = recorder.snapshotter().snapshot().into_vec();
    names.map(|name| {
        snapshot.iter().find_map(|(key, _, _, v)| match v {
            DebugValue::Gauge(g) if key.key().name() == name => Some(g.into_inner()),
            _ => None,
        })
    })
}

/// The summarizer. It gives its ends in order and the last one repeats. It keeps the
/// `covers_through` value of each call.
pub(crate) struct FakeSummarizer {
    ends: StdMutex<VecDeque<SummaryEnd>>,
    calls: StdMutex<Vec<i64>>,
    /// When set, each call keeps the number of committer calls before it, so that a test can put
    /// the summary call in order with the writes.
    pub committer: Option<Arc<FakeCommitter>>,
    /// Each call waits for its cancel token, then gives its end (a cancelled call can end as
    /// `Done`, as the runtime can).
    pub waits_for_cancel: bool,
    writes_before: StdMutex<Vec<usize>>,
    max_tokens: StdMutex<Vec<u32>>,
}

impl FakeSummarizer {
    pub fn new(ends: Vec<SummaryEnd>) -> Self {
        assert!(!ends.is_empty(), "a fake summarizer has at least one end");
        Self {
            ends: StdMutex::new(ends.into()),
            calls: StdMutex::new(Vec::new()),
            committer: None,
            waits_for_cancel: false,
            writes_before: StdMutex::new(Vec::new()),
            max_tokens: StdMutex::new(Vec::new()),
        }
    }

    /// The number of committer calls before each summary call, in call order.
    pub fn writes_before(&self) -> Vec<usize> {
        lock(&self.writes_before).clone()
    }

    /// The `max_tokens` value of each call, in call order.
    pub fn max_tokens(&self) -> Vec<u32> {
        lock(&self.max_tokens).clone()
    }

    /// The `covers_through` value of each call, in call order.
    pub fn calls(&self) -> Vec<i64> {
        lock(&self.calls).clone()
    }
}

#[async_trait]
impl Summarizer for FakeSummarizer {
    async fn summarize(&self, spec: SummarySpec) -> SummaryEnd {
        lock(&self.calls).push(spec.covers_through);
        lock(&self.max_tokens).push(spec.max_tokens);
        if self.waits_for_cancel {
            spec.cancel.cancelled().await;
        }
        if let Some(committer) = &self.committer {
            lock(&self.writes_before).push(committer.calls().len());
        }
        let mut ends = lock(&self.ends);
        if ends.len() > 1 { ends.pop_front().expect("a non-empty queue") } else { ends[0].clone() }
    }
}

/// The session reader: one fixed guard and one fixed tail. It counts the reads of each.
pub(crate) struct FakeSessionReader {
    guard: ThreadGuard,
    tail: SessionTail,
    guard_reads: AtomicUsize,
    tail_reads: AtomicUsize,
    /// The delay of each `read_guard` call, as test time.
    pub guard_read_delay: Duration,
    /// Each `read_guard` call hangs and never returns.
    pub guard_read_blocks: bool,
    /// Each `read_tail` call hangs and never returns.
    pub tail_read_blocks: bool,
}

impl FakeSessionReader {
    pub fn new(guard: ThreadGuard, tail: SessionTail) -> Self {
        Self {
            guard,
            tail,
            guard_reads: AtomicUsize::new(0),
            tail_reads: AtomicUsize::new(0),
            guard_read_delay: Duration::ZERO,
            guard_read_blocks: false,
            tail_read_blocks: false,
        }
    }

    /// The number of `read_guard` calls and of `read_tail` calls.
    pub fn reads(&self) -> (usize, usize) {
        (self.guard_reads.load(Ordering::SeqCst), self.tail_reads.load(Ordering::SeqCst))
    }
}

#[async_trait]
impl SessionReader for FakeSessionReader {
    async fn read_guard(&self, _thread: &ThreadId) -> Result<ThreadGuard, StoreError> {
        self.guard_reads.fetch_add(1, Ordering::SeqCst);
        if !self.guard_read_delay.is_zero() {
            tokio::time::sleep(self.guard_read_delay).await;
        }
        if self.guard_read_blocks {
            std::future::pending::<()>().await;
        }
        Ok(self.guard)
    }

    async fn read_tail(&self, _thread: &ThreadId) -> Result<SessionTail, StoreError> {
        self.tail_reads.fetch_add(1, Ordering::SeqCst);
        if self.tail_read_blocks {
            std::future::pending::<()>().await;
        }
        Ok(self.tail.clone())
    }
}

/// The capabilities: every model has these limits (`None`: no known limits).
pub(crate) struct FakeCapabilities(pub Option<ModelLimits>);

impl RunCapabilities for FakeCapabilities {
    fn has_model(&self, _model: &str) -> bool {
        true
    }

    fn has_tool(&self, _tool: &str) -> bool {
        true
    }

    fn model_ids(&self) -> Vec<String> {
        Vec::new()
    }

    fn tool_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn model_limits(&self, _model: &str) -> Option<ModelLimits> {
        self.0
    }
}

/// An empty tail: no summary and no rows.
pub(crate) fn empty_tail() -> SessionTail {
    SessionTail {
        summary: None,
        covers_through: None,
        rows: Vec::new(),
    }
}

/// The principal check: it gives the scripted answer and counts its calls.
pub(crate) struct FakePrincipalCheck {
    pub answer: Result<PrincipalStanding, paigasus_agent_host_core::ports::PrincipalCheckError>,
    pub calls: AtomicUsize,
    pub seen: StdMutex<Vec<(PrincipalId, uuid::Uuid)>>,
    /// The check hangs and never returns.
    pub blocks: bool,
}

impl FakePrincipalCheck {
    /// An active member of the org.
    pub fn member() -> Self {
        Self::answering(Ok(PrincipalStanding {
            in_org: true,
            active: true,
            kind: PrincipalKind::User,
        }))
    }

    pub fn answering(answer: Result<PrincipalStanding, paigasus_agent_host_core::ports::PrincipalCheckError>) -> Self {
        Self {
            answer,
            calls: AtomicUsize::new(0),
            seen: StdMutex::default(),
            blocks: false,
        }
    }

    /// A check that hangs and never returns.
    pub fn hung() -> Self {
        Self { blocks: true, ..Self::member() }
    }
}

#[async_trait]
impl paigasus_agent_host_core::ports::PrincipalCheck for FakePrincipalCheck {
    async fn check(&self, principal: &PrincipalId, org: uuid::Uuid) -> Result<PrincipalStanding, paigasus_agent_host_core::ports::PrincipalCheckError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.seen).push((principal.clone(), org));
        if self.blocks {
            std::future::pending::<()>().await;
        }
        match &self.answer {
            Ok(s) => Ok(*s),
            Err(e) => Err(paigasus_agent_host_core::ports::PrincipalCheckError(e.0.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use paigasus_agent_host_core::ids::ThreadId;
    use paigasus_agent_host_core::memory::conformance::fresh_scope;
    use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
    use tokio::sync::Mutex;
    use tokio_util::sync::CancellationToken;

    use super::{FakeRunner, FakeSummarizer, resolved_agent};
    use crate::application::worker::ports::{AgentRunner, FlushEnd, FlushSpec, RunEnd, RunLimits, Summarizer, SummaryEnd, SummarySpec, UserTurn};
    use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId};
    use uuid::Uuid;

    fn flush_spec() -> FlushSpec {
        let agent = resolved_agent(AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)), PrincipalId::from_uuid(Uuid::from_u128(3))).definition;
        FlushSpec {
            agent,
            run: RunId::new(Uuid::from_u128(1), Uuid::from_u128(4)),
            principal: PrincipalId::from_uuid(Uuid::from_u128(3)),
            calls: crate::application::worker::ports::CallCounter::default(),
            thread: ThreadId::from_uuid(Uuid::from_u128(5)),
            turn: UserTurn {
                memory: Some("m".to_owned()),
                events: "host".to_owned(),
            },
            workspace: Arc::new(Mutex::new(MemoryWorkspace::new(
                Arc::new(paigasus_agent_host_core::memory::fake::InMemoryMemoryStore::default()),
                fresh_scope(),
                MemoryCaps::default(),
            ))),
            cancel: CancellationToken::new(),
            limits: RunLimits {
                max_turns: 5,
                timeout: Duration::from_secs(1),
            },
        }
    }

    #[tokio::test]
    async fn the_fake_flush_gives_its_ends_in_order_and_repeats_the_last() {
        let runner = FakeRunner::ending(RunEnd::Cancelled).with_flush_ends(vec![FlushEnd::ContextExceeded, FlushEnd::Done]);
        assert_eq!(runner.flush(flush_spec()).await, FlushEnd::ContextExceeded);
        assert_eq!(runner.flush(flush_spec()).await, FlushEnd::Done);
        assert_eq!(runner.flush(flush_spec()).await, FlushEnd::Done);
        assert_eq!(FakeRunner::ending(RunEnd::Cancelled).flush(flush_spec()).await, FlushEnd::Done, "the default is Done");
    }

    #[tokio::test]
    async fn the_fake_flush_keeps_the_calls_and_writes_to_the_workspace() {
        let runner = FakeRunner::ending(RunEnd::Cancelled).with_flush_write("/notes/a.md", "kept");
        let spec = flush_spec();
        let ws = spec.workspace.clone();
        runner.flush(spec).await;
        let calls = runner.flush_specs();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].turn.events, "host");
        assert_eq!(ws.lock().await.take_changes().changes.len(), 1);
    }

    #[tokio::test]
    async fn the_fake_summarizer_gives_its_ends_in_order_and_keeps_the_cuts() {
        let fake = FakeSummarizer::new(vec![SummaryEnd::ContextExceeded, SummaryEnd::Done { text: "s".to_owned() }]);
        let spec = |covers_through| SummarySpec {
            agent: resolved_agent(AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)), PrincipalId::from_uuid(Uuid::from_u128(3))).definition,
            thread: ThreadId::from_uuid(Uuid::from_u128(5)),
            covers_through,
            max_tokens: 10,
            cancel: CancellationToken::new(),
            timeout: Duration::from_secs(1),
        };
        assert_eq!(fake.summarize(spec(7)).await, SummaryEnd::ContextExceeded);
        assert_eq!(fake.summarize(spec(9)).await, SummaryEnd::Done { text: "s".to_owned() });
        assert_eq!(fake.summarize(spec(11)).await, SummaryEnd::Done { text: "s".to_owned() });
        assert_eq!(fake.calls(), [7, 9, 11]);
    }
}

/// One call of [`FakeResolutions::resolve`]: the classes, the triggers and the other events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolveCall {
    pub batch: Vec<paigasus_agent_host_core::deferral::classify::EventClass>,
    pub triggers: Vec<EventId>,
    pub others: Vec<EventId>,
    pub had_session: bool,
}

/// A fake resolution store. Step 0 answers `facts`. `resolve` records its request and answers
/// `step`, or `NotDeferred` when `step` is `None`.
#[derive(Default)]
pub(crate) struct FakeResolutions {
    pub facts: Option<paigasus_agent_host_core::deferral::plan::SessionFacts>,
    pub step: StdMutex<Option<Result<super::resolution::ResolutionStep, CommitError>>>,
    facts_reads: AtomicUsize,
    calls: StdMutex<Vec<ResolveCall>>,
    released: StdMutex<Vec<paigasus_agent_host_core::ids::RunId>>,
}

impl FakeResolutions {
    /// A store whose thread has an open deferral and whose step answers `step`.
    pub fn answering(step: Result<super::resolution::ResolutionStep, CommitError>) -> Self {
        Self {
            facts: Some(paigasus_agent_host_core::deferral::plan::SessionFacts::default()),
            step: StdMutex::new(Some(step)),
            ..Self::default()
        }
    }

    pub fn facts_reads(&self) -> usize {
        self.facts_reads.load(Ordering::SeqCst)
    }

    pub fn calls(&self) -> Vec<ResolveCall> {
        lock(&self.calls).clone()
    }

    /// The runs whose markers the worker released, in order.
    pub fn released(&self) -> Vec<paigasus_agent_host_core::ids::RunId> {
        lock(&self.released).clone()
    }
}

#[async_trait]
impl super::ports::ResolutionStore for FakeResolutions {
    async fn session_facts(&self, _inbox: &InboxId, _thread: ThreadId) -> Result<Option<paigasus_agent_host_core::deferral::plan::SessionFacts>, String> {
        self.facts_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.facts.clone())
    }

    async fn resolve(&self, _h: &mut LeaseHandle, req: super::resolution::ResolutionRequest<'_>) -> Result<super::resolution::ResolutionStep, CommitError> {
        lock(&self.calls).push(ResolveCall {
            batch: req.batch.to_vec(),
            triggers: req.triggers.to_vec(),
            others: req.others.to_vec(),
            had_session: req.session.is_some(),
        });
        lock(&self.step).take().unwrap_or(Ok(super::resolution::ResolutionStep::NotDeferred))
    }

    async fn release_markers(
        &self,
        _h: &mut LeaseHandle,
        run: &paigasus_agent_host_core::ids::RunId,
        _token: paigasus_agent_host_core::run::LeaseToken,
        _thread: ThreadId,
    ) -> Result<u64, CommitError> {
        lock(&self.released).push(run.clone());
        Ok(1)
    }
}
