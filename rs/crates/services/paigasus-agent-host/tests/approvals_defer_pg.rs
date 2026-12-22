// SPDX-License-Identifier: Apache-2.0

//! Deferral turned on (spec §6.3, §6.4): a worker on the real adapters defers a tool call when
//! `[approvals]` is configured and every precondition holds, and denies it with the fixed reason
//! of the first precondition that fails.
//!
//! The worker runs `PgLeaseStore`, `PgRunCommitter` with an approval issuer, `PgAgentResolver`,
//! `HelikonAgentRunner` with the scripted model, `PgApprovalFacts`, and the IAM principal check
//! over gRPC to the fake IAM. The policy is the default agent set: it defers the call of the
//! `external_write` test tool. The decision records go to a `MemoryRecorder`.
#![cfg(feature = "test-model")]

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::approvals::issuer::{HmacApprovalIssuer, IssuerSettings, SystemNonces};
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::permissions::ToolCallPolicy;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam, IamClient};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::permissions::principal_check::IamPrincipalCheck;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::pending_calls::PgApprovalFacts;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::{AgentRunner, CallCounter, FlushEnd, FlushSpec, RunApprovals, RunLimits, UserTurn};
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host::config::IamClientConfig;
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::context::ContextPolicy;
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::{AgentId, InboxId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder, policies};
use paigasus_agent_host_core::permission::{APPROVAL_LIMIT, APPROVAL_NEEDED, APPROVAL_NO_APPROVER, APPROVAL_NO_CHANNEL, Basis, FinalDecision, ToolCallDecider, ToolCallRecord, code};
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_proto::paigasus::iam::v1 as pb;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use support::fake_iam::FakeIam;
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The model name of the agent.
const MODEL: &str = "scripted";

/// One inbox of an agent with the test tool, and the fakes of the run.
struct Rig {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    iam: Arc<FakeIam>,
    _iam_task: tokio::task::JoinHandle<()>,
    iam_addr: std::net::SocketAddr,
    recorder: Arc<MemoryRecorder>,
    org: Uuid,
    inbox: Uuid,
}

/// A migrated database, one inbox whose agent has the test tool, and a fake IAM. With `channel`,
/// the inbox principal has one enabled delivery channel.
async fn rig(channel: bool) -> Option<Rig> {
    let (node, _url, db) = migrated_postgres().await?;
    let (org, inbox, agent, principal) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    insert_agent(&db, org, agent, MODEL, "Call the test tool once.", &[TEST_EXTERNAL_TOOL_NAME]).await;
    insert_inbox(&db, org, inbox, agent, principal).await;
    if channel {
        insert_channel(&db, org, principal, "webhook", true).await;
    }
    let iam = FakeIam::new("defer-token", Uuid::new_v4());
    let (iam_addr, iam_task) = support::fake_iam::serve_grpc(iam.clone()).await;
    Some(Rig {
        _node: node,
        db,
        iam,
        _iam_task: iam_task,
        iam_addr,
        recorder: Arc::new(MemoryRecorder::new()),
        org,
        inbox,
    })
}

/// The scripted model: one call of the test tool, then `done`.
fn one_call() -> ScriptedModel {
    ScriptedModel::new(vec![vec![("call-1".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "a@example.test"}))]])
}

fn models() -> Arc<ModelRegistry> {
    let mut models = ModelRegistry::default();
    models.register(MODEL, SharedModel::new(one_call()));
    Arc::new(models)
}

fn committer(db: &DatabaseConnection) -> Arc<PgRunCommitter> {
    let issuer = HmacApprovalIssuer::new(
        Arc::new(TokenKeys::from_bytes(b"0123456789abcdef0123456789abcdef", None)),
        IssuerSettings {
            link_base_url: "https://console.example.test/gateway/approvals".to_owned(),
            ttl_secs: 259_200,
            display_args_max_bytes: 4096,
        },
        Arc::new(MintIds),
        Arc::new(SystemNonces),
    );
    Arc::new(PgRunCommitter::new(db.clone(), MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())), MemoryCaps::default(), Arc::new(NoFaults)).with_approvals(Arc::new(issuer)))
}

