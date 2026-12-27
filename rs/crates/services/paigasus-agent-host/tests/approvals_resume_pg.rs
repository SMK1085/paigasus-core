// SPDX-License-Identifier: Apache-2.0

//! The resolution step at claim time (spec §6.11 steps 0 to 10, C16, C34, C57, D4, A8, A9), on a
//! real Postgres.
//!
//! A worker on the real adapters first defers the calls of the `external_write` test tool. The
//! test then writes the decision of a row and its decision event with SQL, and serves the inbox
//! again. The worker classifies the claimed events, and the resolution step waits, skips, closes
//! the thread or commits the `executing` marker. Then the worker resumes the thread with the
//! approval results: the resumed model call, the tool wrapper and the resolving run commit (spec
//! §6.11, §6.12). A crash is a fault point where the worker stops; the test then expires the
//! lease, and the next worker claims the events again.
#![cfg(feature = "test-model")]

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::permissions::ToolCallPolicy;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::{ScriptedCall, ScriptedModel};
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::permissions::principal_check::IamPrincipalCheck;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::pending_calls::{PgApprovalFacts, apply_change};
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::{ApprovalFacts, ApprovalFactsSource, ResolutionStore, RunApprovals, RunLimits};
use paigasus_agent_host::application::worker::resolution::ResolutionRequest;
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::deferral::classify::APPROVAL_SOURCE;
use paigasus_agent_host_core::deferral::plan::{APPROVAL_EXPIRED, DENIED_BY_APPROVER, OUTCOME_UNKNOWN, RowChange, SUPERSEDED};
use paigasus_agent_host_core::deferral::{CallStatus, Decision, PendingToolCallState};
use paigasus_agent_host_core::fault::{FaultPoint, FaultStage, NoFaults};
use paigasus_agent_host_core::ids::{InboxId, PendingCallId, RunId, ThreadId};
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder, policies};
use paigasus_agent_host_core::permission::{APPROVAL_NEEDED, Basis, FinalDecision, ToolCallDecider, code};
use paigasus_agent_host_core::ports::{LeaseRepository, PrincipalCheck};
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::run::{CommitError, LeaseToken};
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_agent_host_core::timer::{TIMER_SOURCE_AGENT, TIMER_SOURCE_SYSTEM};
use paigasus_helikon::core::{CancellationToken as ModelCancel, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::{Value, json};
use support::approvals::{APPROVAL_TTL_SECS, approvals_committer};
use support::fake_gateway::{FakeGateway, RESPONSES_TEXT, Reply, encrypted_contents, input_labels, input_of, responses_call_sse};
use support::inbox::{insert_agent, insert_inbox, insert_memory_file, migrated_postgres};
use support::lease::{expire, insert_pending_event};
use support::outbox::insert_channel;
use support::session::{register_listed_on, responses_model};
use support::{scalar_bool, scalar_i64};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The model name of the agent.
const MODEL: &str = "scripted";

/// The longest wait for a worker step.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// A scripted model that keeps the text of each request it gets.
struct RecordingModel {
    inner: ScriptedModel,
    requests: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Model for RecordingModel {
    async fn invoke(&self, request: ModelRequest, cancel: ModelCancel) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        self.requests.lock().expect("requests").push(format!("{request:?}"));
        self.inner.invoke(request, cancel).await
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
}

/// A fault point that stops the worker at `stage`: it tells the test and then never returns.
struct HangAt {
    stage: FaultStage,
    reached: Notify,
}

#[async_trait]
impl FaultPoint for HangAt {
    async fn reach(&self, stage: FaultStage) {
        if stage == self.stage {
            self.reached.notify_one();
            std::future::pending::<()>().await;
        }
    }
}

/// A fault point that starts a shutdown when the worker reaches `stage`. The worker then ends
/// with a shutdown, as after a signal during that stage.
struct ShutdownAt {
    stage: FaultStage,
    shutdown: CancellationToken,
}

#[async_trait]
impl FaultPoint for ShutdownAt {
    async fn reach(&self, stage: FaultStage) {
        if stage == self.stage {
            self.shutdown.cancel();
        }
    }
}

/// One inbox of an agent with the test tool, whose principal has a delivery channel.
struct Rig {
    _node: support::TestPostgres,
    db: DatabaseConnection,
    org: Uuid,
    inbox: Uuid,
    agent: Uuid,
    requests: Arc<Mutex<Vec<String>>>,
    /// The decision records of every run of the rig.
    recorder: Arc<MemoryRecorder>,
    /// The tool-call policy of the next worker. The default is the default set with `recorder`.
    policy: Mutex<Arc<ToolCallPolicy>>,
    /// `[approvals]` is configured on the next worker. The default is true.
    approvals_on: AtomicBool,
    /// The principal check of the next worker. The default answers "an active user".
    principals: Mutex<Arc<dyn PrincipalCheck>>,
    /// The store facts of the deferral gate of the next worker. `None` reads Postgres.
    facts: Mutex<Option<Arc<dyn ApprovalFactsSource>>>,
    /// The model registry of the next worker. `None` is the scripted model.
    models: Mutex<Option<ModelRegistry>>,
}

/// Store facts that cannot be read: a transient store error at the run start.
struct FailingFacts;

#[async_trait]
impl ApprovalFactsSource for FailingFacts {
    async fn read(&self, _inbox: &InboxId, _thread: ThreadId) -> Result<ApprovalFacts, String> {
        Err("the store facts cannot be read".to_owned())
    }
}

/// A policy set whose `InvokeTool` permits only read-only tools: Cedar denies the test tool.
const READ_ONLY_POLICY: &str = "@id(\"read-only\")\npermit(principal, action == Pgs::Agents::Action::\"InvokeTool\", resource) when { [\"read_only\"].contains(context.tool_risk) };";

/// Two calls of the test tool in one turn, then `done`.
fn two_calls() -> Vec<Vec<ScriptedCall>> {
    vec![vec![
        ("call-1".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "a@example.test"})),
        ("call-2".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "b@example.test"})),
    ]]
}

/// One call of the test tool, then `done`.
fn one_call() -> Vec<Vec<ScriptedCall>> {
    vec![vec![("call-1".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "a@example.test"}))]]
}

async fn rig() -> Option<Rig> {
    let (node, _url, db) = migrated_postgres().await?;
    let (org, inbox, agent, principal) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    insert_agent(&db, org, agent, MODEL, "Call the test tool.", &[TEST_EXTERNAL_TOOL_NAME]).await;
    insert_inbox(&db, org, inbox, agent, principal).await;
    insert_channel(&db, org, principal, "webhook", true).await;
    let recorder = Arc::new(MemoryRecorder::new());
    Some(Rig {
        _node: node,
        db,
        org,
        inbox,
        agent,
        requests: Arc::new(Mutex::new(Vec::new())),
        policy: Mutex::new(support::permissions::policy_with(recorder.clone())),
        recorder,
        approvals_on: AtomicBool::new(true),
        principals: Mutex::new(support::permissions::active_principals()),
        facts: Mutex::new(None),
        models: Mutex::new(None),
    })
}

impl Rig {
    fn committer(&self) -> Arc<PgRunCommitter> {
        Arc::new(approvals_committer(&self.db, Some(APPROVAL_TTL_SECS)))
    }

