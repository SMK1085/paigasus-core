// SPDX-License-Identifier: Apache-2.0

//! The flush turn on the wire (SMA-884 Task 8). `HelikonAgentRunner::flush` runs against a fake AI
//! Gateway and a real Postgres, with stored session rows on the thread. The tests read the request
//! bodies that the Helikon Anthropic provider sends.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::to_session_row;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_store::write_session;
use paigasus_agent_host::application::worker::ports::{AgentRunner, FlushEnd, FlushSpec, RunEnd, RunLimits, RunSpec, UserTurn};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::compaction::FLUSH_REQUEST;
use paigasus_agent_host_core::context::{ContextPolicy, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::{ContentPart, SessionEvent};
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};
use support::fake_gateway::{FakeGateway, PROMPT_TOO_LONG, Recorded, Reply, TEXT_STREAM, text_sse, tool_use_sse, with_stop_reason, with_usage};
use support::inbox::migrated_postgres;
use support::session::{Fixture, fixture, register_on};
use support::wire::without_cache_control;
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The memory text of the user turn.
const MEMORY_TEXT: &str = "<memory-N>notes</memory-N>";
const INSTRUCTIONS: &str = "Use the memory tool.";

/// Everything that one test needs.
struct Rig {
    db: DatabaseConnection,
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
    let (models, _probe, dir) = register_on(fake.addr, 1000);
    Some(Rig {
        db,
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
        agent: definition(policy),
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
    HelikonAgentRunner::new(rig.db.clone(), rig.models.clone())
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
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned())]);
    store(&rig, &run_b()).await;
    let run = run_once(&rig, PromptCache::FiveMinutes).await;
    let (end, requests, _) = flush_once(&rig, PromptCache::FiveMinutes, 5).await;
    assert_eq!(end, FlushEnd::Done);
    let tools = |r: &Recorded| without_cache_control(member(&r.raw, "tools"));
    assert!(!run.body["tools"].as_array().expect("tools").is_empty(), "positive control: the run has a tool");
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

    // Without the markers, the two requests share the bytes of run B (the start of the message
    // array, up to the first message that the run request adds) and every byte from the
    // `model` member on (the model, the system block and the tools).
    let (run_bytes, flush_bytes) = (without_cache_control(&run.raw), without_cache_control(&flush.raw));
    let run_turn = br#"{"content":[{"text":"<memory-N>"#;
    let split = run_bytes.windows(run_turn.len()).position(|w| w == run_turn).expect("the user turn of the run request");
    assert!(
        flush_bytes.starts_with(&run_bytes[..split]),
        "the bytes of run B differ:\n{}\n{}",
        String::from_utf8_lossy(&run_bytes),
        String::from_utf8_lossy(&flush_bytes)
    );
    assert!(
        split > br#"{"max_tokens":16000,"messages":["#.len() + 100,
        "positive control: the shared prefix holds the four messages of run B"
    );
    assert!(member(&run_bytes, "model") == member(&flush_bytes, "model"), "the model, system and tools bytes differ");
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

/// M8: a memory call, then a tool-call turn that stops at the window. The end is `ContextExceeded`,
/// and the workspace keeps the memory change of the first call, so the compaction commits it before
/// the close.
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
