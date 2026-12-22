// SPDX-License-Identifier: Apache-2.0

//! The done-when test of deferred tool call approvals (spec §11), end to end on a real Postgres.
//!
//! Two worker pools share one database, each on its own connection pool. Worker A runs a user
//! event: the scripted model calls the `external_write` test tool, and the default policy defers
//! the call. The test then moves the thread and the row back by 25 hours, stops worker A, and
//! approves the call through `POST /v1/approvals/{token}` on the real HTTP router with
//! `ApprovalDesk`, as the inbox principal of a fake IAM. Worker B claims the decision event and
//! resumes the same thread: the tool runs once. A replay of the decision event and a second
//! approval do not run the tool again.
#![cfg(feature = "test-model")]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Method, Request, StatusCode};
use futures::stream::BoxStream;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::{ScriptedCall, ScriptedModel};
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::inbox_repository::PgInboxRepository;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::pending_calls::PgApprovalFacts;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::{RunApprovals, RunLimits};
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::deferral::classify::APPROVAL_SOURCE;
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::permission::testing::MemoryRecorder;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_helikon::core::{CancellationToken as ModelCancel, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use support::approvals::{APPROVAL_TTL_SECS, KEY, LINK_BASE_URL, ORG, OWNER, OWNER_TOKEN, approvals_committer, fake_iam};
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

/// The model name of the agent.
const MODEL: &str = "scripted";

/// The longest wait for one serve of a worker.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// The thread ttl of both pools: 24 hours. The test moves the thread back by 25 hours.
const THREAD_TTL: Duration = Duration::from_secs(86_400);

const APPROVE: &str = r#"{"decision":"approve"}"#;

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

/// One worker pool: its own database pool, its own lease store and one worker on the real
/// adapters.
struct Pool {
    name: &'static str,
    db: DatabaseConnection,
    store: Arc<PgLeaseStore>,
    worker: RunWorker,
    /// The model requests of this pool.
    requests: Arc<Mutex<Vec<String>>>,
}

impl Pool {
    /// A new pool on `url` with the model `script`. `[approvals]` is configured.
    async fn start(name: &'static str, url: &str, script: Vec<Vec<ScriptedCall>>) -> Self {
        let db = support::connect(url).await;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut models = ModelRegistry::default();
        models.register(
            MODEL,
            SharedModel::new(RecordingModel {
                inner: ScriptedModel::new(script),
                requests: requests.clone(),
            }),
        );
        let models = Arc::new(models);
        let store = Arc::new(PgLeaseStore::new(db.clone(), Duration::from_millis(500)));
        let committer = Arc::new(approvals_committer(&db, Some(APPROVAL_TTL_SECS)));
        let ports = WorkerPorts {
            timers: None,
            approvals: Some(RunApprovals {
                max_open_per_inbox: 20,
                facts: Arc::new(PgApprovalFacts::new(db.clone())),
            }),
            ids: Arc::new(MintIds),
            leases: store.clone(),
            claims: store.clone(),
            committer: committer.clone(),
            resolutions: committer,
            sandbox: None,
            resolver: Arc::new(PgAgentResolver::new(db.clone())),
            screen: Arc::new(AllowAll),
            runner: Arc::new(HelikonAgentRunner::new(
                db.clone(),
                Arc::clone(&models),
                support::permissions::policy_with(Arc::new(MemoryRecorder::new())),
            )),
            memory: Arc::new(PgMemoryStore::new(db.clone())),
            faults: Arc::new(NoFaults),
            nonce: run_nonce,
            sessions: Arc::new(PgSessionReader { db: db.clone() }),
            summarizer: Arc::new(HelikonSummarizer::new(db.clone(), Arc::clone(&models))),
            capabilities: Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
            compacted_row,
            principals: support::permissions::active_principals(),
        };
        let settings = WorkerSettings {
            timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
            outbox_max_messages_per_run: 5,
            claim: ClaimConfig {
                batch_limit: 20,
                max_attempts: 5,
                thread_ttl: THREAD_TTL,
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
        Self {
            name,
            db,
            store,
            worker: RunWorker::new(ports, settings),
            requests,
        }
    }

    /// Take the lease of `inbox` and serve it once.
    async fn serve(&self, inbox: Uuid) -> LeaseEnd {
        let handle = self
            .store
            .acquire(&InboxId::new(ORG, inbox), self.name, Duration::from_secs(30))
            .await
            .expect("acquire")
            .expect("the lease is free");
        tokio::time::timeout(STEP_TIMEOUT, self.worker.serve(handle, &CancellationToken::new())).await.expect("the worker ends")
    }

    /// The model requests of this pool.
    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }

    /// Stop the pool: drop the worker and close its database pool. It cannot claim again.
    async fn stop(self) {
        let Self { db, worker, store, .. } = self;
        drop(worker);
        drop(store);
        db.close().await.expect("close the database pool of the worker");
    }
}

/// An inbox of an agent with the test tool. The inbox principal is [`OWNER`] of the fake IAM, and
/// it has a delivery channel. `app` is the HTTP router with `ApprovalDesk`.
struct Rig {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _iam: tokio::task::JoinHandle<()>,
    url: String,
    db: DatabaseConnection,
    inbox: Uuid,
    app: Router,
}

async fn rig() -> Option<Rig> {
    let (node, url, db) = migrated_postgres().await?;
    let (inbox, agent) = (Uuid::new_v4(), Uuid::new_v4());
    insert_agent(&db, ORG, agent, MODEL, "Call the test tool.", &[TEST_EXTERNAL_TOOL_NAME]).await;
    insert_inbox(&db, ORG, inbox, agent, OWNER).await;
    insert_channel(&db, ORG, OWNER, "webhook", true).await;
    let (_fake, iam, task) = fake_iam().await;
    let desk = Arc::new(ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(db.clone())),
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        iam,
        support::approvals::approver_clients(),
    ));
    let app = app_router(
        AppState {
            db: db.clone(),
            inboxes: Arc::new(PgInboxRepository::new(db.clone())),
            ingress: None,
            agents: None,
            delivery: None,
            approvals: Some(desk),
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())),
        },
        None,
    );
    Some(Rig {
        _node: node,
        _iam: task,
        url,
        db,
        inbox,
        app,
    })
}

