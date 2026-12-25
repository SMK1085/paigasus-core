// SPDX-License-Identifier: Apache-2.0

//! The unit tests of the compaction step, over the fakes of every port.

use std::sync::Arc;
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::compaction::render_summary;
use paigasus_agent_host_core::context::{Compaction, ContextPolicy, ModelLimits};
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::{AgentId, EventId, InboxId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::inbox::{EventStatus, InboxEvent};
use paigasus_agent_host_core::lease::{HeartbeatError, LeaseHandle};
use paigasus_agent_host_core::memory::{MEMORY_TOOL_NAME, MemoryCaps, MemoryPath, MemoryScope};
use paigasus_agent_host_core::ports::{MemoryApplyError, MemoryStore, SessionTail};
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::run::{CommitError, GuardWrite, LeaseToken, RunUsage, SessionRow, StoredRow, ThreadGuard};
use paigasus_observability::names;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{FLUSH_MAX_TURNS, OUTCOMES, POLICIES, prime_compaction_metrics};
use crate::adapters::helikon::session::compacted_row;
use crate::application::lease_keeper::KeeperTiming;
use crate::application::worker::breaker::HostFaultSettings;
use crate::application::worker::ports::{FlushEnd, RunEnd, RunLimits, RunOutput, SummaryEnd};
use crate::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use crate::application::worker::test_fakes::{
    CommitterCall, Counters, FakeCapabilities, FakeClaims, FakeCommitter, FakeLeases, FakeResolver, FakeRunner, FakeScreen, FakeSessionReader, FakeSummarizer, TestMemoryStore, empty_tail,
    resolved_agent,
};

const NONCE: &str = "N1";
const SUMMARY: &str = "the facts and the open tasks";
/// The input room is 10000, so the default threshold is 6000.
const LIMITS: ModelLimits = ModelLimits {
    max_output_tokens: 1000,
    context_window_tokens: 11_000,
};
const OVER: u64 = 7000;
const RUN_TIMEOUT: Duration = Duration::from_secs(300);

fn nonce() -> String {
    NONCE.to_owned()
}

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn inbox() -> InboxId {
    InboxId::new(u(1), u(2))
}

fn agent_id() -> AgentId {
    AgentId::new(u(1), u(5))
}

fn thread() -> ThreadId {
    ThreadId::from_uuid(u(300))
}

fn event() -> InboxEvent {
    InboxEvent {
        id: EventId::from_uuid(u(101)),
        inbox: inbox(),
        source: "urn:test".into(),
        ce_id: "1".into(),
        ce_type: "agents.e1".into(),
        thread: None,
        received_at: jiff::Timestamp::UNIX_EPOCH,
        status: EventStatus::Pending,
        attempts: 1,
        not_before: jiff::Timestamp::UNIX_EPOCH,
        claimed_run: None,
        envelope: json!({}),
        data: json!({"n": 1}),
    }
}

fn claim() -> Claim {
    Claim {
        run: RunId::new(u(1), u(201)),
        thread: thread(),
        lease_token: LeaseToken(1),
        fresh_thread: false,
        events: vec![event()],
    }
}

/// Four earlier runs of two rows each, at the sequences 0 to 7.
fn tail() -> SessionTail {
    let rows = (0..8)
        .map(|seq: i64| StoredRow {
            sequence: seq,
            run: RunId::new(u(1), u(400 + (seq / 2) as u128)),
            row: SessionRow {
                kind: "user_message".into(),
                payload: json!({"type": "user_message", "text": format!("m{seq}")}),
            },
        })
        .collect();
    SessionTail {
        summary: None,
        covers_through: None,
        rows,
    }
}

fn settings() -> WorkerSettings {
    WorkerSettings {
        timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
        outbox_max_messages_per_run: 5,
        claim: ClaimConfig {
            batch_limit: 20,
            max_attempts: 5,
            thread_ttl: Duration::from_secs(86400),
        },
        timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
        limits: RunLimits { max_turns: 16, timeout: RUN_TIMEOUT },
        retry: RetryPolicy {
            base: Duration::from_secs(30),
            max: Duration::from_secs(1800),
        },
        max_runs_per_lease: 8,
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

/// A run output with `end` and a last model call of `context` input tokens.
fn output(end: RunEnd, context: Option<u64>) -> RunOutput {
    RunOutput {
        end,
        session: Vec::new(),
        last_call_usage: context.map(|input_tokens| RunUsage { input_tokens, ..RunUsage::default() }),
        usage: None,
        overhead_tokens: 100,
    }
}

struct Parts {
    policy: ContextPolicy,
    memory_tool: bool,
    runner: FakeRunner,
    guard: ThreadGuard,
    tail: SessionTail,
    summary: Vec<SummaryEnd>,
    compaction_results: Vec<Result<u32, CommitError>>,
    memory_sink: bool,
    /// The delay of each memory read after the run commit, as test time. It needs `memory_sink`.
    memory_get_delay: Duration,
    summary_waits: bool,
    heartbeat: Result<(), HeartbeatError>,
    /// The delay of the guard read after the run commit, as test time.
    guard_read_delay: Duration,
    /// The guard read hangs and never returns.
    guard_read_blocks: bool,
    /// The tail read hangs and never returns.
    tail_read_blocks: bool,
    /// Each memory read after the run commit hangs and never returns.
    memory_get_blocks: bool,
}

impl Default for Parts {
    fn default() -> Self {
        Self {
            policy: ContextPolicy::default(),
            memory_tool: true,
            runner: FakeRunner::new(output(completed(), Some(OVER))),
            guard: ThreadGuard::default(),
            tail: tail(),
            summary: vec![SummaryEnd::Done { text: SUMMARY.to_owned() }],
            compaction_results: Vec::new(),
            memory_sink: false,
            memory_get_delay: Duration::ZERO,
            summary_waits: false,
            heartbeat: Ok(()),
            guard_read_delay: Duration::ZERO,
            guard_read_blocks: false,
            tail_read_blocks: false,
            memory_get_blocks: false,
        }
    }
}

struct Rig {
    leases: Arc<FakeLeases>,
    memory: Arc<TestMemoryStore>,
    committer: Arc<FakeCommitter>,
    runner: Arc<FakeRunner>,
    sessions: Arc<FakeSessionReader>,
    summarizer: Arc<FakeSummarizer>,
    worker: RunWorker,
}

fn rig(parts: Parts) -> Rig {
    let leases = Arc::new(FakeLeases::new(parts.heartbeat));
    let memory = Arc::new(TestMemoryStore {
        get_delay: parts.memory_get_delay,
        get_blocks: parts.memory_get_blocks,
        delay_after_apply: true,
        ..TestMemoryStore::default()
    });
    let committer = Arc::new(FakeCommitter::for_compaction(parts.compaction_results, parts.memory_sink.then(|| memory.clone())));
    let mut summarizer = FakeSummarizer::new(parts.summary);
    summarizer.committer = Some(committer.clone());
    summarizer.waits_for_cancel = parts.summary_waits;
    let summarizer = Arc::new(summarizer);
    let runner = Arc::new(parts.runner);
    let mut sessions = FakeSessionReader::new(parts.guard, parts.tail);
    sessions.guard_read_delay = parts.guard_read_delay;
    sessions.guard_read_blocks = parts.guard_read_blocks;
    sessions.tail_read_blocks = parts.tail_read_blocks;
    let sessions = Arc::new(sessions);
    let mut resolved = resolved_agent(agent_id(), PrincipalId::from_uuid(u(6)));
    resolved.definition.context = parts.policy;
    if parts.memory_tool {
        resolved.definition.tool_names = vec![MEMORY_TOOL_NAME.to_owned()];
    }
    let ports = WorkerPorts {
        timers: None,
        approvals: None,
        ids: std::sync::Arc::new(paigasus_agent_host_core::timer::fake::SeqIds::default()),
        leases: leases.clone(),
        claims: Arc::new(FakeClaims::new(vec![claim()])),
        committer: committer.clone(),
        resolver: Arc::new(FakeResolver::new(Ok(resolved))),
        screen: Arc::new(FakeScreen::default()),
        runner: runner.clone(),
        memory: memory.clone(),
        faults: Arc::new(NoFaults),
        nonce,
        sessions: sessions.clone(),
        summarizer: summarizer.clone(),
        capabilities: Arc::new(FakeCapabilities(Some(LIMITS))),
        compacted_row,
        principals: Arc::new(crate::application::worker::test_fakes::FakePrincipalCheck::member()),
        resolutions: Arc::new(crate::application::worker::test_fakes::FakeResolutions::default()),
        sandbox: None,
    };
    Rig {
        leases,
        memory,
        committer,
        runner,
        sessions,
        summarizer,
        worker: RunWorker::new(ports, settings()),
    }
}

fn handle() -> LeaseHandle {
    LeaseHandle::new(inbox(), LeaseToken(1), "w".into())
}

impl Rig {
    async fn serve(&self) -> LeaseEnd {
        self.worker.serve(handle(), &CancellationToken::new()).await
    }

    /// The committer calls by name, in call order.
    fn calls(&self) -> Vec<String> {
        self.committer
            .calls()
            .iter()
            .map(|c| match c {
                CommitterCall::Commit(_) => "Commit".to_owned(),
                CommitterCall::Flush(_) => "Flush".to_owned(),
                CommitterCall::Compaction(_) => "Compaction".to_owned(),
                CommitterCall::CloseThread(_) => "CloseThread".to_owned(),
                CommitterCall::Guard(g) => format!("Guard({:?})", g.write),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// True when the compaction read nothing, ran no model call and wrote nothing.
    fn untouched(&self) -> bool {
        self.sessions.reads() == (0, 0) && self.runner.flush_specs().is_empty() && self.summarizer.calls().is_empty() && self.calls() == ["Commit"]
    }
}

fn compactions(counters: &Counters, policy: &str, outcome: &str) -> u64 {
    counters.series(names::AGENT_HOST_COMPACTIONS_TOTAL, &[("policy", policy), ("outcome", outcome)])
}

fn total_compactions(counters: &Counters) -> u64 {
    counters.get(names::AGENT_HOST_COMPACTIONS_TOTAL, None)
}

fn policy(compaction: Compaction) -> ContextPolicy {
    ContextPolicy {
        compaction,
        summary_max_tokens: 256,
        ..ContextPolicy::default()
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_without_usage_does_not_compact() {
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), None)),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.untouched(), "{:?} {:?}", r.calls(), r.sessions.reads());
}

#[tokio::test(start_paused = true)]
async fn a_deterministic_or_transient_end_does_not_compact() {
    let ends = [
        RunEnd::Deterministic {
            error: "bad".into(),
            close_thread: false,
        },
        RunEnd::Transient {
            error: "later".into(),
            retry_after: None,
        },
    ];
    for end in ends {
        let r = rig(Parts {
            runner: FakeRunner::new(output(end.clone(), Some(OVER))),
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert_eq!(r.sessions.reads(), (0, 0), "{end:?}");
        assert!(r.runner.flush_specs().is_empty(), "{end:?}");
        assert!(r.summarizer.calls().is_empty(), "{end:?}");
        assert!(r.calls().iter().all(|c| c == "Commit" || c.starts_with("BackOff")), "{end:?}: {:?}", r.calls());
    }
}

#[tokio::test(start_paused = true)]
async fn off_does_not_read_the_guard() {
    let r = rig(Parts {
        policy: policy(Compaction::Off),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.untouched(), "{:?} {:?}", r.calls(), r.sessions.reads());
}

#[tokio::test(start_paused = true)]
async fn summarize_flushes_commits_the_memory_then_summarizes_then_commits_the_row() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        policy: policy(Compaction::Summarize),
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_write("/notes/index.md", "kept"),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);

    assert_eq!(r.calls(), ["Commit", "Flush", "Compaction"]);
    assert_eq!(r.summarizer.writes_before(), [2], "the summary call runs after the flush commit and before the compaction commit");
    assert_eq!(r.summarizer.calls(), [3], "the summary covers the two older runs");
    assert_eq!(r.summarizer.max_tokens(), [256]);
    let calls = r.committer.calls();
    let CommitterCall::Flush(flush) = &calls[1] else { panic!("{calls:?}") };
    assert_eq!(flush.run, claim().run);
    assert_eq!(flush.thread, thread());
    assert_eq!(flush.memory.changes.len(), 1);
    let CommitterCall::Compaction(record) = &calls[2] else { panic!("{calls:?}") };
    assert_eq!(record.run, claim().run);
    assert_eq!(record.token, LeaseToken(1));
    assert_eq!(record.covers_through, 3);
    assert_eq!(record.context_tokens, 7000);
    assert_eq!(record.summary.kind, "compacted");
    assert_eq!(record.summary.payload["summary"], render_summary(SUMMARY, NONCE).as_str(), "the stored summary is the rendered block");
    assert_eq!(record.summary.payload["original_count"], 4);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "done"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

#[tokio::test(start_paused = true)]
async fn a_flush_with_no_change_writes_no_flush_commit() {
    let r = rig(Parts::default());
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.runner.flush_specs().len(), 1);
    assert_eq!(r.calls(), ["Commit", "Compaction"]);
}

#[tokio::test(start_paused = true)]
async fn an_agent_without_memory_gets_no_flush() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        memory_tool: false,
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.runner.flush_specs().is_empty());
    assert_eq!(r.calls(), ["Commit", "Compaction"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "no_memory_tool"), 1);
    assert_eq!(compactions(&counters, "summarize", "done"), 1);
    assert_eq!(total_compactions(&counters), 2);
}

#[tokio::test(start_paused = true)]
async fn the_flush_turn_has_five_turns_and_the_run_timeout() {
    let r = rig(Parts::default());
    assert_eq!(r.serve().await, LeaseEnd::Released);
    let flushes = r.runner.flush_specs();
    assert_eq!(flushes.len(), 1);
    assert_eq!(flushes[0].agent, agent_id());
    assert_eq!(
        flushes[0].limits,
        RunLimits {
            max_turns: FLUSH_MAX_TURNS,
            timeout: RUN_TIMEOUT
        }
    );
    assert_eq!(FLUSH_MAX_TURNS, 5);
}

#[tokio::test(start_paused = true)]
async fn the_flush_turn_loads_memory_after_the_run_commit() {
    let mut runner = FakeRunner::new(output(completed(), Some(OVER)));
    runner.write = Some(("/notes/index.md", "noted by the run"));
    let r = rig(Parts {
        runner,
        memory_sink: true,
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.runner.turns()[0].memory, None, "the run started with no memory file");
    let flush = &r.runner.flush_specs()[0];
    let memory = flush.turn.memory.as_deref().expect("the flush turn has the memory of the run");
    assert!(memory.starts_with("<memory-N1") && memory.contains("noted by the run"), "{memory}");
}

#[tokio::test(start_paused = true)]
async fn a_failed_flush_is_failed_with_no_summary() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_ends(vec![FlushEnd::Failed { error: "refused".into() }]),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit", "Guard(Failed)"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "failed"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

#[tokio::test(start_paused = true)]
async fn a_rejected_flush_memory_is_failed() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let path = MemoryPath::parse("/notes/index.md").expect("path");
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_write("/notes/index.md", "kept"),
        compaction_results: vec![Err(CommitError::MemoryRejected(MemoryApplyError::Conflict { path }))],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit", "Flush", "Guard(Failed)"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "failed"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_summary_keeps_the_flush_memory() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_write("/notes/index.md", "kept"),
        summary: vec![SummaryEnd::Failed { error: "no finish".into() }],
        memory_sink: true,
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.summarizer.calls().len(), 1);
    assert_eq!(r.calls(), ["Commit", "Flush", "Guard(Failed)"]);
    // The flush memory is in the store, although the summary failed.
    let scope = MemoryScope::new(agent_id(), PrincipalId::from_uuid(u(6)));
    let file = r.memory.get(&scope, &MemoryPath::parse("/notes/index.md").expect("path")).await.expect("read");
    assert!(file.is_some(), "the flushed file is present after the failed summary");
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "failed"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

#[tokio::test(start_paused = true)]
async fn the_third_failure_rotates() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_write("/notes/index.md", "kept"),
        guard: ThreadGuard {
            failures: 2,
            ..ThreadGuard::default()
        },
        summary: vec![SummaryEnd::Failed { error: "no finish".into() }],
        // The first flush commit, then the guard write returns the third failure.
        compaction_results: vec![Ok(0), Ok(3)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    let flushes = r.runner.flush_specs();
    assert_eq!(flushes.len(), 2, "the forced rotate tries the flush once more");
    // SMA-793 I1: the two flush turns have the run id and the turn of the run, so they continue
    // its call index counter. The run took index 0.
    assert_eq!(flushes.iter().map(|f| f.call_index).collect::<Vec<_>>(), [1, 2], "one counter for the run and both flushes");
    assert_eq!(r.calls(), ["Commit", "Flush", "Guard(Failed)", "Flush", "CloseThread"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "failed"), 1);
    assert_eq!(compactions(&counters, "rotate", "done"), 1);
    assert_eq!(total_compactions(&counters), 2);
}

/// Ruling RF2: a flush that ends with a failed permission check does not count toward
/// `MAX_COMPACTION_FAILURES`. Three such flushes in a row (guard failures 0, 1 and 2 before each)
/// write no failure to the guard and do not rotate the thread, so an outage drops no context.
#[tokio::test(start_paused = true)]
async fn three_check_failed_flushes_in_a_row_do_not_rotate_the_thread() {
    for failures in 0..3 {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let r = rig(Parts {
            runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_ends(vec![FlushEnd::CheckFailed]),
            guard: ThreadGuard { failures, ..ThreadGuard::default() },
            // If the guard were written, it would return the next failure count.
            compaction_results: vec![Ok(failures + 1)],
            ..Parts::default()
        });
        assert_eq!(r.serve().await, LeaseEnd::Released);
        assert!(r.summarizer.calls().is_empty());
        assert_eq!(r.runner.flush_specs().len(), 1, "no forced rotate flush (failures before: {failures})");
        assert_eq!(r.calls(), ["Commit"], "no guard write and no close (failures before: {failures})");
        let counters = Counters::take(&recorder);
        assert_eq!(compactions(&counters, "summarize", "failed"), 1, "the failed compaction is still counted");
        assert_eq!(total_compactions(&counters), 1);
    }
}

/// Ruling RF2, the other side: a flush failure that is not a failed check still counts, and the
/// third one rotates the thread.
#[tokio::test(start_paused = true)]
async fn a_third_non_check_flush_failure_still_rotates() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_ends(vec![FlushEnd::Failed { error: "refused".into() }, FlushEnd::Done]),
        guard: ThreadGuard {
            failures: 2,
            ..ThreadGuard::default()
        },
        compaction_results: vec![Ok(3)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.calls(), ["Commit", "Guard(Failed)", "CloseThread"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "failed"), 1);
    assert_eq!(compactions(&counters, "rotate", "done"), 1);
}

/// SMA-793 sweep, item 8: the compaction finds a check-failed flush by its TYPE, not by its text.
/// An ordinary failure whose text equals the model-facing deny text still counts as a failure, and
/// the third one rotates the thread.
#[tokio::test(start_paused = true)]
async fn an_ordinary_failure_with_the_check_failed_text_still_counts() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_ends(vec![
            FlushEnd::Failed {
                error: paigasus_agent_host_core::permission::CHECK_FAILED.to_owned(),
            },
            FlushEnd::Done,
        ]),
        guard: ThreadGuard {
            failures: 2,
            ..ThreadGuard::default()
        },
        compaction_results: vec![Ok(3)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.calls(), ["Commit", "Guard(Failed)", "CloseThread"], "counted, then the forced rotate closes");
}

/// Ruling RF2 in the forced rotate: after three counted failures, a flush that fails its permission
/// check does not close the thread. The thread keeps its context; the count stays, so the next
/// compaction tries the rotate again.
#[tokio::test(start_paused = true)]
async fn a_check_failed_flush_before_the_forced_rotate_keeps_the_thread() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_ends(vec![FlushEnd::Failed { error: "refused".into() }, FlushEnd::CheckFailed]),
        guard: ThreadGuard {
            failures: 2,
            ..ThreadGuard::default()
        },
        compaction_results: vec![Ok(3)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.runner.flush_specs().len(), 2, "the forced rotate tried the flush");
    assert_eq!(r.calls(), ["Commit", "Guard(Failed)"], "no close after a check-failed flush");
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "failed"), 1);
    assert_eq!(compactions(&counters, "rotate", "done"), 0);
}

