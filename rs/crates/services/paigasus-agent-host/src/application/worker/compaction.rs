// SPDX-License-Identifier: Apache-2.0

//! The compaction of a thread after a run (spec §13.2 to §13.6, SMA-884).
//!
//! After an `Ok` commit of a `Completed` or `Stopped` run, the worker checks the trigger. When it
//! fires, the worker runs the flush turn (the agent writes to memory what it must keep), commits
//! its memory, then either writes a summary of the older runs (`summarize`) or closes the thread
//! (`rotate`). Every write is fenced by the lease. A failed compaction leaves the thread as it was
//! (AG2), and three failures in a row rotate the thread (D7). The time of a compaction is not in
//! the run duration (D8).

use std::sync::Arc;

use metrics::counter;
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::compaction::{Cut, Decision, FLUSH_REQUEST, MAX_COMPACTION_FAILURES, Mode, TriggerInput, decide, plan_cut, render_summary};
use paigasus_agent_host_core::context::Compaction;
use paigasus_agent_host_core::ids::{PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::memory::layout::{render_run_start, run_start_context};
use paigasus_agent_host_core::memory::{MEMORY_TOOL_NAME, MemoryScope, MemoryWorkspace};
use paigasus_agent_host_core::run::{CloseThread, CommitError, CompactionRecord, FlushRecord, GuardUpdate, GuardWrite, LeaseToken};
use paigasus_observability::names;
use paigasus_telemetry::{prepare_trace_ids, set_trace_ids};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;

use super::guard::{Interrupted, guarded};
use super::ports::{CallCounter, FlushEnd, FlushSpec, RunLimits, SummaryEnd, SummarySpec, UserTurn};
use super::run::RunWorker;
use crate::application::lease_keeper::LeaseKeeper;

/// The most model calls of one flush turn.
pub const FLUSH_MAX_TURNS: u32 = 5;

/// The values of the `outcome` label of the compaction counter.
pub const OUTCOMES: [&str; 5] = [DONE, FAILED, INEFFECTIVE, CONTEXT_EXCEEDED, NO_MEMORY_TOOL];

/// The values of the `policy` label of the compaction counter: the mode that ran.
pub const POLICIES: [&str; 2] = ["summarize", "rotate"];

const DONE: &str = "done";
const FAILED: &str = "failed";
const INEFFECTIVE: &str = "ineffective";
const CONTEXT_EXCEEDED: &str = "context_exceeded";
const NO_MEMORY_TOOL: &str = "no_memory_tool";

/// Sets every `{policy, outcome}` series of the compaction counter to 0, so that the first
/// compaction of each is visible to `increase()`.
pub fn prime_compaction_metrics() {
    for policy in POLICIES {
        for outcome in OUTCOMES {
            counter!(names::AGENT_HOST_COMPACTIONS_TOTAL, "policy" => policy, "outcome" => outcome).increment(0);
        }
    }
}

/// What the worker keeps from a committed `Completed` or `Stopped` run.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionJob {
    /// The run that starts the compaction. Every write of the compaction names it.
    pub run: RunId,
    /// The lease token of the claim of the run.
    pub token: LeaseToken,
    pub thread: ThreadId,
    pub agent: AgentDefinition,
    pub principal: PrincipalId,
    /// The call index counter of the run. Each flush turn of the compaction continues it.
    pub calls: CallCounter,
    /// The `input_tokens` of the last model call of the run, or `None` when no call finished.
    pub context_tokens: Option<u64>,
    /// The estimated fixed overhead of the run.
    pub overhead_tokens: u64,
}

/// What the worker does after a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionStep {
    /// Go to the next claim.
    Next,
    /// Drop the keeper with no release: a lost lease or an unknown outcome.
    Drop,
    /// Release the lease after a shutdown.
    Shutdown,
}

/// The `policy` label of a mode.
fn policy_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Summarize => POLICIES[0],
        Mode::Rotate => POLICIES[1],
    }
}

fn count(mode: Mode, outcome: &'static str) {
    counter!(names::AGENT_HOST_COMPACTIONS_TOTAL, "policy" => policy_label(mode), "outcome" => outcome).increment(1);
}

/// A step of the compaction goes on with a value, or ends the compaction with a step.
type Flow<T> = Result<T, CompactionStep>;

