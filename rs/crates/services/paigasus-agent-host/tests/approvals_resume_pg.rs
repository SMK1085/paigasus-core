// SPDX-License-Identifier: Apache-2.0

//! The resolution step at claim time (spec §6.11 steps 0 to 10, C16, C34, C57, D4, A8, A9), on a
//! real Postgres.
//!
//! A worker on the real adapters first defers the calls of the `external_write` test tool. The
//! test then writes the decision of a row and its decision event with SQL, and serves the inbox
//! again. The worker classifies the claimed events, and the resolution step waits, skips, closes
//! the thread or commits the `executing` marker. The resumed model call comes later: the tests of
//! a marker stop the worker at the fault point after the marker commit (`AfterExecutingMarker`).
#![cfg(feature = "test-model")]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::{ScriptedCall, ScriptedModel};
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::pending_calls::{PgApprovalFacts, apply_change};
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::{RunApprovals, RunLimits};
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::deferral::classify::APPROVAL_SOURCE;
use paigasus_agent_host_core::deferral::plan::RowChange;
use paigasus_agent_host_core::deferral::{CallStatus, Decision, PendingToolCallState};
use paigasus_agent_host_core::fault::{FaultPoint, FaultStage, NoFaults};
use paigasus_agent_host_core::ids::{InboxId, PendingCallId, RunId};
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_agent_host_core::timer::{TIMER_SOURCE_AGENT, TIMER_SOURCE_SYSTEM};
use paigasus_helikon::core::{CancellationToken as ModelCancel, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};
use support::approvals::{APPROVAL_TTL_SECS, approvals_committer};
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use support::outbox::insert_channel;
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

/// One inbox of an agent with the test tool, whose principal has a delivery channel.
struct Rig {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    org: Uuid,
    inbox: Uuid,
    requests: Arc<Mutex<Vec<String>>>,
}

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
    Some(Rig {
        _node: node,
        db,
        org,
        inbox,
        requests: Arc::new(Mutex::new(Vec::new())),
    })
}

impl Rig {
    fn committer(&self) -> Arc<PgRunCommitter> {
        Arc::new(approvals_committer(&self.db, Some(APPROVAL_TTL_SECS)))
    }

    /// A worker on the real adapters with the model `script` and the worker fault point `faults`.
    fn worker(&self, store: Arc<PgLeaseStore>, script: Vec<Vec<ScriptedCall>>, faults: Arc<dyn FaultPoint>) -> RunWorker {
        let mut models = ModelRegistry::default();
        models.register(
            MODEL,
            SharedModel::new(RecordingModel {
                inner: ScriptedModel::new(script),
                requests: self.requests.clone(),
            }),
        );
        let models = Arc::new(models);
        let ports = WorkerPorts {
            approvals: Some(RunApprovals {
                max_open_per_inbox: 20,
                facts: Arc::new(PgApprovalFacts::new(self.db.clone())),
            }),
            ids: Arc::new(MintIds),
            leases: store.clone(),
            claims: store,
            committer: self.committer(),
            resolutions: self.committer(),
            resolver: Arc::new(PgAgentResolver::new(self.db.clone())),
            screen: Arc::new(AllowAll),
            runner: Arc::new(HelikonAgentRunner::new(self.db.clone(), Arc::clone(&models), support::permissions::test_policy())),
            memory: Arc::new(PgMemoryStore::new(self.db.clone())),
            faults,
            nonce: run_nonce,
            sessions: Arc::new(PgSessionReader { db: self.db.clone() }),
            summarizer: Arc::new(HelikonSummarizer::new(self.db.clone(), Arc::clone(&models))),
            capabilities: Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
            compacted_row,
            principals: support::permissions::active_principals(),
        };
        let settings = WorkerSettings {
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
        let (store, handle) = self.take_lease().await;
        let fault = Arc::new(HangAt { stage, reached: Notify::new() });
        let worker = self.worker(store, Vec::new(), fault.clone());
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
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guarded_update_that_changes_no_row_rolls_the_step_back() {
    let r = rig_or_skip!();
    let thread = r.defer(two_calls()).await;
    let (d1, d2) = (r.deferral_of("call-1").await, r.deferral_of("call-2").await);
    r.approve(&d1).await;
    r.exec(&format!(
        "UPDATE pending_tool_call SET expires_at = date_trunc('second', now()) - interval '1 minute' WHERE deferral_id = '{d2}'"
    ))
    .await;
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
/// `executing` by the stopped run, and the tool did not run. The next run reads "outcome unknown"
/// for it (the planner, Task 3).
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
}

/// C29: one marker commit covers every approved call of the turn.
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
            "SELECT count(DISTINCT p.executing_run_id) AS n FROM pending_tool_call p, inbox_event e \
             WHERE p.thread_id = '{thread}' AND e.id = '{decision}' AND p.executing_run_id = e.claimed_run_id"
        ))
        .await,
        1,
        "both rows name the one stopped run"
    );
    assert_eq!(TestExternalTool::invocations(), 0);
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
/// parked event that comes due both wake the thread. The step expires `d1` and marks `d2`.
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
        r.b(&format!("SELECT count(DISTINCT claimed_run_id) = 1 AS v FROM inbox_event WHERE id IN ('{decision}', '{parked}')"))
            .await,
        "one run claimed the trigger and the due parked event"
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
