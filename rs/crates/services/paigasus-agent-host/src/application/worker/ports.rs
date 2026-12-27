// SPDX-License-Identifier: Apache-2.0

//! The `AgentRunner` port (spec §6.5, §6.7). It lives in the service and not in the core, because
//! `RunSpec` holds a tokio `Mutex` and a cancellation token. `RunSpec` also holds two service
//! types of the deferred tool calls: the deferral gate (`RunDeferGate`) and the invoke log of a
//! resume (`InvokeLog`). Most other types in it are core types: the Helikon adapter converts from
//! the Helikon types.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::deferral::plan::{ResumeResolution, SessionFacts};
use paigasus_agent_host_core::ids::{DeferralId, InboxId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::MemoryWorkspace;
use paigasus_agent_host_core::outbox::workspace::OutboxWorkspace;
use paigasus_agent_host_core::ports::{RepositoryError, RunClock, TimerRepository, TzResolver};
use paigasus_agent_host_core::run::{CommitError, LeaseToken, RunUsage, SessionRow};
use paigasus_agent_host_core::timer::TimerWorkspace;
use paigasus_helikon::core::PendingToolCall;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::resolution::{ResolutionRequest, ResolutionStep};
use crate::adapters::approvals::gate::RunDeferGate;
use crate::adapters::helikon::resume::InvokeLog;
use crate::adapters::sandbox::SandboxTooling;

/// The user turn of a run (spec §6.4): one user message with up to two text parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserTurn {
    /// The run-start memory text. `None` when no memory file exists: the part is then absent.
    pub memory: Option<String>,
    /// The rendered events of the run.
    pub events: String,
}

/// The limits of one run (spec §6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLimits {
    pub max_turns: u32,
    pub timeout: Duration,
}

/// The call index counter of one run (SMA-793 spec §5.5). The run and every flush turn of its
/// compaction share one counter, so (run, turn, call index) is unique within the run: a flush turn
/// has the run id of the run before it, and the turn of that run + 1 (the run's user turn is
/// stored when the flush reads the turn count).
#[derive(Debug, Clone, Default)]
pub struct CallCounter(Arc<AtomicU64>);

impl CallCounter {
    /// The index of the next tool call. Each call gets a different index, also with parallel calls.
    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
}

/// Two counters are equal when they are the same counter, not when they hold the same value.
impl PartialEq for CallCounter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CallCounter {}

/// Everything that one run needs.
pub struct RunSpec {
    pub agent: AgentDefinition,
    /// The run. Each decision record of the run names it (SMA-793).
    pub run: RunId,
    /// The inbox principal. The tool-call policy decides for it (SMA-793 spec §5.5).
    pub principal: PrincipalId,
    /// The call index counter of the run. The compaction after the run uses the same counter.
    pub calls: CallCounter,
    pub thread: ThreadId,
    /// A fresh thread has no committed session events, so the session read is skipped.
    pub fresh_thread: bool,
    pub turn: UserTurn,
    /// The workspace of the run. The `memory` tool and the run commit share it.
    pub workspace: Arc<Mutex<MemoryWorkspace>>,
    /// The outbox of the run. The `send_message` tool queues in it. The worker keeps a clone.
    pub outbox: Arc<Mutex<OutboxWorkspace>>,
    /// The timers of the run. The timer tools buffer in it. The worker keeps a clone and seals it
    /// after the run. A closed workspace when the run has no timer tool or no timer ports.
    pub timers: Arc<Mutex<TimerWorkspace>>,
    /// The run token (spec §6.1). Cancelling it stops the run. The end of a cancelled run is not
    /// always `RunEnd::Cancelled`: runtime-tokio 0.1.26 can also end it as `Transient`,
    /// `Completed` or `Deterministic`.
    pub cancel: CancellationToken,
    pub limits: RunLimits,
    /// The deferral gate of the run, with the inputs that the worker read at the run start
    /// (spec §6.3). [`RunDeferGate::none`] when the run cannot defer.
    pub defer: Arc<RunDeferGate>,
    /// The resolutions of a resuming run (spec §6.11). `None` for a run that does not resume.
    pub resume: Option<RunResume>,
    /// The sandbox tooling of the run, or `None`. The worker keeps the run handle; the runner must
    /// not keep this value after `run` returns.
    pub sandbox: Option<SandboxTooling>,
}

/// The resume part of a run: the resolution of each row of the deferred turn, and the log of
/// the real invokes of its tools (C54).
#[derive(Debug, Clone)]
pub struct RunResume {
    /// One resolution for each row of the deferred turn, in id order.
    pub resolutions: Vec<(DeferralId, ResumeResolution)>,
    /// The tools of the run record each real invoke here.
    pub log: Arc<InvokeLog>,
}

