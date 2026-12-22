// SPDX-License-Identifier: Apache-2.0

//! The flush turn on the wire (SMA-884 Task 8). `HelikonAgentRunner::flush` runs against a fake AI
//! Gateway and a real Postgres, with stored session rows on the thread. The tests read the request
//! bodies that the Helikon Anthropic provider sends.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::helikon::permissions::ToolCallPolicy;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::to_session_row;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_store::write_session;
use paigasus_agent_host::application::worker::ports::{AgentRunner, CallCounter, FlushEnd, FlushSpec, RunEnd, RunLimits, RunSpec, UserTurn};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::compaction::FLUSH_REQUEST;
use paigasus_agent_host_core::context::{ContextPolicy, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder};
use paigasus_agent_host_core::permission::{Basis, FinalDecision, PolicyLoadError, ToolCallDecider};
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::{ContentPart, SessionEvent};
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};
use support::fake_gateway::{FakeGateway, PROMPT_TOO_LONG, Recorded, Reply, TEXT_STREAM, text_sse, tool_use_sse, with_stop_reason, with_usage};
use support::inbox::migrated_postgres;
use support::session::{Fixture, fixture, register_on};
use support::wire::{message_spans, other_members, without_cache_control};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The memory text of the user turn.
const MEMORY_TEXT: &str = "<memory-N>notes</memory-N>";
const INSTRUCTIONS: &str = "Use the memory tool.";
/// The tools of a definition with `memory` and the four timer tools.
const TIMER_RUN_TOOLS: [&str; 5] = ["memory", "schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"];

/// Everything that one test needs.
struct Rig {
    db: DatabaseConnection,
    /// The records of the tool-call policy of `runner`.
    recorder: Arc<MemoryRecorder>,
    fx: Fixture,
    fake: FakeGateway,
    models: Arc<ModelRegistry>,
    _node: ContainerAsync<Postgres>,
    _dir: tempfile::TempDir,
}

async fn rig(replies: Vec<Reply>) -> Option<Rig> {
    let (node, _url, db) = migrated_postgres().await?;
    let fx = fixture(&db).await;
    let fake = FakeGateway::start(replies).await;
    let (models, _probe, dir) = register_on(fake.addr, 1000).await;
    Some(Rig {
        db,
        recorder: Arc::new(MemoryRecorder::new()),
        fx,
        fake,
        models: Arc::new(models),
        _node: node,
        _dir: dir,
    })
}

fn ts() -> jiff::Timestamp {
    jiff::Timestamp::from_second(1_700_000_000).expect("ts")
}

fn text(text: &str) -> Vec<ContentPart> {
    vec![ContentPart::Text { text: text.to_owned() }]
}

/// Run B: a user message, a `memory` call, its result and an assistant text.
fn run_b() -> Vec<SessionEvent> {
    vec![
        SessionEvent::UserMessage { content: text("stored-0"), ts: ts() },
        SessionEvent::ToolCalled {
            call_id: "toolu_stored".to_owned(),
            name: "memory".to_owned(),
            args: json!({"zeta": 1, "alpha": {"y": 2, "b": 3}}),
            ts: ts(),
        },
        SessionEvent::ToolReturned {
            call_id: "toolu_stored".to_owned(),
            content: text("stored-result"),
            ts: ts(),
        },
        SessionEvent::AssistantMessage {
            content: text("stored-tail"),
            agent: "worker".to_owned(),
            ts: ts(),
        },
    ]
}

/// Run C: the run that comes after B.
fn run_c() -> Vec<SessionEvent> {
    vec![
        SessionEvent::UserMessage {
            content: text("stored-c-0"),
            ts: ts(),
        },
        SessionEvent::AssistantMessage {
            content: text("stored-c-tail"),
            agent: "worker".to_owned(),
            ts: ts(),
        },
    ]
}