#[tokio::test(start_paused = true)]
async fn context_exceeded_in_the_flush_closes_the_thread() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_ends(vec![FlushEnd::ContextExceeded]),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit", "CloseThread"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "context_exceeded"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

/// The flush wrote memory, then its last model call filled the window (or got the 400 error).
/// The host commits that memory first, then closes the thread.
#[tokio::test(start_paused = true)]
async fn context_exceeded_in_the_flush_commits_its_memory_then_closes_the_thread() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER)))
            .with_flush_write("/notes/index.md", "kept")
            .with_flush_ends(vec![FlushEnd::ContextExceeded]),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit", "Flush", "CloseThread"]);
    let calls = r.committer.calls();
    let CommitterCall::Flush(flush) = &calls[1] else { panic!("{calls:?}") };
    assert_eq!(flush.memory.changes.len(), 1, "the memory of the flush is committed");
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "context_exceeded"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

/// A rejected flush commit does not stop the close: the thread does not fit the window any more.
#[tokio::test(start_paused = true)]
async fn a_rejected_flush_commit_after_context_exceeded_still_closes_the_thread() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let path = MemoryPath::parse("/notes/index.md").expect("path");
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER)))
            .with_flush_write("/notes/index.md", "kept")
            .with_flush_ends(vec![FlushEnd::ContextExceeded]),
        compaction_results: vec![Err(CommitError::MemoryRejected(MemoryApplyError::Conflict { path }))],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.calls(), ["Commit", "Flush", "CloseThread"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "context_exceeded"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

/// A lost lease in the flush commit after `ContextExceeded` drops the lease and writes nothing more.
#[tokio::test(start_paused = true)]
async fn a_lost_lease_in_the_flush_commit_after_context_exceeded_drops_the_lease() {
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER)))
            .with_flush_write("/notes/index.md", "kept")
            .with_flush_ends(vec![FlushEnd::ContextExceeded]),
        compaction_results: vec![Err(CommitError::LeaseLost)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Dropped);
    assert_eq!(r.calls(), ["Commit", "Flush"], "nothing is written after the lost lease");
}