    /// A worker on the real adapters with the model `script` (or the registry of `models`) and the
    /// worker fault point `faults`.
    fn worker(&self, store: Arc<PgLeaseStore>, script: Vec<Vec<ScriptedCall>>, faults: Arc<dyn FaultPoint>) -> RunWorker {
        let models = self.models.lock().expect("models").clone().unwrap_or_else(|| {
            let mut models = ModelRegistry::default();
            models.register(
                MODEL,
                SharedModel::new(RecordingModel {
                    inner: ScriptedModel::new(script),
                    requests: self.requests.clone(),
                }),
            );
            models
        });
        let models = Arc::new(models);
        let ports = WorkerPorts {
            timers: None,
            approvals: self.approvals_on.load(Ordering::SeqCst).then(|| RunApprovals {
                max_open_per_inbox: 20,
                facts: self.facts.lock().expect("facts").clone().unwrap_or_else(|| Arc::new(PgApprovalFacts::new(self.db.clone()))),
            }),
            ids: Arc::new(MintIds),
            leases: store.clone(),
            claims: store,
            committer: self.committer(),
            resolutions: self.committer(),
            sandbox: None,
            resolver: Arc::new(PgAgentResolver::new(self.db.clone())),
            screen: Arc::new(AllowAll),
            runner: Arc::new(HelikonAgentRunner::new(self.db.clone(), Arc::clone(&models), self.policy.lock().expect("policy").clone())),
            memory: Arc::new(PgMemoryStore::new(self.db.clone())),
            faults,
            nonce: run_nonce,
            sessions: Arc::new(PgSessionReader { db: self.db.clone() }),
            summarizer: Arc::new(HelikonSummarizer::new(self.db.clone(), Arc::clone(&models))),
            capabilities: Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
            compacted_row,
            principals: self.principals.lock().expect("principals").clone(),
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

    async fn take_lease(&self) -> (Arc<PgLeaseStore>, paigasus_agent_host_core::lease::LeaseHandle) {
        let store = Arc::new(PgLeaseStore::new(self.db.clone(), Duration::from_millis(500)));
        let handle = store
            .acquire(&InboxId::new(self.org, self.inbox), "w1", Duration::from_secs(30))
            .await
            .expect("acquire")
            .expect("the lease is free");
        (store, handle)
    }

    /// Take the lease of the inbox and serve it once with the model `script`.
    async fn serve(&self, script: Vec<Vec<ScriptedCall>>) -> LeaseEnd {
        let (store, handle) = self.take_lease().await;
        let worker = self.worker(store, script, Arc::new(NoFaults));
        tokio::time::timeout(STEP_TIMEOUT, worker.serve(handle, &CancellationToken::new())).await.expect("the worker ends")
    }

    /// Serve the inbox until the worker reaches `stage`, then stop it there (a crash at that
    /// point).
    async fn serve_until(&self, stage: FaultStage) {
        self.serve_until_with(stage, Vec::new()).await;
    }

    /// [`Rig::serve_until`] with the model `script`.
    async fn serve_until_with(&self, stage: FaultStage, script: Vec<Vec<ScriptedCall>>) {
        let (store, handle) = self.take_lease().await;
        let fault = Arc::new(HangAt { stage, reached: Notify::new() });
        let worker = self.worker(store, script, fault.clone());
        let shutdown = CancellationToken::new();
        tokio::select! {
            end = worker.serve(handle, &shutdown) => panic!("the worker ended before {stage:?}: {end:?}"),
            () = fault.reached.notified() => {}
            () = tokio::time::sleep(STEP_TIMEOUT) => panic!("the worker did not reach {stage:?}"),
        }
    }

    /// A first event and a run that defers the calls of `script`. It returns the deferred thread.
    async fn defer(&self, script: Vec<Vec<ScriptedCall>>) -> Uuid {
        insert_pending_event(&self.db, self.inbox, Uuid::new_v4(), 5).await;
        assert_eq!(self.serve(script).await, LeaseEnd::Released);
        assert_eq!(self.n("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status = 'deferred'").await, 1, "the run deferred");
        let thread = self.uuid("SELECT DISTINCT thread_id AS v FROM pending_tool_call WHERE inbox_id = '$INBOX'").await;
        assert!(self.b(&format!("SELECT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
        thread
    }

    async fn exec(&self, sql: &str) {
        let sql = sql.replace("$INBOX", &self.inbox.to_string());
        self.db.execute_unprepared(&sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn n(&self, sql: &str) -> i64 {
        scalar_i64(&self.db, &sql.replace("$INBOX", &self.inbox.to_string())).await
    }

    async fn b(&self, sql: &str) -> bool {
        scalar_bool(&self.db, &sql.replace("$INBOX", &self.inbox.to_string())).await
    }

    async fn uuid(&self, sql: &str) -> Uuid {
        let sql = sql.replace("$INBOX", &self.inbox.to_string());
        let row = self
            .db
            .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql.clone()))
            .await
            .expect("query")
            .unwrap_or_else(|| panic!("no row: {sql}"));
        row.try_get("", "v").expect("a uuid")
    }

    /// The deferral id of the row of `call`.
    async fn deferral_of(&self, call: &str) -> String {
        let sql = format!("SELECT deferral_id AS v FROM pending_tool_call WHERE inbox_id = '{}' AND call_id = '{call}'", self.inbox);
        let row = self
            .db
            .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql))
            .await
            .expect("query")
            .expect("a row");
        row.try_get("", "v").expect("a deferral id")
    }

    async fn state_of(&self, deferral: &str) -> String {
        let sql = format!("SELECT state || coalesce('/' || outcome, '') AS v FROM pending_tool_call WHERE deferral_id = '{deferral}'");
        let row = self
            .db
            .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql))
            .await
            .expect("query")
            .expect("a row");
        row.try_get("", "v").expect("a state")
    }

    /// The approver approves the row of `deferral`.
    async fn approve(&self, deferral: &str) {
        self.exec(&format!(
            "UPDATE pending_tool_call SET state = 'decided', decision = 'approve', decided_by = 'prn:test', decided_at = now() \
             WHERE deferral_id = '{deferral}' AND state = 'open'"
        ))
        .await;
    }

    /// Insert one pending event on `thread` with `source` and the envelope `envelope`, due now.
    async fn insert_event(&self, id: Uuid, source: &str, thread: Uuid, envelope: &Value) {
        let envelope = envelope.to_string().replace('\'', "''");
        self.exec(&format!(
            "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, thread_id, envelope, received_at, not_before) \
             VALUES ('{id}', '$INBOX', '{source}', '{id}', 'agents.x', '{thread}', '{envelope}'::jsonb, now() - interval '1 second', now() - interval '1 second')"
        ))
        .await;
    }

    /// Insert the decision event of `deferral` on `thread`.
    async fn decision_event(&self, id: Uuid, thread: Uuid, deferral: &str) {
        self.insert_event(id, APPROVAL_SOURCE, thread, &json!({"threadid": thread, "data": {"deferralId": deferral, "marker": "TRIGGER-MARK"}}))
            .await;
    }

    /// The approver denies the row of `deferral`.
    async fn deny(&self, deferral: &str) {
        self.exec(&format!(
            "UPDATE pending_tool_call SET state = 'decided', decision = 'deny', decided_by = 'prn:test', decided_at = now() \
             WHERE deferral_id = '{deferral}' AND state = 'open'"
        ))
        .await;
    }

    /// Approve the row of `deferral` and insert its decision event. It returns the event.
    async fn approve_with_event(&self, thread: Uuid, deferral: &str) -> Uuid {
        self.approve(deferral).await;
        let decision = Uuid::new_v4();
        self.decision_event(decision, thread, deferral).await;
        decision
    }

    /// A crashed worker holds the lease: let it expire, so that the next worker takes it.
    async fn crash(&self) {
        expire(&self.db, self.inbox).await;
    }

    /// The text of each tool result of `thread`, in session order.
    async fn tool_results(&self, thread: Uuid) -> Vec<String> {
        let sql = format!("SELECT payload FROM session_event WHERE thread_id = '{thread}' AND kind = 'tool_returned' ORDER BY sequence");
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

    /// The text of the last model request.
    fn last_request(&self) -> String {
        self.requests.lock().expect("requests").last().expect("a model request").clone()
    }

    /// The status of the timer of `deferral`.
    async fn timer_status(&self, deferral: &str) -> String {
        let sql = format!("SELECT status AS v FROM timer WHERE deferral_id = '{deferral}'");
        let row = self.db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("query").expect("a timer");
        row.try_get("", "v").expect("a status")
    }

    /// The `open_deferral` flag of `thread`.
    async fn open_deferral(&self, thread: Uuid) -> bool {
        self.b(&format!("SELECT open_deferral AS v FROM thread WHERE id = '{thread}'")).await
    }

    /// The number of model requests so far.
    fn model_calls(&self) -> usize {
        self.requests.lock().expect("requests").len()
    }

    /// The status of the run that claimed `event`.
    async fn run_status_of(&self, event: Uuid) -> String {
        let sql = format!("SELECT r.status AS v FROM run r JOIN inbox_event e ON e.claimed_run_id = r.id WHERE e.id = '{event}'");
        let row = self
            .db
            .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql))
            .await
            .expect("query")
            .expect("a run");
        row.try_get("", "v").expect("a status")
    }
}