/// Write the events as committed session rows of the thread of the fixture.
async fn store(rig: &Rig, events: &[SessionEvent]) {
    let rows: Vec<SessionRow> = events.iter().map(to_session_row).collect::<Result<_, _>>().expect("serialize the events");
    let txn = rig.db.begin().await.expect("begin");
    write_session(&txn, rig.fx.inbox, rig.fx.thread, rig.fx.run, "N", &rows).await.expect("write the session");
    txn.commit().await.expect("commit");
}

fn definition(policy: PromptCache) -> AgentDefinition {
    AgentDefinition {
        id: AgentId::new(Uuid::new_v4(), Uuid::new_v4()),
        name: "worker".to_owned(),
        model_id: "claude".to_owned(),
        instructions: INSTRUCTIONS.to_owned(),
        tool_names: vec!["memory".to_owned()],
        context: ContextPolicy {
            prompt_cache: policy,
            ..ContextPolicy::default()
        },
    }
}

fn workspace(rig: &Rig) -> Arc<Mutex<MemoryWorkspace>> {
    let store = Arc::new(PgMemoryStore::new(rig.db.clone()));
    Arc::new(Mutex::new(MemoryWorkspace::new(store, fresh_scope(), MemoryCaps::default())))
}

fn run_spec(rig: &Rig, policy: PromptCache) -> RunSpec {
    RunSpec {
        defer: std::sync::Arc::new(paigasus_agent_host::adapters::approvals::gate::RunDeferGate::none()),
        resume: None,
        sandbox: None,
        outbox: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
        timers: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
        agent: definition(policy),
        run: support::permissions::any_run(),
        principal: support::permissions::any_principal(),
        calls: CallCounter::default(),
        thread: ThreadId::from_uuid(rig.fx.thread),
        fresh_thread: false,
        turn: UserTurn {
            memory: Some(MEMORY_TEXT.to_owned()),
            events: "<event-N n=\"0\">{}</event-N>".to_owned(),
        },
        workspace: workspace(rig),
        cancel: CancellationToken::new(),
        limits: RunLimits {
            max_turns: 16,
            timeout: Duration::from_secs(60),
        },
    }
}

fn flush_spec(rig: &Rig, policy: PromptCache, ws: Arc<Mutex<MemoryWorkspace>>, max_turns: u32) -> FlushSpec {
    FlushSpec {
        agent: definition(policy),
        run: support::permissions::any_run(),
        principal: support::permissions::any_principal(),
        calls: CallCounter::default(),
        thread: ThreadId::from_uuid(rig.fx.thread),
        turn: UserTurn {
            memory: Some(MEMORY_TEXT.to_owned()),
            events: "this text is not read".to_owned(),
        },
        workspace: ws,
        cancel: CancellationToken::new(),
        limits: RunLimits {
            max_turns,
            timeout: Duration::from_secs(60),
        },
    }
}

fn runner(rig: &Rig) -> HelikonAgentRunner {
    HelikonAgentRunner::new(rig.db.clone(), rig.models.clone(), support::permissions::policy_with(rig.recorder.clone()))
}

/// Run one turn and return its (only new) request.
async fn run_once(rig: &Rig, policy: PromptCache) -> Recorded {
    let before = rig.fake.requests().len();
    let out = runner(rig).run(run_spec(rig, policy)).await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let requests = rig.fake.requests();
    assert_eq!(requests.len(), before + 1, "one request for each run");
    requests.last().expect("a request").clone()
}

/// Run one flush turn and return its end and the requests that it sent.
async fn flush_once(rig: &Rig, policy: PromptCache, max_turns: u32) -> (FlushEnd, Vec<Recorded>, Arc<Mutex<MemoryWorkspace>>) {
    let before = rig.fake.requests().len();
    let ws = workspace(rig);
    let end = runner(rig).flush(flush_spec(rig, policy, ws.clone(), max_turns)).await;
    (end, rig.fake.requests().split_off(before), ws)
}

