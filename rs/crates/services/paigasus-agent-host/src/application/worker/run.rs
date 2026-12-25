// SPDX-License-Identifier: Apache-2.0

//! `RunWorker`: one taken lease, its claims and the end of every run (spec §6.1, §6.3 to §6.9).

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::deferral::ResolutionOutcome;
use paigasus_agent_host_core::deferral::classify::EventClass;
use paigasus_agent_host_core::deferral::plan::{ResumeResolution, executed_or_refused};
use paigasus_agent_host_core::fault::FaultStage;
use paigasus_agent_host_core::ids::{EventId, InboxId};
use paigasus_agent_host_core::inbox::InboxEvent;
use paigasus_agent_host_core::lease::ClaimError;
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::layout::{MESSAGES_RECENT, render_run_start, run_start_context};
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryChangeSet, MemoryCommitSet, MemoryPath, MemoryScope, MemoryWorkspace, WorkspaceError};
use paigasus_agent_host_core::outbox::QueuedMessage;
use paigasus_agent_host_core::outbox::recent::prepend_recent;
use paigasus_agent_host_core::outbox::workspace::OutboxWorkspace;
use paigasus_agent_host_core::ports::{AgentResolver, ClaimRepository, EventScreen, FaultPoint, IdSource, LeaseRepository, MemoryStore, PrincipalCheck, RunCapabilities, RunCommitter, SessionReader};
use paigasus_agent_host_core::render;
use paigasus_agent_host_core::retry::{Jitter, RetryPolicy};
use paigasus_agent_host_core::run::{BackOff, CommitError, EventDelay, FlaggedEvent, ResolvedCall, RunClass, RunRecord, RunUsage, ScreenOut, ScreenResult, SessionRow};
use paigasus_agent_host_core::screen::{DETECTOR_PANIC, ScreenVerdict};
use paigasus_agent_host_core::timer::{TimerCaps, TimerChanges, TimerDeps, TimerToolName, TimerWorkspace};
use paigasus_observability::names;
use paigasus_telemetry::{add_event, link_traceparent, prepare_trace_ids, set_error_status, set_trace_ids};
use tokio::sync::Mutex;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;

use super::breaker::{FaultKey, HostFaultBreaker, HostFaultSettings};
use super::compaction::{CompactionJob, CompactionStep};
use super::deferred::deferred_calls;
use super::guard::{Interrupted, guarded};
use super::ports::{AgentRunner, CallCounter, FaultScope, ResolutionStore, RunApprovals, RunEnd, RunLimits, RunResume, RunSpec, Summarizer, TimerPorts, UserTurn};
use super::resolution::{ResolutionRequest, ResolutionStep, ResumeCall, classify};
use crate::adapters::approvals::gate::{DeferInputs, RunDeferGate};
use crate::adapters::helikon::resume::InvokeLog;
use crate::application::lease_keeper::{KeeperTiming, LeaseKeeper};
use crate::application::sandbox::{BASH_TOOL_NAME, OpenOutcome, SandboxOpen, SandboxOpenError, SandboxProvider, open_outcome};

/// The longest delay of a host fault, `retry_after` included.
pub const HOST_FAULT_DELAY_CAP: Duration = Duration::from_secs(86_400);

/// The error text of a run that the pause of its model gave back with no model call (spec D16).
const MODEL_PAUSED: &str = "the model pauses after host faults in a row; the attempt is given back";

/// The settings of a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerSettings {
    pub claim: ClaimConfig,
    pub timing: KeeperTiming,
    pub limits: RunLimits,
    pub retry: RetryPolicy,
    /// The runs of one lease before the worker releases it (spec §6.1 step 5).
    pub max_runs_per_lease: u32,
    /// The most messages that one run can queue with `send_message`.
    pub outbox_max_messages_per_run: u32,
    pub caps: MemoryCaps,
    /// The limits of the timer tools of a run. The composition root gives the committer the same
    /// value, else a change that a tool accepted fails the commit at every attempt (spec §4.2).
    pub timer_caps: TimerCaps,
    /// The pause of the pool after host faults in a row.
    pub host_fault: HostFaultSettings,
}

/// The ports of a worker.
#[derive(Clone)]
pub struct WorkerPorts {
    pub leases: Arc<dyn LeaseRepository>,
    pub claims: Arc<dyn ClaimRepository>,
    pub committer: Arc<dyn RunCommitter>,
    pub resolver: Arc<dyn AgentResolver>,
    pub screen: Arc<dyn EventScreen>,
    pub runner: Arc<dyn AgentRunner>,
    pub memory: Arc<dyn MemoryStore>,
    pub faults: Arc<dyn FaultPoint>,
    /// The source of the random run nonce (spec §6.4). The composition root passes
    /// `adapters::helikon::memory_tool::run_nonce`, so the application layer names no adapter.
    pub nonce: fn() -> String,
    /// The guard and the tail of a thread, for the compaction after a run (SMA-884).
    pub sessions: Arc<dyn SessionReader>,
    /// The summary call of a compaction.
    pub summarizer: Arc<dyn Summarizer>,
    /// The token limits of the models, for the compaction trigger.
    pub capabilities: Arc<dyn RunCapabilities>,
    /// The `compacted` session row of a rendered summary. The composition root passes
    /// `adapters::helikon::session::compacted_row`, which builds a Helikon
    /// `SessionEvent::compacted(summary, original_count)` in its stored form, so the application
    /// layer names no adapter (the pattern of `nonce`).
    pub compacted_row: fn(String, u64) -> SessionRow,
    /// The check of the inbox principal at the start of each run (SMA-793 spec §5.10).
    pub principals: Arc<dyn PrincipalCheck>,
    /// The ids of the queued outbox messages.
    pub ids: Arc<dyn IdSource>,
    /// `[approvals]`: the open limit and the store facts of the deferral preconditions. `None`
    /// when `[approvals]` is not configured: then no new call defers (spec §6.3, C2).
    pub approvals: Option<RunApprovals>,
    /// The resolution step of a deferred thread at claim time (spec §6.11). Every replica has it,
    /// also with no `[approvals]`: a thread that deferred on another replica still resolves here.
    pub resolutions: Arc<dyn ResolutionStore>,
    /// The sandbox port of the Bash tool (SMA-925, spec §5.5). `Some` only when `[sandbox]` is set
    /// and the probe passed. The worker opens a sandbox run only for an agent with `Bash`.
    pub sandbox: Option<Arc<dyn SandboxProvider>>,
    /// The timer tools of a run (spec §4.2). `None`: every timer tool of a run is refused.
    pub timers: Option<TimerPorts>,
}

/// The reason of the deterministic end when the inbox principal is not an active member of the
/// org of the agent. It is user-facing text.
pub const PRINCIPAL_NOT_ALLOWED: &str = "the inbox principal is not an active member of the agent's org";

/// The reason of the deterministic end when the deferred tool calls of the thread do not agree
/// with its session (spec §6.11 step 7). The step closed the thread. It is user-facing text.
pub const THREAD_MISMATCH: &str = "the deferred tool calls do not agree with the session of the thread; the thread is closed";

/// How the worker ended one lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseEnd {
    /// The worker served at least one claim and released the lease.
    Released,
    /// The first claim found nothing, and the worker released the lease.
    NothingToClaim,
    /// The worker dropped the keeper with no release: an error, a lost lease or an unknown
    /// outcome. The lease expires.
    Dropped,
    /// The shutdown token stopped the worker before a claim or during a run. The worker released
    /// the lease after the shutdown.
    Shutdown,
}

/// Serves one lease at a time.
pub struct RunWorker {
    pub(super) ports: WorkerPorts,
    pub(super) settings: WorkerSettings,
    breaker: HostFaultBreaker,
}

impl RunWorker {
    #[must_use]
    pub fn new(ports: WorkerPorts, settings: WorkerSettings) -> Self {
        let breaker = HostFaultBreaker::new(settings.host_fault);
        Self { ports, settings, breaker }
    }

    /// The rest of the host pause after host-wide host faults in a row, or `None`. The pool claims
    /// nothing while it is `Some`. A model pause does not show here (spec D16).
    #[must_use]
    pub fn pause_left(&self) -> Option<Duration> {
        self.breaker.pause_left(Instant::now())
    }

    /// End each pause of the breaker that is over and set the two pause gauges. The pool calls it
    /// on a timer, because a task that is inside a long run reads no pause.
    pub fn sweep_pauses(&self) {
        let _ = self.breaker.pause_left(Instant::now());
    }

    /// The breaker, for the tests of the pool.
    #[cfg(test)]
    pub(crate) fn breaker(&self) -> &HostFaultBreaker {
        &self.breaker
    }

    /// The rest of the pause of `model` after model-scoped host faults in a row, or `None` (spec
    /// D16). The worker reads it itself in `run_claim`. The gateway contract test reads it here.
    #[must_use]
    pub fn model_pause_left(&self, model: &str) -> Option<Duration> {
        self.breaker.model_pause_left(model, Instant::now())
    }

    /// Steps 2 to 6 of spec §6.1 for one taken lease.
    ///
    /// A host pause (spec D16) takes no claim. A model pause does not stop a claim, because the
    /// worker learns the model only when it resolves the agent: `run_claim` checks the pause of
    /// the model after the agent read and gives the events back.
    pub async fn serve(&self, handle: LeaseHandle, shutdown: &CancellationToken) -> LeaseEnd {
        let inbox = handle.inbox().clone();
        let p = &self.ports;
        let keeper = LeaseKeeper::start(handle, p.leases.clone(), p.claims.clone(), p.committer.clone(), self.settings.timing);
        let mut runs: u32 = 0;
        loop {
            // The start of this run, taken before the claim. The duration metric and the host-fault
            // pause (Ruling F2) both use it: a pause that starts after this point does not count
            // the run, however late the run reaches the runner.
            let started = Instant::now();
            // A shutdown takes no new claim. Nothing is claimed, so a plain release is enough.
            if shutdown.is_cancelled() {
                return release(keeper, &inbox, LeaseEnd::Shutdown).await;
            }
            // A pause after host faults takes no new claim, also inside a lease (Ruling F1). Nothing
            // is claimed, so a plain release is enough. The pool then waits out the pause.
            if self.pause_left().is_some() {
                return release(keeper, &inbox, LeaseEnd::Released).await;
            }
            let (step, span) = match self.claim_and_run(&keeper, &inbox, shutdown, started).await {
                ClaimRun::Ran { step, span } => (step, span),
                ClaimRun::Empty => return release(keeper, &inbox, if runs > 0 { LeaseEnd::Released } else { LeaseEnd::NothingToClaim }).await,
                ClaimRun::Failed(e) => {
                    tracing::warn!(inbox = %inbox.uuid(), error = %e, "a claim failed; the worker drops the lease");
                    return LeaseEnd::Dropped;
                }
            };
            let compaction = match step {
                Step::Next { compaction } => compaction,
                Step::Drop => return LeaseEnd::Dropped,
                Step::Shutdown => {
                    if let Err(e) = keeper.release_after_shutdown().await {
                        tracing::warn!(inbox = %inbox.uuid(), error = %e, "the release after a shutdown failed; the lease expires");
                    }
                    return LeaseEnd::Shutdown;
                }
            };
            runs += 1;
            // D8: the run duration ends here, so the compaction time is not in it.
            metrics::histogram!(names::AGENT_HOST_RUN_DURATION_SECONDS).record(started.elapsed().as_secs_f64());
            if let Some(job) = compaction {
                match self.compact(&keeper, *job, shutdown, span).await {
                    CompactionStep::Next => {}
                    CompactionStep::Drop => return LeaseEnd::Dropped,
                    // The run commit finished the claim, so no claim is open: a plain release.
                    CompactionStep::Shutdown => return release(keeper, &inbox, LeaseEnd::Shutdown).await,
                }
            } else {
                drop(span);
            }
            if shutdown.is_cancelled() || runs >= self.settings.max_runs_per_lease {
                return release(keeper, &inbox, LeaseEnd::Released).await;
            }
        }
    }