#[tokio::test(start_paused = true)]
async fn context_exceeded_in_the_summary_closes_the_thread() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        summary: vec![SummaryEnd::ContextExceeded],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.runner.flush_specs().len(), 1, "no second flush before the close");
    assert_eq!(r.calls(), ["Commit", "CloseThread"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "context_exceeded"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

#[tokio::test(start_paused = true)]
async fn rotate_flushes_then_closes() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        policy: policy(Compaction::Rotate),
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_write("/notes/index.md", "kept"),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.sessions.reads(), (1, 0), "rotate reads no tail");
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit", "Flush", "CloseThread"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "rotate", "done"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

#[tokio::test(start_paused = true)]
async fn an_ineffective_plan_is_counted_and_nothing_runs() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        tail: empty_tail(),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.sessions.reads(), (1, 1));
    assert!(r.runner.flush_specs().is_empty());
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "ineffective"), 1);
    assert_eq!(total_compactions(&counters), 1);
}

#[tokio::test(start_paused = true)]
async fn the_wait_margin_counts_ineffective() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (logs, _log_guard) = paigasus_logging::test_support::capture_logs();
    // 7000 is over the threshold 6000, but under the mark 6500 plus a fifth of the threshold.
    let r = rig(Parts {
        guard: ThreadGuard {
            compacted_at_tokens: Some(6500),
            ..ThreadGuard::default()
        },
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.sessions.reads(), (1, 0));
    assert!(r.runner.flush_specs().is_empty());
    assert_eq!(r.calls(), ["Commit"]);
    let counters = Counters::take(&recorder);
    assert_eq!(compactions(&counters, "summarize", "ineffective"), 1);
    assert_eq!(total_compactions(&counters), 1);
    let text = logs.text();
    assert_eq!(text.lines().filter(|l| l.contains("WARN")).count(), 1, "{text}");
}