/// How a run ended, in the classes of spec §6.7. The worker checks the lease and the shutdown
/// token after EVERY end, because only it knows them, and a cancel can give any end: a lost
/// lease makes the run Discarded (no write), then a cancelled shutdown token makes it Shutdown.
/// Only when neither holds does the end decide the class, and `Cancelled` is then Transient.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEnd {
    Completed {
        output: String,
        usage: RunUsage,
    },
    Stopped {
        output: String,
        reason: String,
        usage: RunUsage,
    },
    /// The run stopped on tool calls that wait for a human approval. `calls` are the Helikon calls
    /// of the run result: the redacted copies. The raw arguments are only in the session rows.
    Deferred {
        output: String,
        calls: Vec<PendingToolCall>,
        usage: RunUsage,
    },
    Deterministic {
        error: String,
        close_thread: bool,
    },
    Transient {
        error: String,
        retry_after: Option<Duration>,
    },
    /// The fault is in the host or the gateway link, not in the event. The worker backs off and
    /// gives the attempt back. `scope` says which breaker key counts the fault (spec D16).
    HostFault {
        error: String,
        retry_after: Option<Duration>,
        scope: FaultScope,
    },
    Cancelled,
}

/// Which part of the host a host fault stops (spec D16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultScope {
    /// The whole worker pool: the gateway key of the host, the gateway link or a host resource.
    Host,
    /// Only the runs of the model of the agent: a gateway 403 or 404, a quota refusal, or a silent
    /// model.
    Model,
}

/// The end of a run and the session events of the run, in their stored form. The worker writes
/// the session only on a full commit.
#[derive(Debug, Clone, PartialEq)]
pub struct RunOutput {
    pub end: RunEnd,
    pub session: Vec<SessionRow>,
    /// The usage of the LAST model call of the run, or `None` when no model call finished. Its
    /// `input_tokens` is the size of the context of that call (the compaction trigger reads it).
    pub last_call_usage: Option<RunUsage>,
    /// The usage of all model calls of the run (spec D4), `None` when no call reported usage.
    pub usage: Option<RunUsage>,
    /// The estimated fixed overhead of the run: the instructions, the tools and the memory text.
    /// It is 0 when the run ended before the estimate.
    pub overhead_tokens: u64,
}

impl RunOutput {
    /// An output with no rows, no usage and no overhead.
    #[must_use]
    pub fn of_end(end: RunEnd) -> Self {
        Self {
            end,
            session: Vec::new(),
            last_call_usage: None,
            usage: None,
            overhead_tokens: 0,
        }
    }
}

/// Everything that one flush turn needs (spec §6.4): one model turn that can only write memory,
/// before the host removes older context.
pub struct FlushSpec {
    pub agent: AgentDefinition,
    /// The run before the compaction. Each decision record of the flush turn names it (T15-2).
    pub run: RunId,
    /// The inbox principal. The flush turn runs `memory` for it, under the same policy as a run.
    pub principal: PrincipalId,
    /// The call index counter of the run before the compaction. Each flush turn continues it.
    pub calls: CallCounter,
    pub thread: ThreadId,
    /// The memory text of the flush message. `turn.events` is not read: the runner puts the fixed
    /// host text `FLUSH_REQUEST` in its place, so that no event text reaches the flush turn.
    pub turn: UserTurn,
    pub workspace: Arc<Mutex<MemoryWorkspace>>,
    pub cancel: CancellationToken,
    /// `max_turns` is the number of model calls that the flush turn may make.
    pub limits: RunLimits,
}

/// How a flush turn ended. The flush stores no session rows, so its end only decides what the
/// worker does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlushEnd {
    Done,
    /// The turn failed.
    Failed {
        error: String,
    },
    /// A permission check of a tool call failed (RF2). The turn ends with this value, so that an
    /// outage of the decision path never drops context that the agent could not save. It does not
    /// count toward `MAX_COMPACTION_FAILURES`, and a forced rotate keeps the thread.
    CheckFailed,
    ContextExceeded,
    Cancelled,
}

/// Run one agent turn.
#[async_trait]
pub trait AgentRunner: Send + Sync {
    async fn run(&self, spec: RunSpec) -> RunOutput;

    /// Run the flush turn: a memory-only model turn over the stored history of the thread.
    async fn flush(&self, spec: FlushSpec) -> FlushEnd;
}