macro_rules! rig_or_skip {
    () => {
        match rig().await {
            Some(r) => r,
            None => {
                eprintln!("skipping approvals_resume_pg: Docker unavailable");
                return;
            }
        }
    };
}

/// Step 6: one of two calls is approved. The other row is open, so the run waits: no model call,
/// the decision event is `done`, and the approved row stays `decided`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_calls_one_approved_waits_without_a_model_call() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (d1, d2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    let last_run = r.n(&format!("SELECT (EXTRACT(EPOCH FROM last_run_at) * 1000000)::bigint AS n FROM thread WHERE id = '{thread}'")).await;
    r.approve(&d1).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d1).await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(r.run_status_of(decision).await, "waiting");
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{decision}'")).await, "the trigger is done");
    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("decided".to_owned(), "open".to_owned()));
    assert_eq!(TestExternalTool::invocations(), 0);
    assert_eq!(
        r.n(&format!("SELECT (EXTRACT(EPOCH FROM last_run_at) * 1000000)::bigint AS n FROM thread WHERE id = '{thread}'")).await,
        last_run,
        "a waiting run does not change last_run_at"
    );
}

/// C34: a decision event for a row that is already resolved is the whole batch. The run is
/// `skipped`, with no model call, and the event is `done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trigger_for_a_resolved_row_alone_is_skipped() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.exec(&format!(
        "UPDATE pending_tool_call SET state = 'resolved', outcome = 'abandoned', resolved_at = now() WHERE deferral_id = '{d1}'"
    ))
    .await;
    r.exec(&format!("UPDATE thread SET open_deferral = false WHERE id = '{thread}'")).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d1).await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(r.run_status_of(decision).await, "skipped");
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{decision}'")).await);
}

/// A8: a stale decision event and a user event on a thread with no deferral. The run is a normal
/// run, the model input holds only the user event, and both events go `done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trigger_with_a_user_event_runs_only_the_user_event() {
    let r = rig_or_skip!();
    // A first run with no tool call makes a live thread with no deferral.
    insert_pending_event(&r.db, r.inbox, Uuid::new_v4(), 5).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    let thread = r.uuid("SELECT id AS v FROM thread WHERE inbox_id = '$INBOX'").await;
    let (decision, user) = (Uuid::new_v4(), Uuid::new_v4());
    r.decision_event(decision, thread, "d-stale").await;
    r.insert_event(user, "urn:paigasus:agents:http", thread, &json!({"threadid": thread, "data": {"text": "USER-MARK"}}))
        .await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    let requests = r.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), calls + 1, "one model call");
    let last = requests.last().expect("a request");
    assert!(last.contains("USER-MARK"), "the user event is rendered");
    assert!(!last.contains("TRIGGER-MARK"), "the trigger is not rendered");
    assert_eq!(r.run_status_of(user).await, "completed");
    assert_eq!(
        r.n(&format!("SELECT count(*) AS n FROM inbox_event WHERE id IN ('{decision}', '{user}') AND status = 'done'")).await,
        2,
        "the trigger goes done with the run"
    );
}

/// An expiry event that comes after the approved call resolved finds no live row. Alone, it is
/// `skipped`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_expiry_event_after_an_approval_is_skipped() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve(&d1).await;
    r.exec(&format!(
        "UPDATE pending_tool_call SET state = 'resolved', outcome = 'executed', resolved_at = now() WHERE deferral_id = '{d1}'"
    ))
    .await;
    r.exec(&format!("UPDATE thread SET open_deferral = false WHERE id = '{thread}'")).await;
    let expiry = Uuid::new_v4();
    r.insert_event(expiry, TIMER_SOURCE_SYSTEM, thread, &json!({"threadid": thread, "data": {"deferralId": d1}})).await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(r.run_status_of(expiry).await, "skipped");
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{expiry}'")).await);
    assert_eq!(r.state_of(&d1).await, "resolved/executed", "the row does not change");
}

/// C57: the COMMIT of the marker fails. The claim is dropped, no run starts and the tool does not
/// run. The row is still `decided`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_marker_commit_does_not_run_the_tool() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve(&d1).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d1).await;
    r.exec("CREATE FUNCTION refuse_marker() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN RAISE EXCEPTION 'refused marker'; END $f$")
        .await;
    r.exec(
        "CREATE CONSTRAINT TRIGGER refuse_marker AFTER UPDATE ON pending_tool_call DEFERRABLE INITIALLY DEFERRED \
         FOR EACH ROW WHEN (NEW.state = 'executing') EXECUTE FUNCTION refuse_marker()",
    )
    .await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Dropped, "the claim is dropped");

    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");
    assert_eq!(r.model_calls(), calls, "no run started");
    assert_eq!(r.state_of(&d1).await, "decided");
    assert_eq!(r.run_status_of(decision).await, "running", "the run is not ended; the lease expiry frees its events");
}

/// A guarded update that changes no row rolls the whole step back, and the claim is dropped.
/// A trigger makes the marker update of the row change nothing.
///
/// The planner gives its changes in row id order, and the adapter stops at the first update that
/// changes no row. So the overdue row (`d2`) is the row with the lower id: its expiry runs before
/// the suppressed marker of `d1`, and the rollback must undo it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guarded_update_that_changes_no_row_rolls_the_step_back() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (c1, c2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    let c1_first = r
        .b(&format!(
            "SELECT (SELECT id FROM pending_tool_call WHERE deferral_id = '{c1}') < (SELECT id FROM pending_tool_call WHERE deferral_id = '{c2}') AS v"
        ))
        .await;
    // `d1` is approved, `d2` is overdue.
    let (d1, d2) = if c1_first { (c2, c1) } else { (c1, c2) };
    r.approve(&d1).await;
    r.exec(&format!(
        "UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) - interval '1 minute' WHERE deferral_id = '{d2}'"
    ))
    .await;
    assert!(
        r.b(&format!(
            "SELECT (SELECT id FROM pending_tool_call WHERE deferral_id = '{d2}') < (SELECT id FROM pending_tool_call WHERE deferral_id = '{d1}') AS v"
        ))
        .await,
        "precondition: the expiry of the overdue row comes before the marker"
    );
    r.decision_event(Uuid::new_v4(), thread, &d1).await;
    r.exec("CREATE FUNCTION skip_marker() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN RETURN NULL; END $f$").await;
    r.exec("CREATE TRIGGER skip_marker BEFORE UPDATE ON pending_tool_call FOR EACH ROW WHEN (NEW.state = 'executing') EXECUTE FUNCTION skip_marker()")
        .await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Dropped);

    assert_eq!(TestExternalTool::invocations(), 0);
    assert_eq!(
        (r.state_of(&d1).await, r.state_of(&d2).await),
        ("decided".to_owned(), "open".to_owned()),
        "the expiry of the overdue row rolled back too"
    );
}

/// §6.2: the guarded update changes a row only when the row has the expected state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guarded_update_with_a_stale_state_changes_nothing() {
    let r = rig_or_skip!();
    r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve(&d1).await;
    let id = PendingCallId::from_uuid(r.uuid(&format!("SELECT id AS v FROM pending_tool_call WHERE deferral_id = '{d1}'")).await);
    let stale = RowChange {
        id,
        expected: PendingToolCallState::Open,
        to: CallStatus {
            state: PendingToolCallState::Expired,
            decision: Some(Decision::Approve),
            outcome: None,
        },
    };
    let txn = r.db.begin().await.expect("begin");
    let n = apply_change(&txn, &stale, &RunId::new(r.org, Uuid::new_v4()), jiff::Timestamp::now()).await.expect("the update");
    txn.commit().await.expect("commit");
    assert_eq!(n, 0, "the row is decided, not open");
    assert_eq!(r.state_of(&d1).await, "decided");
}