#[tokio::test(start_paused = true)]
async fn below_the_threshold_with_a_mark_clears_it() {
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(5000))),
        guard: ThreadGuard {
            compacted_at_tokens: Some(6500),
            ..ThreadGuard::default()
        },
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.calls(), ["Commit", "Guard(ClearMark)"]);
    let calls = r.committer.calls();
    let CommitterCall::Guard(g) = &calls[1] else { panic!("{calls:?}") };
    assert_eq!(g.write, GuardWrite::ClearMark);
    assert_eq!(g.thread, thread());
}

#[tokio::test(start_paused = true)]
async fn a_clamped_threshold_warns_once_per_check() {
    let (logs, _log_guard) = paigasus_logging::test_support::capture_logs();
    let r = rig(Parts {
        policy: ContextPolicy {
            compact_at_tokens: Some(20_000),
            ..policy(Compaction::Summarize)
        },
        // Over the room of 10000, so the clamped threshold fires.
        runner: FakeRunner::new(output(completed(), Some(10_500))),
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    let text = logs.text();
    let prn = agent_id().as_prn().canonical();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("WARN") && l.contains("clamp")).collect();
    assert_eq!(warns.len(), 1, "{text}");
    assert!(warns[0].contains(&prn) && warns[0].contains("20000") && warns[0].contains("10000"), "{}", warns[0]);
}

#[tokio::test(start_paused = true)]
async fn a_lost_lease_in_a_write_drops_the_lease() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        compaction_results: vec![Err(CommitError::LeaseLost)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Dropped);
    assert_eq!(r.calls(), ["Commit", "Compaction"], "nothing is written after the lost lease");
    assert_eq!(r.leases.releases(), 0);
    let counters = Counters::take(&recorder);
    assert_eq!(total_compactions(&counters), 0);
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_the_flush_cancels_it() {
    // The fake flush ends as `Done` after its cancel, as runtime-tokio can.
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER)))
            .with_flush_write("/notes/index.md", "kept")
            .with_flush_waiting_for_cancel(),
        ..Parts::default()
    });
    let shutdown = CancellationToken::new();
    let (end, ()) = tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::join!(r.worker.serve(handle(), &shutdown), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        })
    })
    .await
    .expect("serve ends within one hour of test time");
    assert_eq!(end, LeaseEnd::Shutdown);
    assert_eq!(r.runner.flush_specs().len(), 1);
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit"], "a cancelled flush commits nothing");
    assert_eq!(r.leases.releases(), 1, "the lease is released");
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_the_memory_read_starts_no_flush() {
    let r = rig(Parts {
        // The run start read is fast. The flush read starts after the run commit and takes 10 s.
        memory_get_delay: Duration::from_secs(10),
        memory_sink: true,
        ..Parts::default()
    });
    let shutdown = CancellationToken::new();
    let (end, ()) = tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::join!(r.worker.serve(handle(), &shutdown), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        })
    })
    .await
    .expect("serve ends within one hour of test time");
    assert_eq!(end, LeaseEnd::Shutdown);
    assert!(r.runner.flush_specs().is_empty(), "no flush model call after the shutdown");
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit"]);
}