impl Rig {
    /// The tool-call policy of the rig: the default set, a clean screen and the memory recorder.
    fn policy(&self) -> Arc<ToolCallPolicy> {
        support::permissions::policy_with(self.recorder.clone())
    }

    /// A worker on the real adapters. `max_open` is `approvals.max_open_per_inbox`; `None` means
    /// no `[approvals]`.
    fn worker(&self, store: Arc<PgLeaseStore>, max_open: Option<u32>) -> RunWorker {
        let models = models();
        let iam_config: IamClientConfig = serde_json::from_value(json!({
            "grpc_addr": format!("http://{}", self.iam_addr),
            "tls": {"mode": "loopback_insecure"},
        }))
        .expect("the IAM config");
        let iam: Arc<dyn Iam> = Arc::new(IamClient::connect(&iam_config).expect("the IAM client"));
        let ports = WorkerPorts {
            timers: None,
            approvals: max_open.map(|max_open_per_inbox| RunApprovals {
                max_open_per_inbox,
                facts: Arc::new(PgApprovalFacts::new(self.db.clone())),
            }),
            ids: Arc::new(MintIds),
            leases: store.clone(),
            claims: store,
            committer: committer(&self.db),
            resolutions: committer(&self.db),
            sandbox: None,
            resolver: Arc::new(PgAgentResolver::new(self.db.clone())),
            screen: Arc::new(AllowAll),
            runner: Arc::new(HelikonAgentRunner::new(self.db.clone(), Arc::clone(&models), self.policy())),
            memory: Arc::new(PgMemoryStore::new(self.db.clone())),
            faults: Arc::new(NoFaults),
            nonce: run_nonce,
            sessions: Arc::new(PgSessionReader { db: self.db.clone() }),
            summarizer: Arc::new(HelikonSummarizer::new(self.db.clone(), Arc::clone(&models))),
            capabilities: Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
            compacted_row,
            principals: Arc::new(IamPrincipalCheck::new(iam, CallerCredential::ApiKey(support::fake_iam::HOST_KEY.to_owned()))),
        };
        let settings = WorkerSettings {
            timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
            outbox_max_messages_per_run: 5,
            claim: ClaimConfig {
                batch_limit: 20,
                max_attempts: 5,
                thread_ttl: Duration::from_secs(86400),
            },
            timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
            limits: RunLimits {
                max_turns: 8,
                timeout: Duration::from_secs(60),
            },
            retry: RetryPolicy {
                base: Duration::from_secs(30),
                max: Duration::from_secs(1800),
            },
            max_runs_per_lease: 1,
            caps: MemoryCaps::default(),
            host_fault: HostFaultSettings {
                pause_after: 3,
                pause: Duration::from_secs(30),
            },
        };
        RunWorker::new(ports, settings)
    }

    /// Queue one new event, take the lease of the inbox and serve it once.
    async fn serve(&self, max_open: Option<u32>) -> LeaseEnd {
        insert_pending_event(&self.db, self.inbox, Uuid::new_v4(), 5).await;
        let store = Arc::new(PgLeaseStore::new(self.db.clone(), Duration::from_millis(500)));
        let handle = store
            .acquire(&InboxId::new(self.org, self.inbox), "w1", Duration::from_secs(30))
            .await
            .expect("acquire")
            .expect("the lease is free");
        self.worker(store, max_open).serve(handle, &CancellationToken::new()).await
    }

    async fn count(&self, sql: &str) -> i64 {
        scalar_i64(&self.db, &sql.replace("$INBOX", &self.inbox.to_string())).await
    }

    /// The open approval requests of the inbox.
    async fn open_rows(&self) -> i64 {
        self.count("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX' AND state = 'open'").await
    }

    /// The text of each tool result of the inbox, in order.
    async fn tool_results(&self) -> Vec<String> {
        let sql = format!(
            "SELECT payload FROM session_event WHERE inbox_id = '{}' AND kind = 'tool_returned' ORDER BY thread_id, sequence",
            self.inbox
        );
        let rows = self.db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("read the tool results");
        rows.iter()
            .map(|row| row.try_get::<Value>("", "payload").expect("a payload"))
            .map(|payload| {
                payload["content"]
                    .as_array()
                    .expect("a content array")
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<String>()
            })
            .collect()
    }