    /// Claim a batch and run it. The root span `agent_host.run` opens only when the claim returns
    /// events (spec §7.3, R2), so an empty claim makes no span and no trace. The run and its commit
    /// are attached to the span with `.instrument`. The span goes back to the caller, which keeps
    /// it open until the compaction after the run ends.
    async fn claim_and_run(&self, keeper: &LeaseKeeper, inbox: &InboxId, shutdown: &CancellationToken, started: Instant) -> ClaimRun {
        let claim_started = Instant::now();
        let claim = match keeper.claim(&self.settings.claim).await {
            Ok(Some(claim)) => claim,
            Ok(None) => return ClaimRun::Empty,
            Err(e) => return ClaimRun::Failed(e),
        };
        let claim_ms = u64::try_from(claim_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let span = run_span(&claim, inbox, claim_ms);
        annotate_events(&span, &claim.events);
        let step = self.run_claim(keeper, inbox, &claim, shutdown, started).instrument(span.clone()).await;
        ClaimRun::Ran { step, span }
    }

    /// Step 4 of spec §6.1 for one claim: resolve, screen, run and end the run.
    ///
    /// The two store reads before the model call (the agent and the memory of the run start) and
    /// the IAM principal check between them are raced against a lost lease and a shutdown (F6,
    /// [`guarded`]). The screen is not raced: it is
    /// CPU work with no store call, and the worker yields after each event, so a shutdown or a lost
    /// lease is seen at the check after the screen.
    async fn run_claim(&self, keeper: &LeaseKeeper, inbox: &InboxId, claim: &Claim, shutdown: &CancellationToken, run_started: Instant) -> Step {
        let p = &self.ports;
        let agent = match guarded(keeper, shutdown, p.resolver.resolve(inbox)).await {
            Ok(Ok(agent)) => agent,
            // `NotFound` (an unknown inbox, or an agent that is not configured) and `Store` are
            // both transient (spec §6.2, §6.7).
            Ok(Err(e)) => return self.transient(keeper, claim, &claim.events, e.to_string(), None, None).await,
            Err(why) => return interrupted_run(why),
        };
        // Ruling P12: the run span declares the field; the id is recorded once it is resolved.
        let span = tracing::Span::current();
        span.record("paigasus.agent.id", agent.definition.id.as_prn().canonical().as_str());
        // The thread is the Langfuse session and the inbox principal is the user (SMA-798 spec
        // §7.3). A principal id is metadata, not content, so it goes to every exporter.
        set_trace_ids(&span, &claim.thread.uuid().to_string(), &agent.principal.as_prn().canonical());
        // Spec D16: a pause of the model of the agent gives every claimed event back, before the
        // screen, the deferral step and the model call. No marker is set yet, so none needs a release.
        if let Some(left) = self.breaker.model_pause_left(&agent.definition.model_id, Instant::now()) {
            return self.model_paused(keeper, claim, &claim.events, &agent.definition.model_id, left).await;
        }

        let mut passed: Vec<InboxEvent> = Vec::with_capacity(claim.events.len());
        let mut flagged = Vec::new();
        for event in &claim.events {
            match p.screen.screen(event).await {
                Ok(ScreenVerdict::Pass) => passed.push(event.clone()),
                Ok(ScreenVerdict::Flag { detector, reason }) => {
                    // The detector name and the reason hold no event content by construction.
                    if reason == DETECTOR_PANIC {
                        tracing::error!(event = %event.id.uuid(), inbox = %inbox.uuid(), detector = %detector, reason = %reason, "the screen flagged an event");
                    } else {
                        tracing::warn!(event = %event.id.uuid(), inbox = %inbox.uuid(), detector = %detector, reason = %reason, "the screen flagged an event");
                    }
                    flagged.push(FlaggedEvent { event: event.id, detector, reason });
                }
                // No event passed, so the back-off covers every claimed event (spec §6.3).
                Err(e) => return self.transient(keeper, claim, &claim.events, e.to_string(), None, None).await,
            }
            // The scan inside a screen is synchronous CPU work; give other tasks a turn between events.
            tokio::task::yield_now().await;
        }
        if !flagged.is_empty() {
            let out = ScreenOut {
                run: claim.run.clone(),
                token: claim.lease_token,
                flagged,
                all: passed.is_empty(),
            };
            match keeper.screen_out(out).await {
                Ok(ScreenResult::AllScreened) => {
                    count_run("screened");
                    return Step::NEXT;
                }
                Ok(ScreenResult::Continue) => {}
                Err(CommitError::LeaseLost) => {
                    mark_run_failed("discarded");
                    return Step::Drop;
                }
                Err(CommitError::OutcomeUnknown) => {
                    mark_run_failed(OUTCOME_UNKNOWN);
                    return Step::Drop;
                }
                Err(e) => return self.transient(keeper, claim, &claim.events, e.to_string(), None, None).await,
            }
        }
        // A lost lease ends the run as a guarded read does: drop and count `discarded`.
        if keeper.is_lost() {
            count_run("discarded");
            return Step::Drop;
        }

        // SMA-852 hard condition (SMA-793 spec §5.10): the principal that the run acts for must be an
        // active member of the org of the agent. The check is the INBOX principal that the resolver
        // read from the inbox row (`agent.principal`), not the service principal of the agent. It
        // runs before the memory read and before any model call. An IAM error is transient, never
        // a pass. The result is valid for this run only. The check is raced against a lost lease
        // and a shutdown, as the store reads are: an interrupted check is never a pass.
        let standing = match guarded(keeper, shutdown, p.principals.check(&agent.principal, agent.definition.id.org())).await {
            Err(why) => return interrupted_run(why),
            Ok(Err(e)) => return self.transient(keeper, claim, &passed, e.to_string(), None, None).await,
            Ok(Ok(standing)) if !standing.in_org || !standing.active => {
                tracing::warn!(run = %claim.run.uuid(), inbox = %inbox.uuid(), in_org = standing.in_org, active = standing.active, "the inbox principal is not an active member of the org; the run ends");
                // The end is deterministic, as the same end of a runner. It is not a full commit, so no
                // compaction follows. The run read and wrote no memory.
                let memory = MemoryCommitSet::new(MemoryScope::new(agent.definition.id.clone(), agent.principal.clone()), MemoryChangeSet::new());
                let ids = passed.iter().map(|e| e.id).collect::<Vec<_>>();
                let class = RunClass::Deterministic {
                    error: PRINCIPAL_NOT_ALLOWED.to_owned(),
                    retry: self.delays(&passed, None),
                    usage: None,
                };
                let denied = record(claim, ids, class, Vec::new(), (p.nonce)(), false, memory, Vec::new(), TimerChanges::default());
                return match self.commit(keeper, denied, &agent.definition.model_id).await {
                    Committed::Yes(step) => step,
                    Committed::No(e) => self.transient(keeper, claim, &passed, e.to_string(), None, None).await,
                };
            }
            Ok(Ok(standing)) => standing,
        };

        // The resolution step (spec §6.11, C34): classify the passed events on every claim,
        // before anything is rendered. A trigger never goes to the model (A8); it goes `done` with
        // the run. The step runs after the principal check, so a run of a removed principal
        // writes no marker (§6.12).
        let classes: Vec<EventClass> = passed.iter().map(|e| classify(e, claim.thread)).collect();
        let (triggers, others): (Vec<_>, Vec<_>) = passed.iter().zip(&classes).partition(|(_, c)| matches!(c, EventClass::Trigger(_)));
        let triggers: Vec<_> = triggers.into_iter().map(|(e, _)| e.id).collect();
        let rendered: Vec<InboxEvent> = others.into_iter().map(|(e, _)| e.clone()).collect();
        let other_ids: Vec<_> = rendered.iter().map(|e| e.id).collect();

        // The reads of the run start come before the resolution step. The step can write the
        // `executing` marker, and after the marker a failed read gives "outcome unknown" for a
        // call that never ran (a shutdown there releases the marker, see below). Before the marker, the rows stay `decided` and the
        // next claim resumes them. A waiting or skipped run does not use these reads.
        //
        // The store facts of the deferral gate (spec §6.3, C23). With no `[approvals]` the store
        // is not read. A read error is transient, so no call defers without the facts. The step
        // can only lower the open count (it expires overdue rows), so a count from before the
        // step is not too low.
        let approval_facts = match &p.approvals {
            Some(RunApprovals { facts, .. }) => match guarded(keeper, shutdown, facts.read(inbox, claim.thread)).await {
                Ok(Ok(facts)) => Some(facts),
                Ok(Err(e)) => return self.transient(keeper, claim, &passed, e, None, None).await,
                Err(why) => return interrupted_run(why),
            },
            None => None,
        };
        let scope = MemoryScope::new(agent.definition.id.clone(), agent.principal.clone());
        let ws = Arc::new(Mutex::new(MemoryWorkspace::new(p.memory.clone(), scope, self.settings.caps)));
        let nonce = (p.nonce)();
        let items = match guarded(keeper, shutdown, async { run_start_context(&mut *ws.lock().await).await }).await {
            Ok(Ok(items)) => items,
            Ok(Err(e)) => return self.transient(keeper, claim, &passed, e.to_string(), None, None).await,
            Err(why) => return interrupted_run(why),
        };
        // A shutdown before the step writes no marker.
        if shutdown.is_cancelled() {
            count_run("shutdown");
            return Step::Shutdown;
        }

        let resume = match self.resolve_deferred(keeper, shutdown, inbox, claim, &classes, &triggers, &other_ids).await {
            Ok(ResolutionStep::NotDeferred) => None,
            Ok(ResolutionStep::Waited) => {
                count_run("waiting");
                return Step::NEXT;
            }
            Ok(ResolutionStep::Skipped) => {
                count_run("skipped");
                return Step::NEXT;
            }
            Ok(ResolutionStep::Close { refused }) => {
                // F26: the step closed the thread with the cleanup. The run ends as a
                // deterministic failure that closes the thread, and the events back off.
                tracing::error!(run = %claim.run.uuid(), inbox = %inbox.uuid(), refused = refused.len(), "the deferred thread does not agree with its session; the run fails and the thread is closed");
                let memory = MemoryCommitSet::new(MemoryScope::new(agent.definition.id.clone(), agent.principal.clone()), MemoryChangeSet::new());
                let ids = passed.iter().map(|e| e.id).collect::<Vec<_>>();
                let class = RunClass::Deterministic {
                    error: THREAD_MISMATCH.to_owned(),
                    retry: self.delays(&passed, None),
                    usage: None,
                };
                let closed = record(claim, ids, class, Vec::new(), (p.nonce)(), true, memory, Vec::new(), TimerChanges::default());
                return match self.commit(keeper, closed, &agent.definition.model_id).await {
                    Committed::Yes(step) => step,
                    Committed::No(e) => self.transient(keeper, claim, &passed, e.to_string(), None, None).await,
                };
            }
            // D4: the marker of every approved call is durable before the run starts. The run
            // resumes the thread with one resolution for each row of the deferred turn. The planner
            // gives `Approved` only to a row that this step marked, so the fault point is reached
            // only when the commit wrote a new marker.
            Ok(ResolutionStep::Resume { calls }) => {
                if calls.iter().any(|c| c.resolution == ResumeResolution::Approved) {
                    p.faults.reach(FaultStage::AfterExecutingMarker).await;
                }
                Some(calls)
            }
            Err(Resolve::Interrupted(why)) => return interrupted_run(why),
            Err(Resolve::Transient(e)) => return self.transient(keeper, claim, &passed, e, None, None).await,
            // C57: any error of the step drops the claim, and no run starts. The rows are as the
            // step found them, or as the commit left them when its outcome is unknown.
            Err(Resolve::Drop(e)) => {
                match e {
                    CommitError::LeaseLost => count_run("discarded"),
                    CommitError::OutcomeUnknown => {
                        metrics::counter!(names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL).increment(1);
                        mark_run_failed(OUTCOME_UNKNOWN);
                    }
                    e => {
                        tracing::error!(run = %claim.run.uuid(), inbox = %inbox.uuid(), error = %e, "the resolution step failed; the worker drops the claim");
                        mark_run_failed("transient");
                    }
                }
                return Step::Drop;
            }
        };

        // The inputs of the deferral gate (spec §6.3, C23): the principal kind of the check above,
        // the delivery channel of the resolver, and the store facts that the run start read.
        // A resuming run has deferral on (C39), and its approved calls skip the preconditions
        // once each on the re-check (C4).
        let mut inputs = DeferInputs {
            kind: standing.kind,
            has_channel: agent.has_delivery_channel,
            resuming: resume.is_some(),
            approved: resume
                .iter()
                .flatten()
                .filter(|c| c.resolution == ResumeResolution::Approved)
                .map(|c| (c.tool.clone(), c.args_hash, c.approver_prn.clone().unwrap_or_default()))
                .collect(),
            ..DeferInputs::off()
        };
        if let (Some(RunApprovals { max_open_per_inbox, .. }), Some(facts)) = (&p.approvals, approval_facts) {
            inputs.approvals_on = true;
            inputs.max_open = *max_open_per_inbox;
            inputs.open_at_start = facts.open;
            inputs.unknown_pairs = facts.unknown_pairs;
            // C53: a stale `executing` row of this resume is `outcome_unknown` now, but its row
            // is resolved only at this run's commit. So the store read above does not hold its
            // pair yet.
            inputs.unknown_pairs.extend(
                resume
                    .iter()
                    .flatten()
                    .filter(|c| c.outcome == ResolutionOutcome::OutcomeUnknown)
                    .map(|c| (c.tool.clone(), c.args_hash)),
            );
        }

        // C55: a resuming run with no rendered event sends no user message, so no memory block.
        let turn = if resume.is_some() && rendered.is_empty() {
            UserTurn { memory: None, events: String::new() }
        } else {
            UserTurn {
                memory: (!items.is_empty()).then(|| render_run_start(&items, &nonce)),
                events: render::events::events(&rendered, &nonce),
            }
        };
        // Review Focus 3: the lease can be lost during the run start. No model call on a lost lease.
        if keeper.is_lost() {
            count_run("discarded");
            return Step::Drop;
        }

        // A shutdown during the run start sends no model request. The biased select below polls the
        // run first, so it cannot stop a run that has not started.
        if shutdown.is_cancelled() {
            count_run("shutdown");
            // The marker commit does not watch the shutdown token, so a shutdown can come after
            // it. The approved calls did not start: put their rows back to `decided`.
            self.release_markers_if_approved(keeper, claim, inbox, &resume).await;
            return Step::Shutdown;
        }

        // The timer workspace of the run (spec §4.2). Only a run whose definition lists a timer
        // tool reads the run clock: one more run-start read, raced against a lost lease and a
        // shutdown. An error is transient, and every end here releases the markers of a resuming
        // run, as the sandbox open below does.
        let timers = match &p.timers {
            Some(ports) if has_timer_tool(&agent.definition.tool_names) => {
                let clock = match guarded(keeper, shutdown, ports.clocks.start()).await {
                    Ok(Ok(clock)) => clock,
                    Ok(Err(e)) => {
                        self.release_markers_if_approved(keeper, claim, inbox, &resume).await;
                        return self.transient(keeper, claim, &passed, e.to_string(), None, None).await;
                    }
                    Err(why) => {
                        self.release_markers_if_approved(keeper, claim, inbox, &resume).await;
                        return interrupted_run(why);
                    }
                };
                let deps = TimerDeps {
                    store: ports.store.clone(),
                    tz: ports.tz.clone(),
                    ids: p.ids.clone(),
                    clock,
                };
                TimerWorkspace::new(inbox.clone(), claim.thread, self.settings.timer_caps, self.settings.claim.thread_ttl, deps)
            }
            _ => TimerWorkspace::closed(),
        };
        let timers = Arc::new(Mutex::new(timers));

        // The sandbox run of the Bash tool (SMA-925, spec §5.5): one more run-start read, raced
        // against a lost lease and a shutdown. Every end before the model call releases the
        // markers of a resuming run, so an approved call that never ran is not "outcome unknown".
        let sandbox = match &p.sandbox {
            Some(provider) if agent.definition.tool_names.iter().any(|t| t == BASH_TOOL_NAME) => {
                let req = SandboxOpen {
                    run: claim.run.clone(),
                    inbox: inbox.clone(),
                    lease_token: claim.lease_token,
                    deadline: run_deadline(self.settings.limits.timeout),
                    org: agent.definition.id.org(),
                    principal: agent.principal.clone(),
                    agent: agent.definition.id.clone(),
                };
                // The open can end at the same time as the lease or a shutdown. Then also an open
                // error is an interrupted run: no ERROR line, no back-off and no host fault.
                let opened = match guarded(keeper, shutdown, provider.open(&req)).await {
                    Ok(Ok(opened)) => match interruption(keeper, shutdown) {
                        Some(why) => {
                            opened.close().await;
                            Err(why)
                        }
                        None => Ok(opened),
                    },
                    Ok(Err(e)) => match interruption(keeper, shutdown) {
                        Some(why) => {
                            tracing::debug!(run = %claim.run.uuid(), inbox = %inbox.uuid(), error = ?e, "the sandbox open failed in an interrupted run");
                            Err(why)
                        }
                        None => return self.open_failed(keeper, claim, inbox, &passed, &resume, &e, run_started).await,
                    },
                    Err(why) => Err(why),
                };
                match opened {
                    Ok(opened) => Some(opened),
                    Err(why) => {
                        self.release_markers_if_approved(keeper, claim, inbox, &resume).await;
                        return interrupted_run(why);
                    }
                }
            }
            _ => None,
        };

        let cancel = keeper.cancellation();
        // What the compaction after a full commit needs. The run takes the definition.
        let definition = agent.definition.clone();
        // The breaker key of a model-scoped host fault, and the key that a full commit removes.
        let model = definition.model_id.clone();
        let calls = CallCounter::default();
        let invokes = Arc::new(InvokeLog::new());
        let outbox = Arc::new(Mutex::new(OutboxWorkspace::new(self.settings.outbox_max_messages_per_run, agent.has_delivery_channel, p.ids.clone())));
        let spec = RunSpec {
            agent: agent.definition,
            run: claim.run.clone(),
            principal: agent.principal.clone(),
            calls: calls.clone(),
            thread: claim.thread,
            fresh_thread: claim.fresh_thread,
            turn,
            workspace: ws.clone(),
            outbox: outbox.clone(),
            timers: timers.clone(),
            cancel: cancel.clone(),
            limits: self.settings.limits,
            defer: Arc::new(RunDeferGate::new(inputs)),
            resume: resume.as_ref().map(|calls| RunResume {
                resolutions: calls.iter().map(|c| (c.deferral_id.clone(), c.resolution)).collect(),
                log: Arc::clone(&invokes),
            }),
            sandbox: sandbox.as_ref().map(|s| s.tooling()),
        };
        // The run token is a child of the keeper token, and a shutdown cancels it too. A select
        // keeps the same run future, so the run ends in its own way after the cancel.
        let run = p.runner.run(spec);
        tokio::pin!(run);
        let out = tokio::select! {
            biased;
            out = &mut run => out,
            () = shutdown.cancelled() => {
                cancel.cancel();
                run.await
            }
        };
        // Close the sandbox run before every end below: the lease loss, the shutdown, the back-offs
        // and the commits (spec §5.5).
        if let Some(opened) = sandbox {
            opened.close().await;
        }
        // No timer call runs after the run: seal the workspace before every end below. Step 5c of
        // the commit writes the changes only for a run that finishes its events.
        let timer_changes = timers.lock().await.seal();
        p.faults.reach(FaultStage::AfterRun).await;

        // A cancel can give any end (runtime-tokio 0.1.26), so the lease and the shutdown token
        // decide first, for every end.
        if keeper.is_lost() {
            count_run("discarded");
            return Step::Drop;
        }
        if shutdown.is_cancelled() {
            count_run("shutdown");
            return Step::Shutdown;
        }

        let ids = passed.iter().map(|e| e.id).collect::<Vec<_>>();
        let job = CompactionJob {
            run: claim.run.clone(),
            token: claim.lease_token,
            thread: claim.thread,
            agent: definition,
            principal: agent.principal,
            calls,
            context_tokens: out.last_call_usage.as_ref().map(|u| u.input_tokens),
            overhead_tokens: out.overhead_tokens,
        };
        // The usage of all model calls of the run. A `Completed` or `Stopped` end holds its own
        // total (spec D6). Every other end reads the total of the runner output.
        let usage = match &out.end {
            RunEnd::Completed { usage, .. } | RunEnd::Stopped { usage, .. } | RunEnd::Deferred { usage, .. } => Some(*usage),
            _ => out.usage,
        };
        if let Some(u) = &usage {
            let span = tracing::Span::current();
            span.record("paigasus.run.input_tokens", u.input_tokens);
            span.record("paigasus.run.output_tokens", u.output_tokens);
        }
        let (class, session, close_thread) = match out.end {
            RunEnd::Cancelled => return self.transient(keeper, claim, &passed, "the run was cancelled".to_owned(), None, usage).await,
            RunEnd::Transient { error, retry_after } => return self.transient(keeper, claim, &passed, error, retry_after, usage).await,
            RunEnd::HostFault { error, retry_after, scope } => {
                let key = match scope {
                    FaultScope::Host => FaultKey::Host,
                    FaultScope::Model => FaultKey::Model(&model),
                };
                return self.host_fault(keeper, claim, &passed, error, retry_after, key, run_started, usage).await;
            }
            RunEnd::Completed { output, usage } => (RunClass::Completed { output: Some(output), usage }, out.session, false),
            RunEnd::Stopped { output, reason, usage } => (RunClass::Stopped { output: Some(output), reason, usage }, out.session, false),
            // A call with no `tool_deferred` row is a defect: the run fails, and no call defers.
            RunEnd::Deferred { output, calls, usage: total } => match deferred_calls(&calls, &out.session, &nonce) {
                Ok(calls) => (
                    RunClass::Deferred {
                        output: Some(output),
                        usage: total,
                        calls,
                    },
                    out.session,
                    false,
                ),
                Err(error) => (
                    RunClass::Deterministic {
                        error: error.to_owned(),
                        retry: self.delays(&passed, None),
                        usage,
                    },
                    Vec::new(),
                    false,
                ),
            },
            RunEnd::Deterministic { error, close_thread } => (
                RunClass::Deterministic {
                    error,
                    retry: self.delays(&passed, None),
                    usage,
                },
                Vec::new(),
                close_thread,
            ),
        };
        let full = matches!(class, RunClass::Completed { .. } | RunClass::Stopped { .. } | RunClass::Deferred { .. });
        // A deferred thread has an open deferral, and the compaction refuses it. So only a
        // `Completed` or `Stopped` commit leads to a compaction.
        let compacts = matches!(class, RunClass::Completed { .. } | RunClass::Stopped { .. });
        // F6: the failure commit after an unencodable full commit keeps the memory changes of the
        // agent only: no host line in `recent.md`, and no message.
        let (memory, queued, fallback) = if full {
            let fallback = ws.lock().await.pending();
            let queued = outbox.lock().await.take();
            let written = match self.write_recent(keeper, shutdown, claim, inbox, &ws, &queued).await {
                Ok(written) => written,
                Err(Recent::Interrupted(why)) => return interrupted_run(why),
                Err(Recent::Store(e)) => return self.transient(keeper, claim, &passed, e, None, usage).await,
            };
            let taken = ws.lock().await.take_changes();
            // A refused host line can leave the workspace without the agent's own changes (a
            // conflict drops its group). The copy from before the write has them all.
            let memory = if written { taken } else { fallback.clone() };
            (memory, queued, Some(fallback))
        } else {
            (ws.lock().await.take_changes(), Vec::new(), None)
        };
        let mut full_record = record(claim, ids.clone(), class, session, nonce.clone(), close_thread, memory, queued, timer_changes);
        // A full commit of a resuming run resolves every row of the deferred turn (spec §6.11).
        // A failure commit does not: the rows stay, unless the thread closes (§6.12).
        if full {
            full_record.resolved = resume.iter().flatten().map(|c| resolved_call(c, &invokes)).collect();
        }
        match self.commit(keeper, full_record, &model).await {
            // Only an `Ok` commit of `Completed` or `Stopped` leads to a compaction (spec §13.2).
            Committed::Yes(Step::Next { .. }) if compacts => Step::Next { compaction: Some(Box::new(job)) },
            Committed::Yes(step) => step,
            // An unencodable text or a refusal: the failure commit keeps the memory changes.
            Committed::No(e) if e.needs_failure_commit() => match fallback {
                Some(memory) => {
                    let class = RunClass::Deterministic {
                        error: e.to_string(),
                        retry: self.delays(&passed, None),
                        usage,
                    };
                    let failure_record = record(claim, ids, class, Vec::new(), nonce, false, memory, Vec::new(), TimerChanges::default());
                    match self.commit(keeper, failure_record, &model).await {
                        Committed::Yes(step) => step,
                        Committed::No(e) => self.transient(keeper, claim, &passed, e.to_string(), None, usage).await,
                    }
                }
                None => self.transient(keeper, claim, &passed, e.to_string(), None, usage).await,
            },
            Committed::No(e) => self.transient(keeper, claim, &passed, e.to_string(), None, usage).await,
        }
    }

    /// Put the rows of the approved calls of a resuming run back to `decided`, so the next claim
    /// runs them. The run ended before the model call, so the calls did not start. A lost lease
    /// writes nothing: the markers then stay, and the next claim gives "outcome unknown". If the
    /// write fails, the same happens.
    async fn release_markers_if_approved(&self, keeper: &LeaseKeeper, claim: &Claim, inbox: &InboxId, resume: &Option<Vec<ResumeCall>>) {
        if keeper.is_lost() || !resume.iter().flatten().any(|c| c.resolution == ResumeResolution::Approved) {
            return;
        }
        if let Err(e) = keeper.release_markers(self.ports.resolutions.as_ref(), &claim.run, claim.lease_token, claim.thread).await {
            tracing::error!(run = %claim.run.uuid(), inbox = %inbox.uuid(), error = %e, "the markers of the approved calls were not released before the model call; the next claim gives outcome unknown");
        }
    }

    /// The end of a run whose sandbox open failed (spec §5.4). No sandbox error is deterministic.
    #[allow(clippy::too_many_arguments, reason = "the parts of one failed run start")]
    async fn open_failed(&self, keeper: &LeaseKeeper, claim: &Claim, inbox: &InboxId, passed: &[InboxEvent], resume: &Option<Vec<ResumeCall>>, e: &SandboxOpenError, run_started: Instant) -> Step {
        match open_outcome(e, keeper.is_lost()) {
            OpenOutcome::Drop => {
                count_run("discarded");
                Step::Drop
            }
            OpenOutcome::Transient(error) => {
                self.release_markers_if_approved(keeper, claim, inbox, resume).await;
                self.transient(keeper, claim, passed, error, None, None).await
            }
            OpenOutcome::HostFault(fault, cause) => {
                // The Helikon detail of a failed build can hold host paths: a debug line only.
                if let Some(detail) = e.detail() {
                    tracing::debug!(run = %claim.run.uuid(), inbox = %inbox.uuid(), detail, "the detail of the failed sandbox backend build");
                }
                tracing::error!(run = %claim.run.uuid(), inbox = %inbox.uuid(), cause = fault.as_str(), runbook = fault.runbook(), error = %cause, "the sandbox of the run did not open");
                self.release_markers_if_approved(keeper, claim, inbox, resume).await;
                // The sandbox backend is a resource of the host (spec D16).
                self.host_fault(keeper, claim, passed, cause, None, FaultKey::Host, run_started, None).await
            }
        }
    }

    /// Steps 0 to 10 of spec §6.11. A fresh thread has no deferral, so a batch with no trigger
    /// on it needs no store call. Step 0 reads the session only on a deferred thread. A thread
    /// with no open deferral and a batch with no trigger needs no transaction either.
    #[allow(clippy::too_many_arguments, reason = "the parts of one resolution request, and the guards of the read")]
    async fn resolve_deferred(
        &self,
        keeper: &LeaseKeeper,
        shutdown: &CancellationToken,
        inbox: &InboxId,
        claim: &Claim,
        batch: &[EventClass],
        triggers: &[EventId],
        others: &[EventId],
    ) -> Result<ResolutionStep, Resolve> {
        let store = &self.ports.resolutions;
        if claim.fresh_thread && triggers.is_empty() {
            return Ok(ResolutionStep::NotDeferred);
        }
        let session = match guarded(keeper, shutdown, store.session_facts(inbox, claim.thread)).await {
            Ok(Ok(session)) => session,
            Ok(Err(e)) => return Err(Resolve::Transient(e)),
            Err(why) => return Err(Resolve::Interrupted(why)),
        };
        if session.is_none() && triggers.is_empty() {
            return Ok(ResolutionStep::NotDeferred);
        }
        let req = ResolutionRequest {
            thread: claim.thread,
            run: &claim.run,
            token: claim.lease_token,
            batch,
            session: session.as_ref(),
            triggers,
            others,
        };
        keeper.resolve(store.as_ref(), req).await.map_err(Resolve::Drop)
    }

    /// Put the lines of the queued messages at the top of `/messages/recent.md` (spec §5.9). A cap
    /// or a conflict keeps the messages and drops the line (`false`). A store error is a transient end.
    async fn write_recent(
        &self,
        keeper: &LeaseKeeper,
        shutdown: &CancellationToken,
        claim: &Claim,
        inbox: &InboxId,
        ws: &Arc<Mutex<MemoryWorkspace>>,
        queued: &[QueuedMessage],
    ) -> Result<bool, Recent> {
        if queued.is_empty() {
            return Ok(true);
        }
        let path = MemoryPath::parse(MESSAGES_RECENT).expect("the recent path is valid");
        let written = guarded(keeper, shutdown, async {
            let mut ws = ws.lock().await;
            let base = ws.read(&path).await?.unwrap_or_default();
            ws.write(&path, prepend_recent(&base, queued)).await
        })
        .await
        .map_err(Recent::Interrupted)?;
        match written {
            Ok(()) => Ok(true),
            // F17: the run must not fail for a report line. The messages stay, the line goes.
            Err(e @ (WorkspaceError::Cap(_) | WorkspaceError::Conflict { .. })) => {
                tracing::warn!(run = %claim.run.uuid(), inbox = %inbox.uuid(), error = %e, "the host line for recent.md was not written; the messages stay");
                metrics::counter!(names::AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL).increment(1);
                Ok(false)
            }
            Err(e) => Err(Recent::Store(e.to_string())),
        }
    }

    /// Commit a run record. The commit is not raced with the shutdown token (Review Focus 1). A
    /// lost lease and an unknown outcome drop the keeper. `MemoryRejected` and `Store` errors go
    /// back to the caller, which decides between a failure commit and a back-off. A completed,
    /// stopped or deferred commit resets the host key of the breaker and the key of `model` (see
    /// `HostFaultBreaker::record_completed`).
    async fn commit(&self, keeper: &LeaseKeeper, record: RunRecord, model: &str) -> Committed {
        let class = match record.class {
            RunClass::Completed { .. } => "completed",
            RunClass::Stopped { .. } => "stopped",
            RunClass::Deferred { .. } => "deferred",
            RunClass::Deterministic { .. } => "deterministic",
        };
        let ends_a_row = matches!(record.class, RunClass::Completed { .. } | RunClass::Stopped { .. } | RunClass::Deferred { .. });
        match keeper.commit(record).await {
            Ok(committed) => {
                // An archived agent stops a deferred run: the run row says `stopped`, so the metric does.
                count_run(if committed.agent_archived { "stopped" } else { class });
                if ends_a_row {
                    self.breaker.record_completed(model);
                }
                self.ports.faults.reach(FaultStage::AfterCommit).await;
                Committed::Yes(Step::NEXT)
            }
            Err(CommitError::LeaseLost) => {
                count_run("discarded");
                Committed::Yes(Step::Drop)
            }
            Err(CommitError::OutcomeUnknown) => {
                metrics::counter!(names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL).increment(1);
                mark_run_failed(OUTCOME_UNKNOWN);
                Committed::Yes(Step::Drop)
            }
            // `MemoryRejected` keeps only its `Display` text, never the path (spec §6.8).
            Err(e) => Committed::No(e),
        }
    }

    /// A transient end: fail the run and delay `targets` (spec §6.9). A failed back-off drops the
    /// keeper, and the events become free by lease expiry.
    async fn transient(&self, keeper: &LeaseKeeper, claim: &Claim, targets: &[InboxEvent], error: String, retry_after: Option<Duration>, usage: Option<RunUsage>) -> Step {
        let back_off = BackOff {
            run: claim.run.clone(),
            token: claim.lease_token,
            error,
            retry: self.delays(targets, retry_after),
            usage,
        };
        match keeper.back_off(back_off).await {
            Ok(()) => {
                count_run("transient");
                Step::NEXT
            }
            Err(e) => {
                tracing::warn!(run = %claim.run.uuid(), error = %e, "a back-off failed; the worker drops the lease");
                mark_run_failed("transient");
                Step::Drop
            }
        }
    }

    /// A host fault end: fail the run as `host_fault`, delay `targets` and give back their
    /// attempts. The fault counts on `key` of the breaker (spec D16). A failed back-off drops the
    /// keeper, and the events become free by lease expiry.
    #[allow(clippy::too_many_arguments)] // The run end and the usage are two plain values of one failed run.
    async fn host_fault(
        &self,
        keeper: &LeaseKeeper,
        claim: &Claim,
        targets: &[InboxEvent],
        error: String,
        retry_after: Option<Duration>,
        key: FaultKey<'_>,
        run_started: Instant,
        usage: Option<RunUsage>,
    ) -> Step {
        let back_off = BackOff {
            run: claim.run.clone(),
            token: claim.lease_token,
            error: error.clone(),
            retry: self.host_fault_delays(targets, retry_after),
            usage,
        };
        if !give_back(keeper, claim, back_off).await {
            return Step::Drop;
        }
        tracing::error!(run = %claim.run.uuid(), %error, "a host fault ended the run; the attempt is given back");
        self.breaker.record_host_fault(key, run_started, Instant::now());
        Step::NEXT
    }

    /// The model of the run pauses (spec D16): fail the run as `host_fault` with no model call,
    /// delay `targets` by at least `left` and give back their attempts. The give-back is not a
    /// fault, so it does not make the pause longer. A failed back-off drops the keeper.
    async fn model_paused(&self, keeper: &LeaseKeeper, claim: &Claim, targets: &[InboxEvent], model: &str, left: Duration) -> Step {
        let back_off = BackOff {
            run: claim.run.clone(),
            token: claim.lease_token,
            error: MODEL_PAUSED.to_owned(),
            retry: self.host_fault_delays(targets, Some(left)),
            usage: None,
        };
        if !give_back(keeper, claim, back_off).await {
            return Step::Drop;
        }
        tracing::debug!(run = %claim.run.uuid(), model, left_secs = left.as_secs(), "the model pauses; the events go back with no run");
        Step::NEXT
    }

    /// The delay of a host fault: at least `retry_after`, which the retry cap does not cut, and at
    /// most `HOST_FAULT_DELAY_CAP`.
    fn host_fault_delays(&self, targets: &[InboxEvent], retry_after: Option<Duration>) -> Vec<EventDelay> {
        targets
            .iter()
            .map(|event| EventDelay {
                event: event.id,
                delay: self
                    .settings
                    .retry
                    .delay(event.attempts, Jitter::new(rand::random_range(0.8..=1.2)), None)
                    .max(retry_after.unwrap_or_default())
                    .min(HOST_FAULT_DELAY_CAP),
            })
            .collect()
    }

    /// The retry delay of each event, from its attempts, with a fresh jitter per event.
    fn delays(&self, targets: &[InboxEvent], retry_after: Option<Duration>) -> Vec<EventDelay> {
        targets
            .iter()
            .map(|event| EventDelay {
                event: event.id,
                delay: self.settings.retry.delay(event.attempts, Jitter::new(rand::random_range(0.8..=1.2)), retry_after),
            })
            .collect()
    }
}

/// The result of one claim and its run.
enum ClaimRun {
    /// The claim found no event. No span was made.
    Empty,
    /// The claim failed. No span was made.
    Failed(ClaimError),
    /// The claim ran. `span` is its root span `agent_host.run`.
    Ran { step: Step, span: tracing::Span },
}

/// What the worker does after one claim.
enum Step {
    /// Go to the next claim, after the compaction of the thread when it is set.
    Next { compaction: Option<Box<CompactionJob>> },
    /// Drop the keeper with no release.
    Drop,
    /// Release the lease after a shutdown.
    Shutdown,
}

impl Step {
    /// Go to the next claim with no compaction.
    const NEXT: Step = Step::Next { compaction: None };
}

/// The result of one commit attempt.
enum Committed {
    /// The commit ended the claim, or the keeper must go.
    Yes(Step),
    /// The store refused the record. The run is not ended yet.
    No(CommitError),
}

/// The end of a run whose read before the model call was interrupted. A lost lease drops the
/// keeper and writes nothing. A shutdown releases the lease and gives back the attempt.
fn interrupted_run(why: Interrupted) -> Step {
    match why {
        Interrupted::LeaseLost => {
            count_run("discarded");
            Step::Drop
        }
        Interrupted::Shutdown => {
            count_run("shutdown");
            Step::Shutdown
        }
    }
}

/// Why the run must stop now, if it must. A lost lease comes before a shutdown, as in `guarded`.
fn interruption(keeper: &LeaseKeeper, shutdown: &CancellationToken) -> Option<Interrupted> {
    if keeper.is_lost() {
        Some(Interrupted::LeaseLost)
    } else if shutdown.is_cancelled() {
        Some(Interrupted::Shutdown)
    } else {
        None
    }
}

/// The deadline of a sandbox run: now plus the run timeout.
fn run_deadline(timeout: Duration) -> chrono::DateTime<chrono::Utc> {
    let now = chrono::Utc::now();
    chrono::TimeDelta::from_std(timeout)
        .ok()
        .and_then(|d| now.checked_add_signed(d))
        .unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC)
}