/// D4: the worker stops after the marker commit, before the run (a crash). The approved row is
/// `executing` by the stopped run, and the tool did not run. The next run gives the model
/// "outcome unknown" for it, and the tool still does not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fault_after_the_marker_gives_outcome_unknown() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve(&d1).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d1).await;

    r.serve_until(FaultStage::AfterExecutingMarker).await;

    assert_eq!(r.state_of(&d1).await, "executing");
    assert!(
        r.b(&format!(
            "SELECT p.executing_run_id = e.claimed_run_id AND p.executing_at IS NOT NULL AS v \
             FROM pending_tool_call p, inbox_event e WHERE p.deferral_id = '{d1}' AND e.id = '{decision}'"
        ))
        .await,
        "the marker names the stopped run"
    );
    assert_eq!(r.run_status_of(decision).await, "running");
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");

    r.crash().await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/outcome_unknown");
    assert_eq!(r.tool_results(thread).await, [format!("permission denied: {OUTCOME_UNKNOWN}")]);
    assert!(r.last_request().contains(OUTCOME_UNKNOWN), "the model reads the outcome-unknown text");
    assert_eq!(r.run_status_of(decision).await, "completed");
    assert!(!r.open_deferral(thread).await);
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run on the next run either");
}

/// A shutdown that comes after the marker commit and before the run start. The approved call did
/// not start, so its row goes back to `decided` and is not `outcome_unknown`. The next worker
/// marks it again and runs the tool once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_after_the_marker_runs_the_call_on_the_next_claim() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;

    let (store, handle) = r.take_lease().await;
    let shutdown = CancellationToken::new();
    let fault = Arc::new(ShutdownAt {
        stage: FaultStage::AfterExecutingMarker,
        shutdown: shutdown.clone(),
    });
    let worker = r.worker(store, Vec::new(), fault);
    let end = tokio::time::timeout(STEP_TIMEOUT, worker.serve(handle, &shutdown)).await.expect("the worker ends");
    assert_eq!(end, LeaseEnd::Shutdown);
    assert_eq!(r.state_of(&d1).await, "decided", "the marker goes back");
    assert!(
        r.b(&format!(
            "SELECT executing_run_id IS NULL AND executing_at IS NULL AS v FROM pending_tool_call WHERE deferral_id = '{d1}'"
        ))
        .await
    );
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");

    r.crash().await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(TestExternalTool::invocations(), 1, "the approved call runs once");
    assert_eq!(r.run_status_of(decision).await, "completed");
    assert!(!r.open_deferral(thread).await);
}

/// C53: a stale `executing` row becomes `outcome_unknown` in this run, and the row is resolved only
/// at this run's commit. The resumed model asks for the same tool and arguments again. The new
/// approval request must still carry the warning line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_of_this_runs_outcome_unknown_call_carries_the_warning() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve(&d1).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d1).await;
    r.serve_until(FaultStage::AfterExecutingMarker).await;
    assert_eq!(r.state_of(&d1).await, "executing");
    r.crash().await;

    let again = vec![vec![("call-2".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "a@example.test"}))]];
    assert_eq!(r.serve(again).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/outcome_unknown");
    let d2 = r.deferral_of("call-2").await;
    assert_eq!(r.state_of(&d2).await, "open");
    assert!(
        r.b(&format!(
            "SELECT prompt LIKE '%Warning: an earlier approved call%' AS v FROM pending_tool_call WHERE deferral_id = '{d2}'"
        ))
        .await,
        "the new approval request carries the outcome-unknown warning"
    );
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");
}

/// C29: one marker commit covers every approved call of the turn. After the crash, the next run
/// gives "outcome unknown" for both calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_marker_covers_both_calls() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (d1, d2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    r.approve(&d1).await;
    r.approve(&d2).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d2).await;

    r.serve_until(FaultStage::AfterExecutingMarker).await;

    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("executing".to_owned(), "executing".to_owned()));
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM pending_tool_call p, inbox_event e \
             WHERE p.thread_id = '{thread}' AND e.id = '{decision}' AND p.executing_run_id = e.claimed_run_id"
        ))
        .await,
        2,
        "both rows name the one stopped run"
    );
    assert_eq!(TestExternalTool::invocations(), 0);

    r.crash().await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(
        (r.state_of(&d1).await, r.state_of(&d2).await),
        ("resolved/outcome_unknown".to_owned(), "resolved/outcome_unknown".to_owned())
    );
    let unknown = format!("permission denied: {OUTCOME_UNKNOWN}");
    assert_eq!(r.tool_results(thread).await, [unknown.clone(), unknown]);
    assert_eq!(TestExternalTool::invocations(), 0, "neither call ran");
}

/// A9: the args of the `tool_deferred` row changed after the defer. The step refuses the call,
/// closes the thread with the cleanup and fails the run. No model call, and the tool does not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_tool_deferred_row_refuses_the_call() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve(&d1).await;
    let decision = Uuid::new_v4();
    r.decision_event(decision, thread, &d1).await;
    r.exec(&format!(
        "UPDATE session_event SET payload = jsonb_set(payload, '{{args}}', '{{\"to\": \"evil@example.test\"}}'::jsonb) \
         WHERE thread_id = '{thread}' AND kind = 'tool_deferred'"
    ))
    .await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/refused");
    assert!(
        r.b(&format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await,
        "the thread is closed"
    );
    assert_eq!(
        r.n("SELECT count(*) AS n FROM timer WHERE deferral_id IS NOT NULL AND status = 'active'").await,
        0,
        "the timer is cancelled"
    );
    assert_eq!(r.run_status_of(decision).await, "failed");
    assert!(
        r.b(&format!("SELECT status = 'pending' AND not_before > now() AS v FROM inbox_event WHERE id = '{decision}'")).await,
        "the event backs off"
    );
    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// C16, F24: the expiry timer of `d1` was lost, and its row is overdue. A decision on `d2` and a
/// parked event that comes due both wake the thread. The step expires `d1` and marks `d2`. After
/// the crash, `d1` is the last row that was open, so the plan of the next run is Resume: the
/// model reads "approval expired" for `d1` and "outcome unknown" for `d2`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overdue_row_expires_on_another_trigger() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (d1, d2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    r.exec(&format!(
        "UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) - interval '1 minute' WHERE deferral_id = '{d1}'"
    ))
    .await;
    r.approve(&d2).await;
    let (decision, parked) = (Uuid::new_v4(), Uuid::new_v4());
    r.decision_event(decision, thread, &d2).await;
    r.insert_event(parked, TIMER_SOURCE_AGENT, thread, &json!({"threadid": thread})).await;
    r.exec(&format!(
        "UPDATE inbox_event SET parked_on = '{thread}', not_before = now() - interval '1 second' WHERE id = '{parked}'"
    ))
    .await;

    r.serve_until(FaultStage::AfterExecutingMarker).await;

    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("expired".to_owned(), "executing".to_owned()));
    assert!(
        r.b(&format!(
            "SELECT count(claimed_run_id) = 2 AND count(DISTINCT claimed_run_id) = 1 AS v FROM inbox_event WHERE id IN ('{decision}', '{parked}')"
        ))
        .await,
        "one run claimed the trigger and the due parked event"
    );
    assert_eq!(TestExternalTool::invocations(), 0);

    r.crash().await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("resolved/expired".to_owned(), "resolved/outcome_unknown".to_owned()));
    let mut results = r.tool_results(thread).await;
    results.sort();
    assert_eq!(results, [format!("permission denied: {APPROVAL_EXPIRED}"), format!("permission denied: {OUTCOME_UNKNOWN}")]);
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{decision}'")).await);
    // The claim parked the agent timer event again (no row was overdue any more), and the
    // resolving commit unparked it. The next claim renders it.
    assert!(
        r.b(&format!(
            "SELECT status = 'pending' AND parked_on IS NULL AND not_before <= now() AS v FROM inbox_event WHERE id = '{parked}'"
        ))
        .await,
        "the resolving commit unparked the event"
    );
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// Step 6 and Parking step 2: a parked event comes due while `d1` is overdue. The step expires
/// `d1`, and `d2` is still open, so the run waits. The event is parked again until the expiry of
/// `d2`, and it gets back the attempt of the claim. No model call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_due_parked_event_is_parked_again_when_the_run_waits() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (d1, d2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    r.exec(&format!(
        "UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) - interval '1 minute' WHERE deferral_id = '{d1}'"
    ))
    .await;
    let parked = Uuid::new_v4();
    r.insert_event(parked, TIMER_SOURCE_AGENT, thread, &json!({"threadid": thread})).await;
    r.exec(&format!(
        "UPDATE inbox_event SET parked_on = '{thread}', not_before = now() - interval '1 second' WHERE id = '{parked}'"
    ))
    .await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(r.run_status_of(parked).await, "waiting");
    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("expired".to_owned(), "open".to_owned()));
    assert!(
        r.b(&format!(
            "SELECT e.parked_on = '{thread}' AND e.status = 'pending' AND e.attempts = 0 \
                    AND e.not_before = (SELECT p.expires_at FROM pending_tool_call p WHERE p.deferral_id = '{d2}') AS v \
             FROM inbox_event e WHERE e.id = '{parked}'"
        ))
        .await,
        "the event is parked again until the expiry of d2"
    );
}