    /// The one decision record of the run.
    fn one_record(&self) -> ToolCallRecord {
        let records = self.recorder.records();
        assert_eq!(records.len(), 1, "{records:?}");
        records.into_iter().next().expect("one record")
    }
}

/// Assert a run that denied the call with `reason` and `reason_code`: no row, no tool call, the
/// model saw the reason, and the record is `deny` with the code.
async fn assert_denied(r: &Rig, reason: &str, reason_code: &str) {
    assert_eq!(r.open_rows().await, 0, "no approval request");
    assert_eq!(r.count("SELECT count(*) AS n FROM pending_tool_call").await, 0);
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");
    assert_eq!(
        r.count("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status = 'completed'").await,
        1,
        "the run completed"
    );
    assert_eq!(r.tool_results().await, [format!("permission denied: {reason}")]);
    let record = r.one_record();
    assert_eq!((record.decision, record.basis, record.reason_code), (FinalDecision::Deny, Basis::Policy, reason_code));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_inbox_defers_and_the_run_ends_deferred() {
    let Some(r) = rig(true).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    assert_eq!(r.serve(Some(20)).await, LeaseEnd::Released);
    assert_eq!(r.open_rows().await, 1, "one open approval request");
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");
    assert_eq!(r.count("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status = 'deferred'").await, 1);
    assert_eq!(r.count("SELECT count(*) AS n FROM session_event WHERE inbox_id = '$INBOX' AND kind = 'tool_deferred'").await, 1);
    let prompt_ok = scalar_bool(
        &r.db,
        &format!(
            "SELECT prompt = 'The agent wants to run the tool `{TEST_EXTERNAL_TOOL_NAME}`. A policy needs your approval for this call.' AS v \
             FROM pending_tool_call WHERE inbox_id = '{}'",
            r.inbox
        ),
    )
    .await;
    assert!(prompt_ok, "the row holds the fixed prompt");
    let record = r.one_record();
    assert_eq!((record.decision, record.basis, record.reason_code), (FinalDecision::Defer, Basis::Policy, code::APPROVAL_NEEDED));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_account_inbox_denies_with_no_approver() {
    let Some(r) = rig(true).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    r.iam.set_principal_kind(pb::PrincipalKind::ServiceAccount);
    assert_eq!(r.serve(Some(20)).await, LeaseEnd::Released);
    assert_denied(&r, APPROVAL_NO_APPROVER, code::APPROVAL_NO_APPROVER).await;
}

/// C24: an older IAM sends no kind. The call fails closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unspecified_kind_denies_with_no_approver() {
    let Some(r) = rig(true).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    r.iam.set_principal_kind(pb::PrincipalKind::Unspecified);
    assert_eq!(r.serve(Some(20)).await, LeaseEnd::Released);
    assert_denied(&r, APPROVAL_NO_APPROVER, code::APPROVAL_NO_APPROVER).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_channel_denies() {
    let Some(r) = rig(false).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    assert_eq!(r.serve(Some(20)).await, LeaseEnd::Released);
    assert_denied(&r, APPROVAL_NO_CHANNEL, code::APPROVAL_NO_CHANNEL).await;
}

/// `max_open_per_inbox = 1`: the first run defers. A second event of a new thread then meets the
/// limit, counted from the open row of the first run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_open_limit_denies() {
    let Some(r) = rig(true).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    assert_eq!(r.serve(Some(1)).await, LeaseEnd::Released);
    assert_eq!(r.open_rows().await, 1, "the first run deferred");
    assert_eq!(r.serve(Some(1)).await, LeaseEnd::Released);
    assert_eq!(r.open_rows().await, 1, "the second run made no row");
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");
    assert_eq!(
        r.count("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status = 'completed'").await,
        1,
        "the second run completed"
    );
    assert_eq!(r.tool_results().await, [format!("permission denied: {APPROVAL_LIMIT}")]);
    let records = r.recorder.records();
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!((records[0].decision, records[0].reason_code), (FinalDecision::Defer, code::APPROVAL_NEEDED));
    assert_eq!((records[1].decision, records[1].reason_code), (FinalDecision::Deny, code::APPROVAL_LIMIT));
}

/// With no `[approvals]`, a new Defer stays a Deny with `APPROVAL_NEEDED` (C2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_approvals_a_defer_stays_approval_needed() {
    let Some(r) = rig(true).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    assert_eq!(r.serve(None).await, LeaseEnd::Released);
    assert_denied(&r, APPROVAL_NEEDED, code::APPROVAL_NEEDED).await;
}

