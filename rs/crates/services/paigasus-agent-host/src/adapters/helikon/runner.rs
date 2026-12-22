// SPDX-License-Identifier: Apache-2.0

//! `HelikonAgentRunner`: the `AgentRunner` port over `TokioRunner` (spec §6.5).

use std::sync::{Arc, LazyLock};
use std::time::Instant;

use async_trait::async_trait;
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::compaction::FLUSH_REQUEST;
use paigasus_agent_host_core::context::ModelLimits;
use paigasus_agent_host_core::ids::{PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::permission::ScreenMessages;
use paigasus_agent_host_core::run::{RunUsage, SessionRow, replace_nul};
use paigasus_helikon::core::{AgentInput, ContentPart, Item, RunConfig, Runner, Session, SessionError, SessionEvent, ToolDef, TracerHandle};
use paigasus_helikon::runtime_tokio::TokioRunner;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_telemetry::{INPUT_KEY, OUTPUT_KEY, set_content};
use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use super::call_recorder::CallRecorder;
use super::classify::{classify, flush_end, last_call_usage, run_usage, to_run_usage};
use super::context_metrics::{OverheadWarnings, UsagePhase, check_overhead, estimate_overhead, record_usage};
use super::model_catalog::ModelCatalog;
use super::model_registry::{ModelRegistry, SharedModel};
use super::permissions::{RunCtx, ToolCallPolicy, ToolTiers, run_context};
use super::resume::{resume_input, wrap_tools};
use super::session::{PgRunSession, UserTurns, to_session_row};
use super::{build_agent, build_flush_agent};
use crate::adapters::approvals::gate::RunDeferGate;
use crate::application::worker::ports::{AgentRunner, CallCounter, FlushEnd, FlushSpec, RunEnd, RunOutput, RunSpec, UserTurn};

/// The error text when the registry does not hold the model of the agent.
pub const MODEL_NOT_REGISTERED: &str = "the model of the agent is not registered";

/// The error of a run whose model is not registered while the live model catalog has no list
/// yet (SMA-986 C13): the wire reason `ErrorReason::ModelRegistryUnavailable`. The run is
/// transient, so it runs again once the catalog has its list.
pub static MODEL_REGISTRY_UNAVAILABLE: LazyLock<String> = LazyLock::new(|| ErrorReason::ModelRegistryUnavailable.as_wire_reason().expect("a declared reason is never the sentinel"));

/// Runs one agent turn through Helikon, with a `PgRunSession` on the thread of the run. Every tool
/// call of a run and of a flush turn goes through `policy` (SMA-793).
pub struct HelikonAgentRunner {
    db: DatabaseConnection,
    models: Arc<ModelRegistry>,
    overhead: OverheadWarnings,
    policy: Arc<ToolCallPolicy>,
    /// Set the input and the output of a run on the run span (spec §7.4, R11). Off by default.
    content_capture: bool,
    /// The live model catalog (SMA-986). `None` for a host with no `[gateway]`: it runs only the test model `scripted`.
    catalog: Option<Arc<ModelCatalog>>,
}

impl HelikonAgentRunner {
    #[must_use]
    pub fn new(db: DatabaseConnection, models: Arc<ModelRegistry>, policy: Arc<ToolCallPolicy>) -> Self {
        Self {
            db,
            models,
            overhead: OverheadWarnings::default(),
            policy,
            content_capture: false,
            catalog: None,
        }
    }

    /// The live model catalog that fills the registry (SMA-986). A run whose model is not
    /// registered while the catalog has no list ends with [`MODEL_REGISTRY_UNAVAILABLE`].
    #[must_use]
    pub fn with_catalog(mut self, catalog: Arc<ModelCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// The model of `agent` and its limits, from one state of the registry, or the error of its
    /// run or flush. With the catalog (SMA-986 C13), an agent outside the host org gets no model
    /// and a warning, as for an unknown model: the run must not spend the host org's key. A take
    /// filters such agents out first; this is the second line.
    fn model_of(&self, agent: &AgentDefinition) -> Result<(SharedModel, Option<ModelLimits>), String> {
        if let Some(catalog) = &self.catalog
            && catalog.is_ready()
            && catalog.host_org() != Some(agent.id.org())
        {
            tracing::warn!(agent = %agent.id.as_prn().canonical(), model = %agent.model_id, "the agent is not in the org of the host; no run");
            return Err(MODEL_NOT_REGISTERED.to_owned());
        }
        self.models.model_with_limits(&agent.model_id).ok_or_else(|| match &self.catalog {
            Some(catalog) if !catalog.is_ready() => MODEL_REGISTRY_UNAVAILABLE.clone(),
            _ => MODEL_NOT_REGISTERED.to_owned(),
        })
    }

    /// Set the input and the output of each run on the current span, for the exporters that opt
    /// in to content (spec §7.4). A flush turn never sets content (R15).
    #[must_use]
    pub fn with_content_capture(mut self, on: bool) -> Self {
        self.content_capture = on;
        self
    }
}

/// The Langfuse metadata of a run or a flush turn (spec §7.3): the tag only. The worker sets the
/// session id and the user id for the whole trace, so a second write here gives duplicates.
fn langfuse_tracer() -> TracerHandle {
    TracerHandle::builder().with_tag("agent-host").build()
}

/// The identity of a turn for its tool calls.
struct TurnIds<'a> {
    agent: &'a AgentDefinition,
    run: RunId,
    principal: PrincipalId,
    thread: ThreadId,
    /// The call index counter of the run. A flush turn gets the counter of its run.
    calls: CallCounter,
    /// The deferral gate of the turn. A flush turn gets [`RunDeferGate::none`].
    defer: Arc<RunDeferGate>,
}

/// The user context of a turn (spec §5.5, T15-7, T15-8). `first_user` is the first user message
/// of the history that the model reads (the summary after a compaction), or `fallback` when the
/// history has none. `new_user` is the user message that the turn adds. With `Some`, `turn` is
/// 1 + the user messages of that history, without the summary: the user turn since the last
/// compaction. With `None` (a resume with no rendered event, C55) the turn adds no user message:
/// the screen reads the last stored user message, and `turn` is the turn of that message, so the
/// re-check of an approved call reads the same facts as the call at defer time (spec §6.3). A
/// resume that adds a user message keeps those facts as the deferring turn: an approved call is
/// re-checked with them, and a new call of the model with the new message.
fn run_ctx(ids: TurnIds<'_>, turns: UserTurns, fallback: &str, new_user: Option<String>, tools: Arc<ToolTiers>) -> Arc<RunCtx> {
    let count = i64::try_from(turns.count).unwrap_or(i64::MAX - 1);
    let first_user = turns.first.unwrap_or_else(|| fallback.to_owned());
    let stored = |latest_user: String| ScreenMessages {
        instructions: ids.agent.instructions.clone(),
        first_user: first_user.clone(),
        latest_user,
    };
    let deferring = (new_user.is_some() && ids.defer.has_approved()).then(|| (count.max(1), Arc::new(stored(turns.latest.clone().unwrap_or_default()))));
    let (latest_user, turn) = match new_user {
        Some(text) => (text, count + 1),
        None => (turns.latest.unwrap_or_default(), count.max(1)),
    };
    let messages = stored(latest_user);
    let ctx = RunCtx::new(ids.agent.id.clone(), ids.principal, ids.thread, turn, ids.run, ids.calls, Arc::new(messages), tools, ids.defer);
    Arc::new(match deferring {
        Some((turn, messages)) => ctx.with_deferring_turn(turn, messages),
        None => ctx,
    })
}

/// The user turn as one user message: the memory text (when present), then the events.
pub(super) fn user_message(turn: UserTurn) -> Item {
    let mut content = Vec::with_capacity(2);
    if let Some(memory) = turn.memory {
        content.push(ContentPart::Text { text: memory });
    }
    content.push(ContentPart::Text { text: turn.events });
    Item::UserMessage { content }
}

#[async_trait]
impl AgentRunner for HelikonAgentRunner {
    async fn run(&self, spec: RunSpec) -> RunOutput {
        let span = tracing::Span::current();
        let tracer = langfuse_tracer();
        let (model, limits) = match self.model_of(&spec.agent) {
            Ok(found) => found,
            Err(error) => return RunOutput::of_end(RunEnd::Transient { error, retry_after: None }),
        };
        // The session reads the committed events here, before the run, so that the cache hint
        // knows where the stored history ends. The run reuses the same read. The read can wait on
        // a lock, so a cancel of the run (a shutdown or a lost lease) stops it (F6).
        let session = Arc::new(PgRunSession::new(self.db.clone(), spec.thread, spec.fresh_thread));
        let Some(read) = read_or_cancel(&session, &spec.cancel).await else {
            return RunOutput::of_end(RunEnd::Cancelled);
        };
        let (history_len, turns) = match read {
            Ok(read) => read,
            Err(e) => {
                return RunOutput::of_end(RunEnd::Transient {
                    error: replace_nul(&format!("the session of the thread cannot be read: {e}")),
                    retry_after: None,
                });
            }
        };
        // One recorder for this run only: its record cannot reach another run (M8).
        let recorder = CallRecorder::new(model);
        let (mut agent, tools) = match build_agent(
            &spec.agent,
            SharedModel::new(recorder.clone()),
            limits.map(|l| l.max_output_tokens),
            history_len,
            spec.workspace,
            spec.outbox,
            spec.timers,
            spec.sandbox.as_ref(),
        ) {
            Ok(built) => built,
            Err(e) => {
                return RunOutput::of_end(RunEnd::Deterministic {
                    error: e.to_string(),
                    close_thread: false,
                });
            }
        };
        let tool_defs: Vec<ToolDef> = agent.tools.iter().map(|t| ToolDef::from_tool::<RunCtx, _>(t.as_ref())).collect();
        let overhead = estimate_overhead(&spec.agent.instructions, &tool_defs, spec.turn.memory.as_deref());
        check_overhead(&spec.agent, overhead, &self.overhead, Instant::now());
        let ids = TurnIds {
            agent: &spec.agent,
            run: spec.run,
            principal: spec.principal,
            thread: spec.thread,
            calls: spec.calls,
            defer: Arc::clone(&spec.defer),
        };
        let deferral = spec.defer.deferral_on();
        // A resume with no rendered event adds no user message (C55).
        let adds_user = spec.resume.is_none() || !spec.turn.events.is_empty();
        let run_ctx = run_ctx(ids, turns, &spec.turn.events, adds_user.then(|| spec.turn.events.clone()), tools);
        let ctx = run_context(run_ctx, session.clone() as Arc<dyn Session>, spec.cancel, Arc::clone(&self.policy), tracer, deferral);
        if self.content_capture {
            set_content(&span, INPUT_KEY, &spec.turn.events);
        }
        let input = match spec.resume {
            // A resuming run (spec §6.11): the tools record each real invoke (C54), and the input
            // holds the resolutions. With no rendered event it holds no user message (C55).
            Some(resume) => {
                agent.tools = wrap_tools(std::mem::take(&mut agent.tools), resume.log);
                let turn = adds_user.then_some(spec.turn);
                resume_input(&resume.resolutions, turn)
            }
            None => {
                let mut input = AgentInput::new();
                input.messages = vec![user_message(spec.turn)];
                input
            }
        };
        let mut config = RunConfig::new().with_timeout(spec.limits.timeout);
        config.max_turns = spec.limits.max_turns;

        let result = TokioRunner.run(&agent, ctx, input, config).await;
        // A failed run counts the calls that reported usage (spec D4).
        let usage = run_usage(&result, recorder.total());
        if let Some(u) = &usage {
            record_usage(UsagePhase::Run, u);
        }
        let last_call = last_call_usage(&result);
        let end = classify(result, limits.map(|l| l.context_window_tokens), &recorder.last_call());
        if self.content_capture
            && let RunEnd::Completed { output, .. } | RunEnd::Stopped { output, .. } = &end
        {
            set_content(&span, OUTPUT_KEY, output);
        }
        finish(end, last_call, usage.as_ref().map(to_run_usage), overhead.total(), &session.take_buffer(), to_session_row)
    }

    async fn flush(&self, spec: FlushSpec) -> FlushEnd {
        let tracer = langfuse_tracer();
        let (model, limits) = match self.model_of(&spec.agent) {
            Ok(found) => found,
            Err(error) => return FlushEnd::Failed { error },
        };
        // The flush reads the whole stored history, also on the first run of a thread (the thread
        // can hold rows then). It stores no rows: the buffer of the session is dropped.
        let session = Arc::new(PgRunSession::new(self.db.clone(), spec.thread, false));
        let Some(read) = read_or_cancel(&session, &spec.cancel).await else {
            return FlushEnd::Cancelled;
        };
        let (history_len, turns) = match read {
            Ok(read) => read,
            Err(e) => {
                return FlushEnd::Failed {
                    error: replace_nul(&format!("the session of the thread cannot be read: {e}")),
                };
            }
        };
        // One recorder for this flush only (M8).
        let recorder = CallRecorder::new(model);
        let (agent, tools) = match build_flush_agent(&spec.agent, SharedModel::new(recorder.clone()), limits.map(|l| l.max_output_tokens), history_len, spec.workspace) {
            Ok(built) => built,
            Err(e) => return FlushEnd::Failed { error: e.to_string() },
        };
        // The flush turn runs `memory` for the inbox principal, so it goes through the same
        // policy as a run (T15-2). Its records name the run before the compaction.
        let ids = TurnIds {
            agent: &spec.agent,
            run: spec.run,
            principal: spec.principal,
            thread: spec.thread,
            calls: spec.calls,
            // A flush turn has no approver: it never defers (spec §6.3).
            defer: Arc::new(RunDeferGate::none()),
        };
        let run_ctx = run_ctx(ids, turns, FLUSH_REQUEST, Some(FLUSH_REQUEST.to_owned()), tools);
        let ctx = run_context(Arc::clone(&run_ctx), session as Arc<dyn Session>, spec.cancel, Arc::clone(&self.policy), tracer, false);
        let mut input = AgentInput::new();
        input.messages = vec![user_message(UserTurn {
            memory: spec.turn.memory,
            events: FLUSH_REQUEST.to_owned(),
        })];
        let mut config = RunConfig::new().with_timeout(spec.limits.timeout);
        config.max_turns = spec.limits.max_turns;

        let result = TokioRunner.run(&agent, ctx, input, config).await;
        if let Some(u) = &run_usage(&result, recorder.total()) {
            record_usage(UsagePhase::Flush, u);
        }
        flush_outcome(flush_end(result, limits.map(|l| l.context_window_tokens), &recorder.last_call()), run_ctx.check_failed())
    }
}

/// The end of a flush turn after its checks (T15-3). A turn that finished after a failure of the
/// decision path is `Failed`: the summary or the rotate must not drop context that the agent could
/// not save. A policy Deny is not a failure, so the turn stays `Done`. An ordinary failure (turn
/// limit, timeout) after a check failure is also `CheckFailed`, so the compaction does not count
/// it toward its failure limit (RF2). An overflow stays `ContextExceeded` (RM1), and a cancel stays.
fn flush_outcome(end: FlushEnd, check_failed: bool) -> FlushEnd {
    match end {
        FlushEnd::Done | FlushEnd::Failed { .. } if check_failed => FlushEnd::CheckFailed,
        end => end,
    }
}

/// The stored history length and the user turns of `session`, or `None` when `cancel` ends first
/// (F6). The worker races the whole run with its shutdown token, but on a shutdown it cancels the
/// run token and waits for the run. So the read before the model loop must watch the token itself.
/// A cancel that is already set wins, and the read does not start. Both values come from the one
/// committed read of the session. A dropped read changes no data: the session is local to this
/// call, the read is one query outside a transaction, and a dropped
/// `OnceCell::get_or_try_init` leaves the cell empty.
async fn read_or_cancel(session: &PgRunSession, cancel: &CancellationToken) -> Option<Result<(usize, UserTurns), SessionError>> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        read = async { Ok((session.history_len().await?, session.user_turns().await?)) } => Some(read),
    }
}