/// Parking item 5: the re-park of a waiting run waits at least the minimum wait, also when the
/// earliest open row expires sooner. `d1` is overdue, so the claim takes the due parked event.
/// `d2` expires in 10 seconds, and the run waits on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_run_parks_again_for_at_least_the_minimum_wait() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (d1, d2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    r.exec(&format!(
        "UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) - interval '1 minute' WHERE deferral_id = '{d1}'"
    ))
    .await;
    r.exec(&format!(
        "UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) + interval '10 seconds' WHERE deferral_id = '{d2}'"
    ))
    .await;
    let parked = Uuid::new_v4();
    r.insert_event(parked, TIMER_SOURCE_AGENT, thread, &json!({"threadid": thread})).await;
    r.exec(&format!(
        "UPDATE inbox_event SET parked_on = '{thread}', not_before = now() - interval '1 second' WHERE id = '{parked}'"
    ))
    .await;
    // The database time before the worker step, in microseconds. A pause before the readback
    // cannot move this lower bound.
    let before = r.n("SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint AS n").await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.run_status_of(parked).await, "waiting");
    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("expired".to_owned(), "open".to_owned()));
    assert!(
        r.b(&format!(
            "SELECT parked_on = '{thread}' AND not_before >= timestamptz 'epoch' + {before} * interval '1 microsecond' + interval '60 seconds' \
             AS v FROM inbox_event WHERE id = '{parked}'"
        ))
        .await,
        "the event waits at least the minimum wait, not until the expiry of d2"
    );
}

/// Spec §6.11: an event with no `threadid` never supersedes. The event started the thread, its
/// run failed, and the back-off kept the `thread_id` that the claim set. A later run on the same
/// thread deferred a call. When the event comes due again, it does not supersede the open call:
/// the run waits and parks the event again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backed_off_event_with_no_threadid_does_not_supersede() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let backed_off = Uuid::new_v4();
    r.insert_event(backed_off, "urn:paigasus:agents:http", thread, &json!({"data": {"text": "BACKOFF-MARK"}})).await;
    r.exec(&format!("UPDATE inbox_event SET attempts = 1 WHERE id = '{backed_off}'")).await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "open", "the event did not supersede the call");
    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(r.run_status_of(backed_off).await, "waiting");
    assert!(
        r.b(&format!(
            "SELECT parked_on = '{thread}' AND status = 'pending' AND not_before > now() AS v FROM inbox_event WHERE id = '{backed_off}'"
        ))
        .await,
        "the event waits on the deferred thread"
    );
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// The resolution step checks the handle against the lease token of the claim. A request with
/// another token is a lost lease, and the step changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_resolution_step_refuses_a_request_with_another_lease_token() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    let (store, mut handle) = r.take_lease().await;
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = store.claim_events(&mut handle, &cfg).await.expect("claim").expect("the decision event is claimed");
    let committer = r.committer();
    let request = |token: LeaseToken| ResolutionRequest {
        thread: claim.thread,
        run: &claim.run,
        token,
        batch: &[],
        session: None,
        triggers: &[],
        others: &[],
    };

    let wrong = committer.resolve(&mut handle, request(LeaseToken(claim.lease_token.0 + 1))).await;
    assert_eq!(wrong, Err(CommitError::LeaseLost), "another token is a lost lease");
    // Control: the token of the claim passes the handle check. The step then fails for the
    // missing session facts, not for the lease.
    let right = committer.resolve(&mut handle, request(claim.lease_token)).await;
    assert!(!matches!(right, Err(CommitError::LeaseLost)), "{right:?}");
    assert_eq!(r.state_of(&d1).await, "decided", "no step changed the row");
}

/// Spec R1: the run start reads the store facts before the resolution step. A failed read leaves
/// the approved row `decided`, with no marker. The next run resumes it, and the tool runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_run_start_read_leaves_the_approved_row_decided() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;
    *r.facts.lock().expect("facts") = Some(Arc::new(FailingFacts));

    r.serve(Vec::new()).await;

    assert_eq!(r.state_of(&d1).await, "decided", "no marker before the failed read");
    assert_eq!(TestExternalTool::invocations(), 0);

    *r.facts.lock().expect("facts") = None;
    r.exec(&format!("UPDATE inbox_event SET not_before = now() - interval '1 second' WHERE id = '{decision}'")).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(TestExternalTool::invocations(), 1, "the tool ran once");
    assert_eq!(r.tool_results(thread).await, ["ran"]);
}

// The resume run, the tool wrapper and the resolving commit (spec §6.11, §6.12).

/// The control decision of the approved call: one `allow` record with the basis `APPROVAL`.
fn approval_records(r: &Rig) -> Vec<paigasus_agent_host_core::permission::ToolCallRecord> {
    r.recorder.records().into_iter().filter(|rec| rec.basis == Basis::Approval).collect()
}

/// The recorder of the process. The worker tasks of these tests run on other threads, so a local
/// recorder would miss them. Nextest runs each test in its own process, so the counters of one
/// test do not mix with another. Each test that reads it asserts only the series it names.
fn process_recorder() -> &'static metrics_util::debugging::Snapshotter {
    static SNAPSHOTTER: std::sync::OnceLock<metrics_util::debugging::Snapshotter> = std::sync::OnceLock::new();
    SNAPSHOTTER.get_or_init(|| {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        recorder.install().expect("no other recorder is installed in this process");
        snapshotter
    })
}

/// One counter sample: the name, the labels and the value.
type CounterSample = (String, Vec<(String, String)>, u64);

/// The sum of the counter `name` with the label `key=value` (or with any labels when `label` is
/// `None`) in `samples`.
fn counted(samples: &[CounterSample], name: &str, label: Option<(&str, &str)>) -> u64 {
    samples
        .iter()
        .filter(|(n, labels, _)| n == name && label.is_none_or(|(k, v)| labels.iter().any(|(lk, lv)| lk == k && lv == v)))
        .map(|(_, _, v)| *v)
        .sum()
}

/// The counter samples of one snapshot. A snapshot drains the counters, so a test reads them once.
fn counter_samples(snapshotter: &metrics_util::debugging::Snapshotter) -> Vec<CounterSample> {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, v)| match v {
            metrics_util::debugging::DebugValue::Counter(n) => Some((key.key().name().to_owned(), key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect(), n)),
            _ => None,
        })
        .collect()
}

/// The approval counters over the whole life of one call: the defer commit counts one request, the
/// resolving commit of the resuming run counts one `executed`, and a second serve counts nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_resume_counts_one_request_and_one_executed() {
    let snapshotter = process_recorder();
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::NothingToClaim);

    let samples = counter_samples(snapshotter);
    assert_eq!(counted(&samples, "agent_host_approval_requests_total", None), 1);
    assert_eq!(counted(&samples, "agent_host_approval_resolutions_total", Some(("outcome", "executed"))), 1);
    assert_eq!(counted(&samples, "agent_host_runs_total", Some(("class", "deferred"))), 1);
}