/// Serve with a shutdown 1 s into test time. The guard read takes 10 s, so the shutdown arrives
/// during the read.
async fn serve_with_shutdown_during_the_guard_read(r: &Rig) -> LeaseEnd {
    let shutdown = CancellationToken::new();
    let (end, ()) = tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::join!(r.worker.serve(handle(), &shutdown), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        })
    })
    .await
    .expect("serve ends within one hour of test time");
    end
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_the_guard_read_closes_no_thread() {
    // A `rotate` without the memory tool has no flush, so no model-call check runs before the close.
    let r = rig(Parts {
        policy: policy(Compaction::Rotate),
        memory_tool: false,
        guard_read_delay: Duration::from_secs(10),
        ..Parts::default()
    });
    assert_eq!(serve_with_shutdown_during_the_guard_read(&r).await, LeaseEnd::Shutdown);
    assert_eq!(r.sessions.reads(), (1, 0));
    assert_eq!(r.calls(), ["Commit"], "no write after the shutdown");
    assert_eq!(r.leases.releases(), 1, "the lease is released");
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_the_guard_read_clears_no_mark() {
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(5000))),
        guard: ThreadGuard {
            compacted_at_tokens: Some(6500),
            ..ThreadGuard::default()
        },
        guard_read_delay: Duration::from_secs(10),
        ..Parts::default()
    });
    assert_eq!(serve_with_shutdown_during_the_guard_read(&r).await, LeaseEnd::Shutdown);
    assert_eq!(r.calls(), ["Commit"], "no guard write after the shutdown");
    assert_eq!(r.leases.releases(), 1, "the lease is released");
}