/// The output of a run. Only a full commit (Completed, Stopped, Deferred) writes session rows (spec §6.7,
/// §6.8), so only those ends carry rows, and only for them a serialize error makes the end
/// transient. Every other end carries no rows, and its class does not change. `to_row` is a
/// parameter so that a test can make a serialize error: a real `SessionEvent` does not fail.
/// The usage of the last model call, the usage of all calls and the overhead estimate go into every output: they describe
/// what the run did, whatever its end.
fn finish(
    end: RunEnd,
    last_call_usage: Option<RunUsage>,
    usage: Option<RunUsage>,
    overhead_tokens: u64,
    events: &[SessionEvent],
    to_row: impl Fn(&SessionEvent) -> Result<SessionRow, serde_json::Error>,
) -> RunOutput {
    let output = |end, session| RunOutput {
        end,
        session,
        last_call_usage,
        usage,
        overhead_tokens,
    };
    if !matches!(end, RunEnd::Completed { .. } | RunEnd::Stopped { .. } | RunEnd::Deferred { .. }) {
        return output(end, Vec::new());
    }
    match events.iter().map(to_row).collect::<Result<Vec<SessionRow>, _>>() {
        Ok(rows) => output(end, rows),
        Err(e) => output(
            RunEnd::Transient {
                error: replace_nul(&format!("the session of the run cannot be serialized: {e}")),
                retry_after: None,
            },
            Vec::new(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::run::{RunUsage, SessionRow};
    use paigasus_helikon::core::{ContentPart, SessionEvent};

    use super::finish;
    use crate::adapters::helikon::session::to_session_row;
    use crate::application::worker::ports::RunEnd;

    /// M2: the turn is 1 + the user turns of the history, `first_user` is the first of them (or
    /// the fallback on a fresh thread), and the principal, run, thread and counter come from
    /// the spec.
    #[test]
    fn the_run_context_takes_its_facts_from_the_spec_and_the_history() {
        use std::sync::Arc;

        use paigasus_agent_host_core::agent::AgentDefinition;
        use paigasus_agent_host_core::context::ContextPolicy;
        use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
        use uuid::Uuid;

        use super::{TurnIds, run_ctx};
        use crate::adapters::helikon::session::UserTurns;
        use crate::application::worker::ports::CallCounter;

        let org = Uuid::from_u128(0xaa);
        let agent = AgentDefinition {
            id: AgentId::new(org, Uuid::from_u128(1)),
            name: "worker".to_owned(),
            model_id: "m".to_owned(),
            instructions: "the instructions".to_owned(),
            tool_names: Vec::new(),
            context: ContextPolicy::default(),
        };
        let principal = PrincipalId::from_uuid(Uuid::from_u128(0x77));
        let run = RunId::new(org, Uuid::from_u128(3));
        let thread = ThreadId::from_uuid(Uuid::from_u128(4));
        let calls = CallCounter::default();
        calls.next();
        let ids = |calls: &CallCounter| TurnIds {
            defer: std::sync::Arc::new(crate::adapters::approvals::gate::RunDeferGate::none()),
            agent: &agent,
            run: run.clone(),
            principal: principal.clone(),
            thread,
            calls: calls.clone(),
        };

        let turns = UserTurns {
            first: Some("the summary".to_owned()),
            latest: Some("the stored latest".to_owned()),
            count: 2,
        };
        let ctx = run_ctx(ids(&calls), turns.clone(), "the fallback", Some("the latest".to_owned()), Arc::default());
        assert_eq!(ctx.turn, 3, "the third user turn since the compaction");
        assert_eq!((&ctx.principal, &ctx.run, ctx.thread, &ctx.agent), (&principal, &run, thread, &agent.id));
        assert_eq!(ctx.messages.instructions, "the instructions");
        assert_eq!(ctx.messages.first_user, "the summary");
        assert_eq!(ctx.messages.latest_user, "the latest");
        assert_eq!(ctx.next_call_index(), 1, "the context continues the counter of the spec");

        let fresh = run_ctx(
            ids(&calls),
            UserTurns { first: None, latest: None, count: 0 },
            "the fallback",
            Some("the latest".to_owned()),
            Arc::default(),
        );
        assert_eq!(fresh.turn, 1);
        assert_eq!(fresh.messages.first_user, "the fallback");

        // C55: a resume with no rendered event adds no user turn. The screen reads the stored one.
        let resumed = run_ctx(ids(&calls), turns, "", None, Arc::default());
        assert_eq!(resumed.turn, 2, "the turn of the deferring run");
        assert_eq!(resumed.messages.latest_user, "the stored latest");
        assert_eq!(resumed.messages.first_user, "the summary");
        assert!(resumed.deferring.is_none());
        assert!(ctx.deferring.is_none(), "no approved call, no deferring turn");

        // Spec §6.3: a resume with an approved call that also adds a user message. The run gets
        // the new message and the next turn. The approved call keeps the deferring turn.
        use crate::adapters::approvals::gate::{DeferInputs, RunDeferGate};
        let args = serde_json::json!({"to": "a@example.test"});
        let approved = TurnIds {
            defer: std::sync::Arc::new(RunDeferGate::new(DeferInputs {
                resuming: true,
                approved: vec![("send".to_owned(), crate::adapters::approvals::hash::args_hash(&args), "prn:approver".to_owned())],
                ..DeferInputs::off()
            })),
            ..ids(&calls)
        };
        let stored = UserTurns {
            first: Some("the summary".to_owned()),
            latest: Some("the stored latest".to_owned()),
            count: 2,
        };
        let both = run_ctx(approved, stored, "", Some("the new message".to_owned()), Arc::default());
        assert_eq!((both.turn, both.messages.latest_user.as_str()), (3, "the new message"));
        let (turn, messages) = both.screen_context("send", &args);
        assert_eq!(
            (turn, messages.latest_user.as_str(), messages.first_user.as_str()),
            (2, "the stored latest", "the summary"),
            "the approved call"
        );
        let (turn, messages) = both.screen_context("send", &serde_json::json!({"to": "b@example.test"}));
        assert_eq!((turn, messages.latest_user.as_str()), (3, "the new message"), "a new call with other arguments");
        let (turn, messages) = both.screen_context("other", &args);
        assert_eq!((turn, messages.latest_user.as_str()), (3, "the new message"), "a new call of another tool");
    }

    fn event() -> SessionEvent {
        SessionEvent::UserMessage {
            content: vec![ContentPart::Text { text: "e".into() }],
            ts: jiff::Timestamp::from_second(1_700_000_000).expect("ts"),
        }
    }

    /// A row conversion that always fails, as a serialize error would.
    fn failing(_: &SessionEvent) -> Result<SessionRow, serde_json::Error> {
        Err(serde_json::from_str::<u8>("x").expect_err("not a number"))
    }

    fn completed() -> RunEnd {
        RunEnd::Completed {
            output: "done".into(),
            usage: RunUsage::default(),
        }
    }

    /// T15-3: a decision-path failure fails a flush turn that finished; a policy Deny does not.
    /// An ordinary failure (turn limit, timeout) after a check failure also becomes `CheckFailed`,
    /// so that the compaction does not count it (RF2). An overflow (RM1) and a cancel stay.
    #[test]
    fn a_failed_check_fails_a_finished_or_failed_flush() {
        use super::flush_outcome;
        use crate::application::worker::ports::FlushEnd;
        let check_failed = FlushEnd::CheckFailed;
        assert_eq!(flush_outcome(FlushEnd::Done, true), check_failed);
        assert_eq!(
            flush_outcome(
                FlushEnd::Failed {
                    error: "max turns (1) exceeded".to_owned()
                },
                true
            ),
            check_failed
        );
        assert_eq!(flush_outcome(FlushEnd::Done, false), FlushEnd::Done);
        let ordinary = FlushEnd::Failed { error: "x".to_owned() };
        assert_eq!(flush_outcome(ordinary.clone(), false), ordinary);
        for end in [FlushEnd::Cancelled, FlushEnd::ContextExceeded] {
            assert_eq!(flush_outcome(end.clone(), true), end);
        }
    }

    #[test]
    fn a_deterministic_end_keeps_its_class_and_has_no_rows() {
        let end = RunEnd::Deterministic {
            error: "max turns (1) exceeded".into(),
            close_thread: false,
        };
        let out = finish(end.clone(), None, None, 0, &[event()], failing);
        assert_eq!(out.end, end);
        assert!(out.session.is_empty());
    }

    #[test]
    fn a_transient_or_cancelled_end_has_no_rows() {
        for end in [RunEnd::Transient { error: "x".into(), retry_after: None }, RunEnd::Cancelled] {
            let out = finish(end.clone(), None, None, 0, &[event()], to_session_row);
            assert_eq!(out.end, end);
            assert!(out.session.is_empty());
        }
    }

    #[test]
    fn a_completed_end_carries_its_rows() {
        let out = finish(completed(), None, None, 0, &[event()], to_session_row);
        assert_eq!(out.end, completed());
        assert_eq!(out.session.len(), 1);
        assert_eq!(out.session[0].kind, "user_message");
    }

    /// A deferred end keeps its rows: the `tool_deferred` row holds the raw arguments.
    #[test]
    fn a_deferred_end_carries_its_rows() {
        let end = RunEnd::Deferred {
            output: "o".into(),
            calls: vec![],
            usage: RunUsage::default(),
        };
        let out = finish(end.clone(), None, None, 0, &[event()], to_session_row);
        assert_eq!(out.end, end);
        assert_eq!(out.session.len(), 1);
    }

    #[test]
    fn a_serialize_error_makes_a_completed_end_transient() {
        let out = finish(completed(), None, None, 0, &[event()], failing);
        match out.end {
            RunEnd::Transient { error, retry_after: None } => assert!(error.starts_with("the session of the run cannot be serialized"), "{error}"),
            other => panic!("expected a transient end, got {other:?}"),
        }
        assert!(out.session.is_empty());
    }

    #[test]
    fn the_last_call_usage_and_the_overhead_reach_every_output() {
        let usage = RunUsage {
            input_tokens: 130,
            ..RunUsage::default()
        };
        let ends = [
            completed(),
            RunEnd::Cancelled,
            RunEnd::Deterministic {
                error: "x".into(),
                close_thread: false,
            },
        ];
        for end in ends {
            let out = finish(end.clone(), Some(usage), Some(usage), 42, &[event()], to_session_row);
            assert_eq!((out.last_call_usage, out.usage, out.overhead_tokens), (Some(usage), Some(usage), 42), "{end:?}");
        }
        let failed = finish(completed(), Some(usage), Some(usage), 42, &[event()], failing);
        assert_eq!(
            (failed.last_call_usage, failed.usage, failed.overhead_tokens),
            (Some(usage), Some(usage), 42),
            "a serialize error keeps them too"
        );
    }
}