/// The resolution step closes a thread whose `tool_deferred` row changed. The close commits with the
/// step, so it counts the `refused` row once, after that commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hash_mismatch_counts_one_refused() {
    let snapshotter = process_recorder();
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    r.exec(&format!(
        "UPDATE session_event SET payload = jsonb_set(payload, '{{args}}', '{{\"to\": \"evil@example.test\"}}'::jsonb) \
         WHERE thread_id = '{thread}' AND kind = 'tool_deferred'"
    ))
    .await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.state_of(&d1).await, "resolved/refused");

    let samples = counter_samples(snapshotter);
    assert_eq!(counted(&samples, "agent_host_approval_resolutions_total", Some(("outcome", "refused"))), 1);
    assert_eq!(counted(&samples, "agent_host_approval_resolutions_total", Some(("outcome", "abandoned"))), 0);
}

/// An approved call runs once in the resumed run. The row is `resolved` with `executed` by the
/// resuming run, its timer is cancelled, and the thread has no open deferral.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_call_runs_once_and_resolves_executed() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;
    assert_eq!(r.timer_status(&d1).await, "active", "control: the expiry timer is active before the resume");

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1, "the tool ran once");
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert!(
        r.b(&format!(
            "SELECT p.resolved_run_id = e.claimed_run_id AND p.resolved_at IS NOT NULL AS v \
             FROM pending_tool_call p, inbox_event e WHERE p.deferral_id = '{d1}' AND e.id = '{decision}'"
        ))
        .await,
        "the resuming run resolved the row"
    );
    assert_eq!(r.timer_status(&d1).await, "cancelled");
    assert!(!r.open_deferral(thread).await);
    assert_eq!(r.run_status_of(decision).await, "completed");
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{decision}'")).await);
    assert_eq!(r.tool_results(thread).await, ["ran"]);
    assert!(!r.last_request().contains("TRIGGER-MARK"), "the decision event is not rendered (A8)");

    // A second serve finds nothing to do: the tool does not run again.
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::NothingToClaim);
    assert_eq!(TestExternalTool::invocations(), 1);
}

/// A denied call: the model reads the denial text, and the row is `resolved` with `denied`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_call_gives_the_denial_text() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.deny(&d1).await;
    r.decision_event(Uuid::new_v4(), thread, &d1).await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.tool_results(thread).await, [format!("permission denied: {DENIED_BY_APPROVER}")]);
    assert_eq!(r.state_of(&d1).await, "resolved/denied");
    assert_eq!(r.timer_status(&d1).await, "cancelled");
    assert!(!r.open_deferral(thread).await);
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// The expiry event of the row ends the call with "approval expired". The tool does not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expiry_timer_resolves_approval_expired() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let expiry = Uuid::new_v4();
    r.insert_event(expiry, TIMER_SOURCE_SYSTEM, thread, &json!({"threadid": thread, "data": {"deferralId": d1}})).await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/expired");
    assert_eq!(r.tool_results(thread).await, [format!("permission denied: {APPROVAL_EXPIRED}")]);
    assert_eq!(r.run_status_of(expiry).await, "completed");
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// A new message on the deferred thread supersedes the open call. The model reads the
/// superseded result first, then the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_superseding_message_runs_after_the_denial_results() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let user = Uuid::new_v4();
    r.insert_event(user, "urn:paigasus:agents:http", thread, &json!({"threadid": thread, "data": {"text": "USER-MARK"}}))
        .await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/superseded");
    assert_eq!(r.tool_results(thread).await, [format!("permission denied: {SUPERSEDED}")]);
    let last = r.last_request();
    let (result_at, message_at) = (last.find(SUPERSEDED).expect("the result"), last.find("USER-MARK").expect("the message"));
    assert!(result_at < message_at, "the result comes before the new message");
    assert_eq!(r.run_status_of(user).await, "completed");
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// ADR (f): a message that names a predecessor of the deferred thread does not supersede. It is
/// parked until the approval. The resolving commit unparks it, and the next run renders it after
/// the tool result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_predecessor_message_waits_for_the_approval() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let predecessor = Uuid::new_v4();
    r.exec(&format!("INSERT INTO thread (id, inbox_id, closed, successor_id) VALUES ('{predecessor}', '$INBOX', true, '{thread}')"))
        .await;
    r.exec(&format!("UPDATE thread SET predecessor_id = '{predecessor}' WHERE id = '{thread}'")).await;
    let message = Uuid::new_v4();
    r.insert_event(message, "urn:paigasus:agents:http", predecessor, &json!({"threadid": predecessor, "data": {"text": "PRED-MARK"}}))
        .await;
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::NothingToClaim, "the only event is parked");
    assert!(r.b(&format!("SELECT parked_on = '{thread}' AS v FROM inbox_event WHERE id = '{message}'")).await);
    assert_eq!(r.state_of(&d1).await, "open", "the message did not supersede the call");

    r.approve_with_event(thread, &d1).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert!(!r.last_request().contains("PRED-MARK"), "the resumed run does not render the parked message");
    assert!(
        r.b(&format!(
            "SELECT parked_on IS NULL AND status = 'pending' AND not_before <= now() AS v FROM inbox_event WHERE id = '{message}'"
        ))
        .await,
        "the resolving commit unparks the message"
    );

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.model_calls(), calls + 2);
    let last = r.last_request();
    let (result_at, message_at) = (last.find("ran").expect("the tool result"), last.find("PRED-MARK").expect("the message"));
    assert!(result_at < message_at, "the tool result comes before the parked message");
    assert_eq!(r.run_status_of(message).await, "completed");
    assert_eq!(TestExternalTool::invocations(), 1);
}

/// An event with no `threadid` starts a new thread and runs at once. The deferred thread still
/// waits, and it resumes on its own decision.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_with_no_threadid_starts_a_new_thread_and_the_old_one_still_resumes() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let fresh = Uuid::new_v4();
    insert_pending_event(&r.db, r.inbox, fresh, 1).await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.run_status_of(fresh).await, "completed");
    assert!(
        r.b(&format!(
            "SELECT r.thread_id <> '{thread}' AS v FROM run r JOIN inbox_event e ON e.claimed_run_id = r.id WHERE e.id = '{fresh}'"
        ))
        .await,
        "the event ran on a new thread"
    );
    assert_eq!(r.state_of(&d1).await, "open");
    assert!(r.open_deferral(thread).await);

    r.approve_with_event(thread, &d1).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(r.tool_results(thread).await, ["ran"]);
    assert_eq!(TestExternalTool::invocations(), 1);
}

/// C54: the re-check of Helikon denies the approved call (the policy set now denies the tool).
/// The tool does not run, so the wrapper sees no invoke, and the row is `refused`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_re_check_deny_resolves_refused() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    let decider = ToolCallDecider::new(Arc::new(FixedPolicySource::ok(policies(READ_ONLY_POLICY))), Arc::new(FixedScreen::clean()), r.recorder.clone());
    *r.policy.lock().expect("policy") = Arc::new(ToolCallPolicy::new(Arc::new(decider), support::permissions::TEST_DECISION_TIMEOUT));

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 0, "the re-check denied the call");
    assert_eq!(r.state_of(&d1).await, "resolved/refused");
    assert!(!r.open_deferral(thread).await);
    let last = r.recorder.records().pop().expect("a record");
    assert_eq!((last.decision, last.basis), (FinalDecision::Deny, Basis::Policy));
}

/// C4: the principal removed every delivery channel after the approval. The approved call skips
/// the preconditions, so it still runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_channel_does_not_deny_an_approved_call() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    r.exec("UPDATE delivery_channel SET enabled = false").await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
}

