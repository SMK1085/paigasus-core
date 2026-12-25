// SPDX-License-Identifier: Apache-2.0

//! The gateway model of the agent host against a fake AI Gateway (SMA-851). `RunWorker` runs on the
//! real adapters and a Postgres container. The model is the Helikon Anthropic provider or the
//! Helikon OpenAI provider, built by the model catalog. One test for each error class of the spec
//! (§7.5) for each provider (SMA-996 §5.4.3), the redirect rule and the rule that the key never
//! reaches a log line. The bodies of the gateway errors are the golden files of the gateway.

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};

use futures::StreamExt;
use tower::ServiceExt;

use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::gateway_model::{ProbeOutcome, build_snapshot, gateway_client, read_key};
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::iam::{AvailableModel, AvailableProvider};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::RunLimits;
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host::config::GatewayConfig;
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::registry::GatewayModels;
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_helikon::core::{Model, ModelRequest};
use paigasus_iam_core::model_registry::ApiSupport;
use paigasus_proto::paigasus::iam::v1 as pb;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::json;
use support::commit::committer;
use support::fake_gateway::{FakeGateway, ModelsReply, PROMPT_TOO_LONG, Reply, TEXT_STREAM, counting_listener, error_body, text_sse, tool_use_sse, with_stop_reason, with_usage};
use support::inbox::{insert_agent, insert_inbox, migrated_postgres, own_migrated_postgres};
use support::lease::{insert_event_on_thread, insert_pending_event, newest_run_thread};
use support::session::{KEY, register_models_on, register_on, register_provider_on};
use support::stub_iam::{StubIam, TOKEN};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// A golden error body of the gateway (Task 1.9 of SMA-996).
macro_rules! gateway_error {
    ($file:literal) => {
        include_str!(concat!("../../paigasus-gateway/tests/fixtures/errors/", $file))
    };
}

/// The message of the two `budget_exhausted` golden bodies.
const BUDGET_MESSAGE: &str = "The organization token budget for 2026-10 is used up. It resets at 2026-11-01T00:00:00Z.";

const CHAT_TEXT: &str = include_str!("fixtures/openai/chat_text.sse");
const CHAT_TOOL_CALL: &str = include_str!("fixtures/openai/chat_tool_call.sse");
const CHAT_CONTENT_FILTER: &str = include_str!("fixtures/openai/chat_content_filter.sse");
const CHAT_NO_USAGE: &str = include_str!("fixtures/openai/chat_no_usage.sse");
const CHAT_CONTEXT_LENGTH: &str = include_str!("fixtures/openai/context_length_exceeded.body.json");

struct Fixture {
    org: Uuid,
    inbox: Uuid,
    agent: Uuid,
    principal: Uuid,
    event: Uuid,
}

/// Everything that one test needs: the database, the inbox, the fake gateway and the registry.
struct Rig {
    db: DatabaseConnection,
    f: Fixture,
    fake: FakeGateway,
    models: ModelRegistry,
    _node: support::TestPostgres,
    _dir: tempfile::TempDir,
}

async fn rig(replies: Vec<Reply>) -> Option<Rig> {
    rig_on(AvailableProvider::Anthropic, replies).await
}

async fn rig_on(provider: AvailableProvider, replies: Vec<Reply>) -> Option<Rig> {
    rig_in(migrated_postgres().await?, provider, replies).await
}

/// The rig on the database `postgres`.
async fn rig_in(postgres: (support::TestPostgres, String, DatabaseConnection), provider: AvailableProvider, replies: Vec<Reply>) -> Option<Rig> {
    let (node, _url, db) = postgres;
    let f = Fixture {
        org: Uuid::new_v4(),
        inbox: Uuid::new_v4(),
        agent: Uuid::new_v4(),
        principal: Uuid::new_v4(),
        event: Uuid::new_v4(),
    };
    insert_agent(&db, f.org, f.agent, "claude", "Use the memory tool.", &["memory"]).await;
    insert_inbox(&db, f.org, f.inbox, f.agent, f.principal).await;
    insert_pending_event(&db, f.inbox, f.event, 5).await;
    let fake = FakeGateway::start(replies).await;
    let (models, _probe, dir) = register_provider_on(provider, fake.addr, 1000).await;
    Some(Rig {
        db,
        f,
        fake,
        models,
        _node: node,
        _dir: dir,
    })
}

fn worker(rig: &Rig, store: Arc<PgLeaseStore>) -> RunWorker {
    let db = &rig.db;
    let models = Arc::new(rig.models.clone());
    let ports = WorkerPorts {
        timers: None,
        approvals: None,
        ids: std::sync::Arc::new(paigasus_agent_host_core::timer::fake::SeqIds::default()),
        leases: store.clone(),
        claims: store,
        committer: committer(db),
        resolutions: committer(db),
        sandbox: None,
        resolver: Arc::new(PgAgentResolver::new(db.clone())),
        screen: Arc::new(AllowAll),
        runner: Arc::new(HelikonAgentRunner::new(db.clone(), Arc::clone(&models), support::permissions::test_policy())),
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
            thread_ttl: Duration::from_secs(86400),
        },
        timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
        limits: RunLimits {
            max_turns: 16,
            timeout: Duration::from_secs(60),
        },
        retry: RetryPolicy {
            base: Duration::from_secs(30),
            max: Duration::from_secs(1800),
        },
        max_runs_per_lease: 8,
        caps: MemoryCaps::default(),
        // One fault starts the pause of its breaker key, so each host-fault row shows its key
        // (spec D16, § 5.4.3).
        host_fault: HostFaultSettings {
            pause_after: 1,
            pause: Duration::from_secs(30),
        },
    };
    RunWorker::new(ports, settings)
}