/// Count the end of a run, and record its class on the current span: the run span (spec §7.3).
/// A failed class sets the status `Error` with the class as the description. `completed`,
/// `screened`, `stopped` and `shutdown` leave the status unset.
fn count_run(class: &'static str) {
    metrics::counter!(names::AGENT_HOST_RUNS_TOTAL, "class" => class).increment(1);
    let span = tracing::Span::current();
    span.record("paigasus.run.class", class);
    if matches!(class, "transient" | "deterministic" | "host_fault" | "discarded") {
        set_error_status(&span, class);
    }
}

/// The status description of a run whose commit outcome is not known. It is not a metric class.
const OUTCOME_UNKNOWN: &str = "outcome_unknown";

/// Write the `host_fault` back-off of a run: the run fails as `host_fault`, and the events get
/// their delays and their attempts back. On success the run counts as `host_fault` and the result
/// is `true`. On a failed write it logs a warning, sets the error status of the run span and gives
/// `false`: the caller must drop the keeper, and the events become free by lease expiry.
async fn give_back(keeper: &LeaseKeeper, claim: &Claim, back_off: BackOff) -> bool {
    match keeper.host_fault(back_off).await {
        Ok(()) => {
            count_run("host_fault");
            true
        }
        Err(e) => {
            tracing::warn!(run = %claim.run.uuid(), error = %e, "a host fault back-off failed; the worker drops the lease");
            mark_run_failed("host_fault");
            false
        }
    }
}

/// Set the error status on the current span, the run span, for a run end that the worker does not
/// count: the keeper is dropped and no run record is known to be written. It adds no metric. The
/// description is the class that the run would have had, `discarded` for a lost lease, or
/// `outcome_unknown`.
fn mark_run_failed(class: &str) {
    set_error_status(&tracing::Span::current(), class);
}

/// The root span of one claim with events (spec §7.3). It declares every field. It records the
/// ids of the run, the inbox and the thread at once. The agent id, the class and the tokens are
/// recorded later, on the current span.
fn run_span(claim: &Claim, inbox: &InboxId, claim_ms: u64) -> tracing::Span {
    let span = tracing::info_span!(
        parent: None,
        "agent_host.run",
        paigasus.claim.duration_ms = claim_ms,
        paigasus.run.id = tracing::field::Empty,
        paigasus.inbox.id = tracing::field::Empty,
        paigasus.thread.id = tracing::field::Empty,
        paigasus.agent.id = tracing::field::Empty,
        paigasus.run.event_count = claim.events.len(),
        paigasus.run.class = tracing::field::Empty,
        paigasus.run.input_tokens = tracing::field::Empty,
        paigasus.run.output_tokens = tracing::field::Empty,
        otel.status_description = tracing::field::Empty,
    );
    // Before anything starts the span. `run_claim` sets the ids when it knows the principal.
    prepare_trace_ids(&span);
    span.record("paigasus.run.id", tracing::field::display(claim.run.uuid()));
    span.record("paigasus.inbox.id", tracing::field::display(inbox.uuid()));
    span.record("paigasus.thread.id", tracing::field::display(claim.thread.uuid()));
    span
}

/// One span event `cloudevents.event` for each claimed event, and one link for each event whose
/// envelope holds a valid `traceparent` string (spec §7.3). A value that is not valid gives no link.
fn annotate_events(span: &tracing::Span, events: &[InboxEvent]) {
    for event in events {
        let attrs = [
            ("cloudevents.event_id", event.ce_id.clone()),
            ("cloudevents.event_source", event.source.clone()),
            ("cloudevents.event_type", event.ce_type.clone()),
        ];
        add_event(span, "cloudevents.event", &attrs);
        if let Some(traceparent) = event.envelope.get("traceparent").and_then(serde_json::Value::as_str) {
            link_traceparent(span, traceparent, &attrs);
        }
    }
}

/// Release the lease. A failed release drops the lease instead: it then expires.
async fn release(keeper: LeaseKeeper, inbox: &InboxId, end: LeaseEnd) -> LeaseEnd {
    match keeper.release().await {
        Ok(()) => end,
        Err(e) => {
            tracing::warn!(inbox = %inbox.uuid(), error = %e, "a lease release failed; the lease expires");
            LeaseEnd::Dropped
        }
    }
}

/// Why the resolution step stopped the run before the model call.
enum Resolve {
    /// A shutdown or a lost lease during the read of step 0.
    Interrupted(Interrupted),
    /// The read of step 0 failed. Nothing was written.
    Transient(String),
    /// The transaction failed. The worker drops the claim (C57).
    Drop(CommitError),
}

/// Why the host line of `recent.md` stopped the commit.
enum Recent {
    Interrupted(Interrupted),
    Store(String),
}

/// The record of one run commit.
#[allow(clippy::too_many_arguments, reason = "one record of the run commit; every field has its own source")]
fn record(
    claim: &Claim,
    passed: Vec<paigasus_agent_host_core::ids::EventId>,
    class: RunClass,
    session: Vec<SessionRow>,
    nonce: String,
    close_thread: bool,
    memory: MemoryCommitSet,
    outbox: Vec<QueuedMessage>,
    timers: TimerChanges,
) -> RunRecord {
    RunRecord {
        run: claim.run.clone(),
        token: claim.lease_token,
        passed,
        class,
        session,
        nonce,
        close_thread,
        memory,
        outbox,
        resolved: Vec::new(),
        timers,
    }
}

/// True when the definition lists a timer tool.
fn has_timer_tool(tool_names: &[String]) -> bool {
    tool_names.iter().any(|t| TimerToolName::ALL.iter().any(|n| n.as_str() == t))
}

