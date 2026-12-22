// SPDX-License-Identifier: Apache-2.0

//! The permission check of each agent tool call in Helikon (SMA-793 spec §5.1, §5.5 to §5.7).
//!
//! - [`TieredTool`]: each agent-host tool declares its risk tier. The trait has no default method,
//!   so a new tool does not compile without a tier.
//! - [`RunCtx`]: the user context of a run or a flush turn. The policy reads the agent, the inbox
//!   principal, the thread, the turn, the run, the screen messages and the tools from it.
//! - [`ToolCallPolicy`]: the Helikon `PermissionPolicy`. It gives every tool call to the
//!   `ToolCallDecider` and maps the outcome. Every failure gives Deny (A2).
//! - [`run_context`]: the one place that builds the `RunContext` of a run or a flush turn. The
//!   mode stays `Default` and no allow rule is set, so every tool call reaches the policy (spec
//!   §5.5, C1). Deferral is on only when the caller says so (spec §6.3, C39).

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::FutureExt;
use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::permission::{CHECK_FAILED, Evaluation, FinalDecision, Outcome, RiskTier, ScreenMessages, ToolCall, ToolCallDecider};
use paigasus_helikon::core::{CancellationToken, HookRegistry, PermissionDecision, PermissionPolicy, RunContext, Session, TracerHandle};
use paigasus_observability::names;

use crate::adapters::approvals::gate::RunDeferGate;
use crate::application::worker::ports::CallCounter;

/// The risk tier of a tool. Each agent-host tool implements it next to Helikon's `Tool`.
pub trait TieredTool {
    /// The tier of the tool. A tenant policy changes the decision, never the tier (A3).
    fn risk_tier(&self) -> RiskTier;
}

/// The tier and the input schema of one tool of an agent.
#[derive(Debug, Clone)]
pub struct ToolEntry {
    pub tier: RiskTier,
    pub schema: Arc<serde_json::Value>,
}

/// The tools of an agent, by name. A name that is not in the map is a tool that the agent does not
/// have: the call gets a local Deny (spec §5.7 step 1).
pub type ToolTiers = BTreeMap<String, ToolEntry>;

/// Two tools of one agent have the same name. `build_agent` refuses the agent.
#[derive(Debug, thiserror::Error)]
#[error("two tools have the name {0}")]
pub struct DuplicateTool(pub String);

/// The user context of a run or a flush turn (spec §5.5). The org comes from `agent`.
pub struct RunCtx {
    pub agent: AgentId,
    /// The inbox principal.
    pub principal: PrincipalId,
    pub thread: ThreadId,
    /// The user turn since the last compaction. It only makes the records of a run unique with
    /// `run` and the call index.
    pub turn: i64,
    /// The run. A flush turn has the run id of the run before the compaction.
    pub run: RunId,
    pub messages: Arc<ScreenMessages>,
    pub tools: Arc<ToolTiers>,
    /// The call index counter of the run. A flush turn shares the counter of its run, so
    /// (run, turn, call index) stays unique. With parallel tool calls the order is not fixed.
    calls: CallCounter,
    /// True after a decision-path failure in this run. A flush turn then fails (T15-3).
    failed: AtomicBool,
    /// The deferral gate of the run (spec §6.3). A flush turn has [`RunDeferGate::none`].
    pub defer: Arc<RunDeferGate>,
    /// The turn and the screen messages of the deferring turn, when a resuming run also adds a
    /// new user message. The re-check of an approved call uses them, so it reads the same facts
    /// as the call at defer time (spec §6.3). `None`: every call uses `turn` and `messages`.
    pub deferring: Option<(i64, Arc<ScreenMessages>)>,
}

impl RunCtx {
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "one field each; a builder adds nothing here")]
    pub fn new(
        agent: AgentId,
        principal: PrincipalId,
        thread: ThreadId,
        turn: i64,
        run: RunId,
        calls: CallCounter,
        messages: Arc<ScreenMessages>,
        tools: Arc<ToolTiers>,
        defer: Arc<RunDeferGate>,
    ) -> Self {
        Self {
            agent,
            principal,
            thread,
            turn,
            run,
            messages,
            tools,
            calls,
            failed: AtomicBool::new(false),
            defer,
            deferring: None,
        }
    }

    /// The same context with the turn and the screen messages of the deferring turn.
    #[must_use]
    pub fn with_deferring_turn(mut self, turn: i64, messages: Arc<ScreenMessages>) -> Self {
        self.deferring = Some((turn, messages));
        self
    }

    /// The turn and the screen messages for a call of `tool` with `args`. An approved call of a
    /// resume gets those of its deferring turn. Every other call gets those of this run.
    #[must_use]
    pub fn screen_context(&self, tool: &str, args: &serde_json::Value) -> (i64, Arc<ScreenMessages>) {
        match &self.deferring {
            Some((turn, messages)) if self.defer.matches_approved(tool, args) => (*turn, Arc::clone(messages)),
            _ => (self.turn, Arc::clone(&self.messages)),
        }
    }

    /// The index of the next tool call of the run. Each call gets a different index.
    pub fn next_call_index(&self) -> u64 {
        self.calls.next()
    }

    /// True when a decision of this run failed on the decision path (a policy load, a screen, a
    /// policy evaluation, a record write or the deadline). A policy Deny is not a failure.
    #[must_use]
    pub fn check_failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

/// The Helikon permission policy of the agent host. It decides each tool call with the
/// `ToolCallDecider`, under one deadline for each call.
pub struct ToolCallPolicy {
    decider: Arc<ToolCallDecider>,
    timeout: Duration,
}

impl ToolCallPolicy {
    /// `timeout` is `[permissions] decision_timeout_ms`. It bounds the policy load, the screen and
    /// the evaluation. The publisher's own PubAck time limit bounds the record write.
    #[must_use]
    pub fn new(decider: Arc<ToolCallDecider>, timeout: Duration) -> Self {
        Self { decider, timeout }
    }
}