impl Rig {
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

    /// The column `v` of a query that returns one row.
    async fn one<T: sea_orm::TryGetable>(&self, sql: &str) -> T {
        let sql = sql.replace("$INBOX", &self.inbox.to_string());
        let row = self
            .db
            .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.clone()))
            .await
            .expect("query")
            .unwrap_or_else(|| panic!("no row: {sql}"));
        row.try_get("", "v").unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    /// `POST /v1/approvals/{token}` with the bearer `bearer` and the body `body`.
    async fn post(&self, token: &str, bearer: &str, body: &str) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/v1/approvals/{token}"))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .body(Body::from(body.to_owned()))
            .expect("request");
        let resp = self.app.clone().oneshot(req).await.expect("response");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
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

    /// The thread of the run that claimed `event` last.
    async fn thread_of(&self, event: Uuid) -> Uuid {
        self.one(&format!("SELECT r.thread_id AS v FROM run r JOIN inbox_event e ON e.claimed_run_id = r.id WHERE e.id = '{event}'"))
            .await
    }

    /// The status of the run that claimed `event` last.
    async fn run_status_of(&self, event: Uuid) -> String {
        self.one(&format!("SELECT r.status AS v FROM run r JOIN inbox_event e ON e.claimed_run_id = r.id WHERE e.id = '{event}'"))
            .await
    }
}

