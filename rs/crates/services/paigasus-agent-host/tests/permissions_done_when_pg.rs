// SPDX-License-Identifier: Apache-2.0

//! The agent host half of the "done when" test of SMA-793 (spec §9). One tool call of the tier
//! `external_write` runs under each of the three agent policy sets that IAM gave for the IAM half
//! (`tests/fixtures/agent_policies/`). Each set gives one decision and exactly one record on
//! `gateway.decision.<org>.agent`:
//!
//! - `default`: Defer. With approvals not configured, the deferral gate denies it, so the record
//!   says `deny` with the code `approval_needed`. The tool does not run, and the model sees the
//!   approval reason.
//! - `unattended`: Allow. The tool runs once.
//! - `forbidden`: Deny. The tool does not run.
//!
//! A fourth step makes the policy read of the fake IAM fail. The call gets a Deny with the
//! check-failed reason and one record (A1, A2).
//!
//! The real adapters do the work: `HelikonAgentRunner`, `CachedAgentPolicySource` over gRPC to the
//! fake IAM, and `NatsDecisionRecorder` on a Docker NATS JetStream. The screen is `FixedScreen`
//! (detection on, no findings). The test calls `HelikonAgentRunner::run` directly, with no worker,
//! so no compaction or flush turn adds a record (T20-2). The test invalidates the cache with
//! `CachedAgentPolicySource::invalidate` before each step.
#![cfg(feature = "test-model")]

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_nats::jetstream;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::permissions::ToolCallPolicy;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam, IamClient};
use paigasus_agent_host::adapters::permissions::observed::observed_decider;
use paigasus_agent_host::adapters::permissions::policy_source::CachedAgentPolicySource;
use paigasus_agent_host::adapters::permissions::recorder::{DECISION_STREAM, NatsDecisionRecorder};
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
use paigasus_agent_host::application::worker::ports::{AgentRunner, CallCounter, RunEnd, RunLimits, RunSpec, UserTurn};
use paigasus_agent_host::config::{DecisionsNatsConfig, IamClientConfig};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::context::ContextPolicy;
use paigasus_agent_host_core::ids::{AgentId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::permission::testing::FixedScreen;
use paigasus_agent_host_core::permission::{APPROVAL_NEEDED, CHECK_FAILED, POLICY_DENIED, code};
use paigasus_gateway_core::decision_log::{AgentDecisionRecord, AgentRecordBasis, AgentRecordDecision, DigestKey, agent_subject, from_agent_event};
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The model name of the scripted model of each run.
const MODEL: &str = "scripted";

/// The fixture `name` of `tests/fixtures/agent_policies/`: one `GetCompiledAgentPolicies` answer.
fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent_policies").join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

/// Everything that the steps share.
struct Host {
    db: DatabaseConnection,
    thread: Uuid,
    agent: AgentId,
    source: Arc<CachedAgentPolicySource>,
    policy: Arc<ToolCallPolicy>,
    js: jetstream::Context,
}

/// What one run did.
struct Step {
    /// The number of `test_external_write` calls in the run.
    ran: usize,
    /// The text of each tool result of the run, in order.
    results: Vec<String>,
    /// The records of the run on `gateway.decision.<org>.agent`.
    records: Vec<AgentDecisionRecord>,
}

impl Host {
    /// Every record on the agent subject of the org of the agent, in stream order.
    async fn records(&self) -> Vec<AgentDecisionRecord> {
        let subject = agent_subject(self.agent.org());
        let mut stream = self.js.get_stream(DECISION_STREAM).await.expect("the decision stream");
        let state = stream.info().await.expect("the stream info").state.clone();
        let mut out = Vec::new();
        if state.messages == 0 {
            return out;
        }
        for seq in state.first_sequence..=state.last_sequence {
            let message = stream.get_raw_message(seq).await.expect("a stored message");
            if message.subject.as_str() != subject {
                continue;
            }
            let event = pb::AgentToolDecisionEvent::decode(message.payload.as_ref()).expect("an agent decision event");
            out.push(from_agent_event(event).expect("a valid agent record"));
        }
        out
    }

    /// One run in which the model calls `test_external_write` once. The cache entry of the org is
    /// dropped first, so the run reads the set that the fake IAM gives now.
    async fn step(&self) -> Step {
        self.source.invalidate(self.agent.org());
        let before_records = self.records().await.len();
        let before_runs = TestExternalTool::invocations();
        let mut models = ModelRegistry::default();
        let script = vec![vec![("call-1".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({}))]];
        models.register(MODEL, SharedModel::new(ScriptedModel::new(script)));
        let runner = HelikonAgentRunner::new(self.db.clone(), Arc::new(models), Arc::clone(&self.policy));
        let out = runner.run(self.spec()).await;
        assert!(matches!(out.end, RunEnd::Completed { .. }), "the run completes: {:?}", out.end);
        let results = out.session.iter().filter(|row| row.kind == "tool_returned").map(|row| row.payload["content"].to_string()).collect();
        let ran = TestExternalTool::invocations() - before_runs;
        let records = self.records().await.split_off(before_records);
        Step { ran, results, records }
    }

    fn spec(&self) -> RunSpec {
        let store = Arc::new(PgMemoryStore::new(self.db.clone()));
        RunSpec {
            defer: std::sync::Arc::new(paigasus_agent_host::adapters::approvals::gate::RunDeferGate::none()),
            resume: None,
            sandbox: None,
            outbox: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
            timers: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
            agent: AgentDefinition {
                id: self.agent.clone(),
                name: "worker".to_owned(),
                model_id: MODEL.to_owned(),
                instructions: "Call the test tool once.".to_owned(),
                tool_names: vec![TEST_EXTERNAL_TOOL_NAME.to_owned()],
                context: ContextPolicy::default(),
            },
            run: support::permissions::any_run(),
            principal: support::permissions::any_principal(),
            calls: CallCounter::default(),
            thread: ThreadId::from_uuid(self.thread),
            fresh_thread: false,
            turn: UserTurn {
                memory: None,
                events: "<event-N n=\"0\">{}</event-N>".to_owned(),
            },
            workspace: Arc::new(tokio::sync::Mutex::new(MemoryWorkspace::new(store, fresh_scope(), MemoryCaps::default()))),
            cancel: CancellationToken::new(),
            limits: RunLimits {
                max_turns: 8,
                timeout: Duration::from_secs(60),
            },
        }
    }
}

/// Assert that `step` has exactly one record, for the test tool, with `decision` and `basis`.
fn one_record<'a>(step: &'a Step, decision: AgentRecordDecision, basis: AgentRecordBasis, what: &str) -> &'a AgentDecisionRecord {
    assert_eq!(step.records.len(), 1, "{what}: exactly one new record, got {:?}", step.records);
    let record = &step.records[0];
    assert_eq!((record.decision, record.basis), (decision, basis), "{what}: {record:?}");
    assert_eq!(record.tool, TEST_EXTERNAL_TOOL_NAME, "{what}");
    assert_eq!(record.tool_risk.as_deref(), Some("external_write"), "{what}");
    record
}