/// Take the lease of the inbox and serve it once.
async fn serve_once(rig: &Rig) -> LeaseEnd {
    serve_kept(rig).await.0
}

/// Take the lease of the inbox and serve it once. The worker comes back, so a test can read its
/// breaker.
async fn serve_kept(rig: &Rig) -> (LeaseEnd, RunWorker) {
    let store = Arc::new(PgLeaseStore::new(rig.db.clone(), Duration::from_millis(500)).serving_models(std::sync::Arc::new(vec!["claude".to_owned(), "gpt-test".to_owned()])));
    let handle = store
        .acquire(&InboxId::new(rig.f.org, rig.f.inbox), "w1", Duration::from_secs(30))
        .await
        .expect("acquire")
        .expect("the lease is free");
    let worker = worker(rig, store);
    let end = worker.serve(handle, &CancellationToken::new()).await;
    (end, worker)
}

/// The run row and the event row after a serve.
#[derive(Debug)]
struct Outcome {
    run_status: String,
    error_class: Option<String>,
    error: Option<String>,
    final_output: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    thread_id: Uuid,
    event_status: String,
    attempts: i32,
    not_before_secs: f64,
    /// The time that `serve_once` took. It is set by `class_case`.
    served_in: Duration,
    /// The breaker key that the run paused (spec D16). It is set by `class_case`.
    paused: Paused,
}

/// The breaker keys that run a pause after a serve. The rig pauses a key at its first fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Paused {
    host: bool,
    model: bool,
}

/// A host fault that pauses only the model of the agent (a 403, a 404 or a quota refusal).
const MODEL_SCOPED: Paused = Paused { host: false, model: true };
/// A host fault that pauses the whole pool.
const HOST_WIDE: Paused = Paused { host: true, model: false };

/// The breaker key of a host-fault row (spec § 5.4.3, D16).
fn assert_scope(got: &Outcome, want: Paused) {
    assert_eq!(got.paused, want, "the breaker key of the host fault; {got:?}");
}

async fn outcome(rig: &Rig) -> Outcome {
    let sql = format!(
        "SELECT r.status AS run_status, r.error_class, r.error, r.final_output, r.input_tokens, r.output_tokens, r.thread_id, \
         e.status AS event_status, e.attempts, EXTRACT(EPOCH FROM (e.not_before - now()))::float8 AS secs \
         FROM run r JOIN inbox_event e ON e.id = '{}' WHERE r.inbox_id = '{}' ORDER BY r.started_at DESC LIMIT 1",
        rig.f.event, rig.f.inbox
    );
    let row = rig
        .db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .expect("query the outcome")
        .expect("the run row");
    Outcome {
        run_status: row.try_get("", "run_status").expect("run_status"),
        error_class: row.try_get("", "error_class").expect("error_class"),
        error: row.try_get("", "error").expect("error"),
        final_output: row.try_get("", "final_output").expect("final_output"),
        input_tokens: row.try_get("", "input_tokens").expect("input_tokens"),
        output_tokens: row.try_get("", "output_tokens").expect("output_tokens"),
        thread_id: row.try_get("", "thread_id").expect("thread_id"),
        event_status: row.try_get("", "event_status").expect("event_status"),
        attempts: row.try_get("", "attempts").expect("attempts"),
        not_before_secs: row.try_get("", "secs").expect("secs"),
        served_in: Duration::ZERO,
        paused: Paused { host: false, model: false },
    }
}

fn error_reply(status: u16, error_type: &str, message: &str, retry_after: Option<u64>) -> Reply {
    Reply::Error {
        status,
        body: error_body(error_type, message),
        retry_after,
    }
}

/// What a class test expects of the run row, the event row and the fake gateway.
struct Want {
    run_status: &'static str,
    error_class: Option<&'static str>,
    event_status: &'static str,
    attempts: i32,
    requests: usize,
}

/// Serve one run of an `anthropic` agent against `replies` and check the table row of `Want`.
async fn class_case(replies: Vec<Reply>, want: Want) -> Option<(Rig, Outcome)> {
    class_case_on(pb::ModelProvider::Anthropic, replies, want).await
}

/// Serve one run of a `provider` agent against `replies` and check the table row of `Want`. Each
/// request must go to the route of the provider.
async fn class_case_on(provider: pb::ModelProvider, replies: Vec<Reply>, want: Want) -> Option<(Rig, Outcome)> {
    run_case(Server::Shared, provider, replies, want).await
}

/// `class_case_on` for a test that measures time. The test has its own Postgres server, because the
/// load of other tests on the shared server changes the measured times.
async fn timed_case_on(provider: pb::ModelProvider, replies: Vec<Reply>, want: Want) -> Option<(Rig, Outcome)> {
    run_case(Server::Own, provider, replies, want).await
}

/// The Postgres server of a class case.
enum Server {
    Shared,
    Own,
}