/// The most bytes of a tool name in a log field. The model chooses the name, so a log line holds
/// at most this part of it (M5).
pub const LOG_TOOL_NAME_MAX: usize = 128;

/// The part of `name` that a log field holds: the first [`LOG_TOOL_NAME_MAX`] bytes at most, cut
/// at a character boundary.
#[must_use]
pub fn log_tool_name(name: &str) -> &str {
    if name.len() <= LOG_TOOL_NAME_MAX {
        return name;
    }
    let mut end = LOG_TOOL_NAME_MAX;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// The label value of a decision.
fn decision_label(decision: FinalDecision) -> &'static str {
    match decision {
        FinalDecision::Allow => "allow",
        FinalDecision::Deny => "deny",
        FinalDecision::Defer => "defer",
    }
}

/// The label value of a tier. `none`: the agent does not have the tool.
fn tier_label(tier: Option<RiskTier>) -> &'static str {
    tier.map_or("none", RiskTier::as_wire)
}

/// Set every `{decision, tier}` series of the decision counter and the record failure counter to
/// 0, so that the first sample of each is visible to `increase()`.
pub fn prime_tool_decision_metrics() {
    for decision in [FinalDecision::Allow, FinalDecision::Deny, FinalDecision::Defer] {
        for tier in RiskTier::ALL.map(Some).into_iter().chain([None]) {
            metrics::counter!(names::AGENT_HOST_TOOL_DECISIONS_TOTAL, "decision" => decision_label(decision), "tier" => tier_label(tier)).increment(0);
        }
    }
    metrics::counter!(names::AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL).increment(0);
}

#[async_trait]
impl PermissionPolicy<RunCtx> for ToolCallPolicy {
    async fn check(&self, ctx: &RunContext<RunCtx>, tool: &str, args: &serde_json::Value) -> PermissionDecision {
        let run = ctx.user_ctx();
        let entry = run.tools.get(tool);
        let (turn, messages) = run.screen_context(tool, args);
        let call = ToolCall {
            agent: run.agent.clone(),
            principal: run.principal.clone(),
            run: run.run.clone(),
            thread: run.thread,
            turn,
            call_index: run.next_call_index(),
            tool: tool.to_owned(),
            tier: entry.map(|e| e.tier),
            args: args.clone(),
            schema: entry.map(|e| Arc::clone(&e.schema)),
            messages,
        };
        let started = Instant::now();
        let tool_field = log_tool_name(&call.tool);
        // A panic in the decider must not end the run or the worker: it is a failure, and the call
        // is denied (M1).
        let evaluate = AssertUnwindSafe(self.decider.evaluate(&call, run.defer.as_ref())).catch_unwind();
        let evaluation = match tokio::time::timeout(self.timeout, evaluate).await {
            Ok(Ok(evaluation)) => evaluation,
            Ok(Err(_)) => {
                tracing::error!(run = %call.run.uuid(), call_index = call.call_index, tool = %tool_field, "the tool-call evaluation panicked; the call is denied");
                Evaluation::interrupted(call.tier)
            }
            Err(_) => {
                tracing::error!(run = %call.run.uuid(), call_index = call.call_index, tool = %tool_field, "the tool-call decision did not finish before its deadline; the call is denied");
                Evaluation::interrupted(call.tier)
            }
        };
        // The record that the commit writes. If the call ends denied after all (a failed write or
        // a panic), the gate gets back what this verdict took.
        let gated = evaluation.record().clone();
        let outcome = match AssertUnwindSafe(self.decider.commit(&call, evaluation)).catch_unwind().await {
            Ok(outcome) => outcome,
            Err(_) => {
                tracing::error!(run = %call.run.uuid(), call_index = call.call_index, tool = %tool_field, "the tool-call commit panicked; the call is denied");
                check_failed()
            }
        };
        let outcome = if is_defect(&outcome) {
            tracing::error!(run = %call.run.uuid(), call_index = call.call_index, tool = %tool_field, "the tool-call decision is a Defer with no prompt; the call is denied");
            check_failed()
        } else {
            outcome
        };
        if outcome.decision == FinalDecision::Deny {
            run.defer.undo(&call, &gated);
        }
        if outcome.failed {
            run.failed.store(true, Ordering::SeqCst);
        }
        metrics::histogram!(names::AGENT_HOST_TOOL_DECISION_SECONDS).record(started.elapsed().as_secs_f64());
        metrics::counter!(names::AGENT_HOST_TOOL_DECISIONS_TOTAL, "decision" => decision_label(outcome.decision), "tier" => tier_label(call.tier)).increment(1);
        permission_decision(&outcome)
    }
}

/// A failure of the decision path: Deny with "the permission check failed".
fn check_failed() -> Outcome {
    Outcome {
        decision: FinalDecision::Deny,
        reason: Some(CHECK_FAILED),
        prompt: None,
        failed: true,
    }
}

/// True for an outcome that the decider must never give: a Defer with no prompt. The caller
/// turns it into a failure, never into an Allow or a Defer.
fn is_defect(outcome: &Outcome) -> bool {
    outcome.decision == FinalDecision::Defer && outcome.prompt.is_none()
}

/// The Helikon answer for an outcome.
fn permission_decision(outcome: &Outcome) -> PermissionDecision {
    match outcome.decision {
        FinalDecision::Allow => PermissionDecision::Allow,
        // A Deny always carries a reason. A missing one is a defect: deny with the failure text,
        // never allow.
        FinalDecision::Deny => PermissionDecision::Deny {
            reason: outcome.reason.unwrap_or(CHECK_FAILED).to_owned(),
        },
        // A Defer passed the deferral gate, or it is an approved call on the re-check. A Defer
        // with no prompt is a defect: deny with the failure text, never defer.
        FinalDecision::Defer => match &outcome.prompt {
            Some(prompt) => PermissionDecision::Defer { prompt: prompt.clone() },
            None => PermissionDecision::Deny { reason: CHECK_FAILED.to_owned() },
        },
    }
}