#[tokio::test(start_paused = true)]
async fn not_compactable_stops_without_a_count() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        compaction_results: vec![Err(CommitError::NotCompactable)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert_eq!(r.calls(), ["Commit", "Compaction"]);
    let counters = Counters::take(&recorder);
    assert_eq!(total_compactions(&counters), 0);
}

#[tokio::test(start_paused = true)]
async fn compaction_time_is_not_in_the_run_duration() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_delay(Duration::from_secs(2)),
        ..Parts::default()
    });
    let before = tokio::time::Instant::now();
    assert_eq!(r.serve().await, LeaseEnd::Released);
    assert!(before.elapsed() >= Duration::from_secs(2), "the flush took its delay");
    assert_eq!(r.calls(), ["Commit", "Compaction"]);
    let samples: Vec<f64> = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, _, _, _)| key.key().name() == names::AGENT_HOST_RUN_DURATION_SECONDS)
        .flat_map(|(_, _, _, v)| match v {
            DebugValue::Histogram(h) => h.into_iter().map(|x| x.into_inner()).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(samples.len(), 1, "{samples:?}");
    assert!(samples[0] < 1.0, "the run duration holds no compaction time: {samples:?}");
}

#[test]
fn prime_sets_every_compaction_series_to_zero() {
    assert_eq!(POLICIES, ["summarize", "rotate"]);
    assert_eq!(OUTCOMES, ["done", "failed", "ineffective", "context_exceeded", "no_memory_tool"]);
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    prime_compaction_metrics();
    let mut series: Vec<(String, String, u64)> = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, _, _, _)| key.key().name() == names::AGENT_HOST_COMPACTIONS_TOTAL)
        .map(|(key, _, _, v)| {
            let labels: Vec<(String, String)> = key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
            assert_eq!(labels.len(), 2, "only the policy and the outcome label: {labels:?}");
            let get = |k: &str| labels.iter().find(|(lk, _)| lk == k).map(|(_, v)| v.clone()).expect("the label");
            let DebugValue::Counter(n) = v else { panic!("a counter") };
            (get("policy"), get("outcome"), n)
        })
        .collect();
    series.sort();
    let mut want: Vec<(String, String, u64)> = Vec::new();
    for policy in ["summarize", "rotate"] {
        for outcome in ["done", "failed", "ineffective", "context_exceeded", "no_memory_tool"] {
            want.push((policy.to_owned(), outcome.to_owned(), 0));
        }
    }
    want.sort();
    assert_eq!(series, want);
}