/// How a flush turn ended, after its commit.
enum Flushed {
    /// The turn ended, and its memory changes (if any) are committed. Also the end of a skipped
    /// flush (no memory tool).
    Done,
    /// The turn failed, or its commit failed. The text is the cause.
    Failed(String),
    /// The turn ended after a failed permission check (an outage of the decision path). Ruling
    /// RF2: it does not count toward `MAX_COMPACTION_FAILURES`, so an outage drops no context. The
    /// memory changes of the turn are not committed.
    CheckFailed,
    /// The history of the thread does not fit in the context window of the model. The memory
    /// changes of the turn (if any) are committed first. A lost lease or an unknown outcome of
    /// that commit ends the compaction with `CompactionStep::Drop`, and `NotCompactable` ends it
    /// with `CompactionStep::Next`, so the thread does not close. Any other commit error does not
    /// change this end.
    ContextExceeded,
}

/// The names of the fenced writes in a log line. They are the `operation` labels of a lost lease
/// in the persistence adapter.
const WRITE_FLUSH: &str = "flush";
const WRITE_COMPACTION: &str = "compaction";
const WRITE_CLOSE: &str = "close_thread";
const WRITE_GUARD: &str = "compaction_guard";

/// Sorts an error of the fenced write `write`. A lost lease and an unknown outcome drop the
/// keeper, as for a run commit: a WARN names the write, and an unknown outcome also counts in
/// `agent_host_commit_outcome_unknown_total`. `NotCompactable` (an open deferral, a closed thread
/// or a newer summary) ends the compaction with no count: the thread changed under the compaction,
/// and nothing is wrong. Any other error goes back to the caller, which counts a failure.
fn sort_error(job: &CompactionJob, write: &'static str, e: CommitError) -> Flow<CommitError> {
    match e {
        CommitError::LeaseLost => {
            tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), write, outcome = "lease_lost", "a compaction write lost the lease; the worker drops the lease");
            Err(CompactionStep::Drop)
        }
        CommitError::OutcomeUnknown => {
            metrics::counter!(names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL).increment(1);
            tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), write, outcome = "outcome_unknown", "the outcome of a compaction write is unknown; the worker drops the lease");
            Err(CompactionStep::Drop)
        }
        CommitError::NotCompactable => {
            tracing::debug!(run = %job.run.uuid(), thread = %job.thread.uuid(), "the thread cannot be compacted now; the compaction stops");
            Err(CompactionStep::Next)
        }
        other => Ok(other),
    }
}

/// Before and after a model call: a lost lease drops the keeper, then a shutdown releases the
/// lease. The end of a cancelled call is not always `Cancelled` (runtime-tokio can end it as
/// `Done`), so the worker checks its own state and does not trust the end.
fn check(job: &CompactionJob, phase: &'static str, keeper: &LeaseKeeper, shutdown: &CancellationToken) -> Flow<()> {
    if keeper.is_lost() {
        tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), phase, outcome = "lease_lost", "the lease was lost during a compaction model call; the worker drops the lease");
        return Err(CompactionStep::Drop);
    }
    if shutdown.is_cancelled() {
        return Err(CompactionStep::Shutdown);
    }
    Ok(())
}

/// The end of a compaction whose store read was interrupted (F6). Each read of the compaction (the
/// guard, the tail and the memory of the flush turn) is raced against a lost lease and a shutdown
/// with [`guarded`]. A lost lease drops the keeper, with a WARN that names the read. A shutdown
/// releases the lease. The run commit already finished the claim, so no attempt is given back.
fn interrupted(job: &CompactionJob, phase: &'static str, why: Interrupted) -> CompactionStep {
    match why {
        Interrupted::LeaseLost => {
            tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), phase, outcome = "lease_lost", "the lease was lost during a compaction read; the worker drops the lease");
            CompactionStep::Drop
        }
        Interrupted::Shutdown => CompactionStep::Shutdown,
    }
}

/// Before a fenced write: a shutdown stops the compaction, and the worker releases the lease. The
/// reads are raced with the shutdown token ([`interrupted`]), but a shutdown can still come after a
/// read ends and before the write. So the worker checks again before each write that does not
/// follow a [`check`]. A write is not raced: it runs to its end, and its fence decides.
fn before_write(shutdown: &CancellationToken) -> Flow<()> {
    if shutdown.is_cancelled() {
        return Err(CompactionStep::Shutdown);
    }
    Ok(())
}