/// The one tool result of `step`.
fn one_result<'a>(step: &'a Step, what: &str) -> &'a str {
    assert_eq!(step.results.len(), 1, "{what}: one tool result, got {:?}", step.results);
    &step.results[0]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_call_three_sets_three_decisions_three_records() {
    const NAME: &str = "one_call_three_sets_three_decisions_three_records";
    let Some((_node, _url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping {NAME}: Docker unavailable");
        return;
    };
    let Some(stack) = support::permissions::PermissionsStack::start(NAME, &db).await else {
        return;
    };
    let fx = support::session::fixture(&db).await;
    // A second listener on the fake IAM of the stack: the address of the stack is private.
    let (iam_addr, _iam_task) = support::fake_iam::serve_grpc(stack.iam.clone()).await;
    let iam_config: IamClientConfig = serde_json::from_value(json!({
        "grpc_addr": format!("http://{iam_addr}"),
        "tls": {"mode": "loopback_insecure"},
    }))
    .expect("the IAM config");
    let iam: Arc<dyn Iam> = Arc::new(IamClient::connect(&iam_config).expect("the IAM client"));
    let source = CachedAgentPolicySource::new(iam, CallerCredential::ApiKey(support::fake_iam::HOST_KEY.to_owned()), Arc::new(Instant::now));
    let decisions: DecisionsNatsConfig = serde_json::from_value(json!({ "url": stack.nats_url })).expect("the decisions config");
    let digest = DigestKey::new("test-1".into(), "d".repeat(32).into()).expect("the digest key");
    let recorder = NatsDecisionRecorder::connect(&decisions, digest).await.expect("the recorder connects");
    let decider = observed_decider(Arc::clone(&source) as _, Arc::new(FixedScreen::clean()), Arc::new(recorder));
    let policy = Arc::new(ToolCallPolicy::new(Arc::new(decider), support::permissions::TEST_DECISION_TIMEOUT));
    let js = jetstream::new(async_nats::connect(&stack.nats_url).await.expect("the test client connects"));
    let host = Host {
        db,
        thread: fx.thread,
        agent: AgentId::new(Uuid::new_v4(), Uuid::new_v4()),
        source,
        policy,
        js,
    };

    // 1. The default set: `InvokeTool` permits, `InvokeToolUnattended` does not. Defer, and with
    // no deferral the gate denies it (C41).
    stack.iam.set_agent_set(&fixture("default"));
    let step = host.step().await;
    assert_eq!(step.ran, 0, "default: the tool did not run");
    assert!(
        one_result(&step, "default").contains(APPROVAL_NEEDED),
        "default: the model sees the approval reason: {:?}",
        step.results
    );
    let record = one_record(&step, AgentRecordDecision::Deny, AgentRecordBasis::Policy, "default");
    assert_eq!(record.reason_code, code::APPROVAL_NEEDED);
    assert_eq!(record.approver_prn, None);

    // 2. The default set and a `permit` on `InvokeToolUnattended` for the test tool. Allow.
    stack.iam.set_agent_set(&fixture("unattended"));
    let step = host.step().await;
    assert_eq!(step.ran, 1, "unattended: the tool ran once");
    assert!(one_result(&step, "unattended").contains("ran"), "unattended: the tool result: {:?}", step.results);
    one_record(&step, AgentRecordDecision::Allow, AgentRecordBasis::Policy, "unattended");

    // 3. That set and a `forbid` on `InvokeTool` for the test tool. Deny.
    stack.iam.set_agent_set(&fixture("forbidden"));
    let step = host.step().await;
    assert_eq!(step.ran, 0, "forbidden: the tool did not run");
    assert!(
        one_result(&step, "forbidden").contains(POLICY_DENIED),
        "forbidden: the model sees the policy reason: {:?}",
        step.results
    );
    let record = one_record(&step, AgentRecordDecision::Deny, AgentRecordBasis::Policy, "forbidden");
    assert_eq!(record.reason_code, code::POLICY);

    // 4. The policy read fails (ruling P10). Fail closed: Deny with the check-failed reason.
    stack.iam.fail_policy_reads();
    let step = host.step().await;
    assert_eq!(step.ran, 0, "a failed policy read: the tool did not run");
    assert!(
        one_result(&step, "a failed policy read").contains(CHECK_FAILED),
        "a failed policy read: the model sees the check-failed reason: {:?}",
        step.results
    );
    let record = one_record(&step, AgentRecordDecision::Deny, AgentRecordBasis::Failure, "a failed policy read");
    assert_eq!(record.reason_code, code::CHECK_FAILED);
}