#[tokio::test(start_paused = true)]
async fn an_unknown_outcome_in_a_write_drops_the_lease_and_counts_it() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (logs, _log_guard) = paigasus_logging::test_support::capture_logs();
    let r = rig(Parts {
        runner: FakeRunner::new(output(completed(), Some(OVER))).with_flush_write("/notes/index.md", "kept"),
        compaction_results: vec![Err(CommitError::OutcomeUnknown)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Dropped);
    assert_eq!(r.calls(), ["Commit", "Flush"], "no write follows an unknown outcome");
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.leases.releases(), 0);
    let counters = Counters::take(&recorder);
    assert_eq!(counters.get(names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL, None), 1);
    assert_eq!(total_compactions(&counters), 0);
    let text = logs.text();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("WARN") && l.contains("outcome_unknown")).collect();
    assert_eq!(warns.len(), 1, "{text}");
    assert!(warns[0].contains("flush"), "{}", warns[0]);
}

#[tokio::test(start_paused = true)]
async fn a_lost_lease_in_a_write_is_logged_with_the_write() {
    let (logs, _log_guard) = paigasus_logging::test_support::capture_logs();
    let r = rig(Parts {
        compaction_results: vec![Err(CommitError::LeaseLost)],
        ..Parts::default()
    });
    assert_eq!(r.serve().await, LeaseEnd::Dropped);
    let text = logs.text();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("WARN") && l.contains("lease_lost")).collect();
    assert_eq!(warns.len(), 1, "{text}");
    assert!(warns[0].contains("write=\"compaction\"") || warns[0].contains("write=compaction"), "{}", warns[0]);
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_the_summary_commits_no_summary() {
    // The fake summary call ends as `Done` after its cancel, as the runtime can.
    let r = rig(Parts {
        summary_waits: true,
        ..Parts::default()
    });
    let shutdown = CancellationToken::new();
    let (end, ()) = tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::join!(r.worker.serve(handle(), &shutdown), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        })
    })
    .await
    .expect("serve ends within one hour of test time");
    assert_eq!(end, LeaseEnd::Shutdown);
    assert_eq!(r.summarizer.calls().len(), 1);
    assert_eq!(r.calls(), ["Commit"], "a cancelled summary call commits nothing");
    assert_eq!(r.leases.releases(), 1, "the lease is released");
}