/// The `RunContext` of a run or a flush turn: mode `Default`, no allow rule, and the tool-call
/// policy. Every tool call then reaches the policy (spec §5.5, C1). `tracer` carries the Langfuse
/// metadata to the Helikon spans (spec §7.3).
///
/// `deferral` turns on deferred tool calls (spec §6.3, C39): true when `[approvals]` is configured
/// or the run resumes. A flush turn always passes false: it has no approver.
pub fn run_context(ctx: Arc<RunCtx>, session: Arc<dyn Session>, cancel: CancellationToken, policy: Arc<ToolCallPolicy>, tracer: TracerHandle, deferral: bool) -> RunContext<RunCtx> {
    RunContext::new(ctx, session, HookRegistry::new(), tracer, cancel)
        .with_deferred_tool_calls(deferral)
        .with_permission_policy(policy)
}

/// A run context for a unit test, with `tools` and a gate that never defers.
#[cfg(test)]
pub(crate) fn test_run_ctx(tools: Arc<ToolTiers>) -> RunCtx {
    test_run_ctx_with(tools, Arc::new(RunDeferGate::none()))
}

/// A run context for a unit test, with `tools` and the deferral gate `defer`.
#[cfg(test)]
pub(crate) fn test_run_ctx_with(tools: Arc<ToolTiers>, defer: Arc<RunDeferGate>) -> RunCtx {
    use uuid::Uuid;
    let org = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00aa);
    let messages = ScreenMessages {
        instructions: "be helpful".to_owned(),
        first_user: "hello".to_owned(),
        latest_user: "do it".to_owned(),
    };
    RunCtx::new(
        AgentId::new(org, Uuid::from_u128(1)),
        PrincipalId::from_uuid(Uuid::from_u128(2)),
        ThreadId::from_uuid(Uuid::from_u128(4)),
        1,
        RunId::new(org, Uuid::from_u128(3)),
        CallCounter::default(),
        Arc::new(messages),
        tools,
        defer,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::AtomicU64;

    use paigasus_agent_host_core::agent::AgentDefinition;
    use paigasus_agent_host_core::context::ContextPolicy;
    use paigasus_agent_host_core::memory::conformance::fresh_scope;
    use paigasus_agent_host_core::memory::fake::InMemoryMemoryStore;
    use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
    use paigasus_agent_host_core::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder};
    use paigasus_agent_host_core::permission::{
        APPROVAL_NEEDED, AgentPolicySource, Basis, CHECK_FAILED, DecisionRecorder, Detection, PolicyLoadError, RecordError, ScreenCallError, ScreenRecord, ScreenResult, ToolCallRecord,
        ToolCallScreen, code,
    };
    use paigasus_helikon::core::{AgentInput, ContentPart, Item, LlmAgent, MemorySession, PermissionMode, RunConfig, Runner, SessionEvent, Tool, ToolContext, ToolEffect, ToolError, ToolOutput};
    use paigasus_helikon::runtime_tokio::TokioRunner;
    use serde_json::{Value, json};
    use tokio::sync::Mutex;
    use uuid::Uuid;

    use super::*;
    use crate::adapters::helikon::memory_tool::MemoryTool;
    use crate::adapters::helikon::model_registry::SharedModel;
    use crate::adapters::helikon::scripted::{ScriptedCall, ScriptedModel};
    use crate::adapters::helikon::{MEMORY_TOOL_NAME, build_agent};

    fn def(tool_names: &[&str]) -> AgentDefinition {
        AgentDefinition {
            id: AgentId::new(Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00aa), Uuid::from_u128(1)),
            name: "worker".to_owned(),
            model_id: "m".to_owned(),
            instructions: "be helpful".to_owned(),
            tool_names: tool_names.iter().map(|t| (*t).to_owned()).collect(),
            context: ContextPolicy::default(),
        }
    }

    fn workspace() -> Arc<Mutex<MemoryWorkspace>> {
        Arc::new(Mutex::new(MemoryWorkspace::new(Arc::new(InMemoryMemoryStore::default()), fresh_scope(), MemoryCaps::default())))
    }

    fn call(id: &str, tool: &str, args: Value) -> ScriptedCall {
        (id.to_owned(), tool.to_owned(), args)
    }

    fn view() -> Value {
        json!({"command": "view", "path": "/memories"})
    }

    /// A recorder that keeps the call index and the tool name of each record. It waits for
    /// `delay` first, so that the decisions of parallel calls overlap at that await.
    #[derive(Default)]
    struct IndexRecorder {
        seen: StdMutex<Vec<(u64, String)>>,
        delay: Duration,
    }

    impl IndexRecorder {
        fn seen(&self) -> Vec<(u64, String)> {
            self.seen.lock().expect("lock").clone()
        }
    }

    #[async_trait]
    impl DecisionRecorder for IndexRecorder {
        async fn record(&self, call: &ToolCall, _record: &ToolCallRecord) -> Result<(), RecordError> {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.seen.lock().expect("lock").push((call.call_index, call.tool.clone()));
            Ok(())
        }
    }

    fn policy(screen: Arc<dyn ToolCallScreen>, recorder: Arc<dyn DecisionRecorder>, timeout: Duration) -> Arc<ToolCallPolicy> {
        let decider = ToolCallDecider::new(Arc::new(FixedPolicySource::default_set()), screen, recorder);
        Arc::new(ToolCallPolicy::new(Arc::new(decider), timeout))
    }

    /// Run `agent` with its scripted turns under `policy`. Return the session events and the
    /// user context.
    async fn run(agent: &LlmAgent<RunCtx, SharedModel, String>, tools: Arc<ToolTiers>, policy: Arc<ToolCallPolicy>) -> (Vec<SessionEvent>, Arc<RunCtx>) {
        let session = Arc::new(MemorySession::new());
        let ctx = Arc::new(test_run_ctx(tools));
        let run_ctx = run_context(Arc::clone(&ctx), session.clone() as Arc<dyn Session>, CancellationToken::new(), policy, TracerHandle::default(), false);
        let mut input = AgentInput::new();
        input.messages = vec![Item::UserMessage {
            content: vec![ContentPart::Text { text: "go".to_owned() }],
        }];
        TokioRunner.run(agent, run_ctx, input, RunConfig::new()).await.expect("the run finishes");
        (session.events(None).await.expect("events"), ctx)
    }

    /// The text of each tool result, in order.
    fn results(events: &[SessionEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::ToolReturned { content, .. } => Some(
                    content
                        .iter()
                        .map(|p| match p {
                            ContentPart::Text { text } => text.as_str(),
                            _ => "",
                        })
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    fn scripted_agent(turns: Vec<Vec<ScriptedCall>>) -> (LlmAgent<RunCtx, SharedModel, String>, Arc<ToolTiers>) {
        build_agent(
            &def(&["memory"]),
            SharedModel::new(ScriptedModel::new(turns)),
            None,
            0,
            workspace(),
            std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
            std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
            None,
        )
        .expect("the tools have distinct names")
    }

    /// A recorder that keeps the turn and the latest user message of each call.
    #[derive(Default)]
    struct FactsRecorder {
        seen: StdMutex<Vec<(i64, String)>>,
    }

    #[async_trait]
    impl DecisionRecorder for FactsRecorder {
        async fn record(&self, call: &ToolCall, _record: &ToolCallRecord) -> Result<(), RecordError> {
            self.seen.lock().expect("lock").push((call.turn, call.messages.latest_user.clone()));
            Ok(())
        }
    }

    /// Spec §6.3: on a resume that adds a user message, the policy re-checks an approved call with
    /// the turn and the user message of its deferring turn, and a new call with the new ones.
    #[tokio::test]
    async fn an_approved_call_is_checked_with_its_deferring_turn() {
        use crate::adapters::approvals::gate::DeferInputs;
        let recorder = Arc::new(FactsRecorder::default());
        let policy = policy(Arc::new(FixedScreen::clean()), recorder.clone(), Duration::from_secs(5));
        let args = view();
        let gate = Arc::new(RunDeferGate::new(DeferInputs {
            resuming: true,
            approved: vec![(MEMORY_TOOL_NAME.to_owned(), crate::adapters::approvals::hash::args_hash(&args), "prn:approver".to_owned())],
            ..DeferInputs::off()
        }));
        let stored = ScreenMessages {
            instructions: "be helpful".to_owned(),
            first_user: "hello".to_owned(),
            latest_user: "the deferring message".to_owned(),
        };
        let ctx = test_run_ctx_with(Arc::default(), gate);
        let ctx = RunCtx { turn: 7, ..ctx }.with_deferring_turn(6, Arc::new(stored));
        let rc = run_context(
            Arc::new(ctx),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            true,
        );
        policy.check(&rc, MEMORY_TOOL_NAME, &args).await;
        policy.check(&rc, MEMORY_TOOL_NAME, &json!({"command": "view", "path": "/memories/other"})).await;
        let seen = recorder.seen.lock().expect("lock").clone();
        assert_eq!(seen, vec![(6, "the deferring message".to_owned()), (7, "do it".to_owned())]);
    }

    /// Helikon pin (spec §5.5, C1): the context has mode `Default` and the policy, and every call
    /// to a tool that the agent has reaches the policy. Since paigasus-helikon-core 0.9.4 (SMA-903),
    /// a call to a name that the agent does not have skips the permission check: the policy makes
    /// no record, and the model gets `unknown tool: <name>`. A name that helikon knows but the tier
    /// map refuses still gets the policy's `ToolUnavailable` Deny (`flush_pg.rs`).
    #[tokio::test]
    async fn the_runner_context_reaches_the_policy_for_every_call() {
        let recorder = Arc::new(MemoryRecorder::new());
        let policy = policy(Arc::new(FixedScreen::clean()), recorder.clone(), Duration::from_secs(5));
        let ctx = run_context(
            Arc::new(test_run_ctx(Arc::default())),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            false,
        );
        assert_eq!(ctx.permission_mode(), PermissionMode::Default);
        assert!(ctx.permission_policy().is_some());
        // M3: no deferral, and no rule or handler that decides a call before the policy.
        assert!(!ctx.deferred_tool_calls_enabled(), "deferral is off");
        assert!(ctx.allow_rules().is_empty(), "no allow rule");
        assert!(ctx.deny_rules().is_empty(), "no deny rule");
        assert!(ctx.approval_handler().is_none(), "no approval handler");

        let (agent, tools) = scripted_agent(vec![vec![call("c1", "memory", view())], vec![call("c2", "nope", json!({}))]]);
        let (events, _) = run(&agent, tools, policy).await;
        let records = recorder.records();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Allow, Basis::Policy));
        let texts = results(&events);
        assert_eq!(texts.len(), 2, "{events:?}");
        assert_eq!(texts[1], "unknown tool: nope");
    }

    #[test]
    fn two_tools_with_one_name_are_refused() {
        let Err(err) = build_agent(
            &def(&["memory", "memory"]),
            SharedModel::new(ScriptedModel::new(vec![])),
            None,
            0,
            workspace(),
            std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
            std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
            None,
        ) else {
            panic!("a duplicate name is refused");
        };
        assert_eq!(err.0, "memory");
        assert_eq!(err.to_string(), "two tools have the name memory");
    }

    #[test]
    fn the_tool_tiers_match_the_spec_table() {
        // The timer tools: `timer_tools::tests::the_timer_tool_tiers_match_the_spec_table`.
        assert_eq!(MemoryTool::new(workspace()).risk_tier(), RiskTier::InternalWrite);
        #[cfg(feature = "test-model")]
        assert_eq!(crate::adapters::test_model::TestExternalTool.risk_tier(), RiskTier::ExternalWrite);

        // `build_agent` carries the tier and the schema of each tool that it maps.
        let (agent, tiers) = scripted_agent(vec![]);
        let entry = tiers.get(MEMORY_TOOL_NAME).expect("the memory entry");
        assert_eq!(entry.tier, RiskTier::InternalWrite);
        assert_eq!(*entry.schema, *agent.tools[0].schema());
        assert_eq!(tiers.len(), 1);
    }

    /// A tool with the tier `external_write` that counts its calls.
    struct External {
        calls: Arc<AtomicU64>,
        schema: Value,
    }

    impl TieredTool for External {
        fn risk_tier(&self) -> RiskTier {
            RiskTier::ExternalWrite
        }
    }

    #[async_trait]
    impl Tool<RunCtx> for External {
        fn name(&self) -> &str {
            "send_email"
        }
        fn description(&self) -> &str {
            "Send an email."
        }
        fn schema(&self) -> &Value {
            &self.schema
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::SideEffect
        }
        async fn invoke(&self, _ctx: &ToolContext<RunCtx>, _args: Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::new(Value::String("sent".to_owned())))
        }
    }

    fn external() -> (LlmAgent<RunCtx, SharedModel, String>, Arc<ToolTiers>, Arc<AtomicU64>) {
        let calls = Arc::new(AtomicU64::new(0));
        let tool = External {
            calls: Arc::clone(&calls),
            schema: json!({"type": "object"}),
        };
        let mut tiers = ToolTiers::new();
        tiers.insert(
            "send_email".to_owned(),
            ToolEntry {
                tier: tool.risk_tier(),
                schema: Arc::new(tool.schema.clone()),
            },
        );
        let model = SharedModel::new(ScriptedModel::new(vec![vec![call("c1", "send_email", json!({"to": "a"}))]]));
        let agent = LlmAgent::builder::<RunCtx>().name("worker").model(model).instructions("i").tool(tool).build();
        (agent, Arc::new(tiers), calls)
    }

    /// The default set defers a high-risk call after a clean screen. The model reads the fixed
    /// approval text, and the tool does not run.
    #[tokio::test]
    async fn a_defer_reaches_the_model_as_the_approval_reason() {
        let recorder = Arc::new(MemoryRecorder::new());
        let screen = Arc::new(FixedScreen::clean());
        let (agent, tiers, calls) = external();
        let (events, ctx) = run(&agent, tiers, policy(screen.clone(), recorder.clone(), Duration::from_secs(5))).await;
        assert_eq!(results(&events), [format!("permission denied: {APPROVAL_NEEDED}")]);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the tool did not run");
        assert_eq!(screen.calls(), 1, "a high-risk call is screened");
        // C41: with no deferral the record says `deny`, with the approval code.
        assert_eq!(recorder.records()[0].decision, FinalDecision::Deny);
        assert_eq!(recorder.records()[0].reason_code, code::APPROVAL_NEEDED);
        assert!(!ctx.check_failed(), "a Defer is not a failure");
    }

    /// A gate where every precondition holds, with `approved` as the approved calls.
    fn passing_gate(approved: Vec<(String, paigasus_agent_host_core::deferral::ArgsHash, String)>) -> Arc<RunDeferGate> {
        Arc::new(RunDeferGate::new(crate::adapters::approvals::gate::DeferInputs {
            approvals_on: true,
            resuming: false,
            max_open: 20,
            kind: paigasus_agent_host_core::permission::PrincipalKind::User,
            has_channel: true,
            open_at_start: 0,
            unknown_pairs: BTreeSet::new(),
            approved,
        }))
    }

    /// With deferral on and a passing gate, the policy Defer reaches Helikon as a `Defer` with the
    /// fixed prompt. The run stops on the deferred call, and the tool does not run.
    #[tokio::test]
    async fn a_passing_gate_defers_the_call() {
        let recorder = Arc::new(MemoryRecorder::new());
        let (agent, tiers, calls) = external();
        let policy = policy(Arc::new(FixedScreen::clean()), recorder.clone(), Duration::from_secs(5));
        let ctx = Arc::new(test_run_ctx_with(tiers, passing_gate(Vec::new())));
        let decision = policy
            .check(
                &run_context(
                    Arc::clone(&ctx),
                    Arc::new(MemorySession::new()),
                    CancellationToken::new(),
                    Arc::clone(&policy),
                    TracerHandle::default(),
                    true,
                ),
                "send_email",
                &json!({"to": "a"}),
            )
            .await;
        let prompt = paigasus_agent_host_core::deferral::approval::approval_prompt("send_email", false);
        assert!(matches!(&decision, PermissionDecision::Defer { prompt: p } if *p == prompt), "{decision:?}");
        assert_eq!(recorder.records()[0].decision, FinalDecision::Defer);
        assert_eq!(recorder.records()[0].reason_code, code::APPROVAL_NEEDED);

        // The whole run with Helikon: it stops on the deferred call.
        let run_ctx = run_context(Arc::clone(&ctx), Arc::new(MemorySession::new()), CancellationToken::new(), policy, TracerHandle::default(), true);
        let mut input = AgentInput::new();
        input.messages = vec![Item::UserMessage {
            content: vec![ContentPart::Text { text: "go".to_owned() }],
        }];
        let result = TokioRunner.run(&agent, run_ctx, input, RunConfig::new()).await.expect("the run finishes");
        match result.stop_reason {
            paigasus_helikon::core::StopReason::Deferred { calls: deferred } => {
                assert_eq!(deferred.len(), 1);
                assert_eq!(deferred[0].tool(), "send_email");
            }
            other => panic!("expected a deferred stop, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the tool did not run");
        assert!(!ctx.check_failed(), "a Defer is not a failure");
    }

    /// A recorder that fails its first write and then keeps each record.
    #[derive(Default)]
    struct FailsOnce {
        writes: AtomicU64,
        records: StdMutex<Vec<ToolCallRecord>>,
    }

    #[async_trait]
    impl DecisionRecorder for FailsOnce {
        async fn record(&self, _call: &ToolCall, record: &ToolCallRecord) -> Result<(), RecordError> {
            if self.writes.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(RecordError::NoAck);
            }
            self.records.lock().expect("lock").push(record.clone());
            Ok(())
        }
    }

    /// Task 8 review: the gate uses up an approved entry inside `evaluate`. When the record write
    /// then fails, the call is denied with the failure text, and the entry comes back. The next
    /// call of the same pair uses it, and a third call meets the preconditions (one-shot).
    #[tokio::test]
    async fn a_failed_record_write_gives_the_approval_back() {
        const APPROVER: &str = "prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000009";
        let args = json!({"to": "a"});
        let hash = crate::adapters::approvals::hash::args_hash(&args);
        let recorder = Arc::new(FailsOnce::default());
        let (_agent, tiers, _calls) = external();
        let policy = policy(Arc::new(FixedScreen::clean()), recorder.clone(), Duration::from_secs(5));
        let gate = passing_gate(vec![("send_email".to_owned(), hash, APPROVER.to_owned())]);
        let ctx = Arc::new(test_run_ctx_with(tiers, gate));
        let run_ctx = run_context(
            Arc::clone(&ctx),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            true,
        );
        let prompt = paigasus_agent_host_core::deferral::approval::approval_prompt("send_email", false);

        let first = policy.check(&run_ctx, "send_email", &args).await;
        assert!(matches!(&first, PermissionDecision::Deny { reason } if reason == CHECK_FAILED), "{first:?}");
        let second = policy.check(&run_ctx, "send_email", &args).await;
        assert!(matches!(&second, PermissionDecision::Defer { prompt: p } if *p == prompt), "{second:?}");
        let third = policy.check(&run_ctx, "send_email", &args).await;
        assert!(matches!(&third, PermissionDecision::Defer { .. }), "{third:?}");

        let records = recorder.records.lock().expect("lock").clone();
        assert_eq!(records.len(), 2, "{records:?}");
        assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Allow, Basis::Approval), "the second call used the approval");
        assert_eq!(records[0].approver_prn.as_deref(), Some(APPROVER));
        assert_eq!((records[1].decision, records[1].basis), (FinalDecision::Defer, Basis::Policy), "the third call is a new deferral");
    }

    /// F8: a Defer with no prompt is a defect of the host. It becomes a failure and a Deny with
    /// the failure text, never an Allow or a Defer.
    #[test]
    fn a_defer_with_no_prompt_is_a_host_defect() {
        let bare = Outcome {
            decision: FinalDecision::Defer,
            reason: None,
            prompt: None,
            failed: false,
        };
        assert!(is_defect(&bare));
        let with_prompt = Outcome {
            prompt: Some("The agent wants to run the tool `t`. A policy needs your approval for this call.".to_owned()),
            ..bare.clone()
        };
        assert!(!is_defect(&with_prompt), "control: a Defer with its prompt is not a defect");
        for decision in [FinalDecision::Allow, FinalDecision::Deny] {
            assert!(!is_defect(&Outcome { decision, ..bare.clone() }), "{decision:?}");
        }
        assert_eq!(check_failed().decision, FinalDecision::Deny);
        assert!(check_failed().failed);
        assert!(matches!(permission_decision(&check_failed()), PermissionDecision::Deny { reason } if reason == CHECK_FAILED));
        // The mapping itself never defers with no prompt, and maps a prompt to a `Defer`.
        assert!(matches!(permission_decision(&bare), PermissionDecision::Deny { reason } if reason == CHECK_FAILED));
        assert!(matches!(permission_decision(&with_prompt), PermissionDecision::Defer { prompt } if with_prompt.prompt.as_deref() == Some(prompt.as_str())));
    }

    /// A screen that waits longer than any deadline.
    struct SlowScreen;

    #[async_trait]
    impl ToolCallScreen for SlowScreen {
        async fn screen(&self, _call: &ToolCall) -> Result<ScreenResult, ScreenCallError> {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok(ScreenResult {
                detection: Detection::On,
                findings: Vec::new(),
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_decision_timeout_denies_and_still_records() {
        let metrics = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = metrics.snapshotter();
        let _guard = metrics::set_default_local_recorder(&metrics);
        let recorder = Arc::new(MemoryRecorder::new());
        let (_agent, tiers, _calls) = external();
        let policy = policy(Arc::new(SlowScreen), recorder.clone(), Duration::from_millis(5000));
        let ctx = Arc::new(test_run_ctx(tiers));
        let run_ctx = run_context(
            Arc::clone(&ctx),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            false,
        );
        let started = tokio::time::Instant::now();
        let decision = policy.check(&run_ctx, "send_email", &json!({"to": "a"})).await;
        assert!(matches!(&decision, PermissionDecision::Deny { reason } if reason == CHECK_FAILED), "{decision:?}");
        assert_eq!(started.elapsed(), Duration::from_millis(5000), "the deadline cut the screen short");
        let records = recorder.records();
        assert_eq!(records.len(), 1, "the failure has a record");
        assert_eq!(records[0].basis, Basis::Failure);
        assert_eq!(records[0].screen, ScreenRecord::Failed, "the deadline ended a screen of a high-risk call");
        assert!(ctx.check_failed());
        let deny = snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, value)| {
            let labels: Vec<String> = key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect();
            (key.key().name() == names::AGENT_HOST_TOOL_DECISIONS_TOTAL && labels == ["decision=deny", "tier=external_write"]).then_some(value)
        });
        assert_eq!(deny, Some(metrics_util::debugging::DebugValue::Counter(1)));
    }

    /// A policy source that waits longer than any deadline, or panics.
    struct BrokenSource {
        panics: bool,
    }

    #[async_trait]
    impl AgentPolicySource for BrokenSource {
        async fn load(&self, _org: Uuid) -> Result<Arc<paigasus_kernel::agent_policy::AgentPolicies>, PolicyLoadError> {
            assert!(!self.panics, "the policy load panics");
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Err(PolicyLoadError::Denied)
        }
    }

    /// Check one call of `tool` under a broken policy source. Return the one record.
    async fn broken_source_record(tool: &str, panics: bool, timeout: Duration) -> ToolCallRecord {
        let recorder = Arc::new(MemoryRecorder::new());
        let decider = ToolCallDecider::new(Arc::new(BrokenSource { panics }), Arc::new(FixedScreen::clean()), recorder.clone());
        let policy = Arc::new(ToolCallPolicy::new(Arc::new(decider), timeout));
        let (_agent, mut tiers) = scripted_agent(vec![]);
        let mut entries = (*tiers).clone();
        entries.insert(
            "send_email".to_owned(),
            ToolEntry {
                tier: RiskTier::ExternalWrite,
                schema: Arc::new(json!({"type": "object"})),
            },
        );
        tiers = Arc::new(entries);
        let ctx = Arc::new(test_run_ctx(tiers));
        let run_ctx = run_context(
            Arc::clone(&ctx),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            false,
        );
        let decision = policy.check(&run_ctx, tool, &json!({})).await;
        assert!(matches!(&decision, PermissionDecision::Deny { reason } if reason == CHECK_FAILED), "{decision:?}");
        assert!(ctx.check_failed());
        let mut records = recorder.records();
        assert_eq!(records.len(), 1, "the failure has a record");
        records.remove(0)
    }

    /// SMA-793 sweep: a deadline on a low-tier call keeps `not_needed`. A screen was never
    /// needed. If `Evaluation::interrupted` always gave `Failed`, this test would fail.
    #[tokio::test(start_paused = true)]
    async fn a_deadline_on_a_low_tier_call_keeps_the_screen_not_needed() {
        let record = broken_source_record(MEMORY_TOOL_NAME, false, Duration::from_millis(5000)).await;
        assert_eq!(record.basis, Basis::Failure);
        assert_eq!(record.screen, ScreenRecord::NotNeeded);
    }

    /// The deadline during the policy load of a high-risk call records `failed`.
    #[tokio::test(start_paused = true)]
    async fn a_deadline_during_the_policy_load_of_a_high_risk_call_is_failed() {
        let record = broken_source_record("send_email", false, Duration::from_millis(5000)).await;
        assert_eq!(record.basis, Basis::Failure);
        assert_eq!(record.screen, ScreenRecord::Failed);
    }

    /// The panic arm of the decision path, for both groups of tiers.
    #[tokio::test]
    async fn a_panic_in_the_decision_path_denies_and_records_by_tier() {
        let low = broken_source_record(MEMORY_TOOL_NAME, true, Duration::from_secs(5)).await;
        assert_eq!((low.basis, low.screen), (Basis::Failure, ScreenRecord::NotNeeded));
        let high = broken_source_record("send_email", true, Duration::from_secs(5)).await;
        assert_eq!((high.basis, high.screen), (Basis::Failure, ScreenRecord::Failed));
    }

    /// A slow `read_only` tool. Helikon runs the calls of one model turn as concurrent futures, and
    /// the permission check is inside each future.
    struct Probe {
        schema: Value,
    }

    impl TieredTool for Probe {
        fn risk_tier(&self) -> RiskTier {
            RiskTier::ReadOnly
        }
    }

    #[async_trait]
    impl Tool<RunCtx> for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn description(&self) -> &str {
            "Read a value slowly."
        }
        fn schema(&self) -> &Value {
            &self.schema
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::ReadOnly
        }
        async fn invoke(&self, _ctx: &ToolContext<RunCtx>, _args: Value) -> Result<ToolOutput, ToolError> {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(ToolOutput::new(Value::String("read".to_owned())))
        }
    }

    /// M4: three parallel calls whose decisions overlap (the recorder waits) get three distinct
    /// indexes. A counter that reads the index before the decision and stores the next value after
    /// it gives the same index to every call, so this test fails on it.
    #[tokio::test]
    async fn parallel_calls_get_distinct_call_indexes() {
        let recorder = Arc::new(IndexRecorder {
            delay: Duration::from_millis(20),
            ..IndexRecorder::default()
        });
        let policy = policy(Arc::new(FixedScreen::clean()), recorder.clone(), Duration::from_secs(5));
        let probe = Probe { schema: json!({"type": "object"}) };
        let mut tiers = ToolTiers::new();
        tiers.insert(
            "probe".to_owned(),
            ToolEntry {
                tier: probe.risk_tier(),
                schema: Arc::new(probe.schema.clone()),
            },
        );
        let turn = vec![call("c1", "probe", json!({})), call("c2", "probe", json!({})), call("c3", "probe", json!({}))];
        let model = SharedModel::new(ScriptedModel::new(vec![turn]));
        let agent = LlmAgent::builder::<RunCtx>().name("worker").model(model).instructions("i").tool(probe).build();
        let (events, _) = run(&agent, Arc::new(tiers), policy).await;
        assert_eq!(results(&events), ["read", "read", "read"], "the three calls were allowed and ran");
        let seen = recorder.seen();
        assert_eq!(seen.len(), 3, "three records: {seen:?}");
        assert_eq!(seen.iter().map(|(i, _)| *i).collect::<BTreeSet<u64>>(), BTreeSet::from([0, 1, 2]), "{seen:?}");
    }

    /// A policy source that panics.
    struct PanicSource;

    #[async_trait]
    impl paigasus_agent_host_core::permission::AgentPolicySource for PanicSource {
        async fn load(&self, _org: Uuid) -> Result<Arc<paigasus_kernel::agent_policy::AgentPolicies>, paigasus_agent_host_core::permission::PolicyLoadError> {
            panic!("the policy source panics");
        }
    }

    /// A recorder that panics.
    struct PanicRecorder;

    #[async_trait]
    impl DecisionRecorder for PanicRecorder {
        async fn record(&self, _call: &ToolCall, _record: &ToolCallRecord) -> Result<(), RecordError> {
            panic!("the recorder panics");
        }
    }

    /// Check one `memory` call under `decider`. Return the decision, the context and the log text.
    async fn check_once(decider: ToolCallDecider) -> (PermissionDecision, Arc<RunCtx>, String) {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        let policy = Arc::new(ToolCallPolicy::new(Arc::new(decider), Duration::from_secs(5)));
        let (_agent, tiers) = scripted_agent(vec![]);
        let ctx = Arc::new(test_run_ctx(tiers));
        let run_ctx = run_context(
            Arc::clone(&ctx),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            false,
        );
        let decision = policy.check(&run_ctx, "memory", &view()).await;
        (decision, ctx, logs.text())
    }

    /// M1: a panic in `evaluate` is a failure. The call is denied and still recorded.
    #[tokio::test]
    async fn a_panic_in_the_evaluation_denies_and_records() {
        let recorder = Arc::new(MemoryRecorder::new());
        let decider = ToolCallDecider::new(Arc::new(PanicSource), Arc::new(FixedScreen::clean()), recorder.clone());
        let (decision, ctx, logs) = check_once(decider).await;
        assert!(matches!(&decision, PermissionDecision::Deny { reason } if reason == CHECK_FAILED), "{decision:?}");
        assert!(ctx.check_failed());
        let records = recorder.records();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Deny, Basis::Failure));
        assert!(logs.contains("the tool-call evaluation panicked"), "{logs}");
    }

    /// M1: a panic in `commit` (here, in the recorder) is a failure, and the call is denied.
    #[tokio::test]
    async fn a_panic_in_the_commit_denies_and_fails() {
        let decider = ToolCallDecider::new(Arc::new(FixedPolicySource::default_set()), Arc::new(FixedScreen::clean()), Arc::new(PanicRecorder));
        let (decision, ctx, logs) = check_once(decider).await;
        assert!(matches!(&decision, PermissionDecision::Deny { reason } if reason == CHECK_FAILED), "{decision:?}");
        assert!(ctx.check_failed());
        assert!(logs.contains("the tool-call commit panicked"), "{logs}");
    }

    /// M5: a log field holds at most 128 bytes of the tool name, cut at a character boundary.
    #[test]
    fn a_long_tool_name_is_cut_in_the_log() {
        assert_eq!(log_tool_name("memory"), "memory");
        let exact = "a".repeat(LOG_TOOL_NAME_MAX);
        assert_eq!(log_tool_name(&exact), exact);
        let long = "b".repeat(300);
        assert_eq!(log_tool_name(&long).len(), LOG_TOOL_NAME_MAX);
        // 127 ASCII bytes, then a 2-byte character across the limit: the cut drops the character.
        let split = format!("{}é{}", "c".repeat(LOG_TOOL_NAME_MAX - 1), "d".repeat(10));
        assert_eq!(log_tool_name(&split), "c".repeat(LOG_TOOL_NAME_MAX - 1));
    }

    /// M5: the deadline log line of a call with a long tool name holds only the cut name.
    #[tokio::test(start_paused = true)]
    async fn the_deadline_log_line_cuts_a_long_tool_name() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        let policy = policy(Arc::new(SlowScreen), Arc::new(MemoryRecorder::new()), Duration::from_millis(10));
        let mut tiers = ToolTiers::new();
        let name = format!("{}{}", "n".repeat(LOG_TOOL_NAME_MAX), "zq-tail-marker");
        tiers.insert(
            name.clone(),
            ToolEntry {
                tier: RiskTier::ExternalWrite,
                schema: Arc::new(json!({"type": "object"})),
            },
        );
        let run_ctx = run_context(
            Arc::new(test_run_ctx(Arc::new(tiers))),
            Arc::new(MemorySession::new()),
            CancellationToken::new(),
            Arc::clone(&policy),
            TracerHandle::default(),
            false,
        );
        policy.check(&run_ctx, &name, &json!({})).await;
        let text = logs.text();
        assert!(text.contains("did not finish before its deadline"), "{text}");
        assert!(text.contains(&"n".repeat(LOG_TOOL_NAME_MAX)), "{text}");
        assert!(!text.contains("zq-tail-marker"), "{text}");
    }

    #[test]
    fn the_decision_metrics_are_primed_at_zero() {
        let metrics = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = metrics.snapshotter();
        metrics::with_local_recorder(&metrics, prime_tool_decision_metrics);
        let counters: Vec<(String, Vec<String>)> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(_, _, _, value)| *value == metrics_util::debugging::DebugValue::Counter(0))
            .map(|(key, _, _, _)| (key.key().name().to_owned(), key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect()))
            .collect();
        let decisions = counters.iter().filter(|(name, _)| name == names::AGENT_HOST_TOOL_DECISIONS_TOTAL).count();
        assert_eq!(decisions, 3 * 5, "three decisions times four tiers and none");
        assert!(counters.iter().any(|(name, labels)| name == names::AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL && labels.is_empty()));
        assert!(
            counters
                .iter()
                .any(|(name, labels)| name == names::AGENT_HOST_TOOL_DECISIONS_TOTAL && labels == &["decision=allow", "tier=none"])
        );
    }
}
