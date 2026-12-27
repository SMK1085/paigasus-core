// SPDX-License-Identifier: Apache-2.0

//! The summary call on the wire (SMA-884 Task 9). `HelikonSummarizer::summarize` runs against a
//! fake AI Gateway and a real Postgres, with the stored session rows of three runs A, B and C on
//! the thread. The tests read the request bodies that the Helikon Anthropic provider sends.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::to_session_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::iam::{AvailableModel, AvailableProvider};
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_store::write_session;
use paigasus_agent_host::application::worker::ports::{AgentRunner, CallCounter, RunEnd, RunLimits, RunSpec, Summarizer, SummaryEnd, SummarySpec, UserTurn};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::compaction::SUMMARY_REQUEST;
use paigasus_agent_host_core::context::{ContextPolicy, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::{ContentPart, SessionEvent};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::Value;
use support::fake_gateway::{FakeGateway, PROMPT_TOO_LONG, RESPONSES_TEXT, Recorded, Reply, TEXT_STREAM, text_sse, text_sse_without_stop, text_then_tool_use_sse, with_stop_reason, with_usage};
use support::inbox::migrated_postgres;
use support::session::{Fixture, fixture, register_listed_on, responses_model};
use support::stub_iam::available;
use support::wire::{Span, items, member_span, message_spans, other_members};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MEMORY_TEXT: &str = "<memory-N>notes</memory-N>";
const INSTRUCTIONS: &str = "Use the memory tool.";
/// The `max_tokens` that the run request carries (the model entry of `register_on`).
const RUN_MAX_TOKENS: u32 = 16000;

struct Rig {
    db: DatabaseConnection,
    fx: Fixture,
    fake: FakeGateway,
    models: Arc<ModelRegistry>,
    _node: support::TestPostgres,
    _dir: tempfile::TempDir,
}

async fn rig(replies: Vec<Reply>) -> Option<Rig> {
    rig_with(available("claude", AvailableProvider::Anthropic), replies).await
}

/// The rig with `model` as the model of the agent.
async fn rig_with(model: AvailableModel, replies: Vec<Reply>) -> Option<Rig> {
    let (node, _url, db) = migrated_postgres().await?;
    let fx = fixture(&db).await;
    let fake = FakeGateway::start(replies).await;
    let (models, _probe, dir) = register_listed_on(vec![model], fake.addr, 1000).await;
    Some(Rig {
        db,
        fx,
        fake,
        models: Arc::new(models),
        _node: node,
        _dir: dir,
    })
}

macro_rules! rig_or_skip {
    ($replies:expr) => {
        match rig($replies).await {
            Some(rig) => rig,
            None => {
                eprintln!("skipping summary_pg: Docker unavailable");
                return;
            }
        }
    };
}

fn ts() -> jiff::Timestamp {
    jiff::Timestamp::from_second(1_700_000_000).expect("ts")
}

fn text(text: &str) -> Vec<ContentPart> {
    vec![ContentPart::Text { text: text.to_owned() }]
}

/// One run: a user message and an assistant text.
fn run_of(user: &str, tail: &str) -> Vec<SessionEvent> {
    vec![
        SessionEvent::UserMessage { content: text(user), ts: ts() },
        SessionEvent::AssistantMessage {
            content: text(tail),
            agent: "worker".to_owned(),
            ts: ts(),
        },
    ]
}

async fn store(rig: &Rig, events: &[SessionEvent]) {
    let rows: Vec<SessionRow> = events.iter().map(to_session_row).collect::<Result<_, _>>().expect("serialize the events");
    let txn = rig.db.begin().await.expect("begin");
    write_session(&txn, rig.fx.inbox, rig.fx.thread, rig.fx.run, "N", &rows).await.expect("write the session");
    txn.commit().await.expect("commit");
}

/// The highest stored sequence of the thread.
async fn last_sequence(rig: &Rig) -> i64 {
    let sql = format!("SELECT max(sequence) AS s FROM session_event WHERE thread_id = '{}'", rig.fx.thread);
    let row = rig.db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("query").expect("a row");
    row.try_get::<i64>("", "s").expect("a sequence")
}

/// The tools of the definition in the wire test: `memory` and the four timer tools.
const TIMER_RUN_TOOLS: [&str; 5] = ["memory", "schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"];

fn definition(policy: PromptCache) -> AgentDefinition {
    definition_with(policy, &["memory"])
}

fn definition_with(policy: PromptCache, tool_names: &[&str]) -> AgentDefinition {
    AgentDefinition {
        id: AgentId::new(Uuid::new_v4(), Uuid::new_v4()),
        name: "worker".to_owned(),
        model_id: "claude".to_owned(),
        instructions: INSTRUCTIONS.to_owned(),
        tool_names: tool_names.iter().map(|t| (*t).to_owned()).collect(),
        context: ContextPolicy {
            prompt_cache: policy,
            ..ContextPolicy::default()
        },
    }
}

fn summary_spec(rig: &Rig, policy: PromptCache, covers_through: i64, max_tokens: u32) -> SummarySpec {
    summary_spec_of(rig, definition(policy), covers_through, max_tokens)
}

fn summary_spec_of(rig: &Rig, agent: AgentDefinition, covers_through: i64, max_tokens: u32) -> SummarySpec {
    SummarySpec {
        agent,
        thread: ThreadId::from_uuid(rig.fx.thread),
        covers_through,
        max_tokens,
        cancel: CancellationToken::new(),
        timeout: Duration::from_secs(60),
    }
}

fn summarizer(rig: &Rig) -> HelikonSummarizer {
    HelikonSummarizer::new(rig.db.clone(), rig.models.clone())
}

/// Run one summary call and return its end and the requests that it sent.
async fn summarize_once(rig: &Rig, spec: SummarySpec) -> (SummaryEnd, Vec<Recorded>) {
    let before = rig.fake.requests().len();
    let end = summarizer(rig).summarize(spec).await;
    (end, rig.fake.requests().split_off(before))
}

/// Run one turn of the agent over the stored history and return its (only new) request.
async fn run_once(rig: &Rig, agent: AgentDefinition) -> Recorded {
    let before = rig.fake.requests().len();
    let workspace = Arc::new(Mutex::new(MemoryWorkspace::new(Arc::new(PgMemoryStore::new(rig.db.clone())), fresh_scope(), MemoryCaps::default())));
    let spec = RunSpec {
        defer: std::sync::Arc::new(paigasus_agent_host::adapters::approvals::gate::RunDeferGate::none()),
        resume: None,
        sandbox: None,
        outbox: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
        timers: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
        agent,
        run: support::permissions::any_run(),
        principal: support::permissions::any_principal(),
        calls: CallCounter::default(),
        thread: ThreadId::from_uuid(rig.fx.thread),
        fresh_thread: false,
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
    };
    let out = HelikonAgentRunner::new(rig.db.clone(), rig.models.clone(), support::permissions::test_policy()).run(spec).await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let requests = rig.fake.requests();
    assert_eq!(requests.len(), before + 1, "one request for each run");
    requests.last().expect("a request").clone()
}

fn count(raw: &[u8], needle: &str) -> usize {
    String::from_utf8_lossy(raw).matches(needle).count()
}

fn messages(body: &Value) -> &Vec<Value> {
    body["messages"].as_array().expect("messages")
}

fn blocks(message: &Value) -> &Vec<Value> {
    message["content"].as_array().expect("the content of a message is a block list")
}

/// The span of the text block that holds `text`, in the messages of a request body.
fn block_span(raw: &[u8], text: &str) -> Span {
    message_spans(raw)
        .into_iter()
        .flat_map(|m| items(raw, member_span(raw, m, "content")))
        .find(|b| serde_json::from_slice::<Value>(&raw[b.clone()]).expect("a block")["text"] == text)
        .unwrap_or_else(|| panic!("no block holds {text:?}: {}", String::from_utf8_lossy(raw)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_request_is_the_history_up_to_the_cut_then_the_request() {
    let rig = rig_or_skip!(vec![Reply::Sse(text_sse("the summary"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    store(&rig, &run_of("b-user", "b-tail")).await;
    let cut = last_sequence(&rig).await;
    store(&rig, &run_of("c-user", "c-tail")).await;
    assert!(last_sequence(&rig).await > cut, "positive control: run C is stored");

    let (end, requests) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, RUN_MAX_TOKENS)).await;
    assert_eq!(end, SummaryEnd::Done { text: "the summary".to_owned() });
    assert_eq!(requests.len(), 1);
    let body = &requests[0].body;
    let all = messages(body);
    let texts: Vec<&str> = all.iter().flat_map(|m| blocks(m).iter().map(|b| b["text"].as_str().expect("a text block"))).collect();
    assert_eq!(texts, ["a-user", "a-tail", "b-user", "b-tail", SUMMARY_REQUEST], "{body}");
    let last = all.last().expect("a message");
    assert_eq!(last["role"], "user", "the summary request is a user item: {body}");
    // AG1: the system role holds only the instructions.
    let system = body["system"].as_array().expect("the system field is a block list");
    assert_eq!(system.len(), 1, "{body}");
    assert_eq!(system[0]["text"], INSTRUCTIONS, "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_request_reads_the_cache_entry_of_the_cut() {
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned()), Reply::Sse(text_sse("the summary"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    store(&rig, &run_of("b-user", "b-tail")).await;
    let cut = last_sequence(&rig).await;
    // Run C: its request holds A and B, then the user turn of C.
    let run = run_once(&rig, definition_with(PromptCache::FiveMinutes, &TIMER_RUN_TOOLS)).await;
    store(&rig, &run_of("c-user", "c-tail")).await;

    let spec = summary_spec_of(&rig, definition_with(PromptCache::FiveMinutes, &TIMER_RUN_TOOLS), cut, RUN_MAX_TOKENS);
    let (end, requests) = summarize_once(&rig, spec).await;
    assert_eq!(end, SummaryEnd::Done { text: "the summary".to_owned() });
    let summary = &requests[0];

    // The raw bytes, with the markers: both requests put `after_message` at the end of B. The
    // prefix ends with the block that carries the marker, the last text block of B.
    // R11a: the key order of the envelope, message and block objects is the provider's. The test
    // must not depend on it, so it finds each span by reading the JSON bytes, not by a substring.
    let block_end = block_span(&run.raw, "b-tail").end;
    let prefix = &run.raw[..block_end];
    assert!(prefix.len() > message_spans(&run.raw)[0].start + 80, "positive control: the prefix holds the four messages of A and B");
    assert!(
        summary.raw.starts_with(prefix),
        "the bytes up to the marker of B differ:\n{}\n{}",
        String::from_utf8_lossy(&run.raw),
        String::from_utf8_lossy(&summary.raw)
    );
    assert_eq!(count(prefix, "cache_control"), 1, "the marker of B is the only marker of the prefix");

    // The model, the system block and the tools are the same bytes too.
    assert_eq!(
        other_members(&run.raw, &["messages"]),
        other_members(&summary.raw, &["messages"]),
        "the model, system and tools bytes differ"
    );
    let names: Vec<&str> = run.body["tools"].as_array().expect("tools").iter().map(|t| t["name"].as_str().expect("a tool name")).collect();
    assert_eq!(names, TIMER_RUN_TOOLS, "positive control: the run has the memory tool and the four timer tools");
    assert_eq!(run.body["tools"], summary.body["tools"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_uses_max_tokens_and_the_agent_ttl() {
    let rig = rig_or_skip!(vec![Reply::Sse(text_sse("the summary"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, requests) = summarize_once(&rig, summary_spec(&rig, PromptCache::OneHour, cut, 777)).await;
    assert_eq!(end, SummaryEnd::Done { text: "the summary".to_owned() });
    let request = &requests[0];
    assert_eq!(request.body["max_tokens"], 777, "{}", request.body);
    let markers = count(&request.raw, "cache_control");
    assert_eq!(markers, 3, "the system block, the end of the history and the last message");
    assert_eq!(count(&request.raw, r#""ttl":"1h""#), markers, "every marker has the ttl of the agent: {}", request.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_calls_in_the_summary_output_are_ignored() {
    let reply = text_then_tool_use_sse("S", "toolu_x", "memory", &serde_json::json!({"command": "view", "path": "/memories"}));
    let rig = rig_or_skip!(vec![Reply::Sse(reply)]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, requests) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert_eq!(end, SummaryEnd::Done { text: "S".to_owned() });
    assert_eq!(requests.len(), 1, "the tool call is not run, so there is no second request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_length_finish_is_done_with_the_text_as_it_is() {
    let rig = rig_or_skip!(vec![Reply::Sse(with_stop_reason(&text_sse("a cut summ"), "max_tokens"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, _) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert_eq!(end, SummaryEnd::Done { text: "a cut summ".to_owned() });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_stop_at_the_context_window_is_context_exceeded() {
    // 1000 uncached, 150000 cache-read and 39000 cache-write input tokens: 190000 with the output.
    let reply = with_usage(&with_stop_reason(&text_sse("a cut summ"), "model_context_window_exceeded"), 1000, 150_000, 39_000, 10_000);
    let rig = rig_or_skip!(vec![Reply::Sse(reply)]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, _) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert_eq!(end, SummaryEnd::ContextExceeded);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_without_a_finish_is_failed() {
    let rig = rig_or_skip!(vec![Reply::Sse(text_sse_without_stop("half a summ"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, _) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert!(matches!(end, SummaryEnd::Failed { .. }), "{end:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_error_is_failed() {
    let rig = rig_or_skip!(vec![Reply::Error {
        status: 500,
        body: support::fake_gateway::error_body("api_error", "boom"),
        retry_after: None,
    }]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, _) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert!(matches!(end, SummaryEnd::Failed { .. }), "{end:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_length_in_the_summary_is_context_exceeded() {
    let rig = rig_or_skip!(vec![Reply::Error {
        status: 400,
        body: PROMPT_TOO_LONG.to_owned(),
        retry_after: None,
    }]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let (end, requests) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert_eq!(end, SummaryEnd::ContextExceeded);
    assert_eq!(requests.len(), 1, "a deterministic error is not retried");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_call_is_cancelled() {
    let rig = rig_or_skip!(vec![Reply::Stall(text_sse("the summary"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let spec = summary_spec(&rig, PromptCache::FiveMinutes, cut, 500);
    let cancel = spec.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
    });
    let (end, _) = summarize_once(&rig, spec).await;
    assert_eq!(end, SummaryEnd::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_over_the_timeout_is_failed() {
    let rig = rig_or_skip!(vec![Reply::Stall(text_sse("the summary"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let mut spec = summary_spec(&rig, PromptCache::FiveMinutes, cut, 500);
    spec.timeout = Duration::from_millis(300);
    let (end, _) = summarize_once(&rig, spec).await;
    match end {
        SummaryEnd::Failed { error } => assert!(error.contains("timed out"), "{error}"),
        other => panic!("expected a failed summary, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_request_carries_thinking() {
    // A31 is open: the model has no `ExtendedThinking` (see `gateway_model.rs`).
    let rig = rig_or_skip!(vec![Reply::Sse(TEXT_STREAM.to_owned()), Reply::Sse(text_sse("the summary"))]);
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;
    let run = run_once(&rig, definition(PromptCache::FiveMinutes)).await;
    let (end, requests) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, 500)).await;
    assert!(matches!(end, SummaryEnd::Done { .. }), "{end:?}");
    for request in [&run, &requests[0]] {
        assert!(request.body.get("thinking").is_none(), "{}", request.body);
        for value in request.headers.get_all("anthropic-beta") {
            let value = value.to_str().expect("a header text");
            assert!(!value.contains("thinking-binding-controls"), "{value}");
        }
    }
}

/// SMA-1033: the summary call uses the same model object as a run, so it has `store: false` too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_responses_summary_has_store_false() {
    let Some(rig) = rig_with(responses_model("claude"), vec![Reply::Sse(RESPONSES_TEXT.to_owned())]).await else {
        eprintln!("skipping summary_pg: Docker unavailable");
        return;
    };
    store(&rig, &run_of("a-user", "a-tail")).await;
    let cut = last_sequence(&rig).await;

    let (end, requests) = summarize_once(&rig, summary_spec(&rig, PromptCache::FiveMinutes, cut, RUN_MAX_TOKENS)).await;

    assert_eq!(
        end,
        SummaryEnd::Done {
            text: "Hello, nice to meet you!".to_owned()
        }
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/responses");
    assert_eq!(requests[0].body["store"], false, "{}", requests[0].body);
    assert!(requests[0].body.to_string().contains(SUMMARY_REQUEST), "{}", requests[0].body);
}
