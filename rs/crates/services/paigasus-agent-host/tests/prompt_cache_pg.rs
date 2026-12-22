// SPDX-License-Identifier: Apache-2.0

//! The prompt-cache breakpoints on the wire. `HelikonAgentRunner` runs against a fake AI Gateway
//! and a real Postgres, with stored session rows on the thread. The tests read the request body
//! that the Helikon Anthropic provider sends.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::to_session_row;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_store::write_session;
use paigasus_agent_host::application::worker::ports::{AgentRunner, CallCounter, RunEnd, RunLimits, RunSpec, UserTurn};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::context::{ContextPolicy, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::{ContentPart, SessionEvent};
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};
use support::fake_gateway::{FakeGateway, Reply, TEXT_STREAM};
use support::inbox::migrated_postgres;
use support::session::{Fixture, fixture, register_on};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The memory text of the user turn.
const MEMORY_TEXT: &str = "<memory-N>notes</memory-N>";

/// Everything that one test needs.
struct Rig {
    db: DatabaseConnection,
    fx: Fixture,
    fake: FakeGateway,
    models: Arc<ModelRegistry>,
    _node: ContainerAsync<Postgres>,
    _dir: tempfile::TempDir,
}

async fn rig() -> Option<Rig> {
    let (node, _url, db) = migrated_postgres().await?;
    let fx = fixture(&db).await;
    let fake = FakeGateway::start(vec![Reply::Sse(TEXT_STREAM.to_owned())]).await;
    let (models, _probe, dir) = register_on(fake.addr, 1000).await;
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

/// The stored history: a user message, a `memory` tool call, its result and (with `tail`) an
/// assistant text.
fn stored_events(tail: bool) -> Vec<SessionEvent> {
    let mut events = vec![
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
    ];
    if tail {
        events.push(SessionEvent::AssistantMessage {
            content: text("stored-tail"),
            agent: "worker".to_owned(),
            ts: ts(),
        });
    }
    events
}

/// Write the events as committed session rows of the thread of the fixture.
async fn store(rig: &Rig, events: &[SessionEvent]) {
    let rows: Vec<SessionRow> = events.iter().map(to_session_row).collect::<Result<_, _>>().expect("serialize the events");
    let txn = rig.db.begin().await.expect("begin");
    write_session(&txn, rig.fx.inbox, rig.fx.thread, rig.fx.run, "N", &rows).await.expect("write the session");
    txn.commit().await.expect("commit");
}

fn spec(rig: &Rig, policy: PromptCache, fresh_thread: bool) -> RunSpec {
    let store = Arc::new(PgMemoryStore::new(rig.db.clone()));
    let workspace = Arc::new(tokio::sync::Mutex::new(MemoryWorkspace::new(store, fresh_scope(), MemoryCaps::default())));
    RunSpec {
        defer: std::sync::Arc::new(paigasus_agent_host::adapters::approvals::gate::RunDeferGate::none()),
        resume: None,
        sandbox: None,
        outbox: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
        timers: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
        agent: AgentDefinition {
            id: AgentId::new(Uuid::new_v4(), Uuid::new_v4()),
            name: "worker".to_owned(),
            model_id: "claude".to_owned(),
            instructions: "Use the memory tool.".to_owned(),
            tool_names: vec!["memory".to_owned()],
            context: ContextPolicy {
                prompt_cache: policy,
                ..ContextPolicy::default()
            },
        },
        run: support::permissions::any_run(),
        principal: support::permissions::any_principal(),
        calls: CallCounter::default(),
        thread: ThreadId::from_uuid(rig.fx.thread),
        fresh_thread,
        turn: UserTurn {
            memory: Some(MEMORY_TEXT.to_owned()),
            events: "<event-N n=\"0\">{}</event-N>".to_owned(),
        },
        workspace,
        cancel: CancellationToken::new(),
        limits: RunLimits {
            max_turns: 16,
            timeout: Duration::from_secs(60),
        },
    }
}

/// Run one turn and return the parsed body and the raw bytes of its (only new) request.
async fn run_once(rig: &Rig, policy: PromptCache, fresh_thread: bool) -> (Value, Vec<u8>) {
    let before = rig.fake.requests().len();
    let out = HelikonAgentRunner::new(rig.db.clone(), rig.models.clone(), support::permissions::test_policy())
        .run(spec(rig, policy, fresh_thread))
        .await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let requests = rig.fake.requests();
    assert_eq!(requests.len(), before + 1, "one request for each run");
    let last = requests.last().expect("a request");
    (last.body.clone(), last.raw.clone())
}

fn count(raw: &[u8]) -> usize {
    String::from_utf8_lossy(raw).matches("cache_control").count()
}

fn blocks(message: &Value) -> &Vec<Value> {
    message["content"].as_array().expect("the content of a message is a block list")
}

/// The message whose blocks hold `needle` in a text field.
fn message_with<'a>(body: &'a Value, needle: &str) -> &'a Value {
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["content"].as_array().is_some_and(|b| b.iter().any(|b| b["text"] == needle)))
        .unwrap_or_else(|| panic!("no message holds {needle:?}: {body}"))
}