fn count(raw: &[u8]) -> usize {
    String::from_utf8_lossy(raw).matches("cache_control").count()
}

fn blocks(message: &Value) -> &Vec<Value> {
    message["content"].as_array().expect("the content of a message is a block list")
}

/// The index of the message whose blocks hold `needle` in a text field.
fn index_of(body: &Value, needle: &str) -> usize {
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .position(|m| m["content"].as_array().is_some_and(|b| b.iter().any(|b| b["text"] == needle)))
        .unwrap_or_else(|| panic!("no message holds {needle:?}: {body}"))
}

/// The messages of a request.
fn messages(body: &Value) -> &Vec<Value> {
    body["messages"].as_array().expect("messages")
}

/// The block of the message at `index` that holds `needle`.
fn marked(body: &Value, needle: &str) -> bool {
    messages(body)[index_of(body, needle)]["content"]
        .as_array()
        .expect("blocks")
        .iter()
        .any(|b| b["text"] == needle && b.get("cache_control").is_some())
}

/// The bytes of the member `name` of the top-level object, which starts at `"name":`.
fn member<'a>(raw: &'a [u8], name: &str) -> &'a [u8] {
    let key = format!("\"{name}\":");
    let at = raw
        .windows(key.len())
        .position(|w| w == key.as_bytes())
        .unwrap_or_else(|| panic!("no member {name}: {}", String::from_utf8_lossy(raw)));
    &raw[at..]
}