/// An IAM error at the run start is transient (SMA-793 §5.10): no model call, no tool call, no
/// record and no row. The event goes back to the queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iam_error_at_run_start_is_transient_and_defers_nothing() {
    let Some(r) = rig(true).await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    r.iam.fail_principal_checks();
    assert_eq!(r.serve(Some(20)).await, LeaseEnd::Released);
    assert_eq!(r.iam.principal_checks().len(), 1, "the check ran");
    assert_eq!(r.count("SELECT count(*) AS n FROM pending_tool_call").await, 0);
    assert_eq!(TestExternalTool::invocations(), 0);
    assert!(r.recorder.records().is_empty(), "no tool call reached the policy");
    assert_eq!(r.count("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status IN ('deferred', 'completed')").await, 0);
    assert_eq!(
        r.count("SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '$INBOX' AND status = 'pending' AND not_before > now()")
            .await,
        1,
        "the event backs off"
    );
}

/// The flush turn of a compaction has no approver: a policy Defer of its `memory` call is a Deny
/// with `APPROVAL_NEEDED`, and the turn ends `Done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_turn_does_not_defer() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping approvals_defer_pg: Docker unavailable");
        return;
    };
    let fx = support::session::fixture(&db).await;
    // `InvokeTool` permits every call and `InvokeToolUnattended` none: every call defers.
    let set = policies("@id(\"invoke-all\")\npermit(principal, action == Pgs::Agents::Action::\"InvokeTool\", resource);");
    let recorder = Arc::new(MemoryRecorder::new());
    let decider = ToolCallDecider::new(Arc::new(FixedPolicySource::ok(set)), Arc::new(FixedScreen::clean()), recorder.clone());
    let policy = Arc::new(ToolCallPolicy::new(Arc::new(decider), support::permissions::TEST_DECISION_TIMEOUT));
    let mut models = ModelRegistry::default();
    let write: Value = json!({"command": "create", "path": "/memories/facts.md", "file_text": "a fact"});
    models.register(MODEL, SharedModel::new(ScriptedModel::new(vec![vec![("f1".to_owned(), "memory".to_owned(), write)]])));
    let runner = HelikonAgentRunner::new(db.clone(), Arc::new(models), policy);
    let store = Arc::new(PgMemoryStore::new(db.clone()));
    let spec = FlushSpec {
        agent: AgentDefinition {
            id: AgentId::new(Uuid::new_v4(), Uuid::new_v4()),
            name: "worker".to_owned(),
            model_id: MODEL.to_owned(),
            instructions: "Save the facts.".to_owned(),
            tool_names: vec!["memory".to_owned()],
            context: ContextPolicy::default(),
        },
        run: support::permissions::any_run(),
        principal: support::permissions::any_principal(),
        calls: CallCounter::default(),
        thread: ThreadId::from_uuid(fx.thread),
        turn: UserTurn { memory: None, events: String::new() },
        workspace: Arc::new(tokio::sync::Mutex::new(MemoryWorkspace::new(store, fresh_scope(), MemoryCaps::default()))),
        cancel: CancellationToken::new(),
        limits: RunLimits {
            max_turns: 4,
            timeout: Duration::from_secs(60),
        },
    };
    assert_eq!(runner.flush(spec).await, FlushEnd::Done);
    let records = recorder.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].decision, records[0].reason_code), (FinalDecision::Deny, code::APPROVAL_NEEDED));
    assert_eq!(scalar_i64(&db, "SELECT count(*) AS n FROM pending_tool_call").await, 0);
}