fn close_record(job: &CompactionJob) -> CloseThread {
    CloseThread {
        run: job.run.clone(),
        token: job.token,
        thread: job.thread,
    }
}

fn guard_update(job: &CompactionJob, write: GuardWrite) -> GuardUpdate {
    GuardUpdate {
        run: job.run.clone(),
        token: job.token,
        thread: job.thread,
        write,
    }
}

impl RunWorker {
    /// The compaction of the thread of `job` (spec §13.2 to §13.6). The run commit already
    /// finished the claim, so every write is fenced by the lease only. `run_span` is the root span
    /// of the run before the compaction. A compaction that does work links its own root to it and
    /// then drops it. Every other path drops it when it decides (SMA-798 spec 7.3).
    pub(crate) async fn compact(&self, keeper: &LeaseKeeper, job: CompactionJob, shutdown: &CancellationToken, run_span: tracing::Span) -> CompactionStep {
        match self.try_compact(keeper, &job, shutdown, run_span).await {
            Ok(()) => CompactionStep::Next,
            Err(step) => step,
        }
    }

    /// Steps 1 to 3: the policy, the guard and the trigger.
    async fn try_compact(&self, keeper: &LeaseKeeper, job: &CompactionJob, shutdown: &CancellationToken, run_span: tracing::Span) -> Flow<()> {
        let p = &self.ports;
        let policy = &job.agent.context;
        let policy_mode = match policy.compaction {
            Compaction::Off => return Ok(()),
            Compaction::Summarize => Mode::Summarize,
            Compaction::Rotate => Mode::Rotate,
        };
        // No limits (a test model) or no finished model call: the trigger cannot fire (`decide`
        // gives `Skip`), so the guard is not read.
        let (Some(limits), Some(context_tokens)) = (p.capabilities.model_limits(&job.agent.model_id), job.context_tokens) else {
            return Ok(());
        };
        // A shutdown after the run commit starts no compaction. The worker then releases the lease.
        if shutdown.is_cancelled() {
            return Ok(());
        }
        let guard = match guarded(keeper, shutdown, p.sessions.read_guard(&job.thread)).await {
            Ok(Ok(guard)) => guard,
            Err(why) => return Err(interrupted(job, "read_guard", why)),
            Ok(Err(e)) => {
                tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), error = %e, "the compaction guard cannot be read; no compaction after this run");
                return Ok(());
            }
        };
        let input = TriggerInput {
            policy,
            limits: Some(limits),
            context_tokens: Some(context_tokens),
            guard,
        };
        match decide(&input) {
            Decision::Skip => Ok(()),
            Decision::ClearMark => {
                before_write(shutdown)?;
                match keeper.update_compaction_guard(guard_update(job, GuardWrite::ClearMark)).await {
                    Ok(_) => Ok(()),
                    Err(e) => {
                        let e = sort_error(job, WRITE_GUARD, e)?;
                        tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), error = %e, "the compaction mark cannot be cleared");
                        Ok(())
                    }
                }
            }
            Decision::Wait => {
                // The first run after a compaction is still over the threshold (spec §13.6).
                count(policy_mode, INEFFECTIVE);
                tracing::warn!(
                    agent = %job.agent.id.as_prn().canonical(),
                    thread = %job.thread.uuid(),
                    context_tokens,
                    compacted_at_tokens = ?guard.compacted_at_tokens,
                    "the context is still over the threshold after a compaction; the host waits for more growth before it compacts again"
                );
                Ok(())
            }
            Decision::Compact { mode, threshold, clamped } => {
                if clamped {
                    tracing::warn!(
                        agent = %job.agent.id.as_prn().canonical(),
                        compact_at_tokens = ?policy.compact_at_tokens,
                        input_room = limits.input_room(),
                        "compact_at_tokens is above the input room of the model; the host clamps the threshold to the room"
                    );
                }
                // The compaction root (SMA-798 spec 7.3). It opens only here, so a compaction that
                // does no work exports no root. The run span closes when its last handle drops, so
                // the root links to it and then drops it before the work starts.
                let span = tracing::info_span!(
                    parent: None,
                    "agent_host.compaction",
                    paigasus.run.id = %job.run.uuid(),
                    paigasus.thread.id = %job.thread.uuid(),
                );
                // Both ids are known here, so each span of the compaction holds them.
                prepare_trace_ids(&span);
                set_trace_ids(&span, &job.thread.uuid().to_string(), &job.principal.as_prn().canonical());
                span.follows_from(&run_span);
                drop(run_span);
                self.compact_thread(keeper, job, mode, threshold, context_tokens, shutdown).instrument(span).await
            }
        }
    }

    /// Steps 4 to 7: the cut, the flush, then the summary or the close.
    async fn compact_thread(&self, keeper: &LeaseKeeper, job: &CompactionJob, mode: Mode, threshold: u32, context_tokens: u64, shutdown: &CancellationToken) -> Flow<()> {
        let cut = match mode {
            Mode::Summarize => match self.plan(keeper, job, threshold, shutdown).await? {
                Some(cut) => Some(cut),
                None => return Ok(()),
            },
            Mode::Rotate => None,
        };
        match self.flush(keeper, job, mode, shutdown).await? {
            Flushed::Done => {}
            Flushed::Failed(error) => return self.failed(keeper, job, mode, error, shutdown).await,
            Flushed::CheckFailed => {
                count(mode, FAILED);
                tracing::warn!(
                    agent = %job.agent.id.as_prn().canonical(),
                    thread = %job.thread.uuid(),
                    "the flush turn ended after a failed permission check; the compaction failed, the failure is not counted, and the thread keeps its context"
                );
                return Ok(());
            }
            Flushed::ContextExceeded => return self.close(keeper, job, mode, CONTEXT_EXCEEDED, shutdown).await,
        }
        match cut {
            Some(cut) => self.summarize(keeper, job, &cut, context_tokens, shutdown).await,
            None => self.close(keeper, job, Mode::Rotate, DONE, shutdown).await,
        }
    }

    /// The cut of a `summarize` compaction, or `None` when the compaction would not help: then
    /// the outcome `ineffective` is counted (spec §13.2).
    async fn plan(&self, keeper: &LeaseKeeper, job: &CompactionJob, threshold: u32, shutdown: &CancellationToken) -> Flow<Option<Cut>> {
        let policy = &job.agent.context;
        let tail = match guarded(keeper, shutdown, self.ports.sessions.read_tail(&job.thread)).await {
            Ok(Ok(tail)) => tail,
            Err(why) => return Err(interrupted(job, "read_tail", why)),
            Ok(Err(e)) => {
                tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), error = %e, "the session of the thread cannot be read; no compaction after this run");
                return Err(CompactionStep::Next);
            }
        };
        match plan_cut(tail.summary.as_ref(), &tail.rows, policy.verbatim_runs, threshold, job.overhead_tokens, policy.summary_max_tokens) {
            Ok(cut) => Ok(Some(cut)),
            Err(why) => {
                count(Mode::Summarize, INEFFECTIVE);
                tracing::warn!(
                    agent = %job.agent.id.as_prn().canonical(),
                    thread = %job.thread.uuid(),
                    reason = ?why,
                    "a summary would not bring the context under the threshold; no compaction after this run"
                );
                Ok(None)
            }
        }
    }

    /// Step 5: the flush turn (spec §13.3) and the commit of its memory changes. An agent without
    /// the `memory` tool gets no flush: that is counted, and the compaction goes on.
    async fn flush(&self, keeper: &LeaseKeeper, job: &CompactionJob, mode: Mode, shutdown: &CancellationToken) -> Flow<Flushed> {
        let p = &self.ports;
        if !job.agent.tool_names.iter().any(|t| t == MEMORY_TOOL_NAME) {
            count(mode, NO_MEMORY_TOOL);
            return Ok(Flushed::Done);
        }
        // No model call on a lost lease or after a shutdown.
        check(job, "flush", keeper, shutdown)?;
        // A new workspace, so the memory text is the memory as it is after the run commit.
        let scope = MemoryScope::new(job.agent.id.clone(), job.principal.clone());
        let ws = Arc::new(Mutex::new(MemoryWorkspace::new(p.memory.clone(), scope, self.settings.caps)));
        let items = match guarded(keeper, shutdown, async { run_start_context(&mut *ws.lock().await).await }).await {
            Ok(Ok(items)) => items,
            Ok(Err(e)) => return Ok(Flushed::Failed(format!("the memory of the flush turn cannot be read: {e}"))),
            Err(why) => return Err(interrupted(job, "flush_memory", why)),
        };
        // The read can take long. No flush model call on a lost lease or after a shutdown during it.
        check(job, "flush", keeper, shutdown)?;
        let nonce = (p.nonce)();
        let cancel = keeper.cancellation();
        let spec = FlushSpec {
            agent: job.agent.clone(),
            run: job.run.clone(),
            principal: job.principal.clone(),
            calls: job.calls.clone(),
            thread: job.thread,
            turn: UserTurn {
                memory: (!items.is_empty()).then(|| render_run_start(&items, &nonce)),
                events: FLUSH_REQUEST.to_owned(),
            },
            workspace: ws.clone(),
            cancel: cancel.clone(),
            limits: RunLimits {
                max_turns: FLUSH_MAX_TURNS,
                timeout: self.settings.limits.timeout,
            },
        };
        // The turn token is a child of the keeper token, and a shutdown cancels it too, as for a run.
        let turn = p.runner.flush(spec);
        tokio::pin!(turn);
        let end = tokio::select! {
            biased;
            end = &mut turn => end,
            () = shutdown.cancelled() => {
                cancel.cancel();
                turn.await
            }
        };
        check(job, "flush", keeper, shutdown)?;
        match end {
            FlushEnd::Done => {}
            FlushEnd::CheckFailed => return Ok(Flushed::CheckFailed),
            FlushEnd::Failed { error } => return Ok(Flushed::Failed(error)),
            FlushEnd::ContextExceeded => {
                // The turns before the stop can have written memory. Commit it before the close.
                // A lost lease, an unknown outcome and `NotCompactable` end the compaction through
                // `sort_error` (the `?`). Any other commit error does not stop the close: the
                // thread does not fit the window any more.
                if let Err(error) = self.commit_flush_memory(keeper, job, &ws).await? {
                    tracing::warn!(
                        run = %job.run.uuid(),
                        agent = %job.agent.id.as_prn().canonical(),
                        thread = %job.thread.uuid(),
                        %error,
                        "the memory of the flush before the context close cannot be committed; the thread closes anyway"
                    );
                }
                return Ok(Flushed::ContextExceeded);
            }
            FlushEnd::Cancelled => return Ok(Flushed::Failed("the flush turn was cancelled".to_owned())),
        }
        Ok(match self.commit_flush_memory(keeper, job, &ws).await? {
            Ok(()) => Flushed::Done,
            Err(error) => Flushed::Failed(error),
        })
    }

    /// The fenced commit of the memory changes of a flush turn. A turn that changed no file writes
    /// nothing. A lost lease or an unknown outcome ends the compaction; any other error comes back
    /// as its text.
    async fn commit_flush_memory(&self, keeper: &LeaseKeeper, job: &CompactionJob, ws: &Mutex<MemoryWorkspace>) -> Flow<Result<(), String>> {
        let memory = ws.lock().await.take_changes();
        // Directory guards alone protect no change.
        if memory.changes.is_empty() {
            return Ok(Ok(()));
        }
        let record = FlushRecord {
            run: job.run.clone(),
            token: job.token,
            thread: job.thread,
            memory,
        };
        match keeper.commit_flush(record).await {
            Ok(()) => Ok(Ok(())),
            // `MemoryRejected` keeps only its `Display` text, never the path (spec §6.8).
            Err(e) => Ok(Err(sort_error(job, WRITE_FLUSH, e)?.to_string())),
        }
    }

    /// Step 7: the summary call (spec §13.4), then the commit of the `compacted` row.
    async fn summarize(&self, keeper: &LeaseKeeper, job: &CompactionJob, cut: &Cut, context_tokens: u64, shutdown: &CancellationToken) -> Flow<()> {
        let p = &self.ports;
        check(job, "summary", keeper, shutdown)?;
        let cancel = keeper.cancellation();
        let spec = SummarySpec {
            agent: job.agent.clone(),
            thread: job.thread,
            covers_through: cut.covers_through,
            max_tokens: job.agent.context.summary_max_tokens,
            cancel: cancel.clone(),
            timeout: self.settings.limits.timeout,
        };
        let call = p.summarizer.summarize(spec);
        tokio::pin!(call);
        let end = tokio::select! {
            biased;
            end = &mut call => end,
            () = shutdown.cancelled() => {
                cancel.cancel();
                call.await
            }
        };
        check(job, "summary", keeper, shutdown)?;
        let text = match end {
            SummaryEnd::Done { text } => text,
            SummaryEnd::ContextExceeded => return self.close(keeper, job, Mode::Summarize, CONTEXT_EXCEEDED, shutdown).await,
            SummaryEnd::Failed { error } => return self.failed(keeper, job, Mode::Summarize, error, shutdown).await,
            SummaryEnd::Cancelled => return self.failed(keeper, job, Mode::Summarize, "the summary call was cancelled".to_owned(), shutdown).await,
        };
        // The text of the model is untrusted: it is rendered once, here, with a new nonce.
        let rendered = render_summary(&text, &(p.nonce)());
        let record = CompactionRecord {
            run: job.run.clone(),
            token: job.token,
            thread: job.thread,
            summary: (p.compacted_row)(rendered, cut.original_count),
            covers_through: cut.covers_through,
            context_tokens: u32::try_from(context_tokens).unwrap_or(u32::MAX),
        };
        match keeper.commit_compaction(record).await {
            Ok(()) => {
                count(Mode::Summarize, DONE);
                Ok(())
            }
            Err(e) => {
                let e = sort_error(job, WRITE_COMPACTION, e)?;
                self.failed(keeper, job, Mode::Summarize, e.to_string(), shutdown).await
            }
        }
    }

    /// Close the thread and count `outcome`. A store error of the close is a failed compaction.
    async fn close(&self, keeper: &LeaseKeeper, job: &CompactionJob, mode: Mode, outcome: &'static str, shutdown: &CancellationToken) -> Flow<()> {
        // A `rotate` without the memory tool reaches this write right after the guard read.
        before_write(shutdown)?;
        match keeper.close_thread(close_record(job)).await {
            Ok(()) => {
                count(mode, outcome);
                Ok(())
            }
            Err(e) => {
                let e = sort_error(job, WRITE_CLOSE, e)?;
                self.failed(keeper, job, mode, e.to_string(), shutdown).await
            }
        }
    }

    /// Step 8, a failed compaction (spec §13.6): count it and add one to the failures of the
    /// thread. The thread stays as it was. At `MAX_COMPACTION_FAILURES` failures in a row the
    /// thread rotates (D7): the flush is tried once more, and its failure does not stop the close.
    /// The exception is a flush that fails its permission check (Ruling RF2): the thread then
    /// stays open with its context, and the next compaction tries the rotate again.
    async fn failed(&self, keeper: &LeaseKeeper, job: &CompactionJob, mode: Mode, error: String, shutdown: &CancellationToken) -> Flow<()> {
        count(mode, FAILED);
        tracing::warn!(agent = %job.agent.id.as_prn().canonical(), thread = %job.thread.uuid(), %error, "a compaction failed; the thread stays as it was");
        before_write(shutdown)?;
        let failures = match keeper.update_compaction_guard(guard_update(job, GuardWrite::Failed)).await {
            Ok(failures) => failures,
            Err(e) => {
                let e = sort_error(job, WRITE_GUARD, e)?;
                tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), error = %e, "the compaction failure cannot be counted on the thread");
                return Ok(());
            }
        };
        if failures < MAX_COMPACTION_FAILURES {
            return Ok(());
        }
        match self.flush(keeper, job, Mode::Rotate, shutdown).await? {
            Flushed::Done => {}
            Flushed::Failed(error) => tracing::warn!(thread = %job.thread.uuid(), %error, "the flush before the forced rotate failed; the thread closes anyway"),
            Flushed::CheckFailed => {
                tracing::warn!(thread = %job.thread.uuid(), "the flush before the forced rotate ended after a failed permission check; the thread stays open with its context");
                return Ok(());
            }
            Flushed::ContextExceeded => tracing::warn!(thread = %job.thread.uuid(), "the flush before the forced rotate does not fit the context; the thread closes anyway"),
        }
        before_write(shutdown)?;
        match keeper.close_thread(close_record(job)).await {
            Ok(()) => {
                count(Mode::Rotate, DONE);
                tracing::warn!(
                    agent = %job.agent.id.as_prn().canonical(),
                    thread = %job.thread.uuid(),
                    failures,
                    "the compaction of the thread failed too many times in a row; the host closed the thread"
                );
            }
            Err(e) => {
                let e = sort_error(job, WRITE_CLOSE, e)?;
                tracing::warn!(run = %job.run.uuid(), thread = %job.thread.uuid(), error = %e, "the forced rotate cannot close the thread");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