async fn run_case(server: Server, provider: pb::ModelProvider, replies: Vec<Reply>, want: Want) -> Option<(Rig, Outcome)> {
    let (provider, route) = match provider {
        pb::ModelProvider::Anthropic => (AvailableProvider::Anthropic, "/v1/messages"),
        pb::ModelProvider::Openai => (AvailableProvider::OpenAi, "/v1/chat/completions"),
        pb::ModelProvider::OpenaiCompatible => (AvailableProvider::OpenAiCompatible, "/v1/chat/completions"),
        pb::ModelProvider::Unspecified => panic!("a model has a provider"),
    };
    let rig = match server {
        Server::Shared => rig_on(provider, replies).await,
        Server::Own => match own_migrated_postgres().await {
            Some(postgres) => rig_in(postgres, provider, replies).await,
            None => None,
        },
    };
    let Some(rig) = rig else {
        eprintln!("skipping gateway_model_pg: Docker unavailable");
        return None;
    };
    let start = Instant::now();
    let (_, worker) = serve_kept(&rig).await;
    let served_in = start.elapsed();
    let mut got = outcome(&rig).await;
    got.served_in = served_in;
    got.paused = Paused {
        host: worker.pause_left().is_some(),
        // The agent of the rig uses the model named `claude` for every provider (`rig_in`).
        model: worker.model_pause_left("claude").is_some(),
    };
    assert_eq!(got.run_status, want.run_status, "run status; {got:?}");
    assert_eq!(got.error_class.as_deref(), want.error_class, "error class; {got:?}");
    assert_eq!(got.event_status, want.event_status, "event status; {got:?}");
    assert_eq!(got.attempts, want.attempts, "event attempts; {got:?}");
    assert_eq!(rig.fake.requests().len(), want.requests, "requests to the fake gateway; {got:?}");
    for request in rig.fake.requests() {
        assert_eq!(request.path, route, "the route of the request");
    }
    Some((rig, got))
}

fn host_fault_want(requests: usize) -> Want {
    Want {
        run_status: "failed",
        error_class: Some("host_fault"),
        event_status: "pending",
        attempts: 0,
        requests,
    }
}

fn deterministic_want() -> Want {
    Want {
        run_status: "failed",
        error_class: Some("deterministic"),
        event_status: "pending",
        attempts: 1,
        requests: 1,
    }
}

fn completed_want(requests: usize) -> Want {
    Want {
        run_status: "completed",
        error_class: None,
        event_status: "done",
        attempts: 1,
        requests,
    }
}