/// Everything that one summary call needs (spec §6.4, D10): one model call over the stored
/// history up to and with `covers_through`, then the host message `SUMMARY_REQUEST`.
pub struct SummarySpec {
    pub agent: AgentDefinition,
    pub thread: ThreadId,
    /// The last session sequence that the summary covers. The call reads no row after it.
    pub covers_through: i64,
    /// The output limit of the call (`max_tokens`).
    pub max_tokens: u32,
    pub cancel: CancellationToken,
    /// The time limit of the whole call.
    pub timeout: Duration,
}

/// How a summary call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryEnd {
    /// The model sent a `Finish` event and wrote text. A `Length` finish is also `Done`: the text
    /// is used as it is. A `Length` finish whose call fills the context window is `ContextExceeded`.
    Done {
        text: String,
    },
    /// Any other end: a model error, a timeout, no `Finish` event or an empty text.
    Failed {
        error: String,
    },
    ContextExceeded,
    /// The cancel token of the spec fired. The runtime can end a cancelled call in another way, so
    /// the caller must also check its own cancel token (the lease and the shutdown token) and not
    /// rely on this variant alone.
    Cancelled,
}

/// Write the summary of a part of the history of a thread.
#[async_trait]
pub trait Summarizer: Send + Sync {
    async fn summarize(&self, spec: SummarySpec) -> SummaryEnd;
}

/// The store facts of the deferral preconditions at the start of a run (spec §6.3, C53).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApprovalFacts {
    /// The approval requests of the inbox in the state `open`.
    pub open: u32,
    /// The `(tool, args_hash)` pairs of the rows of the thread that resolved with the outcome
    /// `outcome_unknown`.
    pub unknown_pairs: BTreeSet<(String, ArgsHash)>,
}

/// Read the store facts of the deferral preconditions.
#[async_trait]
pub trait ApprovalFactsSource: Send + Sync {
    /// The facts of `inbox` and `thread`. An error makes the run transient: no call defers
    /// without the facts.
    async fn read(&self, inbox: &InboxId, thread: ThreadId) -> Result<ApprovalFacts, String>;
}

/// The worker side of `[approvals]`: the limit and the source of the store facts. `None` in
/// `WorkerPorts` means that `[approvals]` is not configured.
#[derive(Clone)]
pub struct RunApprovals {
    /// `approvals.max_open_per_inbox`.
    pub max_open_per_inbox: u32,
    pub facts: Arc<dyn ApprovalFactsSource>,
}

/// The source of the run clock of the timer tools.
#[async_trait]
pub trait RunClockSource: Send + Sync {
    /// A clock that starts at the database time of the run start. An error makes the run
    /// transient.
    async fn start(&self) -> Result<Arc<dyn RunClock>, RepositoryError>;
}

/// The worker side of the timer tools (spec §4.2). `None` in `WorkerPorts` means that every
/// timer tool of a run is built over a closed workspace. The ids of a new timer come from
/// `WorkerPorts.ids`.
#[derive(Clone)]
pub struct TimerPorts {
    /// The read side of the timer store.
    pub store: Arc<dyn TimerRepository>,
    /// The time zone resolver of `create_schedule`.
    pub tz: Arc<dyn TzResolver>,
    /// The source of the run clock.
    pub clocks: Arc<dyn RunClockSource>,
}

/// The resolution step of a deferred thread (spec §6.11 steps 0 to 10).
#[async_trait]
pub trait ResolutionStore: Send + Sync {
    /// Step 0, before the transaction and with no lock: the open deferrals of the stored session
    /// of `thread` and the hash of the stored args of each `ToolDeferred` event (C46). `None` when
    /// the thread has no open deferral: the session is then not read. An error makes the run
    /// transient.
    async fn session_facts(&self, inbox: &InboxId, thread: ThreadId) -> Result<Option<SessionFacts>, String>;

    /// Steps 1 to 10 in one fenced transaction: lock the lease, lock the live rows, read the
    /// database clock once, plan, apply each change with a guarded update and commit through
    /// `commit_or_poison` (C57). Any error leaves the rows as they were, or as the commit left
    /// them when its outcome is unknown. The caller then drops the claim and starts no run.
    async fn resolve(&self, h: &mut LeaseHandle, req: ResolutionRequest<'_>) -> Result<ResolutionStep, CommitError>;

    /// Undo the marker of step 8 when the run does not start: a shutdown came after the marker
    /// commit and before the run start. In one fenced transaction, each row of `thread` that `run`
    /// marked `executing` goes back to `decided`. No tool ran, so the next claim marks the row and
    /// runs the call. It returns the number of rows. On an error the marker stays, and the next
    /// claim resolves the row as `outcome_unknown`.
    async fn release_markers(&self, h: &mut LeaseHandle, run: &RunId, token: LeaseToken, thread: ThreadId) -> Result<u64, CommitError>;
}