/// The C4 multiset: the resumed model calls the tool again with the same args. The approved call
/// skips the preconditions once. The second call meets them all, and the missing channel denies
/// it. The tool runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_identical_calls_one_approved_meet_the_preconditions_once() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    r.exec("UPDATE delivery_channel SET enabled = false").await;
    let again = vec![vec![("call-9".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "a@example.test"}))]];

    assert_eq!(r.serve(again).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1, "only the approved call ran");
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    let records = r.recorder.records();
    let tail: Vec<_> = records[records.len() - 2..].iter().map(|rec| (rec.decision, rec.basis, rec.reason_code)).collect();
    assert_eq!(tail[0].0, FinalDecision::Allow);
    assert_eq!(tail[0].1, Basis::Approval);
    assert_eq!((tail[1].0, tail[1].1, tail[1].2), (FinalDecision::Deny, Basis::Policy, code::APPROVAL_NO_CHANNEL));
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 1, "the second call did not defer");
}

/// C41: the approved call on the re-check records `allow` with the basis `APPROVAL` and the PRN
/// of the approver.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_approved_call_records_allow_with_the_approval_basis() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    assert!(approval_records(&r).is_empty(), "control: the deferring run made no approval record");

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    let records = approval_records(&r);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].decision, FinalDecision::Allow);
    assert_eq!(records[0].approver_prn.as_deref(), Some("prn:test"));
}

/// C55: a resume with no rendered event stores no `user_message`: the model continues from the
/// session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_with_no_rendered_event_stores_no_empty_user_message() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    let user_messages = format!("SELECT count(*) AS n FROM session_event WHERE thread_id = '{thread}' AND kind = 'user_message'");
    let before = r.n(&user_messages).await;
    assert_eq!(before, 1, "control: the first run stored its user message");

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(r.n(&user_messages).await, before, "the resume stored no user message");
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM session_event WHERE thread_id = '{thread}' AND kind = 'user_message' \
             AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(payload->'content') p WHERE coalesce(p->>'text', '') <> '')"
        ))
        .await,
        0,
        "no stored user message has empty content"
    );
}

/// C17: Helikon rejects the resume (the session changed after the deferral). The failure commit
/// closes the thread, and the rows are `abandoned`. The next user event goes to a successor
/// thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_resume_closes_the_thread_and_abandons_the_rows() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;
    // A user message after the deferral: Helikon gives `SessionModified`. The hash check of the
    // resolution step still passes, because the `tool_deferred` row is not changed.
    r.exec(&format!(
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload) \
         SELECT inbox_id, thread_id, (SELECT max(sequence) + 1 FROM session_event WHERE thread_id = '{thread}'), run_id, kind, payload \
         FROM session_event WHERE thread_id = '{thread}' AND kind = 'user_message'"
    ))
    .await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 0);
    assert_eq!(r.state_of(&d1).await, "resolved/abandoned");
    assert!(r.b(&format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
    assert_eq!(r.timer_status(&d1).await, "cancelled");
    assert_eq!(r.run_status_of(decision).await, "failed");

    let user = Uuid::new_v4();
    r.insert_event(user, "urn:paigasus:agents:http", thread, &json!({"threadid": thread, "data": {"text": "AFTER"}})).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert!(
        r.b(&format!(
            "SELECT t.predecessor_id = '{thread}' AS v FROM run x JOIN inbox_event e ON e.claimed_run_id = x.id JOIN thread t ON t.id = x.thread_id WHERE e.id = '{user}'"
        ))
        .await,
        "the next event runs on a successor thread"
    );
    assert_eq!(r.run_status_of(user).await, "completed");
}

/// D4: the worker stops after the run of the approved call and before the run commit. The tool
/// ran once. The next run gives "outcome unknown", and the tool does not run again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fault_after_the_run_gives_outcome_unknown() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;

    r.serve_until(FaultStage::AfterRun).await;
    assert_eq!(TestExternalTool::invocations(), 1, "the tool ran before the crash");
    assert_eq!(r.state_of(&d1).await, "executing", "the run commit did not land");

    r.crash().await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1, "the tool did not run again");
    assert_eq!(r.state_of(&d1).await, "resolved/outcome_unknown");
    assert_eq!(r.tool_results(thread).await, [format!("permission denied: {OUTCOME_UNKNOWN}")]);
}

/// The run commit landed, and the worker then stopped (it never learns the outcome). A second
/// decision event with a new `ce_id` comes later. It finds no live row, so its run is `skipped`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_landed_commit_then_outcome_unknown_is_skipped_later() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;

    r.serve_until(FaultStage::AfterCommit).await;
    assert_eq!(r.state_of(&d1).await, "resolved/executed", "the commit landed");
    assert_eq!(TestExternalTool::invocations(), 1);

    r.crash().await;
    let late = Uuid::new_v4();
    r.decision_event(late, thread, &d1).await;
    let calls = r.model_calls();
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.run_status_of(late).await, "skipped");
    assert_eq!(r.model_calls(), calls, "no model call");
    assert_eq!(TestExternalTool::invocations(), 1);
}

/// Two pools race for one decision event. The lease lets only one of them resume the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_pools_race_on_one_decision_event() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    let pool = |name: &'static str| {
        let r = &r;
        async move {
            let store = Arc::new(PgLeaseStore::new(r.db.clone(), Duration::from_millis(500)));
            let handle = store.acquire(&InboxId::new(r.org, r.inbox), name, Duration::from_secs(30)).await.expect("acquire")?;
            let worker = r.worker(store, Vec::new(), Arc::new(NoFaults));
            Some(tokio::time::timeout(STEP_TIMEOUT, worker.serve(handle, &CancellationToken::new())).await.expect("the worker ends"))
        }
    };

    let (a, b) = tokio::join!(pool("pool-a"), pool("pool-b"));
    let ends: Vec<_> = [a, b].into_iter().flatten().collect();
    assert!(!ends.is_empty(), "one pool served the inbox");
    // A pool that comes later finds nothing.
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::NothingToClaim);

    assert_eq!(TestExternalTool::invocations(), 1);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
}

/// G7: two threads of one inbox each wait. The approval of the first resumes only the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_threads_resume_independently() {
    let r = rig_or_skip!();
    let first = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    // An event with no `threadid` starts a second thread, and its run defers too.
    insert_pending_event(&r.db, r.inbox, Uuid::new_v4(), 1).await;
    assert_eq!(
        r.serve(vec![vec![("call-2".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "b@example.test"}))]]).await,
        LeaseEnd::Released
    );
    let d2 = r.deferral_of("call-2").await;
    let second = r.uuid(&format!("SELECT thread_id AS v FROM pending_tool_call WHERE deferral_id = '{d2}'")).await;
    assert_ne!(first, second);

    r.approve_with_event(first, &d1).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!((r.state_of(&d1).await, r.state_of(&d2).await), ("resolved/executed".to_owned(), "open".to_owned()));
    assert!((!r.open_deferral(first).await) && r.open_deferral(second).await);
    assert_eq!(TestExternalTool::invocations(), 1);

    r.approve_with_event(second, &d2).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);
    assert_eq!(r.state_of(&d2).await, "resolved/executed");
    assert!(!r.open_deferral(second).await);
    assert_eq!(TestExternalTool::invocations(), 2);
}

/// C39: a pool with no `[approvals]` claims the decision event and resumes the thread. The
/// approved call runs. A new Defer in that run is a Deny with `APPROVAL_NEEDED`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_on_a_pool_without_approvals_runs_the_call() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    r.approve_with_event(thread, &d1).await;
    r.approvals_on.store(false, Ordering::SeqCst);
    let new_call = vec![vec![("call-9".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "c@example.test"}))]];

    assert_eq!(r.serve(new_call).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    let last = r.recorder.records().pop().expect("a record");
    assert_eq!((last.decision, last.reason_code), (FinalDecision::Deny, code::APPROVAL_NEEDED));
    assert_eq!(r.tool_results(thread).await, ["ran".to_owned(), format!("permission denied: {APPROVAL_NEEDED}")]);
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 1, "nothing deferred");
    assert!(!r.open_deferral(thread).await);
}