// ---- the request, the tool round, the blocks and the pings ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_has_the_key_the_version_the_model_and_the_limit() {
    let Some((rig, got)) = class_case(vec![Reply::Sse(TEXT_STREAM.to_owned())], completed_want(1)).await else {
        return;
    };
    let first = &rig.fake.requests()[0];
    assert_eq!(first.headers.get("x-api-key").expect("x-api-key"), KEY);
    assert!(first.headers.get("anthropic-version").is_some(), "no anthropic-version header");
    assert!(first.headers.get("authorization").is_none(), "an authorization header was sent");
    assert_eq!(first.body["model"], "claude");
    assert_eq!(first.body["max_tokens"], 16000);
    // The default policy (5m) on a fresh thread: the system prompt and the last message.
    assert_eq!(first.body.to_string().matches("cache_control").count(), 2, "{}", first.body);
    assert_eq!(first.body["tools"][0]["name"], "memory");
    assert!(first.body["tools"][0]["input_schema"].is_object(), "the tool has no input_schema object");
    assert_eq!(got.final_output.as_deref(), Some("Hello, it's nice to meet you!"));
    assert_eq!(got.input_tokens, Some(19));
    assert_eq!(got.output_tokens, Some(15));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_round_sends_the_tool_result_back() {
    let call = tool_use_sse("toolu_01", "memory", &json!({"command": "create", "path": "/memories/a.md", "file_text": "x"}));
    let Some((rig, _)) = class_case(vec![Reply::Sse(call), Reply::Sse(TEXT_STREAM.to_owned())], completed_want(2)).await else {
        return;
    };
    let second = &rig.fake.requests()[1];
    let has_result = second.body["messages"].as_array().expect("messages").iter().any(|m| {
        m["role"] == "user"
            && m["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result" && b["tool_use_id"] == "toolu_01"))
    });
    assert!(has_result, "request 2 has no tool_result block for toolu_01: {}", second.body);
    let file = support::scalar_bool(
        &rig.db,
        &format!(
            "SELECT count(*) = 1 AS v FROM memory_file WHERE org_id = '{}' AND agent_id = '{}' AND principal_id = '{}' AND path = '/a.md'",
            rig.f.org, rig.f.agent, rig.f.principal
        ),
    )
    .await;
    assert!(file, "the memory file /a.md is not stored in the scope");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gateway_tool_block_notice_completes_the_run() {
    let notice = "[paigasus] tool call \"memory\" was blocked (policy).";
    let Some((_rig, got)) = class_case(vec![Reply::Sse(text_sse(notice))], completed_want(1)).await else {
        return;
    };
    assert_eq!(got.final_output.as_deref(), Some(notice));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pings_keep_a_slow_stream_alive() {
    let reply = Reply::Pings {
        sse: TEXT_STREAM.to_owned(),
        gap: Duration::from_millis(600),
        count: 4,
    };
    let _ = class_case(vec![reply], completed_want(1)).await;
}

// ---- one test for each error class ----

fn body_reply(status: u16, body: &str, retry_after: Option<u64>) -> Reply {
    Reply::Error {
        status,
        body: body.to_owned(),
        retry_after,
    }
}

async fn thread_closed(rig: &Rig, got: &Outcome) -> bool {
    support::scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", got.thread_id)).await
}

/// A 401 or a 403 with `body` ends the run of a `provider` agent with a credential host fault.
async fn assert_credential_fault(provider: pb::ModelProvider, status: u16, body: &str) {
    let Some((_rig, got)) = class_case_on(provider, vec![body_reply(status, body, None)], host_fault_want(1)).await else {
        return;
    };
    let head = format!("the gateway rejected the agent host credential (status {status}");
    assert!(got.error.as_deref().is_some_and(|e| e.starts_with(&head)), "{got:?}");
    // A 401 is about the key of the host. A 403 is model-scoped by its status only.
    assert_scope(&got, if status == 401 { HOST_WIDE } else { MODEL_SCOPED });
}

/// A 404 with `body` ends the run of a `provider` agent with a route host fault.
async fn assert_route_fault(provider: pb::ModelProvider, body: &str) {
    let Some((_rig, got)) = class_case_on(provider, vec![body_reply(404, body, None)], host_fault_want(1)).await else {
        return;
    };
    assert!(
        got.error
            .as_deref()
            .is_some_and(|e| e.starts_with("the gateway route is off, or the gateway does not know the model (status 404")),
        "{got:?}"
    );
    assert_scope(&got, MODEL_SCOPED);
}

/// A 400 or a 413 with `body` is deterministic, and the thread stays open.
async fn assert_bad_request(provider: pb::ModelProvider, status: u16, body: &str) {
    let Some((rig, got)) = class_case_on(provider, vec![body_reply(status, body, None)], deterministic_want()).await else {
        return;
    };
    assert!(!thread_closed(&rig, &got).await, "the thread is closed; {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_401_is_a_host_fault() {
    assert_credential_fault(pb::ModelProvider::Anthropic, 401, gateway_error!("invalid_credential.anthropic.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_403_is_a_host_fault() {
    assert_credential_fault(pb::ModelProvider::Anthropic, 403, gateway_error!("credential_disabled.anthropic.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_404_is_a_host_fault() {
    assert_route_fault(pb::ModelProvider::Anthropic, gateway_error!("not_configured.anthropic.json")).await;
    assert_route_fault(pb::ModelProvider::Anthropic, gateway_error!("route_off.anthropic.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_400_is_deterministic() {
    for body in [
        gateway_error!("api_unsupported.anthropic.json"),
        gateway_error!("protocol_mismatch.anthropic.json"),
        gateway_error!("bad_request_body.anthropic.json"),
    ] {
        assert_bad_request(pb::ModelProvider::Anthropic, 400, body).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_413_is_deterministic() {
    assert_bad_request(pb::ModelProvider::Anthropic, 413, gateway_error!("request_too_large.anthropic.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_prompt_is_deterministic_and_closes_the_thread() {
    let reply = body_reply(400, PROMPT_TOO_LONG, None);
    let Some((rig, got)) = class_case(vec![reply], deterministic_want()).await else {
        return;
    };
    assert!(thread_closed(&rig, &got).await, "the thread is not closed");
}

/// A cut text whose call has 1000 uncached, 150000 cache-read and 39000 cache-write input tokens
/// and `output` output tokens. The window of `register_on` is 200000.
fn window_stop_reply(stop_reason: &str, output: u64) -> Reply {
    Reply::Sse(with_usage(&with_stop_reason(&text_sse("a cut answ"), stop_reason), 1000, 150_000, 39_000, output))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_at_the_context_window_is_deterministic_and_closes_the_thread() {
    let Some((rig, got)) = class_case(vec![window_stop_reply("model_context_window_exceeded", 10_000)], deterministic_want()).await else {
        return;
    };
    assert!(got.error.as_deref().is_some_and(|e| e.starts_with("the model stopped at the context window")), "{got:?}");
    assert_eq!(got.final_output, None, "the cut output is not committed; {got:?}");
    let closed = support::scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", got.thread_id)).await;
    assert!(closed, "the thread is not closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_max_tokens_stop_one_token_below_the_window_completes_the_run() {
    let Some((rig, got)) = class_case(vec![window_stop_reply("max_tokens", 9_999)], completed_want(1)).await else {
        return;
    };
    assert_eq!(got.final_output.as_deref(), Some("a cut answ"));
    assert_eq!(got.input_tokens, Some(190_000), "the input holds the cache reads and writes");
    let closed = support::scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", got.thread_id)).await;
    assert!(!closed, "the thread is closed");
}

/// A normal end at the window keeps its end (M8): the run records the finish reason `Stop`, and
/// the configured window can be lower than the real one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_end_turn_stop_at_the_window_completes_the_run() {
    let Some((rig, got)) = class_case(vec![window_stop_reply("end_turn", 10_000)], completed_want(1)).await else {
        return;
    };
    assert_eq!(got.final_output.as_deref(), Some("a cut answ"));
    let closed = support::scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", got.thread_id)).await;
    assert!(!closed, "the thread is closed");
}

/// A tool call that the model cuts at the window: 1000 uncached, 150000 cache-read and 39000
/// cache-write input tokens and `output` output tokens. The window of `register_on` is 200000.
fn tool_call_window_stop_reply(stop_reason: &str, output: u64) -> Reply {
    let sse = tool_use_sse("toolu_cut", "memory", &json!({"command": "view", "path": "/memories"}));
    Reply::Sse(with_usage(&with_stop_reason(&sse, stop_reason), 1000, 150_000, 39_000, output))
}

/// M8: a tool-call turn that stops at the window fails the run with `ToolCallsNotRun`. The usage of
/// the last call is recorded per run, so the host closes the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_turn_stopped_at_the_context_window_closes_the_thread() {
    let Some((rig, got)) = class_case(vec![tool_call_window_stop_reply("model_context_window_exceeded", 10_000)], deterministic_want()).await else {
        return;
    };
    assert!(got.error.as_deref().is_some_and(|e| e.starts_with("the model stopped at the context window")), "{got:?}");
    let closed = support::scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", got.thread_id)).await;
    assert!(closed, "the thread is not closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_turn_cut_one_token_below_the_window_keeps_the_thread_open() {
    let Some((rig, got)) = class_case(vec![tool_call_window_stop_reply("max_tokens", 9_999)], deterministic_want()).await else {
        return;
    };
    assert!(got.error.as_deref().is_some_and(|e| !e.starts_with("the model stopped at the context window")), "{got:?}");
    let closed = support::scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{}'", got.thread_id)).await;
    assert!(!closed, "the thread is closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_429_billing_error_is_a_model_scoped_host_fault() {
    let Some((_rig, got)) = timed_case_on(
        pb::ModelProvider::Anthropic,
        vec![body_reply(429, gateway_error!("budget_exhausted.anthropic.json"), Some(120))],
        host_fault_want(1),
    )
    .await
    else {
        return;
    };
    assert_budget_fault(&got, BUDGET_MESSAGE);
    // The provider drops the `retry-after` of 120 s, so the retry delay of the host applies.
    assert!(got.not_before_secs < 115.0, "not_before is {} s from now; {got:?}", got.not_before_secs);
}

/// A quota refusal is a host fault on the model key, with the quota text.
fn assert_budget_fault(got: &Outcome, message: &str) {
    let want = format!("the gateway budget or the vendor account limit refused the call: {message}");
    assert!(got.error.as_deref().is_some_and(|e| e.contains(&want)), "{got:?}");
    assert_scope(got, MODEL_SCOPED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_429_is_retried_in_the_run() {
    let replies = vec![body_reply(429, gateway_error!("rate_limited.anthropic.json"), Some(2)), Reply::Sse(TEXT_STREAM.to_owned())];
    let Some((_rig, got)) = timed_case_on(pb::ModelProvider::Anthropic, replies, completed_want(2)).await else {
        return;
    };
    assert!(got.served_in >= Duration::from_secs(2), "the retry did not wait for retry-after: {:?}", got.served_in);
    assert_eq!(got.final_output.as_deref(), Some("Hello, it's nice to meet you!"));
    assert_eq!(got.input_tokens, Some(19));
    assert_eq!(got.output_tokens, Some(15));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_429_is_a_host_fault_with_back_off() {
    let reply = body_reply(429, gateway_error!("rate_limited.anthropic.json"), Some(60));
    let Some((_rig, got)) = timed_case_on(pb::ModelProvider::Anthropic, vec![reply], host_fault_want(1)).await else {
        return;
    };
    assert!(got.not_before_secs >= 55.0, "not_before is {} s from now; {got:?}", got.not_before_secs);
    assert_scope(&got, HOST_WIDE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mid_stream_upstream_error_is_a_host_fault() {
    // The first frame, then the terminal error frame of the gateway. The first item arrived, so
    // `RetryingModel` does not retry: one request.
    let end = TEXT_STREAM.find("\n\n").expect("a first frame") + 2;
    let sse = format!("{}{}", &TEXT_STREAM[..end], gateway_error!("messages_terminal.sse"));
    let Some((_rig, got)) = class_case(vec![Reply::Sse(sse)], host_fault_want(1)).await else {
        return;
    };
    assert_eq!(got.final_output, None, "the cut output is not committed; {got:?}");
    assert_scope(&got, HOST_WIDE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_529_is_absorbed_by_the_in_run_retry() {
    let replies = vec![error_reply(529, "overloaded_error", "overloaded", None), Reply::Sse(TEXT_STREAM.to_owned())];
    let _ = class_case(replies, completed_want(2)).await;
}

/// The gateway sends 502, 503 and 504. The class comes from the status, so each status uses the
/// body of the 502 fixture.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_5xx_on_every_attempt_is_a_host_fault() {
    for status in [502, 503, 504] {
        let reply = body_reply(status, gateway_error!("upstream_unavailable.anthropic.json"), None);
        let Some((_rig, got)) = class_case(vec![reply], host_fault_want(3)).await else {
            return;
        };
        assert_scope(&got, HOST_WIDE);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_stream_is_a_host_fault() {
    // The first frame arrived, so `RetryingModel` does not retry: one request.
    let Some((_rig, got)) = timed_case_on(pb::ModelProvider::Anthropic, vec![Reply::Stall(TEXT_STREAM.to_owned())], host_fault_want(1)).await else {
        return;
    };
    assert!(got.served_in < Duration::from_secs(10), "the run took {:?}", got.served_in);
    assert_scope(&got, HOST_WIDE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_is_deterministic() {
    let _ = class_case(vec![Reply::Sse(with_stop_reason(TEXT_STREAM, "refusal"))], deterministic_want()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_status_is_transient() {
    let want = Want {
        run_status: "failed",
        error_class: Some("transient"),
        event_status: "pending",
        attempts: 1,
        requests: 1,
    };
    let _ = class_case(vec![error_reply(418, "api_error", "teapot", None)], want).await;
}

// ---- the same classes for an `openai` agent (SMA-996 §5.4.3) ----

const OPENAI: pb::ModelProvider = pb::ModelProvider::Openai;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_401_is_a_host_fault() {
    assert_credential_fault(OPENAI, 401, gateway_error!("invalid_credential.openai.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_403_is_a_host_fault() {
    assert_credential_fault(OPENAI, 403, gateway_error!("credential_disabled.openai.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_404_is_a_host_fault() {
    assert_route_fault(OPENAI, gateway_error!("not_configured.openai.json")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_400_and_413_are_deterministic() {
    for (status, body) in [
        (400, gateway_error!("api_unsupported.openai.json")),
        (400, gateway_error!("protocol_mismatch.openai.json")),
        (400, gateway_error!("bad_request_body.openai.json")),
        (413, gateway_error!("request_too_large.openai.json")),
    ] {
        assert_bad_request(OPENAI, status, body).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_context_length_is_deterministic_and_closes_the_thread() {
    let reply = body_reply(400, CHAT_CONTEXT_LENGTH, None);
    let Some((rig, got)) = class_case_on(OPENAI, vec![reply], deterministic_want()).await else {
        return;
    };
    assert!(thread_closed(&rig, &got).await, "the thread is not closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_short_429_is_retried_in_the_run() {
    let replies = vec![body_reply(429, gateway_error!("rate_limited.openai.json"), Some(2)), Reply::Sse(CHAT_TEXT.to_owned())];
    let Some((_rig, got)) = timed_case_on(OPENAI, replies, completed_want(2)).await else {
        return;
    };
    assert!(got.served_in >= Duration::from_secs(2), "the retry did not wait for retry-after: {:?}", got.served_in);
    assert_eq!(got.final_output.as_deref(), Some("Hello, nice to meet you!"));
    assert_eq!(got.input_tokens, Some(19));
    assert_eq!(got.output_tokens, Some(15));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_long_429_is_a_host_fault_with_back_off() {
    let reply = body_reply(429, gateway_error!("rate_limited.openai.json"), Some(60));
    let Some((_rig, got)) = timed_case_on(OPENAI, vec![reply], host_fault_want(1)).await else {
        return;
    };
    assert!(got.not_before_secs >= 55.0, "not_before is {} s from now; {got:?}", got.not_before_secs);
    assert_scope(&got, HOST_WIDE);
}

/// The gateway budget refusal in the OpenAI form. The reply has no `retry-after` header.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_openai_429_insufficient_quota_is_a_model_scoped_host_fault() {
    for provider in [OPENAI, pb::ModelProvider::OpenaiCompatible] {
        let Some((_rig, got)) = class_case_on(provider, vec![body_reply(429, gateway_error!("budget_exhausted.openai.json"), None)], host_fault_want(1)).await else {
            return;
        };
        assert_budget_fault(&got, BUDGET_MESSAGE);
    }
}

/// The account limit of a vendor. The gateway passes this body through unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vendor_429_insufficient_quota_is_a_model_scoped_host_fault() {
    const MESSAGE: &str = "You exceeded your current quota, please check your plan and billing details.";
    let body = serde_json::json!({"error": {"message": MESSAGE, "type": "insufficient_quota", "param": null, "code": "insufficient_quota"}}).to_string();
    let Some((_rig, got)) = class_case_on(OPENAI, vec![body_reply(429, &body, None)], host_fault_want(1)).await else {
        return;
    };
    assert_budget_fault(&got, MESSAGE);
}

/// 502, 503 and 504, each with the body of the 502 fixture (see `a_5xx_on_every_attempt_is_a_host_fault`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_5xx_is_a_host_fault() {
    for status in [502, 503, 504] {
        let reply = body_reply(status, gateway_error!("upstream_unavailable.openai.json"), None);
        let Some((_rig, got)) = class_case_on(OPENAI, vec![reply], host_fault_want(3)).await else {
            return;
        };
        assert_scope(&got, HOST_WIDE);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_mid_stream_upstream_error_is_a_host_fault() {
    // The first content chunk, then the terminal error frame of the gateway. The first item
    // arrived, so `RetryingModel` does not retry: one request.
    let end = CHAT_TEXT.find("\n\n").expect("a first frame") + 2;
    let sse = format!("{}{}", &CHAT_TEXT[..end], gateway_error!("chat_terminal.sse"));
    let Some((_rig, got)) = class_case_on(OPENAI, vec![Reply::Sse(sse)], host_fault_want(1)).await else {
        return;
    };
    assert_eq!(got.final_output, None, "the cut output is not committed; {got:?}");
    assert_scope(&got, HOST_WIDE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_content_filter_is_deterministic() {
    let Some((rig, got)) = class_case_on(OPENAI, vec![Reply::Sse(CHAT_CONTENT_FILTER.to_owned())], deterministic_want()).await else {
        return;
    };
    assert_eq!(got.final_output, None, "the cut output is not committed; {got:?}");
    assert!(!thread_closed(&rig, &got).await, "the thread is closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_transport_error_is_a_host_fault() {
    // The first frame arrived, so `RetryingModel` does not retry: one request.
    let Some((_rig, got)) = timed_case_on(OPENAI, vec![Reply::Stall(CHAT_TEXT.to_owned())], host_fault_want(1)).await else {
        return;
    };
    assert!(got.served_in < Duration::from_secs(10), "the run took {:?}", got.served_in);
    assert_scope(&got, HOST_WIDE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_tool_round_sends_the_tool_result_back() {
    let replies = vec![Reply::Sse(CHAT_TOOL_CALL.to_owned()), Reply::Sse(CHAT_TEXT.to_owned())];
    let Some((rig, _)) = class_case_on(OPENAI, replies, completed_want(2)).await else {
        return;
    };
    let second = &rig.fake.requests()[1];
    let has_result = second.body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .any(|m| m["role"] == "tool" && m["tool_call_id"] == "call_01");
    assert!(has_result, "request 2 has no tool message for call_01: {}", second.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_stream_with_no_usage_completes_the_run() {
    let Some((_rig, got)) = class_case_on(OPENAI, vec![Reply::Sse(CHAT_NO_USAGE.to_owned())], completed_want(1)).await else {
        return;
    };
    assert_eq!(got.final_output.as_deref(), Some("Hello, nice to meet you!"));
}

/// The Chat request of an `openai_compatible` model uses `max_tokens`, because many compatible
/// servers know only that field.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_openai_compatible_body_uses_max_tokens() {
    let Some((rig, _)) = class_case_on(pb::ModelProvider::OpenaiCompatible, vec![Reply::Sse(CHAT_TEXT.to_owned())], completed_want(1)).await else {
        return;
    };
    let body = &rig.fake.requests()[0].body;
    assert_eq!(body["max_tokens"], 16000, "{body}");
    assert!(body.get("max_completion_tokens").is_none(), "{body}");
}

/// A vendor that ignores `stream_options.include_usage` sends no usage. The run completes, and
/// each token column of the run holds 0. The usage of the last call is then absent, so compaction
/// cannot trigger. This is the recorded limit of spec § 5.4.4.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_stream_without_usage_completes_with_no_usage() {
    let Some((rig, got)) = class_case_on(pb::ModelProvider::OpenaiCompatible, vec![Reply::Sse(CHAT_NO_USAGE.to_owned())], completed_want(1)).await else {
        return;
    };
    let body = &rig.fake.requests()[0].body;
    assert_eq!(body["stream_options"]["include_usage"], true, "the host asks for the usage: {body}");
    assert_eq!(got.final_output.as_deref(), Some("Hello, nice to meet you!"));
    for column in ["input_tokens", "output_tokens", "cached_input_tokens", "reasoning_tokens", "cache_creation_input_tokens"] {
        let zero = support::scalar_bool(&rig.db, &format!("SELECT {column} IS NOT DISTINCT FROM 0 AS v FROM run WHERE inbox_id = '{}'", rig.f.inbox)).await;
        assert!(zero, "the column {column} is not 0; {got:?}");
    }
}

/// Every object key of `value`, at every depth.
fn object_keys(value: &serde_json::Value, keys: &mut std::collections::BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                keys.insert(key.clone());
                object_keys(child, keys);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| object_keys(item, keys)),
        _ => {}
    }
}

/// The router of the agent API over the database and the model registry of `rig`. The API key of
/// the stub has the Root scope, so the caller may write the agent of the rig.
fn agent_api(rig: &Rig) -> axum::Router {
    let admin = AgentAdmin::new(
        Arc::new(PgAgentRegistry::new(rig.db.clone())),
        Arc::new(HelikonCapabilities::new(Arc::new(rig.models.clone()))),
        Arc::new(StubIam::api_key(Uuid::new_v4())),
        Arc::new(MintIds),
        GatewayModels::default(),
    );
    app_router(
        AppState {
            db: rig.db.clone(),
            inboxes: Arc::new(support::fake_inbox::FakeInbox::empty()),
            ingress: None,
            agents: Some(Arc::new(admin)),
            delivery: None,
            approvals: None,
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(rig.db.clone())),
        },
        None,
    )
}

/// Change the model of the agent with `PATCH /v1/agents/{id}` (the HTTP route of `UpdateAgent`),
/// put the next event on the thread of the last run, and serve once.
async fn run_on_model(rig: &Rig, model: &str) {
    let version = support::scalar_i64(&rig.db, &format!("SELECT version AS n FROM agent WHERE id = '{}'", rig.f.agent)).await;
    let body = json!({
        "name": rig.f.agent.to_string(), "model": model, "instructions": "Use the memory tool.",
        "tools": ["memory"], "version": version
    });
    let request = Request::builder()
        .method(Method::PATCH)
        .uri(format!("/v1/agents/{}", rig.f.agent))
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("the request");
    let response = agent_api(rig).oneshot(request).await.expect("the response");
    let status = response.status();
    let answer = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("the body");
    assert_eq!(status, StatusCode::OK, "update the agent: {}", String::from_utf8_lossy(&answer));
    let thread = newest_run_thread(&rig.db, rig.f.inbox).await.expect("the thread of the last run");
    insert_event_on_thread(&rig.db, rig.f.inbox, Uuid::new_v4(), 5, thread).await;
    serve_once(rig).await;
}

/// D7: a thread moves from an `anthropic` model to an `openai` model and back. Each request
/// holds the earlier turns, in the format of its own route only. The second run has a tool round,
/// so the third request holds a tool call that an OpenAI model made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_moves_from_anthropic_to_openai_and_back() {
    let replies = vec![
        Reply::Sse(TEXT_STREAM.to_owned()),
        Reply::Sse(CHAT_TOOL_CALL.to_owned()),
        Reply::Sse(CHAT_TEXT.to_owned()),
        Reply::Sse(TEXT_STREAM.to_owned()),
    ];
    let Some(mut rig) = rig(replies).await else {
        eprintln!("skipping gateway_model_pg: Docker unavailable");
        return;
    };
    let both = [("claude", AvailableProvider::Anthropic), ("gpt-test", AvailableProvider::OpenAi)];
    let (models, _probe, dir) = register_models_on(&both, rig.fake.addr, 1000).await;
    (rig.models, rig._dir) = (models, dir);

    serve_once(&rig).await;
    run_on_model(&rig, "gpt-test").await;
    run_on_model(&rig, "claude").await;

    let completed = format!("SELECT count(*) AS n FROM run WHERE inbox_id = '{}' AND status = 'completed'", rig.f.inbox);
    assert_eq!(support::scalar_i64(&rig.db, &completed).await, 3, "three completed runs");
    let threads = format!("SELECT count(DISTINCT thread_id) AS n FROM run WHERE inbox_id = '{}'", rig.f.inbox);
    assert_eq!(support::scalar_i64(&rig.db, &threads).await, 1, "one thread");
    let requests = rig.fake.requests();
    let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["/v1/messages", "/v1/chat/completions", "/v1/chat/completions", "/v1/messages"]);
    let anthropic_answer = "Hello, it's nice to meet you!";
    let users = |body: &serde_json::Value| body["messages"].as_array().expect("messages").iter().filter(|m| m["role"] == "user").count();
    let has_assistant = |body: &serde_json::Value, text: &str| {
        body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"].to_string().contains(text))
    };

    // Run 1 has the Anthropic keys that must not reach the OpenAI route (positive control).
    let mut first = std::collections::BTreeSet::new();
    object_keys(&requests[0].body, &mut first);
    assert!(first.contains("cache_control"), "{}", requests[0].body);

    let second = &requests[1].body;
    assert_eq!(users(second), 2, "the earlier and the new user turn: {second}");
    assert!(has_assistant(second, anthropic_answer), "the earlier assistant turn: {second}");
    let mut keys = std::collections::BTreeSet::new();
    object_keys(second, &mut keys);
    // Only `cache_control`: run 1 has it, so the check can fail. The host never sends `thinking`
    // (no `ExtendedThinking`, see `gateway_model.rs`), so a check for it could not fail.
    assert!(!keys.contains("cache_control"), "the OpenAI body holds `cache_control`: {second}");

    let third = &requests[3].body;
    assert!(has_assistant(third, anthropic_answer), "the turn of run 1: {third}");
    assert!(has_assistant(third, "Hello, nice to meet you!"), "the turn of run 2: {third}");
    let text = third.to_string();
    assert!(text.contains(r#""tool_use_id":"call_01""#), "the tool result of run 2: {third}");
    let mut keys = std::collections::BTreeSet::new();
    object_keys(third, &mut keys);
    for key in [
        "tool_calls",
        "tool_call_id",
        "function",
        "strict",
        "store",
        "stream_options",
        "max_completion_tokens",
        "parallel_tool_calls",
    ] {
        assert!(!keys.contains(key), "the Anthropic body holds `{key}`: {third}");
    }
}

// ---- the redirect rule and the key ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_is_not_followed_and_is_a_host_fault() {
    let (second, accepted) = counting_listener().await;
    let reply = Reply::Redirect {
        location: format!("http://{second}/v1/messages"),
    };
    // A transport error is retried inside the run: 3 requests to the fake gateway.
    let got = class_case(vec![reply], host_fault_want(3)).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0, "the agent host followed the redirect");
    if let Some((_rig, got)) = got {
        // A transport error is host-wide (spec § 5.4.3).
        assert_scope(&got, HOST_WIDE);
    }
}

/// The same rule for the OpenAI provider (SMA-996): it must send with the gateway client, not with
/// a default client of its own. The test builds the snapshot itself, so that no catalog read
/// comes before the call.
#[tokio::test]
async fn an_openai_model_does_not_follow_a_redirect() {
    let (second, accepted) = counting_listener().await;
    let fake = FakeGateway::start(vec![Reply::Redirect {
        location: format!("http://{second}/v1/chat/completions"),
    }])
    .await;
    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway.key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    let gateway = GatewayConfig {
        base_url: format!("http://{}", fake.addr),
        api_key_file: key_file.to_str().expect("utf-8 path").to_owned(),
        ca_file: None,
        connect_timeout_ms: 1000,
        read_timeout_ms: 1000,
    };
    let key = read_key(&gateway.api_key_file).expect("read the key");
    let client = gateway_client(&gateway).expect("build the client");
    let listed = AvailableModel {
        name: "gpt".to_owned(),
        provider: AvailableProvider::OpenAi,
        max_output_tokens: 800,
        context_window_tokens: 200_000,
        api_support: Some(ApiSupport::Both),
    };
    let models = build_snapshot(&gateway, &key, &client, &[listed]);
    // A client that follows the redirect waits on the second listener, which answers nothing. The
    // time limit keeps that case a failure and not a hang.
    let run = async {
        if let Ok(mut answer) = models["gpt"].0.invoke(ModelRequest::default(), CancellationToken::new()).await {
            while answer.next().await.is_some() {}
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(10), run).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0, "the agent host followed the redirect");
    assert!(ended.is_ok(), "the call did not end");
    assert!(!fake.requests().is_empty(), "the call did not reach the fake gateway");
}

#[tokio::test]
async fn the_probe_does_not_follow_a_redirect() {
    let (second, accepted) = counting_listener().await;
    let fake = FakeGateway::start_with_models(
        vec![Reply::Sse(TEXT_STREAM.to_owned())],
        ModelsReply::Redirect {
            location: format!("http://{second}/v1/models"),
        },
    )
    .await;
    let (_models, probe, _dir) = register_on(fake.addr, 1000).await;
    assert_eq!(probe.run().await, ProbeOutcome::Unreachable);
    assert_eq!(fake.models_requests().len(), 1, "the probe did not reach the fake gateway");
    assert_eq!(accepted.load(Ordering::SeqCst), 0, "the probe followed the redirect");
}

#[tokio::test]
async fn the_key_is_not_in_any_trace_line_of_a_401_run() {
    // `capture_logs` sees only this thread, so the test runs on the current-thread runtime.
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let Some(rig) = rig(vec![error_reply(401, "authentication_error", "invalid x-api-key", None)]).await else {
        eprintln!("skipping gateway_model_pg: Docker unavailable");
        return;
    };
    serve_once(&rig).await;
    let text = logs.text();
    assert!(text.contains("a host fault ended the run"), "positive control: no host fault line in\n{text}");
    assert!(!text.contains(KEY), "the key is in a log line:\n{text}");
}