macro_rules! rig_or_skip {
    ($replies:expr) => {
        match rig($replies).await {
            Some(rig) => rig,
            None => {
                eprintln!("skipping flush_pg: Docker unavailable");
                return;
            }
        }
    };
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_request_is_the_stored_history_then_memory_then_the_host_message() {
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
    assert_eq!(requests.len(), 1);
    let body = &requests[0].body;
    let all = messages(body);
    let last = all.last().expect("a message");
    assert_eq!(last["role"], "user", "{body}");
    let texts: Vec<&str> = blocks(last).iter().map(|b| b["text"].as_str().expect("a text block")).collect();
    assert_eq!(texts, [MEMORY_TEXT, FLUSH_REQUEST], "{body}");
    assert!(index_of(body, "stored-0") < index_of(body, "stored-tail"), "{body}");
    assert!(index_of(body, "stored-tail") < all.len() - 1, "the stored history comes before the flush message: {body}");
    assert_eq!(all.len(), 5, "the four stored messages, then the flush message: {body}");
    assert!(!body.to_string().contains("this text is not read"), "the events text of the spec does not reach the model: {body}");
    // AG1: the system role holds only the instructions.
    let system = body["system"].as_array().expect("the system field is a block list");
    assert_eq!(system.len(), 1, "{body}");
    assert_eq!(system[0]["text"], INSTRUCTIONS, "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_request_has_the_tools_of_the_run() {
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned()), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let mut spec = run_spec(&rig, PromptCache::FiveMinutes);
    spec.agent.tool_names = TIMER_RUN_TOOLS.iter().map(|t| (*t).to_owned()).collect();
    let out = runner(&rig).run(spec).await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let run = rig.fake.requests().last().expect("a request").clone();
    let mut spec = flush_spec(&rig, PromptCache::FiveMinutes, workspace(&rig), 5);
    spec.agent.tool_names = TIMER_RUN_TOOLS.iter().map(|t| (*t).to_owned()).collect();
    let end = runner(&rig).flush(spec).await;
    assert_eq!(end, FlushEnd::Done);
    let requests = rig.fake.requests().split_off(1);
    assert_eq!(requests.len(), 1, "one flush request");
    let tools = |r: &Recorded| without_cache_control(member(&r.raw, "tools"));
    let names: Vec<&str> = run.body["tools"].as_array().expect("tools").iter().map(|t| t["name"].as_str().expect("a tool name")).collect();
    assert_eq!(names, TIMER_RUN_TOOLS, "positive control: the run has the memory tool and the four timer tools");
    assert!(
        tools(&run) == tools(&requests[0]),
        "the tool arrays differ:\n{}\n{}",
        String::from_utf8_lossy(&tools(&run)),
        String::from_utf8_lossy(&tools(&requests[0]))
    );
    // The system block and the model are the same too.
    assert_eq!(run.body["system"][0]["text"], requests[0].body["system"][0]["text"]);
    assert_eq!(run.body["model"], requests[0].body["model"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_request_reads_the_stored_history_of_the_run() {
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let run = run_once(&rig, PromptCache::FiveMinutes).await;
    // Run C commits after the run request: the flush reads it, the run request did not.
    store(&rig, &run_c()).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
    let flush = &requests[0];

    assert!(!run.body.to_string().contains("stored-c-tail"), "the run request ends its history at run B: {}", run.body);
    assert!(flush.body.to_string().contains("stored-c-tail"), "the flush request holds run C: {}", flush.body);

    // The markers: the run request marks the end of B, the flush request the end of C.
    assert_eq!(count(&run.raw), 3);
    assert_eq!(count(&flush.raw), 3);
    assert!(marked(&run.body, "stored-tail"), "the run marker is at the end of B: {}", run.body);
    assert!(!marked(&flush.body, "stored-tail"), "the flush request has no marker at the end of B: {}", flush.body);
    assert!(marked(&flush.body, "stored-c-tail"), "the flush marker is at the end of C: {}", flush.body);
    for r in [&run, flush] {
        let last = messages(&r.body).last().expect("a message");
        assert!(blocks(last).last().expect("a block").get("cache_control").is_some(), "the last message is marked: {}", r.body);
        assert!(r.body["system"].as_array().expect("system").last().expect("a block").get("cache_control").is_some());
    }

    // Without the markers, the two requests share the bytes of run B (the start of the body, up
    // to the first message that the run request adds) and the bytes of every other top-level
    // member (the model, the limits, the system block and the tools).
    // R11a: the key order of the envelope, message and block objects is the provider's. The test
    // must not depend on it, so it finds each span by reading the JSON bytes, not by a substring.
    let (run_bytes, flush_bytes) = (without_cache_control(&run.raw), without_cache_control(&flush.raw));
    let run_messages = message_spans(&run_bytes);
    let turn = run_messages
        .iter()
        .position(|s| {
            let message: Value = serde_json::from_slice(&run_bytes[s.clone()]).expect("a message");
            message["content"][0]["text"].as_str().is_some_and(|t| t.starts_with("<memory-N>"))
        })
        .expect("the user turn of the run request");
    let split = run_messages[turn].start;
    assert!(
        flush_bytes.starts_with(&run_bytes[..split]),
        "the bytes of run B differ:\n{}\n{}",
        String::from_utf8_lossy(&run_bytes),
        String::from_utf8_lossy(&flush_bytes)
    );
    assert!(split > run_messages[0].start + 100, "positive control: the shared prefix holds the four messages of run B");
    assert_eq!(
        other_members(&run_bytes, &["messages"]),
        other_members(&flush_bytes, &["messages"]),
        "the model, system and tools bytes differ"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_memory_call_in_the_flush_changes_the_workspace() {
    let create = tool_use_sse("toolu_flush", "memory", &json!({"command": "create", "path": "/memories/notes/kept.md", "file_text": "keep this"}));
    let rig = rig_or_skip!(vec![Reply::Sse(create), Reply::Sse(text_sse("done"))]);
    store(&rig, &run_b()).await;
    let (end, requests, ws) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
    assert_eq!(requests.len(), 2, "the memory call, then the final text");
    let changes = ws.lock().await.take_changes().changes;
    assert_eq!(changes.len(), 1, "the memory file is in the workspace");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_stops_after_five_model_calls() {
    let view = tool_use_sse("toolu_view", "memory", &json!({"command": "view", "path": "/memories"}));
    let rig = rig_or_skip!(vec![Reply::Sse(view)]);
    store(&rig, &run_b()).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    match end {
        FlushEnd::Failed { error } => assert!(error.contains("max turns"), "{error}"),
        other => panic!("expected a failed flush, got {other:?}"),
    }
    assert_eq!(requests.len(), 5, "the flush turn makes five model calls and no more");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_length_in_the_flush_is_context_exceeded() {
    let rig = rig_or_skip!(vec![Reply::Error {
        status: 400,
        body: PROMPT_TOO_LONG.to_owned(),
        retry_after: None,
    }]);
    store(&rig, &run_b()).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::ContextExceeded);
    assert_eq!(requests.len(), 1, "a deterministic error is not retried");
}

/// A cut flush text whose call has 190000 input tokens (with the cache reads and writes) and
/// `output` output tokens. The window of `register_on` is 200000.
fn window_stop_reply(stop_reason: &str, output: u64) -> Reply {
    Reply::Sse(with_usage(&with_stop_reason(&text_sse("a cut flu"), stop_reason), 1000, 150_000, 39_000, output))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flush_stop_at_the_context_window_is_context_exceeded() {
    let rig = rig_or_skip!(vec![window_stop_reply("model_context_window_exceeded", 10_000)]);
    store(&rig, &run_b()).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::ContextExceeded);
    assert_eq!(requests.len(), 1);
}

/// A memory call, then a model call that stops at the window: the end is `ContextExceeded`, and
/// the workspace keeps the memory change, so the compaction can commit it before the close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_stop_after_a_memory_call_keeps_the_memory_change() {
    let create = tool_use_sse("toolu_flush", "memory", &json!({"command": "create", "path": "/memories/notes/kept.md", "file_text": "keep this"}));
    let rig = rig_or_skip!(vec![Reply::Sse(create), window_stop_reply("model_context_window_exceeded", 10_000)]);
    store(&rig, &run_b()).await;
    let (end, requests, ws) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::ContextExceeded);
    assert_eq!(requests.len(), 2, "the memory call, then the call that stops at the window");
    assert_eq!(ws.lock().await.take_changes().changes.len(), 1, "the memory file is in the workspace");
}

/// The same for the 400 error of the gateway on the second call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_length_after_a_memory_call_keeps_the_memory_change() {
    let create = tool_use_sse("toolu_flush", "memory", &json!({"command": "create", "path": "/memories/notes/kept.md", "file_text": "keep this"}));
    let rig = rig_or_skip!(vec![
        Reply::Sse(create),
        Reply::Error {
            status: 400,
            body: PROMPT_TOO_LONG.to_owned(),
            retry_after: None,
        },
    ]);
    store(&rig, &run_b()).await;
    let (end, requests, ws) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::ContextExceeded);
    assert_eq!(requests.len(), 2, "the memory call, then the call with the 400 error");
    assert_eq!(ws.lock().await.take_changes().changes.len(), 1, "the memory file is in the workspace");
}

/// A memory tool call that the model cuts with `stop_reason`, with 190000 input tokens and `output`
/// output tokens. The window of `register_on` is 200000.
fn tool_call_window_stop_reply(stop_reason: &str, output: u64) -> Reply {
    let cut = tool_use_sse("toolu_cut", "memory", &json!({"command": "view", "path": "/memories"}));
    Reply::Sse(with_usage(&with_stop_reason(&cut, stop_reason), 1000, 150_000, 39_000, output))
}

/// M8: a memory call, then a tool-call turn that stops at the window. The test checks that the
/// flush end is `ContextExceeded`. It also checks that the workspace keeps the memory change of the
/// first call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_turn_stopped_at_the_window_is_context_exceeded() {
    let create = tool_use_sse("toolu_flush", "memory", &json!({"command": "create", "path": "/memories/notes/kept.md", "file_text": "keep this"}));
    let rig = rig_or_skip!(vec![Reply::Sse(create), tool_call_window_stop_reply("model_context_window_exceeded", 10_000)]);
    store(&rig, &run_b()).await;
    let (end, requests, ws) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::ContextExceeded);
    assert_eq!(requests.len(), 2, "the memory call, then the cut tool call");
    assert_eq!(ws.lock().await.take_changes().changes.len(), 1, "the memory file is in the workspace");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_turn_cut_one_token_below_the_window_fails_the_flush() {
    let rig = rig_or_skip!(vec![tool_call_window_stop_reply("max_tokens", 9_999)]);
    store(&rig, &run_b()).await;
    let (end, _, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert!(matches!(end, FlushEnd::Failed { .. }), "{end:?}");
}

/// M8: a normal end at the window is `Done`. The configured window can be lower than the real one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flush_end_turn_stop_at_the_window_is_done() {
    let rig = rig_or_skip!(vec![window_stop_reply("end_turn", 10_000)]);
    store(&rig, &run_b()).await;
    let (end, _, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flush_max_tokens_stop_one_token_below_the_window_is_done() {
    let rig = rig_or_skip!(vec![window_stop_reply("max_tokens", 9_999)]);
    store(&rig, &run_b()).await;
    let (end, _, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_request_carries_thinking() {
    // A31 is open: the model has no `ExtendedThinking` (see `gateway_model.rs`).
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let run = run_once(&rig, PromptCache::FiveMinutes).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
    for request in [&run, &requests[0]] {
        assert!(request.body.get("thinking").is_none(), "{}", request.body);
        for value in request.headers.get_all("anthropic-beta") {
            let value = value.to_str().expect("a header text");
            assert!(!value.contains("thinking-binding-controls"), "{value}");
        }
    }
}

#[test]
fn without_cache_control_removes_each_member_with_one_comma() {
    let strip = |text: &str| String::from_utf8(without_cache_control(text.as_bytes())).expect("UTF-8");
    assert_eq!(strip(r#"{"cache_control":{"type":"ephemeral"},"text":"a"}"#), r#"{"text":"a"}"#);
    assert_eq!(strip(r#"{"text":"a","cache_control":{"type":"ephemeral"}}"#), r#"{"text":"a"}"#);
    assert_eq!(strip(r#"{"a":1,"cache_control":{"ttl":"1h","type":"ephemeral"},"b":2}"#), r#"{"a":1,"b":2}"#);
    assert_eq!(strip(r#"{"cache_control":{"type":"ephemeral"}}"#), "{}");
    assert_eq!(strip(r#"{"text":"no marker"}"#), r#"{"text":"no marker"}"#);
}

#[test]
#[should_panic(expected = "an unknown cache_control object")]
fn without_cache_control_panics_on_an_unknown_object() {
    without_cache_control(br#"{"cache_control":{"type":"other"},"text":"a"}"#);
}

// SMA-793 T15-2, T15-3 and T15-11: every tool call of a run and of a flush turn goes through the
// tool-call policy, with one record each.

/// The run path: a `memory` call of a run gives one Allow record (ruling P9: the production wiring
/// of `runner.rs`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_run_context_reaches_the_policy() {
    let view = tool_use_sse("toolu_view", "memory", &json!({"command": "view", "path": "/memories"}));
    let rig = rig_or_skip!(vec![Reply::Sse(view), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let out = runner(&rig).run(run_spec(&rig, PromptCache::FiveMinutes)).await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let records = rig.recorder.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Allow, Basis::Policy));
}

/// M2: the facts of the call come from the spec and the stored history. The history holds one
/// user message ("stored-0"), so this is user turn 2, and "stored-0" is the first user turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tool_call_has_the_principal_the_turn_and_the_messages_of_the_run() {
    let view = tool_use_sse("toolu_view", "memory", &json!({"command": "view", "path": "/memories"}));
    let rig = rig_or_skip!(vec![Reply::Sse(view), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let calls = Arc::new(support::permissions::CallRecorder::default());
    let spec = run_spec(&rig, PromptCache::FiveMinutes);
    let (run, principal, agent, events) = (spec.run.clone(), spec.principal.clone(), spec.agent.id.clone(), spec.turn.events.clone());
    let out = HelikonAgentRunner::new(rig.db.clone(), rig.models.clone(), support::permissions::policy_with_calls(calls.clone()))
        .run(spec)
        .await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let calls = calls.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!((&call.run, &call.principal, &call.agent), (&run, &principal, &agent));
    assert_eq!(call.thread, ThreadId::from_uuid(rig.fx.thread));
    assert_eq!((call.turn, call.call_index), (2, 0));
    assert_eq!(call.messages.instructions, INSTRUCTIONS);
    assert_eq!(call.messages.first_user, "stored-0");
    assert_eq!(call.messages.latest_user, events);
}

/// I1: a compaction can run the flush turn twice for one run (the forced rotate after the third
/// failure). Both flushes have the run id and the turn of the run, so they share its counter and
/// (run, turn, call index) stays unique.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_flushes_of_one_run_get_distinct_call_indexes() {
    let create = |name: &str| {
        tool_use_sse(
            &format!("toolu_{name}"),
            "memory",
            &json!({"command": "create", "path": format!("/memories/notes/{name}.md"), "file_text": "keep"}),
        )
    };
    let rig = rig_or_skip!(vec![
        Reply::Sse(create("one")),
        Reply::Sse(TEXT_STREAM.to_owned()),
        Reply::Sse(create("two")),
        Reply::Sse(TEXT_STREAM.to_owned()),
    ]);
    store(&rig, &run_b()).await;
    let calls = Arc::new(support::permissions::CallRecorder::default());
    let runner = HelikonAgentRunner::new(rig.db.clone(), rig.models.clone(), support::permissions::policy_with_calls(calls.clone()));
    let first = flush_spec(&rig, PromptCache::FiveMinutes, workspace(&rig), 5);
    let (run, counter) = (first.run.clone(), first.calls.clone());
    assert_eq!(runner.flush(first).await, FlushEnd::Done);
    let mut second = flush_spec(&rig, PromptCache::FiveMinutes, workspace(&rig), 5);
    second.run = run.clone();
    second.calls = counter;
    assert_eq!(runner.flush(second).await, FlushEnd::Done);
    let calls = calls.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.run == run));
    assert_eq!(calls[0].turn, calls[1].turn, "a flush stores no rows, so the turn repeats");
    assert_eq!(calls.iter().map(|c| c.call_index).collect::<Vec<_>>(), [0, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_tools_with_one_name_end_the_run_without_a_model_call() {
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned())]);
    let mut spec = run_spec(&rig, PromptCache::FiveMinutes);
    spec.agent.tool_names = vec!["memory".to_owned(), "memory".to_owned()];
    let out = runner(&rig).run(spec).await;
    assert_eq!(
        out.end,
        RunEnd::Deterministic {
            error: "two tools have the name memory".to_owned(),
            close_thread: false
        }
    );
    assert!(rig.fake.requests().is_empty(), "no model call");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_context_reaches_the_policy() {
    let create = tool_use_sse("toolu_flush", "memory", &json!({"command": "create", "path": "/memories/notes/kept.md", "file_text": "keep this"}));
    let rig = rig_or_skip!(vec![Reply::Sse(create), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let (end, _, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
    let records = rig.recorder.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Allow, Basis::Policy));
}

/// A tool of the run that the flush turn refuses is not in the flush tier map. The call gets the
/// local Deny "this tool is not available" and a record, and the tool does not run. A policy Deny
/// is not a failure, so the turn is `Done`.
#[cfg(feature = "test-model")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_name_in_the_flush_is_denied_and_recorded() {
    use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
    use paigasus_agent_host_core::permission::TOOL_NOT_AVAILABLE;

    let call = tool_use_sse("toolu_ext", TEST_EXTERNAL_TOOL_NAME, &json!({}));
    let rig = rig_or_skip!(vec![Reply::Sse(call), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let ws = workspace(&rig);
    let mut spec = flush_spec(&rig, PromptCache::FiveMinutes, ws, 5);
    spec.agent.tool_names = vec!["memory".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned()];
    let before = TestExternalTool::invocations();
    let end = runner(&rig).flush(spec).await;
    assert_eq!(end, FlushEnd::Done);
    assert_eq!(TestExternalTool::invocations(), before, "the tool did not run");
    let records = rig.recorder.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Deny, Basis::ToolUnavailable));
    let second = &rig.fake.requests()[1].body;
    let text = second.to_string();
    assert!(text.contains(&format!("permission denied: {TOOL_NOT_AVAILABLE}")), "{text}");
}

/// A timer call in the flush turn does not run: the tier map holds `memory` only, so the call gets
/// the local Deny and a record, and no timer row is written. The call is `schedule_follow_up`, a
/// write tool, so a call that ran could write a row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timer_call_in_the_flush_turn_gets_the_refusal() {
    use paigasus_agent_host_core::permission::TOOL_NOT_AVAILABLE;
    use sea_orm::ConnectionTrait as _;

    let call = tool_use_sse("toolu_follow_up", "schedule_follow_up", &json!({"in_seconds": 3600, "note": "check the build"}));
    let rig = rig_or_skip!(vec![Reply::Sse(call), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let mut spec = flush_spec(&rig, PromptCache::FiveMinutes, workspace(&rig), 5);
    spec.agent.tool_names = TIMER_RUN_TOOLS.iter().map(|t| (*t).to_owned()).collect();
    let end = runner(&rig).flush(spec).await;
    assert_eq!(end, FlushEnd::Done);
    let records = rig.recorder.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Deny, Basis::ToolUnavailable));
    let requests = rig.fake.requests();
    assert_eq!(requests.len(), 2, "the timer call, then the final text");
    let text = requests[1].body.to_string();
    assert!(text.contains(&format!("permission denied: {TOOL_NOT_AVAILABLE}")), "{text}");
    let sql = "SELECT count(*) AS n FROM timer";
    let row = rig
        .db
        .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")
        .expect("a row");
    assert_eq!(row.try_get::<i64>("", "n").expect("a count"), 0, "no timer row is written");
}

/// T15-3: a decision-path failure (here, the policy load) fails the flush turn, so the compaction
/// does not drop context that the agent could not save.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_check_in_the_flush_fails_the_flush() {
    let create = tool_use_sse("toolu_flush", "memory", &json!({"command": "create", "path": "/memories/notes/kept.md", "file_text": "keep this"}));
    let rig = rig_or_skip!(vec![Reply::Sse(create), Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let recorder = Arc::new(MemoryRecorder::new());
    let decider = ToolCallDecider::new(
        Arc::new(FixedPolicySource::err(PolicyLoadError::Unavailable("down".to_owned()))),
        Arc::new(FixedScreen::clean()),
        recorder.clone(),
    );
    let policy = Arc::new(ToolCallPolicy::new(Arc::new(decider), support::permissions::TEST_DECISION_TIMEOUT));
    let ws = workspace(&rig);
    let end = HelikonAgentRunner::new(rig.db.clone(), rig.models.clone(), policy)
        .flush(flush_spec(&rig, PromptCache::FiveMinutes, ws.clone(), 5))
        .await;
    assert_eq!(end, FlushEnd::CheckFailed);
    let records = recorder.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].decision, records[0].basis), (FinalDecision::Deny, Basis::Failure));
    assert!(ws.lock().await.take_changes().is_empty(), "the denied memory call wrote nothing");
}