/// One call of the test tool, then `done`.
fn one_call() -> Vec<Vec<ScriptedCall>> {
    vec![vec![("call-1".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": "a@example.test"}))]]
}

/// Spec §11, the done-when test: a call that waits a day for its approval runs once, on a new
/// worker, in the same thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_approved_a_day_later_runs_once_on_a_new_worker() {
    let Some(r) = rig().await else {
        eprintln!("skipping approvals_done_when_pg: Docker unavailable");
        return;
    };

    // Step 1: worker A claims a user event. The model calls the tool, and the run ends deferred.
    let worker_a = Pool::start("worker-a", &r.url, one_call()).await;
    let first = Uuid::new_v4();
    insert_pending_event(&r.db, r.inbox, first, 5).await;
    assert_eq!(worker_a.serve(r.inbox).await, LeaseEnd::Released);
    assert_eq!(r.run_status_of(first).await, "deferred");
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{first}'")).await, "the user event is done");
    let thread = r.thread_of(first).await;
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 1, "one row");
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX' AND thread_id = '{thread}' AND state = 'open'"
        ))
        .await,
        1,
        "the row is open, on the thread of the run"
    );
    let row: Uuid = r.one("SELECT id AS v FROM pending_tool_call WHERE inbox_id = '$INBOX'").await;
    assert!(r.b(&format!("SELECT open_deferral AS v FROM thread WHERE id = '{thread}'")).await, "thread.open_deferral");
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM timer t JOIN pending_tool_call p ON p.deferral_id = t.deferral_id AND p.inbox_id = t.inbox_id \
             WHERE t.inbox_id = '$INBOX' AND p.id = '{row}' AND t.origin = 'system' AND t.kind = 'follow_up' AND t.status = 'active'"
        ))
        .await,
        1,
        "one active system timer for the row"
    );
    assert_eq!(r.n("SELECT count(*) AS n FROM timer WHERE inbox_id = '$INBOX' AND status = 'active'").await, 1, "no other active timer");
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM outbox_message WHERE inbox_id = '$INBOX' AND kind = 'approval_request' AND pacing_exempt \
             AND payload->>'pending_call' = '{row}'"
        ))
        .await,
        1,
        "one exempt approval request"
    );
    assert_eq!(r.n("SELECT count(*) AS n FROM outbox_message WHERE inbox_id = '$INBOX' AND kind = 'approval_request'").await, 1);
    assert_eq!(TestExternalTool::invocations(), 0, "the tool did not run");

    // The token comes from the approval request, as the approver gets it.
    let token: String = r.one("SELECT payload->>'token' AS v FROM outbox_message WHERE inbox_id = '$INBOX' AND kind = 'approval_request'").await;
    let url: String = r
        .one("SELECT payload->>'approval_url' AS v FROM outbox_message WHERE inbox_id = '$INBOX' AND kind = 'approval_request'")
        .await;
    assert_eq!(url, format!("{LINK_BASE_URL}/{token}"));

    // Worker A is free for the next claim: a user event of a new conversation runs at once.
    let next = Uuid::new_v4();
    insert_pending_event(&r.db, r.inbox, next, 1).await;
    assert_eq!(worker_a.serve(r.inbox).await, LeaseEnd::Released);
    assert_eq!(r.run_status_of(next).await, "completed", "worker A took the next claim");
    let next_thread = r.thread_of(next).await;
    assert_ne!(next_thread, thread, "the next event has its own thread");
    assert!(r.b(&format!("SELECT open_deferral AS v FROM thread WHERE id = '{thread}'")).await, "the deferral is still open");
    assert_eq!(TestExternalTool::invocations(), 0);

    // Step 2: move the thread and the row back by 25 hours, so the thread ttl of 24 hours has
    // passed by the database clock. Stop worker A.
    assert!(
        r.b(&format!("SELECT last_run_at IS NOT NULL AS v FROM thread WHERE id = '{thread}'")).await,
        "control: the deferred run set last_run_at"
    );
    r.exec(&format!("UPDATE thread SET last_run_at = last_run_at - interval '25 hours' WHERE id = '{thread}'")).await;
    r.exec(&format!("UPDATE pending_tool_call SET created_at = created_at - interval '25 hours' WHERE id = '{row}'")).await;
    assert!(
        r.b(&format!("SELECT last_run_at < now() - interval '24 hours' AS v FROM thread WHERE id = '{thread}'")).await,
        "control: the thread is older than the thread ttl"
    );
    worker_a.stop().await;
    let threads = r.n("SELECT count(*) AS n FROM thread WHERE inbox_id = '$INBOX'").await;

    // Step 3: the inbox principal approves through the HTTP endpoint.
    let (status, body) = r.post(&token, OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "decided");
    assert_eq!(body["decision"], "approve");
    let decision: Uuid = r
        .one(&format!(
            "SELECT id AS v FROM inbox_event WHERE inbox_id = '$INBOX' AND source = '{APPROVAL_SOURCE}' AND ce_id = 'approval:{row}'"
        ))
        .await;
    assert_eq!(r.n(&format!("SELECT count(*) AS n FROM inbox_event WHERE source = '{APPROVAL_SOURCE}'")).await, 1, "one decision event");

    // Step 4: worker B, a new pool on the same database, claims the decision event and resumes
    // the same thread.
    let worker_b = Pool::start("worker-b", &r.url, Vec::new()).await;
    assert_eq!(worker_b.serve(r.inbox).await, LeaseEnd::Released);

    assert_eq!(TestExternalTool::invocations(), 1, "the tool ran once");
    assert_eq!(r.run_status_of(decision).await, "completed");
    let resumed = r.thread_of(decision).await;
    assert_eq!(resumed, thread, "worker B resumed the same thread");
    assert_eq!(r.n("SELECT count(*) AS n FROM thread WHERE inbox_id = '$INBOX'").await, threads, "no new thread row");
    assert_eq!(r.tool_results(thread).await, ["ran"], "the session holds the tool result");
    let requests = worker_b.requests();
    assert_eq!(requests.len(), 1, "worker B called the model once: {requests:?}");
    assert!(requests[0].contains("\"ran\""), "the model got the tool result: {}", requests[0]);
    assert_eq!(
        r.one::<String>(&format!("SELECT state || '/' || coalesce(outcome, '-') AS v FROM pending_tool_call WHERE id = '{row}'"))
            .await,
        "resolved/executed"
    );
    assert_eq!(
        r.one::<String>(&format!(
            "SELECT t.status AS v FROM timer t JOIN pending_tool_call p ON p.deferral_id = t.deferral_id WHERE p.id = '{row}'"
        ))
        .await,
        "cancelled"
    );
    assert!(!r.b(&format!("SELECT open_deferral AS v FROM thread WHERE id = '{thread}'")).await, "open_deferral is false");
    assert!(r.b(&format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{decision}'")).await);

    // Step 5a: a replay of the same decision event id. The ingest keeps one event for the id.
    r.exec(&format!(
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, thread_id, envelope, received_at, not_before) \
         SELECT gen_random_uuid(), inbox_id, source, ce_id, ce_type, thread_id, envelope, now(), now() FROM inbox_event WHERE id = '{decision}' \
         ON CONFLICT (inbox_id, source, ce_id) DO NOTHING"
    ))
    .await;
    assert_eq!(
        r.n(&format!("SELECT count(*) AS n FROM inbox_event WHERE source = '{APPROVAL_SOURCE}'")).await,
        1,
        "the replay adds no event"
    );
    // A second delivery of the same event to a worker: the run finds no live row and skips.
    r.exec(&format!("UPDATE inbox_event SET status = 'pending', not_before = now() WHERE id = '{decision}'")).await;
    assert_eq!(worker_b.serve(r.inbox).await, LeaseEnd::Released);
    assert_eq!(r.run_status_of(decision).await, "skipped", "the replayed decision event is skipped");
    assert_eq!(TestExternalTool::invocations(), 1, "the replay did not run the tool");

    // Step 5b: the same approval again. It is idempotent (200) and adds no event.
    let (status, body) = r.post(&token, OWNER_TOKEN, APPROVE).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        r.n(&format!("SELECT count(*) AS n FROM inbox_event WHERE source = '{APPROVAL_SOURCE}'")).await,
        1,
        "no second decision event"
    );
    assert_eq!(worker_b.serve(r.inbox).await, LeaseEnd::NothingToClaim);
    assert_eq!(TestExternalTool::invocations(), 1, "the tool count stays 1");
    assert_eq!(worker_b.requests().len(), 1, "no other model call");
    worker_b.stop().await;
}