/// The outcome of one row of the deferred turn at the full commit of the resuming run. An
/// approved row gets `executed` when the tool wrapper saw its invoke, else `refused` (C54).
fn resolved_call(call: &ResumeCall, invokes: &InvokeLog) -> ResolvedCall {
    let outcome = match call.resolution {
        ResumeResolution::Approved => executed_or_refused(invokes.take_one(&call.tool, &call.args_hash)),
        ResumeResolution::Denied(_) => call.outcome,
    };
    ResolvedCall {
        id: call.id,
        deferral_id: call.deferral_id.clone(),
        expected: call.state,
        outcome,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::Duration;

    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
    use paigasus_agent_host_core::deferral::classify::EventClass;
    use paigasus_agent_host_core::fault::NoFaults;
    use paigasus_agent_host_core::ids::{AgentId, EventId, InboxId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::inbox::{EventStatus, InboxEvent};
    use paigasus_agent_host_core::lease::{HeartbeatError, LeaseHandle};
    use paigasus_agent_host_core::memory::{Expected, MemoryCaps, MemoryChange, MemoryChangeSet, MemoryCommitSet, MemoryPath, MemoryScope};
    use paigasus_agent_host_core::ports::{MemoryApplyError, MemoryStore, RepositoryError};
    use paigasus_agent_host_core::render;
    use paigasus_agent_host_core::retry::RetryPolicy;
    use paigasus_agent_host_core::run::{CommitError, Committed as StoredCommit, LeaseToken, RunClass, RunUsage, SessionRow, ThreadGuard, UNENCODABLE_PREFIX};
    use paigasus_observability::names;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
    use paigasus_agent_host_core::ports::PrincipalCheckError;

    use super::{LeaseEnd, PRINCIPAL_NOT_ALLOWED, RunWorker, THREAD_MISMATCH, WorkerPorts, WorkerSettings};
    use crate::adapters::helikon::session::compacted_row;
    use crate::application::lease_keeper::KeeperTiming;
    use crate::application::worker::breaker::{FaultKey, HostFaultSettings};
    use crate::application::worker::ports::{ApprovalFacts, ApprovalFactsSource, FaultScope, RunApprovals, RunEnd, RunLimits, RunOutput, SummaryEnd};
    use crate::application::worker::test_fakes::{
        CommitterCall, Counters, FakeCapabilities, FakeClaims, FakeCommitter, FakeLeases, FakePrincipalCheck, FakeResolutions, FakeResolver, FakeRunner, FakeSandbox, FakeScreen, FakeSessionReader,
        FakeSummarizer, TestMemoryStore, counter, empty_tail, gauges, resolved_agent,
    };

    const NONCE: &str = "N1";

    fn nonce() -> String {
        NONCE.to_owned()
    }

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn inbox() -> InboxId {
        InboxId::new(u(1), u(2))
    }

    fn agent() -> AgentId {
        AgentId::new(u(1), u(5))
    }

    fn principal() -> PrincipalId {
        PrincipalId::from_uuid(u(6))
    }

    fn scope() -> MemoryScope {
        MemoryScope::new(agent(), principal())
    }

    fn event(n: u128) -> InboxEvent {
        InboxEvent {
            id: EventId::from_uuid(u(100 + n)),
            inbox: inbox(),
            source: "urn:test".into(),
            ce_id: n.to_string(),
            ce_type: format!("agents.e{n}"),
            thread: None,
            received_at: jiff::Timestamp::UNIX_EPOCH,
            status: EventStatus::Pending,
            attempts: 1,
            not_before: jiff::Timestamp::UNIX_EPOCH,
            claimed_run: None,
            envelope: json!({}),
            data: json!({"n": n as u64}),
        }
    }

    fn claim(n: u128, events: Vec<InboxEvent>) -> Claim {
        Claim {
            run: RunId::new(u(1), u(200 + n)),
            thread: ThreadId::from_uuid(u(300)),
            lease_token: LeaseToken(1),
            fresh_thread: true,
            events,
        }
    }

    fn two_events() -> Claim {
        claim(1, vec![event(1), event(2)])
    }

    fn settings(max_runs_per_lease: u32) -> WorkerSettings {
        WorkerSettings {
            timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
            outbox_max_messages_per_run: 5,
            claim: ClaimConfig {
                batch_limit: 20,
                max_attempts: 5,
                thread_ttl: Duration::from_secs(86400),
            },
            timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
            limits: RunLimits {
                max_turns: 16,
                timeout: Duration::from_secs(300),
            },
            retry: RetryPolicy {
                base: Duration::from_secs(30),
                max: Duration::from_secs(1800),
            },
            max_runs_per_lease,
            caps: MemoryCaps::default(),
            host_fault: HostFaultSettings {
                pause_after: 3,
                pause: Duration::from_secs(30),
            },
        }
    }

    fn completed() -> RunEnd {
        RunEnd::Completed {
            output: "done".into(),
            usage: RunUsage::default(),
        }
    }

    fn session_row() -> SessionRow {
        SessionRow {
            kind: "assistant_message".into(),
            payload: json!({"text": "done"}),
        }
    }

    /// One test setup: the fakes and the worker over them.
    struct Rig {
        leases: Arc<FakeLeases>,
        committer: Arc<FakeCommitter>,
        runner: Arc<FakeRunner>,
        memory: Arc<TestMemoryStore>,
        principals: Arc<FakePrincipalCheck>,
        sessions: Arc<FakeSessionReader>,
        resolutions: Arc<FakeResolutions>,
        worker: RunWorker,
    }

    struct Parts {
        heartbeat: Result<(), HeartbeatError>,
        claims: Vec<Claim>,
        committer: FakeCommitter,
        resolver: Result<paigasus_agent_host_core::agent::ResolvedAgent, RepositoryError>,
        screen: FakeScreen,
        runner: FakeRunner,
        memory: TestMemoryStore,
        principals: FakePrincipalCheck,
        max_runs_per_lease: u32,
        /// The resolver read hangs and never returns.
        resolver_blocks: bool,
        caps: MemoryCaps,
        /// The model limits. With limits and a last call usage, a full commit starts a compaction.
        limits: Option<paigasus_agent_host_core::context::ModelLimits>,
        /// `[approvals]` of the worker. `None`: not configured.
        approvals: Option<RunApprovals>,
        resolutions: FakeResolutions,
        faults: Arc<dyn paigasus_agent_host_core::fault::FaultPoint>,
        /// The sandbox port. `None`: no `[sandbox]`.
        sandbox: Option<Arc<FakeSandbox>>,
        /// The keeper timing. `None`: the timing of `settings`.
        timing: Option<KeeperTiming>,
    }

    impl Default for Parts {
        fn default() -> Self {
            Self {
                heartbeat: Ok(()),
                claims: vec![two_events()],
                committer: FakeCommitter::default(),
                resolver: Ok(resolved_agent(agent(), principal())),
                screen: FakeScreen::default(),
                runner: FakeRunner::ending(completed()),
                memory: TestMemoryStore::default(),
                principals: FakePrincipalCheck::member(),
                max_runs_per_lease: 8,
                resolver_blocks: false,
                caps: MemoryCaps::default(),
                limits: None,
                approvals: None,
                resolutions: FakeResolutions::default(),
                faults: Arc::new(NoFaults),
                sandbox: None,
                timing: None,
            }
        }
    }

    fn rig(parts: Parts) -> Rig {
        let leases = Arc::new(FakeLeases::new(parts.heartbeat));
        let committer = Arc::new(parts.committer);
        let runner = Arc::new(parts.runner);
        let memory = Arc::new(parts.memory);
        let principals = Arc::new(parts.principals);
        let sessions = Arc::new(FakeSessionReader::new(ThreadGuard::default(), empty_tail()));
        let resolutions = Arc::new(parts.resolutions);
        let mut resolver = FakeResolver::new(parts.resolver);
        resolver.blocks = parts.resolver_blocks;
        let ports = WorkerPorts {
            timers: None,
            approvals: parts.approvals,
            ids: std::sync::Arc::new(paigasus_agent_host_core::timer::fake::SeqIds::default()),
            leases: leases.clone(),
            claims: Arc::new(FakeClaims::new(parts.claims)),
            committer: committer.clone(),
            resolver: Arc::new(resolver),
            screen: Arc::new(parts.screen),
            runner: runner.clone(),
            memory: memory.clone(),
            faults: parts.faults,
            nonce,
            sessions: sessions.clone(),
            resolutions: resolutions.clone(),
            summarizer: Arc::new(FakeSummarizer::new(vec![SummaryEnd::Failed { error: "not used".into() }])),
            capabilities: Arc::new(FakeCapabilities(parts.limits)),
            compacted_row,
            principals: principals.clone(),
            sandbox: parts.sandbox.map(|s| s as Arc<dyn crate::application::sandbox::SandboxProvider>),
        };
        let base = settings(parts.max_runs_per_lease);
        Rig {
            principals,
            sessions,
            resolutions,
            leases,
            committer,
            runner,
            memory,
            worker: RunWorker::new(
                ports,
                WorkerSettings {
                    caps: parts.caps,
                    timing: parts.timing.unwrap_or(base.timing),
                    ..base
                },
            ),
        }
    }

    fn handle() -> LeaseHandle {
        LeaseHandle::new(inbox(), LeaseToken(1), "w".into())
    }

    impl Rig {
        async fn serve(&self) -> LeaseEnd {
            self.worker.serve(handle(), &CancellationToken::new()).await
        }
    }

    /// A join of `serve` with a test step, bounded in (paused) time, so that a wrong worker fails
    /// the test and does not hang it.
    async fn bounded<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(3600), f)
            .await
            .expect("serve and the test step end within one hour of test time")
    }

    async fn seed(store: &TestMemoryStore, path: &str, content: &str) {
        let mut changes = MemoryChangeSet::new();
        changes.record(MemoryChange::Put {
            path: MemoryPath::parse(path).expect("path"),
            content: content.into(),
            expected: Expected::Absent,
        });
        store.apply(&MemoryCommitSet::new(scope(), changes), &MemoryCaps::default()).await.expect("seed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_commits_with_session_and_memory() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::new(RunOutput {
            end: completed(),
            session: vec![session_row()],
            last_call_usage: None,
            usage: None,
            overhead_tokens: 0,
        });
        runner.write = Some(("/tasks/t1.md", "step 1 done"));
        let r = rig(Parts { runner, ..Parts::default() });
        seed(&r.memory, "/instructions.md", "be kind").await;

        assert_eq!(r.serve().await, LeaseEnd::Released);

        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1, "{:?}", r.committer.calls());
        let record = &commits[0];
        assert_eq!(
            record.class,
            RunClass::Completed {
                output: Some("done".into()),
                usage: RunUsage::default()
            }
        );
        assert_eq!(record.session, vec![session_row()]);
        assert_eq!(record.memory.scope, scope());
        assert_eq!(record.memory.changes.len(), 1, "the memory write of the run is in the commit");
        assert_eq!(record.passed, vec![event(1).id, event(2).id]);
        assert_eq!(record.nonce, NONCE);
        assert_eq!(record.run, two_events().run);
        assert!(!record.close_thread);
        assert!(r.committer.back_offs().is_empty());
        let turn = &r.runner.turns()[0];
        assert!(turn.memory.as_deref().is_some_and(|m| m.starts_with("<memory-N1") && m.contains("be kind")), "{turn:?}");
        assert_eq!(turn.events, render::events::events(&[event(1), event(2)], NONCE));
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "completed"))), 1);
        assert_eq!(r.leases.releases(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_with_no_memory_file_has_no_memory_part() {
        let r = rig(Parts::default());
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.turns()[0].memory, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flagged_event_goes_dead_and_the_rest_runs() {
        let screen = FakeScreen {
            flag: HashSet::from([event(1).id]),
            fail: false,
            ..FakeScreen::default()
        };
        let r = rig(Parts { screen, ..Parts::default() });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let outs = r.committer.screen_outs();
        assert_eq!(outs.len(), 1);
        assert!(!outs[0].all);
        assert_eq!(outs[0].flagged.iter().map(|f| f.event).collect::<Vec<_>>(), vec![event(1).id]);
        assert_eq!(outs[0].flagged[0].detector, "pii");
        assert_eq!(r.runner.turns()[0].events, render::events::events(&[event(2)], NONCE));
        assert_eq!(r.committer.commits()[0].passed, vec![event(2).id]);
    }

    #[tokio::test(start_paused = true)]
    async fn all_flagged_makes_no_model_call() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let screen = FakeScreen {
            flag: HashSet::from([event(1).id, event(2).id]),
            fail: false,
            ..FakeScreen::default()
        };
        let r = rig(Parts {
            screen,
            claims: vec![two_events(), claim(2, vec![event(3)])],
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let outs = r.committer.screen_outs();
        assert_eq!(outs.len(), 1);
        assert!(outs[0].all);
        assert_eq!(r.runner.calls(), 1, "only the next claim runs");
        assert_eq!(r.runner.turns()[0].events, render::events::events(&[event(3)], NONCE));
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "screened"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_screen_error_backs_off_every_claimed_event() {
        let r = rig(Parts {
            screen: FakeScreen { fail: true, ..FakeScreen::default() },
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].retry.iter().map(|d| d.event).collect::<Vec<_>>(), vec![event(1).id, event(2).id]);
        assert_eq!(backs[0].error, "screen error: the detector is down");
        assert_eq!(r.runner.calls(), 0);
        assert!(r.committer.commits().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_resolver_error_is_transient() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            resolver: Err(RepositoryError::NotFound),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].retry.len(), 2);
        assert_eq!(backs[0].error, "not found");
        assert_eq!(r.runner.calls(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "transient"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_memory_store_error_at_run_start_is_transient() {
        let screen = FakeScreen {
            flag: HashSet::from([event(1).id]),
            fail: false,
            ..FakeScreen::default()
        };
        let r = rig(Parts {
            screen,
            memory: TestMemoryStore {
                get_fails: true,
                ..TestMemoryStore::default()
            },
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].retry.iter().map(|d| d.event).collect::<Vec<_>>(), vec![event(2).id], "only the passed event backs off");
        assert!(backs[0].error.contains("connection reset"), "{}", backs[0].error);
        assert_eq!(r.runner.calls(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_deterministic_end_commits_memory_and_drops_the_session() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::new(RunOutput {
            end: RunEnd::Deterministic {
                error: "max turns (16) exceeded".into(),
                close_thread: false,
            },
            session: vec![session_row()],
            last_call_usage: None,
            usage: None,
            overhead_tokens: 0,
        });
        runner.write = Some(("/tasks/t1.md", "progress"));
        let r = rig(Parts { runner, ..Parts::default() });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1);
        let RunClass::Deterministic { error, retry, .. } = &commits[0].class else {
            panic!("expected a deterministic class, got {:?}", commits[0].class);
        };
        assert_eq!(error, "max turns (16) exceeded");
        assert_eq!(retry.iter().map(|d| d.event).collect::<Vec<_>>(), vec![event(1).id, event(2).id]);
        // attempts 1: 30 s with a jitter in [0.8, 1.2].
        assert!(retry.iter().all(|d| d.delay >= Duration::from_secs(24) && d.delay <= Duration::from_secs(36)), "{retry:?}");
        assert!(commits[0].session.is_empty());
        assert_eq!(commits[0].memory.changes.len(), 1);
        assert!(!commits[0].close_thread);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "deterministic"))), 1);
    }

    async fn denied_run(standing: Result<PrincipalStanding, PrincipalCheckError>, get_fails: bool) -> Rig {
        let r = rig(Parts {
            principals: FakePrincipalCheck::answering(standing),
            memory: TestMemoryStore {
                get_fails,
                ..TestMemoryStore::default()
            },
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        r
    }

    /// The run ended deterministic with the principal reason, for the events `passed` only.
    fn assert_principal_denied_for(r: &Rig, passed: &[Uuid]) {
        assert_eq!(r.runner.calls(), 0, "no model call");
        assert_eq!(r.principals.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1);
        let want = passed.iter().map(|n| EventId::from_uuid(*n)).collect::<Vec<_>>();
        assert_eq!(commits[0].passed, want, "the run commit names the passed events");
        match &commits[0].class {
            RunClass::Deterministic { error, retry, .. } => {
                assert_eq!(error, PRINCIPAL_NOT_ALLOWED);
                assert_eq!(retry.iter().map(|d| d.event).collect::<Vec<_>>(), want, "the back-off targets are the passed events");
            }
            other => panic!("expected a deterministic end, got {other:?}"),
        }
        assert!(!commits[0].close_thread);
        assert!(commits[0].session.is_empty());
        assert!(commits[0].memory.is_empty(), "no memory change");
    }

    fn assert_principal_denied(r: &Rig) {
        assert_principal_denied_for(r, &[u(101), u(102)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flagged_event_keeps_its_own_end_when_the_principal_is_denied() {
        let r = rig(Parts {
            screen: FakeScreen {
                flag: HashSet::from([EventId::from_uuid(u(101))]),
                ..FakeScreen::default()
            },
            principals: FakePrincipalCheck::answering(Ok(PrincipalStanding {
                in_org: true,
                active: false,
                kind: PrincipalKind::User,
            })),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        // The flagged event went out through the screen path. The denied end covers the other one.
        let outs = r.committer.screen_outs();
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].flagged.iter().map(|f| f.event).collect::<Vec<_>>(), vec![EventId::from_uuid(u(101))]);
        assert!(!outs[0].all);
        assert_principal_denied_for(&r, &[u(102)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_principal_outside_the_org_ends_the_run_with_no_model_call() {
        let r = denied_run(
            Ok(PrincipalStanding {
                in_org: false,
                active: false,
                kind: PrincipalKind::User,
            }),
            false,
        )
        .await;
        assert_principal_denied(&r);
        // The check names the INBOX principal and the org of the agent.
        assert_eq!(*r.principals.seen.lock().unwrap(), vec![(principal(), u(1))]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_in_org_flag_alone_is_not_enough() {
        let r = denied_run(
            Ok(PrincipalStanding {
                in_org: false,
                active: true,
                kind: PrincipalKind::User,
            }),
            false,
        )
        .await;
        assert_principal_denied(&r);
    }

    #[tokio::test(start_paused = true)]
    async fn an_inactive_principal_ends_the_run_with_no_model_call() {
        let r = denied_run(
            Ok(PrincipalStanding {
                in_org: true,
                active: false,
                kind: PrincipalKind::User,
            }),
            false,
        )
        .await;
        assert_principal_denied(&r);
    }

    #[tokio::test(start_paused = true)]
    async fn an_iam_error_at_run_start_is_transient() {
        let r = rig(Parts {
            principals: FakePrincipalCheck::answering(Err(PrincipalCheckError("iam down".into()))),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 0);
        assert!(r.committer.commits().is_empty(), "no run commit: the error is not a pass and not a deterministic end");
        let back_offs = r.committer.back_offs();
        assert_eq!(back_offs.len(), 1);
        assert_eq!(
            back_offs[0].retry.iter().map(|d| d.event).collect::<Vec<_>>(),
            vec![EventId::from_uuid(u(101)), EventId::from_uuid(u(102))],
            "the back-off targets are the passed events"
        );
    }

    /// The store facts of the deferral preconditions, or an error. It counts the reads.
    struct FakeFacts {
        answer: Result<ApprovalFacts, String>,
        reads: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ApprovalFactsSource for FakeFacts {
        async fn read(&self, _inbox: &InboxId, _thread: ThreadId) -> Result<ApprovalFacts, String> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.answer.clone()
        }
    }

    fn approvals_with(answer: Result<ApprovalFacts, String>, max_open: u32) -> (RunApprovals, Arc<FakeFacts>) {
        let facts = Arc::new(FakeFacts {
            answer,
            reads: std::sync::atomic::AtomicUsize::new(0),
        });
        (
            RunApprovals {
                max_open_per_inbox: max_open,
                facts: facts.clone(),
            },
            facts,
        )
    }

    /// One tool call for a gate test, with the arguments `args`.
    fn gate_call(args: serde_json::Value) -> paigasus_agent_host_core::permission::ToolCall {
        paigasus_agent_host_core::permission::ToolCall {
            agent: agent(),
            principal: principal(),
            run: RunId::new(u(1), u(2)),
            thread: ThreadId::from_uuid(u(3)),
            turn: 1,
            call_index: 0,
            tool: "send_email".to_owned(),
            tier: None,
            args,
            schema: None,
            messages: Arc::new(paigasus_agent_host_core::permission::ScreenMessages {
                instructions: String::new(),
                first_user: String::new(),
                latest_user: String::new(),
            }),
        }
    }

    fn deny_code(verdict: &paigasus_agent_host_core::permission::GateVerdict) -> &'static str {
        match verdict {
            paigasus_agent_host_core::permission::GateVerdict::Deny { code, .. } => code,
            paigasus_agent_host_core::permission::GateVerdict::Defer { .. } => "defer",
            paigasus_agent_host_core::permission::GateVerdict::Approved { .. } => "approved",
        }
    }

    /// With `[approvals]`, the gate of the run holds the run-start inputs: the kind of the
    /// principal check, the channel of the resolver, the open count and the limit.
    #[tokio::test(start_paused = true)]
    async fn the_run_gets_a_gate_with_the_run_start_inputs() {
        use paigasus_agent_host_core::permission::{DeferGate, code};
        let gate_for = |kind: PrincipalKind, channel: bool, open: u32| {
            let (approvals, facts) = approvals_with(
                Ok(ApprovalFacts {
                    open,
                    unknown_pairs: Default::default(),
                }),
                2,
            );
            let mut resolved = resolved_agent(agent(), principal());
            resolved.has_delivery_channel = channel;
            let r = rig(Parts {
                principals: FakePrincipalCheck::answering(Ok(PrincipalStanding { in_org: true, active: true, kind })),
                resolver: Ok(resolved),
                approvals: Some(approvals),
                ..Parts::default()
            });
            (r, facts)
        };
        let args = serde_json::json!({"to": "a"});
        for (kind, channel, open, want) in [
            (PrincipalKind::User, true, 0, "defer"),
            (PrincipalKind::ServiceAccount, true, 0, code::APPROVAL_NO_APPROVER),
            (PrincipalKind::User, false, 0, code::APPROVAL_NO_CHANNEL),
            (PrincipalKind::User, true, 2, code::APPROVAL_LIMIT),
        ] {
            let (r, facts) = gate_for(kind, channel, open);
            assert_eq!(r.serve().await, LeaseEnd::Released);
            assert_eq!(facts.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
            let gates = r.runner.gates();
            assert_eq!(gates.len(), 1);
            assert!(gates[0].deferral_on());
            assert_eq!(deny_code(&gates[0].gate(&gate_call(args.clone()))), want, "{kind:?} {channel} {open}");
        }
    }

    /// With no `[approvals]`, the worker reads no store fact, and the gate of the run never
    /// defers.
    #[tokio::test(start_paused = true)]
    async fn without_approvals_the_gate_is_off() {
        use paigasus_agent_host_core::permission::{DeferGate, code};
        let r = rig(Parts::default());
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let gates = r.runner.gates();
        assert_eq!(gates.len(), 1);
        assert!(!gates[0].deferral_on());
        assert_eq!(deny_code(&gates[0].gate(&gate_call(serde_json::json!({})))), code::APPROVAL_NEEDED);
    }

    /// A failed read of the store facts is transient: no model call, a back-off of the events.
    #[tokio::test(start_paused = true)]
    async fn a_failed_facts_read_is_transient() {
        let (approvals, facts) = approvals_with(Err("the database is down".into()), 20);
        let r = rig(Parts {
            approvals: Some(approvals),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(facts.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(r.runner.calls(), 0, "no model call");
        assert!(r.committer.commits().is_empty());
        let back_offs = r.committer.back_offs();
        assert_eq!(back_offs.len(), 1);
        assert_eq!(back_offs[0].error, "the database is down");
    }

    #[tokio::test(start_paused = true)]
    async fn the_check_runs_before_the_memory_read() {
        let r = denied_run(
            Ok(PrincipalStanding {
                in_org: true,
                active: false,
                kind: PrincipalKind::User,
            }),
            false,
        )
        .await;
        assert_eq!(r.memory.gets.load(std::sync::atomic::Ordering::SeqCst), 0);
        // With a failing memory store, a denied principal still ends deterministic, not transient.
        let r = denied_run(
            Ok(PrincipalStanding {
                in_org: false,
                active: false,
                kind: PrincipalKind::User,
            }),
            true,
        )
        .await;
        assert_principal_denied(&r);
    }

    #[tokio::test(start_paused = true)]
    async fn an_active_member_runs_and_reads_memory() {
        let r = rig(Parts::default());
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 1);
        assert!(r.memory.gets.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    #[tokio::test(start_paused = true)]
    async fn context_length_closes_the_thread() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::Deterministic {
                error: "the context length is exceeded".into(),
                close_thread: true,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert!(r.committer.commits()[0].close_thread);
    }

    #[tokio::test(start_paused = true)]
    async fn a_transient_end_backs_off_with_retry_after() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::Transient {
                error: "rate limited".into(),
                retry_after: Some(Duration::from_secs(600)),
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].error, "rate limited");
        assert_eq!(backs[0].retry.len(), 2);
        assert!(backs[0].retry.iter().all(|d| d.delay == Duration::from_secs(600)), "{:?}", backs[0].retry);
        assert!(r.committer.commits().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_backs_off_with_a_refund_and_counts_host_fault() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "the gateway link failed".into(),
                retry_after: Some(Duration::from_secs(60)),
                scope: FaultScope::Host,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let faults = r.committer.host_faults();
        assert_eq!(faults.len(), 1, "{:?}", r.committer.calls());
        assert!(r.committer.back_offs().is_empty());
        assert!(r.committer.commits().is_empty());
        assert_eq!(faults[0].error, "the gateway link failed");
        assert_eq!(faults[0].retry.len(), 2);
        assert!(faults[0].retry.iter().all(|d| d.delay >= Duration::from_secs(60)), "{:?}", faults[0].retry);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "host_fault"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_delay_keeps_a_retry_after_above_the_retry_cap() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "x".into(),
                retry_after: Some(Duration::from_secs(3600)),
                scope: FaultScope::Host,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let faults = r.committer.host_faults();
        assert_eq!(faults.len(), 1);
        assert!(faults[0].retry.iter().all(|d| d.delay == Duration::from_secs(3600)), "{:?}", faults[0].retry);
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_delay_never_passes_the_cap() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "x".into(),
                retry_after: Some(Duration::from_secs(30 * 86_400)),
                scope: FaultScope::Host,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let faults = r.committer.host_faults();
        assert_eq!(faults.len(), 1);
        assert!(!faults[0].retry.is_empty());
        assert!(faults[0].retry.iter().all(|d| d.delay == Duration::from_secs(86_400)), "{:?}", faults[0].retry);
    }

    /// Ruling F2: a run that took its claim before the pause began does not double the pause, even
    /// when it reaches the runner after the pause began.
    #[tokio::test(start_paused = true)]
    async fn a_run_claimed_before_the_pause_does_not_double_it() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "x".into(),
                retry_after: None,
                scope: FaultScope::Host,
            }),
            memory: TestMemoryStore {
                get_delay: Duration::from_secs(2),
                ..TestMemoryStore::default()
            },
            ..Parts::default()
        });
        let begin_pause = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = tokio::time::Instant::now();
            for _ in 0..3 {
                r.worker.breaker.record_host_fault(FaultKey::Host, now, now);
            }
        };
        let (end, ()) = bounded(async { tokio::join!(r.serve(), begin_pause) }).await;
        assert_eq!(end, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 1);
        let left = r.worker.pause_left().expect("the pause runs");
        assert!(left <= Duration::from_secs(30), "the late fault doubled the pause: {left:?}");
    }

    /// Three model faults on `model`, so that its pause of 30 s runs from now.
    fn pause_model(r: &Rig, model: &str) {
        let now = tokio::time::Instant::now();
        for _ in 0..3 {
            r.worker.breaker.record_host_fault(FaultKey::Model(model), now, now);
        }
    }

    fn model_fault() -> RunEnd {
        RunEnd::HostFault {
            error: "the gateway does not know the model".into(),
            retry_after: None,
            scope: FaultScope::Model,
        }
    }

    /// Spec D16: an event for a paused model goes back with no run and no model call. The
    /// give-back is not a fault, so the pause does not grow.
    #[tokio::test(start_paused = true)]
    async fn a_paused_model_gives_its_events_back_without_a_run() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts::default());
        // Four faults: a pause of 60 s. That is longer than any retry delay of the rig (30 s with
        // a jitter of 0.8 to 1.2, so at most 36 s), so only the rest of the pause can make the delay.
        let left = Duration::from_secs(60);
        let now = tokio::time::Instant::now();
        for _ in 0..4 {
            r.worker.breaker.record_host_fault(FaultKey::Model("scripted"), now, now);
        }
        assert_eq!(r.worker.breaker.model_pause_left("scripted", now), Some(left));
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 0, "no model call");
        let faults = r.committer.host_faults();
        assert_eq!(faults.len(), 1, "{:?}", r.committer.calls());
        assert!(r.committer.commits().is_empty() && r.committer.back_offs().is_empty());
        assert_eq!(faults[0].error, "the model pauses after host faults in a row; the attempt is given back");
        assert_eq!(faults[0].retry.len(), 2);
        assert!(faults[0].retry.iter().all(|d| d.delay >= left), "{:?}", faults[0].retry);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "host_fault"))), 1);
        assert_eq!(r.worker.pause_left(), None, "a model pause is not a host pause");
        let now = tokio::time::Instant::now();
        assert_eq!(r.worker.breaker.model_pause_left("scripted", now), Some(left), "the give-back did not double the pause");
    }

    #[tokio::test(start_paused = true)]
    async fn a_paused_model_does_not_stop_an_agent_on_another_model() {
        let r = rig(Parts::default());
        pause_model(&r, "other");
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 1);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1, "{:?}", r.committer.calls());
        assert!(matches!(commits[0].class, RunClass::Completed { .. }), "{:?}", commits[0].class);
        assert!(r.worker.breaker.model_pause_left("other", tokio::time::Instant::now()).is_some(), "the pause of the other model stays");
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_scoped_host_fault_pauses_only_its_model() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            claims: vec![claim(1, vec![event(1)]), claim(2, vec![event(2)]), claim(3, vec![event(3)])],
            runner: FakeRunner::ending(model_fault()),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 3);
        assert_eq!(r.worker.pause_left(), None);
        let now = tokio::time::Instant::now();
        assert_eq!(r.worker.breaker.model_pause_left("scripted", now), Some(Duration::from_secs(30)));
        let [host, models] = gauges(&recorder, [names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED, names::AGENT_HOST_WORKER_MODELS_PAUSED]);
        assert_eq!((host, models), (Some(0.0), Some(1.0)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_scoped_host_fault_still_pauses_the_pool() {
        let r = rig(Parts {
            claims: vec![claim(1, vec![event(1)]), claim(2, vec![event(2)]), claim(3, vec![event(3)])],
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "the gateway link failed".into(),
                retry_after: None,
                scope: FaultScope::Host,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 3);
        assert_eq!(r.worker.pause_left(), Some(Duration::from_secs(30)));
        assert_eq!(r.worker.breaker.model_pause_left("scripted", tokio::time::Instant::now()), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_ends_the_pause_of_its_model() {
        let r = rig(Parts::default());
        pause_model(&r, "scripted");
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 1, "the probe run after the pause");
        // The key stays with the start of its last pause (spec § 5.4.3), and its count is 0.
        assert_eq!(r.worker.breaker.model_keys(), 1);
        let now = tokio::time::Instant::now();
        assert_eq!(r.worker.breaker.model_pause_left("scripted", now), None);
        for _ in 0..2 {
            assert_eq!(r.worker.breaker.record_host_fault(FaultKey::Model("scripted"), now, now), None, "the count went to 0");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_host_fault_drops_the_lease() {
        let mut committer = FakeCommitter::default();
        committer.host_fault_result = Some(Err(CommitError::Store("x".into())));
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "x".into(),
                retry_after: None,
                scope: FaultScope::Host,
            }),
            committer,
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        assert_eq!(r.committer.host_faults().len(), 1);
    }

    /// The give-back of a paused model drops the lease when its back-off fails, as a host fault
    /// does.
    #[tokio::test(start_paused = true)]
    async fn a_failed_give_back_of_a_paused_model_drops_the_lease() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut committer = FakeCommitter::default();
        committer.host_fault_result = Some(Err(CommitError::Store("x".into())));
        let r = rig(Parts { committer, ..Parts::default() });
        pause_model(&r, "scripted");
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        assert_eq!(r.runner.calls(), 0, "no model call");
        assert_eq!(r.committer.host_faults().len(), 1);
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(
            counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "host_fault"))),
            0,
            "a failed give-back is no host_fault run"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_memory_rejection_backs_off_with_no_path_in_the_error() {
        let path = MemoryPath::parse("/people/secret-name.md").expect("path");
        let r = rig(Parts {
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::MemoryRejected(MemoryApplyError::Conflict { path }))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].error, "memory refused: memory conflict");
        assert_eq!(backs[0].retry.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unencodable_completed_commit_becomes_a_failure_commit() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::new(RunOutput {
            end: completed(),
            session: vec![session_row()],
            last_call_usage: None,
            usage: None,
            overhead_tokens: 0,
        });
        runner.write = Some(("/tasks/t1.md", "progress"));
        let r = rig(Parts {
            runner,
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::Store(format!("{UNENCODABLE_PREFIX}22P05")))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 2, "{:?}", r.committer.calls());
        let RunClass::Deterministic { error, retry, .. } = &commits[1].class else {
            panic!("expected a deterministic second commit, got {:?}", commits[1].class);
        };
        assert!(error.contains(UNENCODABLE_PREFIX), "{error}");
        assert_eq!(retry.len(), 2);
        assert!(commits[1].session.is_empty());
        // F6: the failure commit keeps the memory changes of the run.
        assert_eq!(commits[1].memory, commits[0].memory);
        assert_eq!(commits[1].memory.changes.len(), 1);
        assert!(r.committer.back_offs().is_empty());
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "deterministic"))), 1);
    }

    fn deferred_end(ids: &[&str]) -> RunEnd {
        RunEnd::Deferred {
            output: "waiting".into(),
            calls: ids
                .iter()
                .map(|id| paigasus_helikon::core::PendingToolCall::new(*id, format!("call_{id}"), "send_mail", json!({"key": "[REDACTED]"}), "the prompt", vec![]))
                .collect(),
            usage: run_usage(),
        }
    }

    fn tool_deferred_row(id: &str, raw: serde_json::Value) -> SessionRow {
        let call = paigasus_helikon::core::PendingToolCall::new(id, format!("call_{id}"), "send_mail", raw, "the prompt", vec![]);
        crate::adapters::helikon::session::to_session_row(&paigasus_helikon::core::SessionEvent::tool_deferred(&call)).expect("row")
    }

    #[tokio::test(start_paused = true)]
    async fn a_deferred_run_commits_its_calls_with_the_hash_of_the_raw_args() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let row = tool_deferred_row("d1", json!({"key": "secret"}));
        let r = rig(Parts {
            runner: FakeRunner::new(RunOutput {
                end: deferred_end(&["d1"]),
                session: vec![row.clone()],
                last_call_usage: None,
                usage: None,
                overhead_tokens: 0,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1, "{:?}", r.committer.calls());
        let RunClass::Deferred { output, usage, calls } = &commits[0].class else {
            panic!("expected a deferred commit, got {:?}", commits[0].class);
        };
        assert_eq!(output.as_deref(), Some("waiting"));
        assert_eq!(*usage, run_usage());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].args_hash, crate::adapters::approvals::hash::args_hash(&json!({"key": "secret"})));
        assert_eq!(calls[0].redacted_args, json!({"key": "[REDACTED]"}));
        assert_eq!(commits[0].session, vec![row]);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "deferred"))), 1);
    }

    /// An archived agent stops a deferred run: the run row says `stopped`, so the runs counter
    /// does too, and `deferred` stays at 0.
    #[tokio::test(start_paused = true)]
    async fn a_deferred_run_of_an_archived_agent_counts_as_stopped() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let row = tool_deferred_row("d1", json!({}));
        let r = rig(Parts {
            runner: FakeRunner::new(RunOutput {
                end: deferred_end(&["d1"]),
                session: vec![row],
                last_call_usage: None,
                usage: None,
                overhead_tokens: 0,
            }),
            committer: FakeCommitter::with_commit_results(vec![Ok(StoredCommit {
                run: RunId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
                done: Vec::new(),
                agent_archived: true,
            })]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let counts = Counters::take(&recorder);
        assert_eq!(counts.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "stopped"))), 1);
        assert_eq!(counts.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "deferred"))), 0);
    }

    /// A deferred thread has an open deferral, so its commit starts no compaction. A completed run
    /// with the same limits and usage does start one: it reads the guard of the thread.
    #[tokio::test(start_paused = true)]
    async fn a_deferred_commit_starts_no_compaction() {
        let limits = Some(paigasus_agent_host_core::context::ModelLimits {
            max_output_tokens: 1_000,
            context_window_tokens: 10_000,
        });
        let last = Some(RunUsage {
            input_tokens: 9_000,
            ..RunUsage::default()
        });
        let output = |end, session| RunOutput {
            end,
            session,
            last_call_usage: last,
            usage: None,
            overhead_tokens: 0,
        };
        let completed_rig = rig(Parts {
            runner: FakeRunner::new(output(completed(), vec![session_row()])),
            limits,
            ..Parts::default()
        });
        assert_eq!(completed_rig.serve().await, LeaseEnd::Released);
        assert_eq!(completed_rig.sessions.reads().0, 1, "the control: a completed run reads the guard");

        let deferred_rig = rig(Parts {
            runner: FakeRunner::new(output(deferred_end(&["d1"]), vec![tool_deferred_row("d1", json!({}))])),
            limits,
            ..Parts::default()
        });
        assert_eq!(deferred_rig.serve().await, LeaseEnd::Released);
        assert!(matches!(deferred_rig.committer.commits()[0].class, RunClass::Deferred { .. }));
        assert_eq!(deferred_rig.sessions.reads(), (0, 0), "no compaction after a deferred commit");
    }

    #[tokio::test(start_paused = true)]
    async fn a_deferred_call_with_no_tool_deferred_row_fails_the_run() {
        let r = rig(Parts {
            runner: FakeRunner::new(RunOutput {
                end: deferred_end(&["d1", "d2"]),
                session: vec![tool_deferred_row("d1", json!({}))],
                last_call_usage: None,
                usage: Some(run_usage()),
                overhead_tokens: 0,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1, "{:?}", r.committer.calls());
        let RunClass::Deterministic { error, retry, usage } = &commits[0].class else {
            panic!("expected a deterministic commit, got {:?}", commits[0].class);
        };
        assert_eq!(error, super::super::deferred::NO_DEFERRED_ROW);
        assert_eq!(retry.len(), 2);
        assert_eq!(*usage, Some(run_usage()));
        assert!(commits[0].session.is_empty(), "nothing defers");
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_deferred_commit_becomes_a_failure_commit() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            runner: FakeRunner::new(RunOutput {
                end: deferred_end(&["d1"]),
                session: vec![tool_deferred_row("d1", json!({}))],
                last_call_usage: None,
                usage: None,
                overhead_tokens: 0,
            }),
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::Refused("a deferred run needs [approvals]".into()))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 2, "{:?}", r.committer.calls());
        let RunClass::Deterministic { error, .. } = &commits[1].class else {
            panic!("expected a deterministic second commit, got {:?}", commits[1].class);
        };
        assert_eq!(error, "a deferred run needs [approvals]");
        assert!(commits[1].session.is_empty());
        assert!(r.committer.back_offs().is_empty());
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "deterministic"))), 1);
    }

    fn run_usage() -> RunUsage {
        RunUsage {
            input_tokens: 11,
            output_tokens: 5,
            ..Default::default()
        }
    }

    fn run_out(end: RunEnd, usage: Option<RunUsage>) -> FakeRunner {
        FakeRunner::new(RunOutput {
            end,
            session: Vec::new(),
            last_call_usage: None,
            usage,
            overhead_tokens: 0,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn a_deterministic_end_commits_the_run_usage() {
        let r = rig(Parts {
            runner: run_out(
                RunEnd::Deterministic {
                    error: "x".into(),
                    close_thread: false,
                },
                Some(run_usage()),
            ),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1);
        let RunClass::Deterministic { usage, .. } = &commits[0].class else {
            panic!("expected a deterministic commit, got {:?}", commits[0].class);
        };
        assert_eq!(*usage, Some(run_usage()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_transient_end_backs_off_with_the_run_usage() {
        let r = rig(Parts {
            runner: run_out(RunEnd::Transient { error: "x".into(), retry_after: None }, Some(run_usage())),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].usage, Some(run_usage()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_end_backs_off_with_the_run_usage() {
        let r = rig(Parts {
            runner: run_out(RunEnd::Cancelled, Some(run_usage())),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].usage, Some(run_usage()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_end_carries_the_run_usage() {
        let r = rig(Parts {
            runner: run_out(
                RunEnd::HostFault {
                    error: "x".into(),
                    retry_after: None,
                    scope: FaultScope::Host,
                },
                Some(run_usage()),
            ),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let faults = r.committer.host_faults();
        assert_eq!(faults.len(), 1);
        assert_eq!(faults[0].usage, Some(run_usage()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_with_a_rejected_memory_commit_keeps_its_usage() {
        let path = MemoryPath::parse("/people/secret-name.md").expect("path");
        let end = RunEnd::Completed {
            output: "done".into(),
            usage: run_usage(),
        };
        let r = rig(Parts {
            runner: run_out(end, None),
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::MemoryRejected(MemoryApplyError::Conflict { path }))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].usage, Some(run_usage()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_before_the_run_backs_off_without_usage() {
        let r = rig(Parts {
            resolver: Err(RepositoryError::NotFound),
            runner: run_out(completed(), Some(run_usage())),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].usage, None);
        assert_eq!(r.runner.calls(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_unencodable_fallback_keeps_the_end_usage() {
        let end = RunEnd::Completed {
            output: "done".into(),
            usage: run_usage(),
        };
        let r = rig(Parts {
            runner: run_out(end, None),
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::Store(format!("{UNENCODABLE_PREFIX}22P05")))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 2, "{:?}", r.committer.calls());
        let RunClass::Deterministic { usage, .. } = &commits[1].class else {
            panic!("expected a deterministic second commit, got {:?}", commits[1].class);
        };
        assert_eq!(*usage, Some(run_usage()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_unencodable_commit_is_transient() {
        let unencodable = || Err(CommitError::Store(format!("{UNENCODABLE_PREFIX}22021")));
        let r = rig(Parts {
            committer: FakeCommitter::with_commit_results(vec![unencodable(), unencodable()]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.committer.commits().len(), 2);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert!(backs[0].error.contains(UNENCODABLE_PREFIX), "{}", backs[0].error);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unencodable_deterministic_commit_is_transient() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::Deterministic {
                error: "x".into(),
                close_thread: false,
            }),
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::Store(format!("{UNENCODABLE_PREFIX}22P05")))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.committer.commits().len(), 1);
        assert_eq!(r.committer.back_offs().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_store_error_at_the_commit_is_transient() {
        let r = rig(Parts {
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::Store("connection reset".into()))]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].error, "store error: connection reset");
    }

    #[tokio::test(start_paused = true)]
    async fn outcome_unknown_drops_the_keeper() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::OutcomeUnknown)]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        assert_eq!(r.leases.releases(), 0);
        assert!(r.committer.back_offs().is_empty());
        assert_eq!(counter(&recorder, names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL, None), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_lost_commit_writes_nothing_more() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::LeaseLost)]),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        assert_eq!(r.committer.calls().len(), 1);
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_lease_after_the_run_writes_nothing() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::ending(RunEnd::Cancelled);
        runner.wait_for_cancel = true;
        let r = rig(Parts {
            heartbeat: Err(HeartbeatError::LeaseLost),
            runner,
            ..Parts::default()
        });
        assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
        assert_eq!(r.runner.calls(), 1);
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
    }

    /// runtime-tokio can end a cancelled run as `Completed`. A lost lease still writes nothing.
    #[tokio::test(start_paused = true)]
    async fn a_completed_run_with_a_lost_lease_writes_nothing() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::new(RunOutput {
            end: completed(),
            session: vec![session_row()],
            last_call_usage: None,
            usage: None,
            overhead_tokens: 0,
        });
        runner.wait_for_cancel = true;
        let r = rig(Parts {
            heartbeat: Err(HeartbeatError::LeaseLost),
            runner,
            ..Parts::default()
        });
        assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        // One snapshot for both reads: a snapshot resets every counter.
        let runs = Counters::take(&recorder);
        assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
        assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "completed"))), 0);
    }

    /// Review Focus 3 (F14): the lease is lost during the run start. The memory read sleeps past
    /// the local deadline, and the heartbeat at 10 s gives `LeaseLost`.
    #[tokio::test(start_paused = true)]
    async fn a_lease_lost_before_the_model_call_writes_nothing() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            heartbeat: Err(HeartbeatError::LeaseLost),
            memory: TestMemoryStore {
                get_delay: Duration::from_secs(25),
                ..TestMemoryStore::default()
            },
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        assert_eq!(r.runner.calls(), 0, "the model ran on a lost lease");
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
    }

    /// The lease is lost during the screen, which is not a guarded read. The check after the screen
    /// drops the lease and counts the run as `discarded`, as a guarded read does.
    #[tokio::test(start_paused = true)]
    async fn a_lease_lost_during_the_screen_counts_a_discarded_run() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            heartbeat: Err(HeartbeatError::LeaseLost),
            screen: FakeScreen {
                delay: Some(Duration::from_secs(25)),
                ..FakeScreen::default()
            },
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        assert_eq!(r.runner.calls(), 0, "the model ran on a lost lease");
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_shutdown_in_the_model_loop_refunds_the_attempt() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::ending(RunEnd::Cancelled);
        runner.wait_for_cancel = true;
        let r = rig(Parts { runner, ..Parts::default() });
        let shutdown = CancellationToken::new();
        let stop = async {
            while r.runner.calls() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            shutdown.cancel();
        };
        let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
        assert_eq!(end, LeaseEnd::Shutdown);
        assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 1);
    }

    /// runtime-tokio can end a cancelled run as `Transient`. A shutdown is still the shutdown
    /// path, with no back-off.
    #[tokio::test(start_paused = true)]
    async fn a_transient_end_after_a_shutdown_is_the_shutdown_path() {
        let mut runner = FakeRunner::ending(RunEnd::Transient {
            error: "the model call was cancelled".into(),
            retry_after: None,
        });
        runner.wait_for_cancel = true;
        let r = rig(Parts { runner, ..Parts::default() });
        let shutdown = CancellationToken::new();
        let stop = async {
            while r.runner.calls() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            shutdown.cancel();
        };
        let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
        assert_eq!(end, LeaseEnd::Shutdown);
        assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
    }

    /// A shutdown before the first claim takes no claim and sends no model request.
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_before_the_claim_claims_nothing() {
        let r = rig(Parts::default());
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        assert_eq!(bounded(r.worker.serve(handle(), &shutdown)).await, LeaseEnd::Shutdown);
        assert_eq!(r.runner.calls(), 0, "the model ran after the shutdown");
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        assert_eq!(r.leases.releases(), 1);
    }

    /// A shutdown during the run start (the memory read) sends no model request. The worker takes
    /// the shutdown path and refunds the attempt.
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_during_the_run_start_makes_no_model_call() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            memory: TestMemoryStore {
                get_delay: Duration::from_secs(2),
                ..TestMemoryStore::default()
            },
            ..Parts::default()
        });
        let shutdown = CancellationToken::new();
        let stop = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        };
        let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
        assert_eq!(end, LeaseEnd::Shutdown);
        assert_eq!(r.runner.calls(), 0, "the model ran after the shutdown");
        assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 1);
    }

    /// F6: the resolver read hangs (a lock wait). A shutdown stops the read, and the worker takes
    /// the shutdown path: it gives back the attempt and releases the lease.
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_during_a_hung_resolve_releases_and_refunds() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            resolver_blocks: true,
            ..Parts::default()
        });
        let shutdown = CancellationToken::new();
        let stop = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        };
        let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
        assert_eq!(end, LeaseEnd::Shutdown);
        assert_eq!(r.runner.calls(), 0, "the model ran after the shutdown");
        assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 1);
    }

    /// A shutdown during a hung principal check ends the run as interrupted: the lease is released,
    /// the attempt is given back, and no memory read and no model call happen. An interrupted check
    /// is never a pass.
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_during_a_hung_principal_check_releases_and_refunds() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            principals: FakePrincipalCheck::hung(),
            ..Parts::default()
        });
        let shutdown = CancellationToken::new();
        let stop = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        };
        let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
        assert_eq!(end, LeaseEnd::Shutdown);
        assert_eq!(r.principals.calls.load(std::sync::atomic::Ordering::SeqCst), 1, "the check started");
        assert_eq!(r.memory.gets.load(std::sync::atomic::Ordering::SeqCst), 0, "no memory read");
        assert_eq!(r.runner.calls(), 0, "no model call");
        assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 1);
    }

    /// A lease loss during a hung principal check drops the lease with no write, no memory read
    /// and no model call.
    #[tokio::test(start_paused = true)]
    async fn a_lease_loss_during_a_hung_principal_check_drops() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            heartbeat: Err(HeartbeatError::LeaseLost),
            principals: FakePrincipalCheck::hung(),
            ..Parts::default()
        });
        assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
        assert_eq!(r.memory.gets.load(std::sync::atomic::Ordering::SeqCst), 0, "no memory read");
        assert_eq!(r.runner.calls(), 0, "no model call on a lost lease");
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
    }

    /// F6: the memory read of the run start hangs. The heartbeat at 10 s finds the lease lost, the
    /// read stops, and the worker drops the lease with no write.
    #[tokio::test(start_paused = true)]
    async fn a_lease_loss_during_a_hung_run_start_read_drops() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            heartbeat: Err(HeartbeatError::LeaseLost),
            memory: TestMemoryStore {
                get_blocks: true,
                ..TestMemoryStore::default()
            },
            ..Parts::default()
        });
        assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
        assert_eq!(r.runner.calls(), 0, "the model ran on a lost lease");
        assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        assert_eq!(r.leases.releases(), 0);
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancel_with_no_shutdown_and_no_lost_lease_is_transient() {
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::Cancelled),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let backs = r.committer.back_offs();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].error, "the run was cancelled");
        assert_eq!(r.leases.releases(), 1);
    }

    /// Review Focus 1: a shutdown during the commit lets the commit finish, and the worker then
    /// releases the lease with a plain release.
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_during_the_commit_keeps_the_commit() {
        let r = rig(Parts {
            committer: FakeCommitter::gated(),
            claims: vec![two_events(), claim(2, vec![event(3)])],
            ..Parts::default()
        });
        let shutdown = CancellationToken::new();
        let stop = async {
            r.committer.entered.notified().await;
            shutdown.cancel();
            r.committer.open_gate();
        };
        let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
        assert_eq!(end, LeaseEnd::Released);
        assert_eq!(r.committer.commits().len(), 1, "{:?}", r.committer.calls());
        assert!(!r.committer.calls().contains(&CommitterCall::ReleaseAfterShutdown));
        assert_eq!(r.leases.releases(), 1);
        assert_eq!(r.runner.calls(), 1, "no claim after the shutdown");
    }

    #[tokio::test(start_paused = true)]
    async fn max_runs_per_lease_releases_the_lease() {
        let r = rig(Parts {
            claims: vec![claim(1, vec![event(1)]), claim(2, vec![event(2)]), claim(3, vec![event(3)])],
            max_runs_per_lease: 2,
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.committer.commits().len(), 2);
        assert_eq!(r.leases.releases(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_first_claim_is_nothing_to_claim() {
        let r = rig(Parts {
            claims: Vec::new(),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::NothingToClaim);
        assert_eq!(r.leases.releases(), 1);
        assert_eq!(r.runner.calls(), 0);
    }

    // ---- The outbox: messages and the recent.md line (Task 8) ----

    fn recent_path() -> MemoryPath {
        MemoryPath::parse("/messages/recent.md").expect("path")
    }

    /// A rig whose agent has a delivery channel, so `send_message` queues.
    fn channel_parts(runner: FakeRunner) -> Parts {
        let mut resolved = resolved_agent(agent(), principal());
        resolved.has_delivery_channel = true;
        Parts {
            runner,
            resolver: Ok(resolved),
            ..Parts::default()
        }
    }

    fn two_messages_runner() -> FakeRunner {
        let mut runner = FakeRunner::ending(completed());
        runner.messages = vec![(Some("first"), "body one"), (None, "body two")];
        runner
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_commits_its_messages_and_a_recent_line() {
        let r = rig(channel_parts(two_messages_runner()));
        seed(&r.memory, "/messages/recent.md", "- old").await;
        let version_at_start = r.memory.get(&scope(), &recent_path()).await.expect("get").expect("seeded").version;
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        let rec = &commits[0];
        assert_eq!(rec.outbox.len(), 2);
        let Some(MemoryChange::Put { content, expected, .. }) = rec.memory.changes.get(&recent_path()) else {
            panic!("expected a put of recent.md, got {:?}", rec.memory.changes);
        };
        assert!(content.starts_with("- ") && content.ends_with("- old"), "{content}");
        assert_eq!(content.lines().count(), 3);
        assert_eq!(*expected, Expected::Version(version_at_start));
    }

    #[tokio::test(start_paused = true)]
    async fn the_host_merges_on_top_of_the_agents_own_recent_change() {
        let mut runner = two_messages_runner();
        runner.write = Some(("/messages/recent.md", "- mine"));
        let r = rig(channel_parts(runner));
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        let rec = &commits[0];
        assert_eq!(rec.memory.changes.len(), 1);
        let Some(MemoryChange::Put { content, .. }) = rec.memory.changes.get(&recent_path()) else {
            panic!("expected a put of recent.md");
        };
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3, "{content}");
        assert_eq!(lines[2], "- mine");
        assert!(lines[0].contains("body two") && lines[1].contains("first"), "{content}");
    }

    /// The agent removes `recent.md`: the base is empty, and the old line goes.
    #[tokio::test(start_paused = true)]
    async fn an_agent_delete_of_recent_gives_an_empty_base() {
        let mut runner = two_messages_runner();
        runner.delete = Some("/messages/recent.md");
        let r = rig(channel_parts(runner));
        seed(&r.memory, "/messages/recent.md", "- old").await;
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        let Some(MemoryChange::Put { content, .. }) = commits[0].memory.changes.get(&recent_path()) else {
            panic!("expected a put of recent.md");
        };
        assert_eq!(content.lines().count(), 2, "{content}");
        assert!(!content.contains("- old"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_fallback_commit_writes_no_recent_line_and_no_message() {
        let mut runner = two_messages_runner();
        runner.write = Some(("/tasks/t1.md", "progress"));
        let mut parts = channel_parts(runner);
        parts.committer = FakeCommitter::with_commit_results(vec![Err(CommitError::Store(format!("{UNENCODABLE_PREFIX}22P05")))]);
        let r = rig(parts);
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let c = r.committer.commits();
        assert_eq!(c.len(), 2, "{:?}", r.committer.calls());
        assert_eq!(c[0].outbox.len(), 2);
        assert!(matches!(c[1].class, RunClass::Deterministic { .. }));
        assert!(c[1].outbox.is_empty());
        assert!(c[1].memory.changes.get(&recent_path()).is_none());
        assert_eq!(c[1].memory.changes.len(), 1, "the agent's own other write stays");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cap_failure_keeps_the_messages_and_skips_the_line() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let mut runner = FakeRunner::ending(completed());
        runner.messages = vec![(Some("first"), "body one")];
        let mut parts = channel_parts(runner);
        parts.caps = MemoryCaps {
            max_file_bytes: 10,
            ..MemoryCaps::default()
        };
        let r = rig(parts);
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits[0].outbox.len(), 1);
        assert!(commits[0].memory.changes.get(&recent_path()).is_none());
        let counters = Counters::take(&recorder);
        assert_eq!(counters.get(names::AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL, None), 1);
        assert_eq!(counters.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "completed"))), 1);
    }

    /// F17: a conflict on the host write is treated like a cap. This differs from spec §5.9.
    #[tokio::test(start_paused = true)]
    async fn a_conflict_on_the_host_write_keeps_the_messages_and_skips_the_line() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let drift = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut runner = two_messages_runner();
        runner.drift = Some(drift.clone());
        let mut parts = channel_parts(runner);
        parts.memory = TestMemoryStore {
            drift: Some(drift),
            ..TestMemoryStore::default()
        };
        let r = rig(parts);
        seed(&r.memory, "/messages/recent.md", "- old").await;
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1, "{:?}", r.committer.calls());
        assert_eq!(commits[0].outbox.len(), 2);
        assert!(commits[0].memory.changes.get(&recent_path()).is_none());
        let counters = Counters::take(&recorder);
        assert_eq!(counters.get(names::AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL, None), 1);
    }

    /// F17 review: a conflict on the host write drops the agent's own changes from the workspace.
    /// The commit must still hold them: the agent's own recent.md and a sibling file.
    #[tokio::test(start_paused = true)]
    async fn a_conflict_on_the_host_write_keeps_the_agents_own_changes() {
        let drift = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut runner = two_messages_runner();
        runner.write = Some(("/messages/recent.md", "- mine"));
        runner.also_write = Some(("/tasks/t1.md", "progress"));
        runner.drift = Some(drift.clone());
        let mut parts = channel_parts(runner);
        parts.memory = TestMemoryStore {
            drift: Some(drift),
            ..TestMemoryStore::default()
        };
        let r = rig(parts);
        seed(&r.memory, "/messages/recent.md", "- old").await;
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert_eq!(commits[0].outbox.len(), 2);
        let Some(MemoryChange::Put { content, .. }) = commits[0].memory.changes.get(&recent_path()) else {
            panic!("the agent's own recent.md change is gone: {:?}", commits[0].memory.changes);
        };
        assert_eq!(content, "- mine");
        assert_eq!(commits[0].memory.changes.len(), 2, "the sibling change stays");
    }

    #[tokio::test(start_paused = true)]
    async fn a_discarded_run_commits_nothing() {
        let mut runner = two_messages_runner();
        runner.wait_for_cancel = true;
        let mut parts = channel_parts(runner);
        parts.heartbeat = Err(HeartbeatError::LeaseLost);
        let r = rig(parts);
        assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
        assert!(r.committer.commits().is_empty(), "{:?}", r.committer.calls());
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_with_no_message_does_not_touch_recent() {
        let r = rig(channel_parts(FakeRunner::ending(completed())));
        seed(&r.memory, "/messages/recent.md", "- old").await;
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let commits = r.committer.commits();
        assert!(commits[0].outbox.is_empty());
        assert!(commits[0].memory.changes.get(&recent_path()).is_none());
    }

    /// The traces config of the span tests: one exporter `a` with the default root spans and
    /// content.
    fn trace_cfg() -> paigasus_telemetry::TracesConfig {
        paigasus_telemetry::testing::traces_config(&[("a", &paigasus_telemetry::DEFAULT_ROOT_SPANS, true)])
    }

    const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    fn the_run(spans: &[paigasus_telemetry::testing::FinishedSpan]) -> &paigasus_telemetry::testing::FinishedSpan {
        let runs: Vec<_> = spans.iter().filter(|s| s.name == "agent_host.run").collect();
        assert_eq!(runs.len(), 1, "{spans:?}");
        runs[0]
    }

    #[test]
    fn annotate_events_adds_one_event_per_inbox_event_and_links_valid_traceparents() {
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let mut valid = event(1);
        valid.envelope = json!({"traceparent": TRACEPARENT});
        let mut upper = event(2);
        upper.envelope = json!({"traceparent": TRACEPARENT.to_uppercase()});
        let mut number = event(3);
        number.envelope = json!({"traceparent": 42});
        let none = event(4);
        let events = vec![valid, upper, number, none];
        let c = claim(1, events.clone());
        let span = super::run_span(&c, &inbox(), 7);
        super::annotate_events(&span, &events);
        drop(span);

        let spans = cap.spans("a");
        let run = the_run(&spans);
        let seen: Vec<_> = run.events.iter().filter(|e| e.name == "cloudevents.event").collect();
        assert_eq!(seen.len(), 4, "{run:?}");
        for (e, n) in seen.iter().zip(1..=4u128) {
            assert_eq!(e.attributes["cloudevents.event_id"], n.to_string());
            assert_eq!(e.attributes["cloudevents.event_source"], "urn:test");
            assert_eq!(e.attributes["cloudevents.event_type"], format!("agents.e{n}"));
        }
        assert_eq!(run.links.len(), 1, "only the valid lowercase string gives a link: {run:?}");
        let link = &run.links[0];
        assert_eq!(link.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(link.span_id, "00f067aa0ba902b7");
        assert_eq!(link.attributes["cloudevents.event_id"], "1");
        assert_eq!(link.attributes["cloudevents.event_source"], "urn:test");
        assert_eq!(link.attributes["cloudevents.event_type"], "agents.e1");
        assert_eq!(run.attributes["paigasus.run.event_count"], "4");
        assert_eq!(run.attributes["paigasus.claim.duration_ms"], "7");
        assert_eq!(run.attributes["paigasus.run.id"], c.run.uuid().to_string());
        assert_eq!(run.attributes["paigasus.inbox.id"], inbox().uuid().to_string());
        assert_eq!(run.attributes["paigasus.thread.id"], c.thread.uuid().to_string());
        assert_eq!(run.parent_span_id, "0000000000000000");
    }

    /// A run that ends before the model call still holds both Langfuse ids on its root.
    #[tokio::test(start_paused = true)]
    async fn a_denied_run_holds_the_langfuse_ids() {
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let r = denied_run(
            Ok(PrincipalStanding {
                in_org: false,
                active: true,
                kind: PrincipalKind::User,
            }),
            false,
        )
        .await;
        assert_principal_denied(&r);
        let spans = cap.spans("a");
        let run = the_run(&spans);
        assert_eq!(run.attributes.get(paigasus_telemetry::USER_ID_KEY), Some(&principal().as_prn().canonical()), "{run:?}");
        assert_eq!(run.attributes.get(paigasus_telemetry::SESSION_ID_KEY), Some(&u(300).to_string()), "{run:?}");
    }

    #[test]
    fn the_run_class_sets_the_status() {
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let classes = ["transient", "deterministic", "host_fault", "discarded", "completed", "stopped", "screened", "shutdown"];
        for (n, class) in (1u128..).zip(classes) {
            let span = super::run_span(&claim(n, vec![event(1)]), &inbox(), 0);
            span.in_scope(|| super::count_run(class));
            drop(span);
        }
        let spans = cap.spans("a");
        assert_eq!(spans.len(), classes.len(), "{spans:?}");
        for (n, class) in (1u128..).zip(classes) {
            let run_id = RunId::new(u(1), u(200 + n)).uuid().to_string();
            let s = spans.iter().find(|s| s.attributes["paigasus.run.id"] == run_id).expect("the span of the class");
            assert_eq!(s.attributes["paigasus.run.class"], class, "{s:?}");
            let failed = matches!(class, "transient" | "deterministic" | "host_fault" | "discarded");
            assert_eq!(s.status_error, failed, "{class}: {s:?}");
            assert_eq!(s.status_description, if failed { class } else { "" }, "{class}");
        }
    }

    /// The run span of a run end that the worker does not count, and the runs counter.
    async fn uncounted_end(parts: Parts) -> (paigasus_telemetry::testing::FinishedSpan, u64) {
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let r = rig(parts);
        assert_eq!(r.serve().await, LeaseEnd::Dropped);
        let spans = cap.spans("a");
        // One read with no label filter: every class, also an unknown one. A read per class would
        // take a new snapshot each time, and a snapshot resets every counter.
        let runs = counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, None);
        (the_run(&spans).clone(), runs)
    }

    fn assert_failed_without_a_count((run, runs): (paigasus_telemetry::testing::FinishedSpan, u64), class: &str) {
        assert!(run.status_error, "{run:?}");
        assert_eq!(run.status_description, class, "{run:?}");
        assert_eq!(runs, 0, "the end adds no runs metric");
    }

    #[tokio::test(start_paused = true)]
    async fn an_unknown_commit_outcome_sets_the_run_status() {
        let parts = Parts {
            committer: FakeCommitter::with_commit_results(vec![Err(CommitError::OutcomeUnknown)]),
            ..Parts::default()
        };
        assert_failed_without_a_count(uncounted_end(parts).await, "outcome_unknown");
    }

    fn flag_one(result: CommitError) -> Parts {
        let mut committer = FakeCommitter::default();
        committer.screen_out_result = Some(Err(result));
        let screen = FakeScreen {
            flag: HashSet::from([event(1).id]),
            fail: false,
            ..FakeScreen::default()
        };
        Parts {
            screen,
            committer,
            ..Parts::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_lease_at_the_screen_out_sets_the_run_status() {
        assert_failed_without_a_count(uncounted_end(flag_one(CommitError::LeaseLost)).await, "discarded");
    }

    #[tokio::test(start_paused = true)]
    async fn an_unknown_screen_out_outcome_sets_the_run_status() {
        assert_failed_without_a_count(uncounted_end(flag_one(CommitError::OutcomeUnknown)).await, "outcome_unknown");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_transient_back_off_sets_the_run_status() {
        let mut committer = FakeCommitter::default();
        committer.back_off_result = Some(Err(CommitError::Store("x".into())));
        let parts = Parts {
            runner: FakeRunner::ending(RunEnd::Transient {
                error: "rate limited".into(),
                retry_after: None,
            }),
            committer,
            ..Parts::default()
        };
        assert_failed_without_a_count(uncounted_end(parts).await, "transient");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_host_fault_back_off_sets_the_run_status() {
        let mut committer = FakeCommitter::default();
        committer.host_fault_result = Some(Err(CommitError::Store("x".into())));
        let parts = Parts {
            runner: FakeRunner::ending(RunEnd::HostFault {
                error: "x".into(),
                retry_after: None,
                scope: FaultScope::Host,
            }),
            committer,
            ..Parts::default()
        };
        assert_failed_without_a_count(uncounted_end(parts).await, "host_fault");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_run_exports_the_error_status_with_its_class() {
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::Transient {
                error: "rate limited".into(),
                retry_after: None,
            }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let spans = cap.spans("a");
        let run = the_run(&spans);
        assert_eq!(run.attributes["paigasus.run.class"], "transient");
        assert!(run.status_error, "{run:?}");
        assert_eq!(run.status_description, "transient");
        assert_eq!(run.attributes["paigasus.agent.id"], agent().as_prn().canonical());
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_exports_its_class_tokens_and_no_error() {
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let usage = RunUsage {
            input_tokens: 11,
            output_tokens: 5,
            ..RunUsage::default()
        };
        let r = rig(Parts {
            runner: FakeRunner::ending(RunEnd::Completed { output: "done".into(), usage }),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let spans = cap.spans("a");
        let run = the_run(&spans);
        assert_eq!(run.attributes["paigasus.run.class"], "completed");
        assert_eq!(run.attributes["paigasus.run.input_tokens"], "11");
        assert_eq!(run.attributes["paigasus.run.output_tokens"], "5");
        assert_eq!(run.attributes["paigasus.run.event_count"], "2");
        assert!(!run.status_error, "{run:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_claim_opens_no_span() {
        let (cap, _guard) = paigasus_telemetry::testing::capture(&trace_cfg());
        let r = rig(Parts {
            claims: Vec::new(),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::NothingToClaim);
        // Positive control: the same pipeline exports a root that it allows.
        drop(tracing::info_span!("agent_host.run"));
        let spans = cap.spans("a");
        assert_eq!(spans.len(), 1, "only the control span: {spans:?}");
    }

    // The resolution step (spec §6.11, C34).

    use crate::application::worker::resolution::ResolutionStep;
    use paigasus_agent_host_core::deferral::classify::{APPROVAL_SOURCE, Trigger};
    use paigasus_agent_host_core::deferral::plan::ResumeResolution;
    use paigasus_agent_host_core::fault::{FaultPoint, FaultStage};

    /// A decision event for the deferral `d1`.
    fn decision_event(n: u128) -> InboxEvent {
        InboxEvent {
            source: APPROVAL_SOURCE.into(),
            envelope: json!({"data": {"deferralId": "d1"}}),
            data: json!({"deferralId": "d1"}),
            ..event(n)
        }
    }

    /// A claim on a thread that ran before, so it can have an open deferral.
    fn live_claim(events: Vec<InboxEvent>) -> Claim {
        Claim {
            fresh_thread: false,
            ..claim(1, events)
        }
    }

    fn resolving(events: Vec<InboxEvent>, step: Result<ResolutionStep, CommitError>) -> Rig {
        rig(Parts {
            claims: vec![live_claim(events)],
            resolutions: FakeResolutions::answering(step),
            ..Parts::default()
        })
    }

    /// A fault point that records each stage in order.
    #[derive(Default)]
    struct Stages(std::sync::Mutex<Vec<FaultStage>>);

    #[async_trait::async_trait]
    impl FaultPoint for Stages {
        async fn reach(&self, stage: FaultStage) {
            self.0.lock().expect("stages").push(stage);
        }
    }

    /// A8, C34: the trigger goes to the store as a trigger, never to the model, and it goes
    /// `done` with the run.
    #[tokio::test(start_paused = true)]
    async fn a_trigger_is_never_rendered_and_goes_done_with_the_run() {
        // The claim gives each event the thread of the run. The envelope of the user event names
        // that thread, so the event supersedes.
        let user = InboxEvent {
            thread: Some(ThreadId::from_uuid(u(300))),
            envelope: json!({"threadid": u(300).to_string()}),
            ..event(2)
        };
        let r = resolving(vec![decision_event(1), user.clone()], Ok(ResolutionStep::NotDeferred));
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let calls = r.resolutions.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].batch,
            vec![
                EventClass::Trigger(Trigger::Decision {
                    deferral: Some(paigasus_agent_host_core::ids::DeferralId::parse("d1").unwrap())
                }),
                EventClass::Superseding
            ]
        );
        assert_eq!((calls[0].triggers.clone(), calls[0].others.clone()), (vec![event(1).id], vec![event(2).id]));
        assert!(calls[0].had_session);
        assert_eq!(r.runner.turns()[0].events, render::events::events(&[user], NONCE));
        assert_eq!(r.committer.commits()[0].passed, vec![event(1).id, event(2).id], "the trigger goes done with the run");
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_step_makes_no_model_call() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = resolving(vec![decision_event(1)], Ok(ResolutionStep::Waited));
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 0);
        assert!(r.committer.calls().is_empty(), "the step itself ended the run");
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "waiting"))), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_skipped_step_makes_no_model_call() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = resolving(vec![decision_event(1)], Ok(ResolutionStep::Skipped));
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 0);
        assert!(r.committer.calls().is_empty());
        assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "skipped"))), 1);
    }

    /// F26: a mismatch ends the run as a deterministic failure that closes the thread, and the
    /// events back off. No model call.
    #[tokio::test(start_paused = true)]
    async fn a_mismatch_ends_the_run_with_a_closing_failure() {
        let refused = vec![paigasus_agent_host_core::ids::PendingCallId::from_uuid(u(77))];
        let r = resolving(vec![decision_event(1), event(2)], Ok(ResolutionStep::Close { refused }));
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.runner.calls(), 0);
        let commits = r.committer.commits();
        assert_eq!(commits.len(), 1);
        let RunClass::Deterministic { error, retry, .. } = &commits[0].class else {
            panic!("a deterministic failure: {:?}", commits[0].class);
        };
        assert_eq!(error, THREAD_MISMATCH);
        assert_eq!(retry.iter().map(|d| d.event).collect::<Vec<_>>(), vec![event(1).id, event(2).id], "every event backs off");
        assert!(commits[0].close_thread);
    }

    /// C57: an error of the step drops the claim, and no run starts.
    #[tokio::test(start_paused = true)]
    async fn a_failed_resolution_drops_the_claim_and_starts_no_run() {
        for e in [CommitError::OutcomeUnknown, CommitError::Store("x".into()), CommitError::LeaseLost] {
            let r = resolving(vec![decision_event(1)], Err(e.clone()));
            assert_eq!(r.serve().await, LeaseEnd::Dropped, "{e:?}");
            assert_eq!(r.runner.calls(), 0, "{e:?}");
            assert!(r.committer.calls().is_empty(), "{e:?}");
        }
    }

    /// One row of a resume: `Approved` (the step marked it now), or denied.
    fn resume_call(n: u128, resolution: ResumeResolution) -> crate::application::worker::resolution::ResumeCall {
        use paigasus_agent_host_core::deferral::{ArgsHash, PendingToolCallState, ResolutionOutcome};
        let approved = resolution == ResumeResolution::Approved;
        crate::application::worker::resolution::ResumeCall {
            id: paigasus_agent_host_core::ids::PendingCallId::from_uuid(u(n)),
            deferral_id: paigasus_agent_host_core::ids::DeferralId::parse(&format!("d{n}")).expect("deferral id"),
            tool: "send_mail".to_owned(),
            args_hash: ArgsHash::from_bytes([1; 32]),
            approver_prn: approved.then(|| "prn:test".to_owned()),
            state: if approved { PendingToolCallState::Executing } else { PendingToolCallState::Expired },
            resolution,
            outcome: if approved { ResolutionOutcome::Executed } else { ResolutionOutcome::Expired },
        }
    }

    /// D4: the worker reaches the marker fault point after the marker commit and before the run.
    #[tokio::test(start_paused = true)]
    async fn a_resume_reaches_the_marker_fault_point_before_the_run() {
        let stages = Arc::new(Stages::default());
        let r = rig(Parts {
            claims: vec![live_claim(vec![decision_event(1)])],
            resolutions: FakeResolutions::answering(Ok(ResolutionStep::Resume {
                calls: vec![resume_call(1, ResumeResolution::Approved)],
            })),
            faults: stages.clone(),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let seen = stages.0.lock().expect("stages").clone();
        assert_eq!(seen.first(), Some(&FaultStage::AfterExecutingMarker), "{seen:?}");
        assert!(seen.contains(&FaultStage::AfterRun), "{seen:?}");
    }

    /// A resume with no approved call writes no marker, so the worker does not reach the marker
    /// fault point. A crash test at that point would otherwise stop before the boundary it tests.
    #[tokio::test(start_paused = true)]
    async fn a_resume_with_no_approved_call_skips_the_marker_fault_point() {
        let stages = Arc::new(Stages::default());
        let r = rig(Parts {
            claims: vec![live_claim(vec![decision_event(1)])],
            resolutions: FakeResolutions::answering(Ok(ResolutionStep::Resume {
                calls: vec![resume_call(1, ResumeResolution::Denied(paigasus_agent_host_core::deferral::plan::APPROVAL_EXPIRED))],
            })),
            faults: stages.clone(),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        let seen = stages.0.lock().expect("stages").clone();
        assert!(!seen.contains(&FaultStage::AfterExecutingMarker), "{seen:?}");
        assert!(seen.contains(&FaultStage::AfterRun), "{seen:?}");
    }

    /// A fault point that starts a shutdown when the worker reaches `stage`.
    struct ShutdownAt {
        stage: FaultStage,
        shutdown: CancellationToken,
    }

    #[async_trait::async_trait]
    impl FaultPoint for ShutdownAt {
        async fn reach(&self, stage: FaultStage) {
            if stage == self.stage {
                self.shutdown.cancel();
            }
        }
    }

    /// A shutdown that comes after the marker commit starts no run. The approved calls did not
    /// start, so the worker puts their rows back to `decided`: the next claim runs them, and they
    /// do not end as "outcome unknown".
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_after_the_marker_releases_the_markers() {
        let shutdown = CancellationToken::new();
        let claim = live_claim(vec![decision_event(1)]);
        let run = claim.run.clone();
        let r = rig(Parts {
            claims: vec![claim],
            resolutions: FakeResolutions::answering(Ok(ResolutionStep::Resume {
                calls: vec![resume_call(1, ResumeResolution::Approved)],
            })),
            faults: Arc::new(ShutdownAt {
                stage: FaultStage::AfterExecutingMarker,
                shutdown: shutdown.clone(),
            }),
            ..Parts::default()
        });
        assert_eq!(bounded(r.worker.serve(handle(), &shutdown)).await, LeaseEnd::Shutdown);
        assert_eq!(r.runner.calls(), 0, "no run starts during the shutdown");
        assert_eq!(r.resolutions.released(), vec![run], "the markers of the run go back");
        assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown], "no run commit");
    }

    /// A fresh thread has no deferral: with no trigger, no session read and no transaction.
    #[tokio::test(start_paused = true)]
    async fn a_fresh_thread_with_no_trigger_needs_no_resolution() {
        let r = rig(Parts::default());
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.resolutions.facts_reads(), 0);
        assert!(r.resolutions.calls().is_empty());
        assert_eq!(r.runner.calls(), 1);
    }

    /// A thread with no open deferral and no trigger needs no transaction.
    #[tokio::test(start_paused = true)]
    async fn a_thread_with_no_deferral_and_no_trigger_needs_no_transaction() {
        let r = rig(Parts {
            claims: vec![live_claim(vec![event(1)])],
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.resolutions.facts_reads(), 1);
        assert!(r.resolutions.calls().is_empty());
        assert_eq!(r.runner.calls(), 1);
    }

    /// The sandbox run of a run with the Bash tool (SMA-925, spec §5.4 and §5.5).
    mod sandbox {
        use std::sync::Mutex as StdMutex;

        use paigasus_agent_host_core::agent::ResolvedAgent;
        use paigasus_egress_core::ControlErrorCode;

        use super::*;
        use crate::application::sandbox::{OpenOutcome, SandboxOpenError, open_outcome};
        use crate::application::worker::test_fakes::CallLog;

        /// An agent with the Bash tool.
        fn bash_agent() -> ResolvedAgent {
            let mut agent = resolved_agent(agent(), principal());
            agent.definition.tool_names = vec!["Bash".to_owned()];
            agent
        }

        /// A rig whose agent has Bash and whose worker has the sandbox port.
        fn sandboxed(sandbox: &Arc<FakeSandbox>, parts: Parts) -> Rig {
            rig(Parts {
                resolver: Ok(bash_agent()),
                sandbox: Some(sandbox.clone()),
                ..parts
            })
        }

        /// The parts of a resuming run with one approved call.
        fn resuming() -> Parts {
            Parts {
                claims: vec![live_claim(vec![decision_event(1)])],
                resolutions: FakeResolutions::answering(Ok(ResolutionStep::Resume {
                    calls: vec![resume_call(1, ResumeResolution::Approved)],
                })),
                ..Parts::default()
            }
        }

        fn call_log() -> CallLog {
            Arc::new(StdMutex::new(Vec::new()))
        }

        /// Serve, and start a shutdown as soon as the sandbox open started.
        async fn shutdown_during_the_open(r: &Rig, sandbox: &FakeSandbox) -> LeaseEnd {
            let shutdown = CancellationToken::new();
            let stop = async {
                while sandbox.opens() == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                shutdown.cancel();
            };
            let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
            end
        }

        /// A short keeper timing in real time: the first heartbeat is at 1 s.
        fn short_timing() -> KeeperTiming {
            KeeperTiming::new(Duration::from_secs(3), Duration::from_secs(1)).expect("timing")
        }

        /// The hook of an open that returns only after the keeper lost the lease. It blocks the
        /// thread of the worker, so the race of the open cannot see the loss: the heartbeat task
        /// runs on another thread and finds the lease lost at 1 s.
        fn wait_for_the_lost_lease() {
            std::thread::sleep(Duration::from_secs(2));
        }

        #[tokio::test(start_paused = true)]
        async fn a_bash_agent_opens_the_sandbox_and_closes_it_after_the_run() {
            let sandbox = Arc::new(FakeSandbox::ok());
            let r = sandboxed(&sandbox, Parts::default());
            assert_eq!(r.serve().await, LeaseEnd::Released);
            let requests = sandbox.requests();
            assert_eq!(requests.len(), 1, "one open for the run");
            let req = &requests[0];
            let claim = two_events();
            assert_eq!(req.run, claim.run);
            assert_eq!(req.inbox, inbox());
            assert_eq!(req.lease_token, claim.lease_token);
            assert_eq!(req.org, agent().org());
            assert_eq!(req.principal, principal());
            assert_eq!(req.agent, agent());
            let left = req.deadline - chrono::Utc::now();
            assert!(
                left > chrono::TimeDelta::seconds(290) && left <= chrono::TimeDelta::seconds(300),
                "the deadline is the run start plus the run timeout: {left:?}"
            );
            assert_eq!(r.runner.sandboxes(), vec![true], "the runner got the tooling");
            assert_eq!(sandbox.closes(), 1);
            assert_eq!(r.committer.commits().len(), 1);
        }

        #[tokio::test(start_paused = true)]
        async fn an_agent_without_bash_opens_no_sandbox() {
            let sandbox = Arc::new(FakeSandbox::ok());
            let r = rig(Parts {
                sandbox: Some(sandbox.clone()),
                ..Parts::default()
            });
            assert_eq!(r.serve().await, LeaseEnd::Released);
            assert_eq!(sandbox.opens(), 0);
            assert_eq!(sandbox.closes(), 0);
            assert_eq!(r.runner.sandboxes(), vec![false]);
            assert_eq!(r.committer.commits().len(), 1);
        }

        #[tokio::test(start_paused = true)]
        async fn no_sandbox_port_gives_the_runner_no_tooling() {
            let r = rig(Parts {
                resolver: Ok(bash_agent()),
                ..Parts::default()
            });
            assert_eq!(r.serve().await, LeaseEnd::Released);
            assert_eq!(r.runner.sandboxes(), vec![false], "no tooling: the tool is the refused tool");
            assert_eq!(r.committer.commits().len(), 1);
        }

        #[tokio::test(start_paused = true)]
        async fn the_sandbox_closes_before_the_commit() {
            let log = call_log();
            let sandbox = Arc::new(FakeSandbox::ok().with_log(log.clone()));
            let r = sandboxed(
                &sandbox,
                Parts {
                    committer: FakeCommitter::with_log(log.clone()),
                    ..Parts::default()
                },
            );
            assert_eq!(r.serve().await, LeaseEnd::Released);
            assert_eq!(*log.lock().expect("log"), vec!["close", "commit"]);
        }

        #[tokio::test(start_paused = true)]
        async fn every_end_closes_the_sandbox_once() {
            let ends: Vec<(RunEnd, &str)> = vec![
                (completed(), "commit"),
                (
                    RunEnd::Stopped {
                        output: "half".into(),
                        reason: "max turns".into(),
                        usage: RunUsage::default(),
                    },
                    "commit",
                ),
                (deferred_end(&["c1"]), "commit"),
                (
                    RunEnd::Deterministic {
                        error: "bad".into(),
                        close_thread: false,
                    },
                    "commit",
                ),
                (
                    RunEnd::Transient {
                        error: "slow".into(),
                        retry_after: None,
                    },
                    "back_off",
                ),
                (
                    RunEnd::HostFault {
                        error: "gateway down".into(),
                        retry_after: None,
                        scope: FaultScope::Host,
                    },
                    "host_fault",
                ),
                (RunEnd::Cancelled, "back_off"),
            ];
            for (end, write) in ends {
                let log = call_log();
                let sandbox = Arc::new(FakeSandbox::ok().with_log(log.clone()));
                let r = sandboxed(
                    &sandbox,
                    Parts {
                        runner: FakeRunner::ending(end.clone()),
                        committer: FakeCommitter::with_log(log.clone()),
                        ..Parts::default()
                    },
                );
                assert_eq!(r.serve().await, LeaseEnd::Released, "{end:?}");
                assert_eq!(r.runner.calls(), 1, "{end:?}");
                assert_eq!(sandbox.closes(), 1, "{end:?}");
                assert_eq!(*log.lock().expect("log"), vec!["close", write], "{end:?}");
            }
        }

        #[tokio::test(start_paused = true)]
        async fn a_lease_loss_during_the_run_closes_the_sandbox_once() {
            let mut runner = FakeRunner::ending(RunEnd::Cancelled);
            runner.wait_for_cancel = true;
            let sandbox = Arc::new(FakeSandbox::ok());
            let r = sandboxed(
                &sandbox,
                Parts {
                    heartbeat: Err(HeartbeatError::LeaseLost),
                    runner,
                    ..Parts::default()
                },
            );
            assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
            assert_eq!(r.runner.calls(), 1);
            assert_eq!(sandbox.closes(), 1);
            assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
        }

        #[tokio::test(start_paused = true)]
        async fn a_shutdown_during_the_run_closes_the_sandbox_once() {
            let mut runner = FakeRunner::ending(RunEnd::Cancelled);
            runner.wait_for_cancel = true;
            let sandbox = Arc::new(FakeSandbox::ok());
            let r = sandboxed(&sandbox, Parts { runner, ..Parts::default() });
            let shutdown = CancellationToken::new();
            let stop = async {
                while r.runner.calls() == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                shutdown.cancel();
            };
            let (end, ()) = bounded(async { tokio::join!(r.worker.serve(handle(), &shutdown), stop) }).await;
            assert_eq!(end, LeaseEnd::Shutdown);
            assert_eq!(sandbox.closes(), 1);
            assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
        }

        /// Every row of spec §5.4 that gives a host fault, with the lease held.
        #[tokio::test(start_paused = true)]
        async fn an_open_host_fault_ends_the_run_before_the_model() {
            let detail = "OS sandbox configuration: rootfs_dir must be a directory: /opt/paigasus/rootfs";
            let errors = vec![
                SandboxOpenError::Unreachable,
                SandboxOpenError::Sidecar(ControlErrorCode::Capacity),
                SandboxOpenError::Sidecar(ControlErrorCode::StoreUnavailable),
                SandboxOpenError::Sidecar(ControlErrorCode::Internal),
                SandboxOpenError::Sidecar(ControlErrorCode::SealFailed),
                SandboxOpenError::Refused,
                SandboxOpenError::Sidecar(ControlErrorCode::Refused),
                SandboxOpenError::BadRequest,
                SandboxOpenError::Sidecar(ControlErrorCode::BadRequest),
                SandboxOpenError::Protocol,
                SandboxOpenError::LocalIo("disk full".into()),
                SandboxOpenError::Build(detail.into()),
            ];
            for e in errors {
                let OpenOutcome::HostFault(fault, cause) = open_outcome(&e, false) else {
                    panic!("{e:?} is not a host fault");
                };
                let recorder = DebuggingRecorder::new();
                let _metrics = metrics::set_default_local_recorder(&recorder);
                let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::DEBUG);
                let sandbox = Arc::new(FakeSandbox::failing(e.clone()));
                let r = sandboxed(&sandbox, Parts::default());
                assert_eq!(r.serve().await, LeaseEnd::Released, "{e:?}");
                assert_eq!(r.runner.calls(), 0, "{e:?}: no model call");
                assert_eq!(sandbox.opens(), 1, "{e:?}");
                assert_eq!(sandbox.closes(), 0, "{e:?}: nothing opened, nothing to close");
                let faults = r.committer.host_faults();
                assert_eq!(faults.len(), 1, "{e:?}: {:?}", r.committer.calls());
                assert_eq!(faults[0].error, cause, "{e:?}");
                assert_eq!(faults[0].retry.len(), 2, "{e:?}: every passed event backs off");
                assert!(r.committer.commits().is_empty() && r.committer.back_offs().is_empty(), "{e:?}");
                assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "host_fault"))), 1, "{e:?}");
                let text = logs.text();
                let lines: Vec<&str> = text.lines().filter(|l| l.contains(" ERROR ") && l.contains(fault.runbook())).collect();
                assert_eq!(lines.len(), 1, "{e:?}: one error line with the runbook link: {text}");
                assert!(lines[0].contains(fault.as_str()), "{e:?}: {}", lines[0]);
                // A Helikon detail goes to a debug line only, never to an error line.
                if let Some(detail) = e.detail() {
                    assert!(text.lines().any(|l| l.contains(" DEBUG ") && l.contains(detail)), "{text}");
                    assert!(!text.lines().any(|l| l.contains(" ERROR ") && l.contains(detail)), "{text}");
                }
            }
        }

        /// Spec D16: a sandbox open fault is host-wide, so three in a row pause the pool.
        #[tokio::test(start_paused = true)]
        async fn an_open_host_fault_counts_on_the_host_key() {
            let sandbox = Arc::new(FakeSandbox::failing(SandboxOpenError::Unreachable));
            let r = sandboxed(
                &sandbox,
                Parts {
                    claims: vec![claim(1, vec![event(1)]), claim(2, vec![event(2)]), claim(3, vec![event(3)])],
                    ..Parts::default()
                },
            );
            assert_eq!(r.serve().await, LeaseEnd::Released);
            assert_eq!(sandbox.opens(), 3);
            assert_eq!(r.committer.host_faults().len(), 3);
            assert_eq!(r.worker.pause_left(), Some(Duration::from_secs(30)));
        }

        #[tokio::test(start_paused = true)]
        async fn a_description_read_error_is_transient() {
            let recorder = DebuggingRecorder::new();
            let _guard = metrics::set_default_local_recorder(&recorder);
            let sandbox = Arc::new(FakeSandbox::failing(SandboxOpenError::DescriptionRead("pg down".into())));
            let r = sandboxed(&sandbox, Parts::default());
            assert_eq!(r.serve().await, LeaseEnd::Released);
            assert_eq!(r.runner.calls(), 0);
            let backs = r.committer.back_offs();
            assert_eq!(backs.len(), 1, "{:?}", r.committer.calls());
            assert_eq!(backs[0].error, "pg down");
            assert_eq!(backs[0].retry.len(), 2);
            assert!(r.committer.host_faults().is_empty());
            assert_eq!(sandbox.closes(), 0);
            assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "transient"))), 1);
        }

        #[tokio::test(start_paused = true)]
        async fn a_shutdown_during_the_open_ends_as_shutdown() {
            let recorder = DebuggingRecorder::new();
            let _guard = metrics::set_default_local_recorder(&recorder);
            let (sandbox, _gate) = FakeSandbox::gated();
            let sandbox = Arc::new(sandbox);
            let r = sandboxed(&sandbox, Parts::default());
            assert_eq!(shutdown_during_the_open(&r, &sandbox).await, LeaseEnd::Shutdown);
            assert_eq!(r.runner.calls(), 0, "no model call after the shutdown");
            assert_eq!(sandbox.opens(), 1);
            assert_eq!(sandbox.closes(), 0, "the open did not finish");
            assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
            assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 1);
        }

        #[tokio::test(start_paused = true)]
        async fn a_shutdown_after_the_open_closes_and_ends_as_shutdown() {
            let shutdown = CancellationToken::new();
            let stop = shutdown.clone();
            let sandbox = Arc::new(FakeSandbox::ok().on_open(move || stop.cancel()));
            let r = sandboxed(&sandbox, Parts::default());
            assert_eq!(bounded(r.worker.serve(handle(), &shutdown)).await, LeaseEnd::Shutdown);
            assert_eq!(r.runner.calls(), 0, "no model call after the shutdown");
            assert_eq!(sandbox.closes(), 1);
            assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown]);
        }

        #[tokio::test(start_paused = true)]
        async fn a_lease_loss_during_the_open_drops() {
            let recorder = DebuggingRecorder::new();
            let _guard = metrics::set_default_local_recorder(&recorder);
            let (sandbox, _gate) = FakeSandbox::gated();
            let sandbox = Arc::new(sandbox);
            let r = sandboxed(
                &sandbox,
                Parts {
                    heartbeat: Err(HeartbeatError::LeaseLost),
                    ..Parts::default()
                },
            );
            assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
            assert_eq!(r.runner.calls(), 0, "no model call on a lost lease");
            assert_eq!(sandbox.opens(), 1);
            assert_eq!(sandbox.closes(), 0, "the open did not finish");
            assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
            assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
        }

        /// Real time on two threads: the open returns after the heartbeat found the lease lost.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_lease_loss_after_the_open_closes_and_drops() {
            let recorder = DebuggingRecorder::new();
            let _guard = metrics::set_default_local_recorder(&recorder);
            let sandbox = Arc::new(FakeSandbox::ok().on_open(wait_for_the_lost_lease));
            let r = sandboxed(
                &sandbox,
                Parts {
                    heartbeat: Err(HeartbeatError::LeaseLost),
                    timing: Some(short_timing()),
                    ..Parts::default()
                },
            );
            assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
            assert_eq!(r.runner.calls(), 0, "no model call on a lost lease");
            assert_eq!(sandbox.closes(), 1);
            assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
            assert_eq!(counter(&recorder, names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
        }

        /// Real time on two threads: an open error comes back after the keeper lost the lease. That
        /// is a lease loss, not a host fault, for each kind of error.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn an_open_error_with_a_lost_lease_drops_the_claim() {
            for e in [SandboxOpenError::Refused, SandboxOpenError::Unreachable, SandboxOpenError::DescriptionRead("pg down".into())] {
                let recorder = DebuggingRecorder::new();
                let _guard = metrics::set_default_local_recorder(&recorder);
                let (logs, _logs) = paigasus_logging::test_support::capture_logs();
                let sandbox = Arc::new(FakeSandbox::failing(e.clone()).on_open(wait_for_the_lost_lease));
                let r = sandboxed(
                    &sandbox,
                    Parts {
                        heartbeat: Err(HeartbeatError::LeaseLost),
                        timing: Some(short_timing()),
                        ..Parts::default()
                    },
                );
                assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped, "{e:?}");
                assert_eq!(r.runner.calls(), 0, "{e:?}");
                assert_eq!(sandbox.closes(), 0, "{e:?}");
                assert!(r.committer.calls().is_empty(), "{e:?}: no commit and no back-off: {:?}", r.committer.calls());
                let runs = Counters::take(&recorder);
                assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1, "{e:?}");
                assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "host_fault"))), 0, "{e:?}");
                let text = logs.text();
                assert!(!text.contains("the sandbox of the run did not open"), "{e:?}: {text}");
            }
        }

        /// An open error that comes back after the shutdown started is the shutdown path: no ERROR
        /// line, no host fault, and the approved rows of a resuming run go back.
        #[tokio::test(start_paused = true)]
        async fn an_open_error_during_a_shutdown_ends_as_shutdown() {
            let run = live_claim(vec![decision_event(1)]).run;
            for e in [SandboxOpenError::Refused, SandboxOpenError::Unreachable, SandboxOpenError::DescriptionRead("pg down".into())] {
                let recorder = DebuggingRecorder::new();
                let _guard = metrics::set_default_local_recorder(&recorder);
                let (logs, _logs) = paigasus_logging::test_support::capture_logs();
                let shutdown = CancellationToken::new();
                let stop = shutdown.clone();
                let sandbox = Arc::new(FakeSandbox::failing(e.clone()).on_open(move || stop.cancel()));
                let r = sandboxed(&sandbox, resuming());
                assert_eq!(bounded(r.worker.serve(handle(), &shutdown)).await, LeaseEnd::Shutdown, "{e:?}");
                assert_eq!(r.runner.calls(), 0, "{e:?}");
                assert_eq!(r.committer.calls(), vec![CommitterCall::ReleaseAfterShutdown], "{e:?}");
                assert_eq!(r.resolutions.released(), vec![run.clone()], "{e:?}");
                let runs = Counters::take(&recorder);
                assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 1, "{e:?}");
                assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "host_fault"))), 0, "{e:?}");
                let text = logs.text();
                assert!(!text.contains("the sandbox of the run did not open"), "{e:?}: {text}");
            }
        }

        /// Each end of the open of a resuming run puts the approved rows back to `decided`, so the
        /// approved Bash call that never ran is not "outcome unknown".
        #[tokio::test(start_paused = true)]
        async fn an_open_end_of_a_resuming_run_releases_the_markers() {
            let run = live_claim(vec![decision_event(1)]).run;
            // An open host fault, and an open transient error.
            for e in [SandboxOpenError::Unreachable, SandboxOpenError::DescriptionRead("pg down".into())] {
                let recorder = DebuggingRecorder::new();
                let _guard = metrics::set_default_local_recorder(&recorder);
                let sandbox = Arc::new(FakeSandbox::failing(e.clone()));
                let r = sandboxed(&sandbox, resuming());
                assert_eq!(r.serve().await, LeaseEnd::Released, "{e:?}");
                assert_eq!(r.runner.calls(), 0, "{e:?}");
                assert_eq!(r.resolutions.released(), vec![run.clone()], "{e:?}");
                assert_eq!(counter(&recorder, names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL, None), 0, "{e:?}");
            }
            // A shutdown during the open.
            let recorder = DebuggingRecorder::new();
            let _guard = metrics::set_default_local_recorder(&recorder);
            let (sandbox, _gate) = FakeSandbox::gated();
            let sandbox = Arc::new(sandbox);
            let r = sandboxed(&sandbox, resuming());
            assert_eq!(shutdown_during_the_open(&r, &sandbox).await, LeaseEnd::Shutdown);
            assert_eq!(r.runner.calls(), 0);
            assert_eq!(r.resolutions.released(), vec![run.clone()]);
            assert_eq!(counter(&recorder, names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL, None), 0);
            // A shutdown after the open.
            let shutdown = CancellationToken::new();
            let stop = shutdown.clone();
            let sandbox = Arc::new(FakeSandbox::ok().on_open(move || stop.cancel()));
            let r = sandboxed(&sandbox, resuming());
            assert_eq!(bounded(r.worker.serve(handle(), &shutdown)).await, LeaseEnd::Shutdown);
            assert_eq!(r.runner.calls(), 0);
            assert_eq!(sandbox.closes(), 1);
            assert_eq!(r.resolutions.released(), vec![run]);
        }

        /// A lease loss after the open of a resuming run. Nothing can be written under a lost
        /// lease, so the markers stay: the keeper refuses the release with no store call. The
        /// worker drops the claim and counts no "outcome unknown".
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_lease_loss_after_the_open_of_a_resuming_run_writes_nothing() {
            let recorder = DebuggingRecorder::new();
            let _guard = metrics::set_default_local_recorder(&recorder);
            let sandbox = Arc::new(FakeSandbox::ok().on_open(wait_for_the_lost_lease));
            let r = sandboxed(
                &sandbox,
                Parts {
                    heartbeat: Err(HeartbeatError::LeaseLost),
                    timing: Some(short_timing()),
                    ..resuming()
                },
            );
            assert_eq!(bounded(r.serve()).await, LeaseEnd::Dropped);
            assert_eq!(r.runner.calls(), 0);
            assert_eq!(sandbox.closes(), 1);
            assert!(r.resolutions.released().is_empty(), "no store call under a lost lease");
            assert!(r.committer.calls().is_empty(), "{:?}", r.committer.calls());
            let runs = Counters::take(&recorder);
            assert_eq!(runs.get(names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL, None), 0);
            assert_eq!(runs.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 1);
        }
    }
}