#[tokio::test(start_paused = true)]
async fn a_lost_lease_during_the_summary_commits_no_summary() {
    let (logs, _log_guard) = paigasus_logging::test_support::capture_logs();
    // The heartbeat finds the lease lost while the summary call waits. The call then ends as
    // `Done`, as the runtime can.
    let r = rig(Parts {
        summary_waits: true,
        heartbeat: Err(HeartbeatError::LeaseLost),
        ..Parts::default()
    });
    let end = tokio::time::timeout(Duration::from_secs(3600), r.serve()).await.expect("serve ends within one hour of test time");
    assert_eq!(end, LeaseEnd::Dropped);
    assert_eq!(r.summarizer.calls().len(), 1);
    assert_eq!(r.calls(), ["Commit"], "a lost lease commits no summary");
    assert_eq!(r.leases.releases(), 0);
    let text = logs.text();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("WARN") && l.contains("lease_lost") && l.contains("summary")).collect();
    assert_eq!(warns.len(), 1, "{text}");
    assert!(warns[0].contains("phase=\"summary\"") || warns[0].contains("phase=summary"), "{}", warns[0]);
}

/// F6: the guard read hangs (a lock wait). A shutdown stops the read, the compaction ends as a
/// shutdown, and the worker releases the lease. The committed run stays committed.
#[tokio::test(start_paused = true)]
async fn a_shutdown_during_a_hung_read_guard_is_compaction_shutdown() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let r = rig(Parts {
        guard_read_blocks: true,
        ..Parts::default()
    });
    assert_eq!(serve_with_shutdown_during_the_guard_read(&r).await, LeaseEnd::Shutdown);
    assert_eq!(r.sessions.reads(), (1, 0));
    assert_eq!(r.runner.calls(), 1, "only the run called the model");
    assert!(r.runner.flush_specs().is_empty(), "no flush after the shutdown");
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit"], "no write after the shutdown");
    assert_eq!(r.leases.releases(), 1, "the lease is released");
    let counters = Counters::take(&recorder);
    assert_eq!(counters.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "completed"))), 1);
    assert_eq!(counters.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "shutdown"))), 0, "the run was committed before the shutdown");
    assert_eq!(total_compactions(&counters), 0);
}

/// F6: the tail read hangs. The heartbeat at 10 s finds the lease lost, the read stops, and the
/// worker drops the lease with a WARN that names the read.
#[tokio::test(start_paused = true)]
async fn a_lease_loss_during_read_tail_drops() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (logs, _log_guard) = paigasus_logging::test_support::capture_logs();
    let r = rig(Parts {
        tail_read_blocks: true,
        heartbeat: Err(HeartbeatError::LeaseLost),
        ..Parts::default()
    });
    let end = tokio::time::timeout(Duration::from_secs(3600), r.serve()).await.expect("serve ends within one hour of test time");
    assert_eq!(end, LeaseEnd::Dropped);
    assert_eq!(r.sessions.reads(), (1, 1));
    assert_eq!(r.runner.calls(), 1, "only the run called the model");
    assert!(r.runner.flush_specs().is_empty(), "no flush on a lost lease");
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit"], "no write on a lost lease");
    assert_eq!(r.leases.releases(), 0);
    let counters = Counters::take(&recorder);
    assert_eq!(counters.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "completed"))), 1);
    assert_eq!(counters.get(names::AGENT_HOST_RUNS_TOTAL, Some(("class", "discarded"))), 0, "the run was committed before the loss");
    assert_eq!(total_compactions(&counters), 0);
    let text = logs.text();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("WARN") && l.contains("lease_lost")).collect();
    assert_eq!(warns.len(), 1, "{text}");
    assert!(warns[0].contains("phase=\"read_tail\"") || warns[0].contains("phase=read_tail"), "{}", warns[0]);
}

/// F6: the memory read of the flush turn hangs. A shutdown stops the read, and no flush model
/// call starts.
#[tokio::test(start_paused = true)]
async fn a_shutdown_during_a_hung_flush_memory_read_starts_no_flush() {
    let r = rig(Parts {
        memory_get_blocks: true,
        memory_sink: true,
        ..Parts::default()
    });
    let shutdown = CancellationToken::new();
    let (end, ()) = tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::join!(r.worker.serve(handle(), &shutdown), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shutdown.cancel();
        })
    })
    .await
    .expect("serve ends within one hour of test time");
    assert_eq!(end, LeaseEnd::Shutdown);
    assert!(r.runner.flush_specs().is_empty(), "no flush model call after the shutdown");
    assert!(r.summarizer.calls().is_empty());
    assert_eq!(r.calls(), ["Commit"]);
    assert_eq!(r.leases.releases(), 1, "the lease is released");
}