fn last_block(message: &Value) -> &Value {
    blocks(message).last().expect("a block")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_runs_over_the_same_rows_send_identical_bytes() {
    let Some(rig) = rig().await else {
        eprintln!("skipping prompt_cache_pg: Docker unavailable");
        return;
    };
    store(&rig, &stored_events(true)).await;
    let (_, first) = run_once(&rig, PromptCache::FiveMinutes, false).await;
    let (_, second) = run_once(&rig, PromptCache::FiveMinutes, false).await;
    assert_eq!(count(&first), 3, "positive control: the request has the three breakpoints");
    assert!(first == second, "the two requests differ:\n{}\n{}", String::from_utf8_lossy(&first), String::from_utf8_lossy(&second));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_has_three_breakpoints_with_the_agent_ttl() {
    let Some(rig) = rig().await else {
        eprintln!("skipping prompt_cache_pg: Docker unavailable");
        return;
    };
    store(&rig, &stored_events(true)).await;
    for (policy, want) in [
        (PromptCache::FiveMinutes, json!({"type": "ephemeral"})),
        (PromptCache::OneHour, json!({"type": "ephemeral", "ttl": "1h"})),
    ] {
        let (body, raw) = run_once(&rig, policy, false).await;
        assert_eq!(count(&raw), 3, "{policy:?}: {body}");
        let system = body["system"].as_array().expect("the system field is a block list");
        assert_eq!(system.last().expect("a system block")["cache_control"], want, "{policy:?}: system: {body}");
        assert_eq!(last_block(message_with(&body, "stored-tail"))["cache_control"], want, "{policy:?}: history end: {body}");
        let last = body["messages"].as_array().expect("messages").last().expect("a message");
        assert_eq!(last_block(last)["cache_control"], want, "{policy:?}: last message: {body}");
        let user = message_with(&body, MEMORY_TEXT);
        let n = blocks(user).len();
        for (i, block) in blocks(user).iter().enumerate().take(n - 1) {
            assert!(block.get("cache_control").is_none(), "{policy:?}: block {i} of the user turn has cache_control: {body}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_thread_has_two_breakpoints() {
    let Some(rig) = rig().await else {
        eprintln!("skipping prompt_cache_pg: Docker unavailable");
        return;
    };
    let (body, raw) = run_once(&rig, PromptCache::FiveMinutes, true).await;
    assert_eq!(count(&raw), 2, "{body}");
    let system = body["system"].as_array().expect("the system field is a block list");
    assert!(system.last().expect("a system block").get("cache_control").is_some(), "{body}");
    let last = body["messages"].as_array().expect("messages").last().expect("a message");
    assert!(last_block(last).get("cache_control").is_some(), "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_cache_off_sends_no_cache_control() {
    let Some(rig) = rig().await else {
        eprintln!("skipping prompt_cache_pg: Docker unavailable");
        return;
    };
    store(&rig, &stored_events(true)).await;
    let (body, raw) = run_once(&rig, PromptCache::Off, false).await;
    assert_eq!(count(&raw), 0, "{body}");
    assert!(body.to_string().contains("stored-tail"), "positive control: the history is in the request: {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_that_ends_in_a_tool_result_marks_that_block() {
    let Some(rig) = rig().await else {
        eprintln!("skipping prompt_cache_pg: Docker unavailable");
        return;
    };
    store(&rig, &stored_events(false)).await;
    let (body, raw) = run_once(&rig, PromptCache::FiveMinutes, false).await;
    assert_eq!(count(&raw), 3, "{body}");
    let want = json!({"type": "ephemeral"});
    let holder = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["content"].as_array().is_some_and(|b| b.iter().any(|b| b["type"] == "tool_result")))
        .unwrap_or_else(|| panic!("no message holds the tool result: {body}"));
    let result = blocks(holder).iter().find(|b| b["type"] == "tool_result").expect("the tool_result block");
    assert_eq!(result["cache_control"], want, "the tool_result block: {body}");
    assert!(
        last_block(holder)["text"].as_str().is_some_and(|t| t.contains("<event-N")),
        "the events text ends the same message: {body}"
    );
    assert_eq!(last_block(holder)["cache_control"], want, "the last block of the same message: {body}");
}