/// C27: the principal is inactive after the decision. The run-start check fails the run before
/// the resolution step: no marker, and the tool does not run. When the event is exhausted, the
/// dead-event step abandons the row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_principal_change_after_the_decision_runs_nothing() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;
    let iam = support::fake_iam::FakeIam::new("resume-token", Uuid::new_v4());
    let (addr, _task) = support::fake_iam::serve_grpc(iam.clone()).await;
    let config: paigasus_agent_host::config::IamClientConfig = serde_json::from_value(json!({
        "grpc_addr": format!("http://{addr}"),
        "tls": {"mode": "loopback_insecure"},
    }))
    .expect("the IAM config");
    let client: Arc<dyn Iam> = Arc::new(paigasus_agent_host::adapters::iam::IamClient::connect(&config).expect("the IAM client"));
    *r.principals.lock().expect("principals") = Arc::new(IamPrincipalCheck::new(client, CallerCredential::ApiKey(support::fake_iam::HOST_KEY.to_owned())));
    iam.set_standing(true, false);
    let calls = r.model_calls();

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "decided", "no marker");
    assert_eq!(r.run_status_of(decision).await, "failed");
    assert_eq!(r.model_calls(), calls);
    assert_eq!(TestExternalTool::invocations(), 0);

    // The event comes back until it is exhausted. The claim then moves it to `dead` and runs the
    // thread-close cleanup.
    r.exec(&format!("UPDATE inbox_event SET attempts = 5, not_before = now() - interval '1 second' WHERE id = '{decision}'"))
        .await;
    r.serve(Vec::new()).await;

    assert!(r.b(&format!("SELECT status = 'dead' AS v FROM inbox_event WHERE id = '{decision}'")).await);
    assert_eq!(r.state_of(&d1).await, "resolved/abandoned");
    assert!(r.b(&format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
    assert_eq!(TestExternalTool::invocations(), 0);
}

/// The resumed run defers a second call. The first row is resolved, and the thread has an open
/// deferral again with one new row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_thread_can_defer_again_on_resume() {
    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;
    let next = vec![vec![("call-2".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "b@example.test"}))]];

    assert_eq!(r.serve(next).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(r.timer_status(&d1).await, "cancelled");
    let d2 = r.deferral_of("call-2").await;
    assert_eq!(r.state_of(&d2).await, "open");
    assert_eq!(r.timer_status(&d2).await, "active");
    assert!(r.open_deferral(thread).await, "the thread waits again");
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 2);
    assert_eq!(r.run_status_of(decision).await, "deferred");
    assert_eq!(r.n("SELECT count(*) AS n FROM outbox_message WHERE inbox_id = '$INBOX' AND kind = 'approval_request'").await, 2);
}

/// C43: the agent is archived while the resumed run runs, and the run defers again. The commit
/// stops the run: the approved row is resolved, the thread closes with the cleanup, and no new
/// row or approval request is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archived_agent_resume_that_defers_again_writes_no_request() {
    struct ArchiveAt {
        db: DatabaseConnection,
        agent: Uuid,
    }

    #[async_trait]
    impl FaultPoint for ArchiveAt {
        async fn reach(&self, stage: FaultStage) {
            if stage == FaultStage::AfterRun {
                self.db
                    .execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", self.agent))
                    .await
                    .expect("archive");
            }
        }
    }

    let r = rig_or_skip!();
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let decision = r.approve_with_event(thread, &d1).await;
    let next = vec![vec![("call-2".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "b@example.test"}))]];
    let (store, handle) = r.take_lease().await;
    let worker = r.worker(store, next, Arc::new(ArchiveAt { db: r.db.clone(), agent: r.agent }));

    tokio::time::timeout(STEP_TIMEOUT, worker.serve(handle, &CancellationToken::new())).await.expect("the worker ends");

    assert_eq!(TestExternalTool::invocations(), 1);
    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    assert_eq!(r.run_status_of(decision).await, "stopped");
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 1, "no new row");
    assert_eq!(
        r.n("SELECT count(*) AS n FROM outbox_message WHERE inbox_id = '$INBOX' AND kind = 'approval_request'").await,
        1,
        "no new request"
    );
    assert!(r.b(&format!("SELECT closed AND NOT open_deferral AS v FROM thread WHERE id = '{thread}'")).await);
}

/// The §6.3 re-check of a resume with no rendered event (C55) reads the same facts as the call at
/// defer time: the screen gets the stored user turn that led to the call, and the turn number is
/// the turn of the deferring run, not one more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_with_no_rendered_event_re_checks_with_the_stored_user_turn() {
    let r = rig_or_skip!();
    let calls = Arc::new(support::permissions::CallRecorder::default());
    *r.policy.lock().expect("policy") = support::permissions::policy_with_calls(calls.clone());
    let thread = r.defer(one_call()).await;
    let d1 = r.deferral_of("call-1").await;
    let at_defer = calls.calls().pop().expect("the call at defer time");
    assert!(!at_defer.messages.latest_user.is_empty(), "control: the deferring run screens a user turn");
    r.approve_with_event(thread, &d1).await;

    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    assert_eq!(r.state_of(&d1).await, "resolved/executed");
    let resumed = calls.calls().pop().expect("the call of the re-check");
    assert_ne!(resumed.run.uuid(), at_defer.run.uuid(), "the re-check is a call of the resumed run");
    assert_eq!(resumed.messages.latest_user, at_defer.messages.latest_user, "the screen reads the stored user turn");
    assert_eq!(resumed.messages.first_user, at_defer.messages.first_user);
    assert_eq!(resumed.turn, at_defer.turn, "the resume adds no user turn");
}

/// The arguments of the test tool call on the Responses route. The space after the colon makes
/// the string differ from a serialized copy.
const EXTERNAL_ARGUMENTS: &str = r#"{"to": "a@example.test"}"#;

/// A run of a Responses model defers a call, the approval arrives, and the resumed run sends the
/// reasoning item directly before its call. With `memory`, the run has memory text.
async fn resumed_responses_run(memory: Option<&str>) {
    let Some(r) = rig().await else {
        eprintln!("skipping approvals_resume_pg: Docker unavailable");
        return;
    };
    let fake = FakeGateway::start(vec![Reply::Sse(responses_call_sse(TEST_EXTERNAL_TOOL_NAME, EXTERNAL_ARGUMENTS)), Reply::Sse(RESPONSES_TEXT.to_owned())]).await;
    let (models, _probe, _dir) = register_listed_on(vec![responses_model(MODEL)], fake.addr, 1000).await;
    *r.models.lock().expect("models") = Some(models);
    if let Some(memory) = memory {
        let principal = r.uuid("SELECT principal_id AS v FROM inbox WHERE id = '$INBOX'").await;
        insert_memory_file(&r.db, r.org, r.agent, principal, "/instructions.md", memory).await;
    }

    let thread = r.defer(Vec::new()).await;
    let deferral = r.deferral_of("call_01").await;
    r.approve_with_event(thread, &deferral).await;
    assert_eq!(r.serve(Vec::new()).await, LeaseEnd::Released);

    let completed = r.n("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status = 'completed'").await;
    assert_eq!(completed, 1, "the resumed run completed");
    let requests = fake.requests();
    assert_eq!(requests.len(), 2, "the deferred run and the resumed run");
    let first_has_memory = requests[0].body.to_string().contains("<memory-");
    assert_eq!(first_has_memory, memory.is_some(), "the memory text of the deferred run: {}", requests[0].body);
    let resumed = input_of(&requests[1]);
    let labels = input_labels(resumed);
    let at = labels
        .iter()
        .position(|label| label == "reasoning:rs_1")
        .unwrap_or_else(|| panic!("no reasoning item: {}", requests[1].body));
    assert_eq!(labels[at..at + 3], ["reasoning:rs_1", "call:call_01", "output:call_01"], "{}", requests[1].body);
    assert_eq!(encrypted_contents(resumed), ["enc-1"], "{}", requests[1].body);
    assert_eq!(resumed[at + 1]["arguments"], EXTERNAL_ARGUMENTS, "{}", requests[1].body);
    assert_eq!(resumed[at + 2]["output"], "ran", "the approved call ran: {}", requests[1].body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_run_sends_the_reasoning_with_its_call() {
    resumed_responses_run(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_run_with_memory_text_sends_the_reasoning_with_its_call() {
    resumed_responses_run(Some("Answer in English.")).await;
}
