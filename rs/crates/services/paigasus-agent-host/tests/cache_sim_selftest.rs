// SPDX-License-Identifier: Apache-2.0

//! The self-tests of the prompt cache simulator (`tests/support/cache_sim.rs`). They need no
//! Postgres. Each test sends hand-made request bodies to the simulator, and the last one that
//! reads a usage sends them through the real Helikon Anthropic provider.

mod support;

use std::sync::Arc;
use std::time::Duration;

use futures::{FutureExt, StreamExt};
use paigasus_agent_host_core::compaction::{FLUSH_REQUEST, SUMMARY_REQUEST};
use paigasus_helikon::core::{CancellationToken, ContentPart, Item, Model, ModelEvent, ModelRequest};
use paigasus_helikon_providers_anthropic::{AnthropicModel, CacheStrategy};
use serde_json::{Value, json};
use support::cache_sim::{BlockKind, CacheSim, CacheSimConfig, CallKind, CallRecord, Script, SimReply, lookback_reach, min_cacheable_tokens_for, raw_tokens, weighted_cost};

const MODEL: &str = "claude-sonnet-5-5";

fn script() -> Script {
    Arc::new(|_| async { SimReply::Text("ok".to_owned()) }.boxed())
}

async fn sim_with(min: Option<u64>) -> CacheSim {
    // reqwest 0.13 panics when it builds a `Client` with no installed CryptoProvider (SMA-809).
    #[allow(deprecated)] // rustls 0.23.48 deprecates the ring provider; no PQ-capable ring provider exists
    let _ = rustls::crypto::ring::default_provider().install_default();
    CacheSim::start(
        CacheSimConfig {
            min_cacheable_tokens: min,
            ..CacheSimConfig::default()
        },
        script(),
    )
    .await
}

/// A simulator with the minimum of the model table.
async fn sim() -> CacheSim {
    sim_with(None).await
}

/// `n` characters of text. `tag` makes two texts differ.
fn filler(n: usize, tag: &str) -> String {
    let mut text = String::from(tag);
    while text.len() < n {
        text.push('x');
    }
    text
}

/// A text block with no marker (`None`), or with the marker of `ttl` (`"5m"` or `"1h"`).
fn block(text: &str, marker: Option<&str>) -> Value {
    match marker {
        None => json!({"type": "text", "text": text}),
        Some("5m") => json!({"type": "text", "text": text, "cache_control": {"type": "ephemeral"}}),
        Some(ttl) => json!({"type": "text", "text": text, "cache_control": {"type": "ephemeral", "ttl": ttl}}),
    }
}

fn message(role: &str, blocks: Vec<Value>) -> Value {
    json!({"role": role, "content": blocks})
}

fn body_for(model: &str, system: Vec<Value>, messages: Vec<Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({"model": model, "max_tokens": 100, "stream": true, "system": system, "messages": messages})).expect("a body")
}

fn body(system: Vec<Value>, messages: Vec<Value>) -> Vec<u8> {
    body_for(MODEL, system, messages)
}

async fn post(sim: &CacheSim, body: Vec<u8>) -> String {
    let resp = reqwest::Client::new().post(format!("http://{}/v1/messages", sim.addr)).body(body).send().await.expect("post");
    assert!(resp.status().is_success(), "status {}", resp.status());
    resp.text().await.expect("text")
}

/// Send `body` and return the record of that call.
async fn call(sim: &CacheSim, body: Vec<u8>) -> CallRecord {
    post(sim, body).await;
    sim.calls().pop().expect("a record")
}

/// The usual body: a marked system block of about 750 tokens and a marked user block of the same size.
fn two_blocks(system_tag: &str, user_tag: &str) -> Vec<u8> {
    body(
        vec![block(&filler(3000, system_tag), Some("5m"))],
        vec![message("user", vec![block(&filler(3000, user_tag), Some("5m"))])],
    )
}

#[tokio::test]
async fn an_identical_second_request_reads_the_whole_prefix() {
    let sim = sim().await;
    let first = call(&sim, two_blocks("s", "u")).await;
    assert_eq!(first.cache_read, 0);
    assert!(first.cache_write > 1000, "{first:?}");
    assert_eq!(first.input, first.cache_write, "the last block holds the marker, so the whole prompt is written");
    let second = call(&sim, two_blocks("s", "u")).await;
    assert_eq!(second.cache_read, first.cache_write);
    assert_eq!(second.cache_write, 0);
    assert_eq!(second.input, first.input);
    assert_eq!(second.kind, CallKind::Run);
}

#[tokio::test]
async fn an_error_reply_stores_no_entry() {
    #[allow(deprecated)] // rustls 0.23.48 deprecates the ring provider; no PQ-capable ring provider exists
    let _ = rustls::crypto::ring::default_provider().install_default();
    // The first reply is an error. Every later reply is a text.
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let script: Script = Arc::new(move |_| {
        let first = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        async move {
            if first {
                SimReply::Error {
                    status: 529,
                    body: "{\"type\":\"error\"}".to_owned(),
                }
            } else {
                SimReply::Text("ok".to_owned())
            }
        }
        .boxed()
    });
    let sim = CacheSim::start(CacheSimConfig::default(), script).await;
    let resp = reqwest::Client::new()
        .post(format!("http://{}/v1/messages", sim.addr))
        .body(two_blocks("s", "u"))
        .send()
        .await
        .expect("post");
    assert_eq!(resp.status().as_u16(), 529);
    let failed = sim.calls().pop().expect("a record");
    assert!(failed.cache_write > 1000, "the failed call reports a write: {failed:?}");
    // The retry of the same prefix gets no read: the error stored nothing.
    let retry = call(&sim, two_blocks("s", "u")).await;
    assert_eq!(retry.cache_read, 0, "{retry:?}");
    assert_eq!(retry.cache_write, failed.cache_write);
    // A success stores the entry, so the next call reads it.
    let third = call(&sim, two_blocks("s", "u")).await;
    assert_eq!(third.cache_read, retry.cache_write);
}

#[tokio::test]
async fn a_prefix_below_the_minimum_is_never_stored() {
    let sim = sim().await;
    // About 400 tokens against the minimum of 512 tokens of `claude-sonnet-5-5`.
    let small = || body(vec![block(&filler(1600, "s"), Some("5m"))], vec![message("user", vec![block("hi", None)])]);
    let first = call(&sim, small()).await;
    assert!(first.input < 512, "{first:?}");
    assert_eq!((first.cache_read, first.cache_write), (0, 0));
    let second = call(&sim, small()).await;
    assert_eq!((second.cache_read, second.cache_write), (0, 0));
}

#[tokio::test]
async fn the_minimum_is_a_parameter() {
    let sim = sim_with(Some(100)).await;
    let small = || body(vec![block(&filler(1600, "s"), Some("5m"))], vec![message("user", vec![block("hi", None)])]);
    let first = call(&sim, small()).await;
    assert!(first.cache_write > 100, "{first:?}");
    let second = call(&sim, small()).await;
    assert_eq!(second.cache_read, first.cache_write);
}

#[test]
fn the_minimum_follows_the_model_table() {
    // One model of each size of the table in the Helikon cache notes (SMA-882).
    assert_eq!(min_cacheable_tokens_for("claude-sonnet-5-5"), Some(512));
    assert_eq!(min_cacheable_tokens_for("claude-haiku-5-5"), Some(512));
    assert_eq!(min_cacheable_tokens_for("claude-sonnet-5"), Some(1024));
    assert_eq!(min_cacheable_tokens_for("claude-opus-4-8"), Some(1024));
    assert_eq!(min_cacheable_tokens_for("claude-opus-4-7"), Some(2048));
    assert_eq!(min_cacheable_tokens_for("claude-mythos-preview"), Some(2048));
    assert_eq!(min_cacheable_tokens_for("claude-haiku-4-5"), Some(4096));
    assert_eq!(min_cacheable_tokens_for("claude-opus-4-6"), Some(4096));
    // A dated id is the id of its version.
    assert_eq!(min_cacheable_tokens_for("claude-sonnet-4-5-20250929"), Some(1024));
    assert_eq!(min_cacheable_tokens_for("claude-haiku-4-5-20251001"), Some(4096));
    // A model that is not in the table has no answer.
    assert_eq!(min_cacheable_tokens_for("claude-unknown-9"), None);
}

#[tokio::test]
async fn the_model_of_the_request_selects_the_minimum() {
    let sim = sim().await;
    // About 750 tokens: above 512 (Sonnet 5.5), below 1024 (Sonnet 5) and 4096 (Haiku 4.5).
    let with = |model: &str| body_for(model, vec![block(&filler(3000, "s"), Some("5m"))], vec![message("user", vec![block("hi", None)])]);
    assert!(call(&sim, with("claude-sonnet-5-5")).await.cache_write > 0);
    assert_eq!(call(&sim, with("claude-sonnet-5")).await.cache_write, 0);
    assert_eq!(call(&sim, with("claude-haiku-4-5")).await.cache_write, 0);
}

#[tokio::test]
async fn a_model_that_is_not_in_the_table_is_refused() {
    let sim = sim().await;
    let resp = reqwest::Client::new()
        .post(format!("http://{}/v1/messages", sim.addr))
        .body(body_for("claude-unknown-9", vec![block("a", Some("5m"))], vec![]))
        .send()
        .await
        .expect("post");
    assert_eq!(resp.status().as_u16(), 400);
    assert!(resp.text().await.expect("text").contains("claude-unknown-9"));
}

#[tokio::test]
async fn a_changed_block_breaks_the_read_after_it() {
    let sim = sim().await;
    let first = call(&sim, two_blocks("s", "u")).await;
    // The system block is the same. The user block changed.
    let second = call(&sim, two_blocks("s", "v")).await;
    assert!(second.cache_read > 0 && second.cache_read < first.cache_write, "{second:?}");
    assert_eq!(second.cache_read + second.cache_write, second.input, "the new tail is written");
    // The system block changed: the whole prefix after it is new.
    let third = call(&sim, two_blocks("t", "u")).await;
    assert_eq!(third.cache_read, 0);
    assert_eq!(third.cache_write, third.input);
}

#[tokio::test]
async fn a_moved_marker_still_reads() {
    let sim = sim().await;
    let x = block(&filler(3000, "x"), Some("5m"));
    let first = call(&sim, body(vec![], vec![message("user", vec![x])])).await;
    assert!(first.cache_write > 0);
    // The next request has the old breakpoint block without its marker, and a new one later.
    let second = call(
        &sim,
        body(
            vec![],
            vec![
                message("user", vec![block(&filler(3000, "x"), None)]),
                message("assistant", vec![block("answer", None)]),
                message("user", vec![block("next", Some("5m"))]),
            ],
        ),
    )
    .await;
    assert_eq!(second.cache_read, first.cache_write);
    assert!(second.cache_write > 0 && second.cache_write < 60, "only the new tail is written: {}", second.cache_write);
}

/// The first request stores block `B` (a marker on it). The second has `B` without a marker, `n`
/// small blocks and a marker on the last one.
async fn read_after_new_blocks(sim: &CacheSim, tag: &str, n: usize, kind: &str) -> (CallRecord, CallRecord) {
    let big = filler(3000, tag);
    let first = call(sim, body(vec![], vec![message("user", vec![block(&big, Some("5m"))])])).await;
    let mut blocks = vec![block(&big, None)];
    for i in 0..n {
        blocks.push(match kind {
            "tool_use" => json!({"type": "tool_use", "id": format!("toolu_{i}"), "name": "t", "input": {}}),
            "tool_result" => json!({"type": "tool_result", "tool_use_id": format!("toolu_{i}"), "content": "r"}),
            _ => block(&format!("f{i}"), None),
        });
    }
    // The marker goes on the last block.
    let last = blocks.last_mut().expect("a block");
    last["cache_control"] = json!({"type": "ephemeral"});
    let second = call(sim, body(vec![], vec![message("user", blocks)])).await;
    (first, second)
}

#[tokio::test]
async fn the_lookback_is_twenty_positions() {
    let sim = sim().await;
    // The marked block is position 1, so the old breakpoint is position n + 1.
    let (first, second) = read_after_new_blocks(&sim, "a", 19, "text").await;
    assert_eq!(second.cache_read, first.cache_write, "19 new blocks: the old breakpoint is position 20");
    let (_, second) = read_after_new_blocks(&sim, "b", 20, "text").await;
    assert_eq!(second.cache_read, 0, "20 new blocks: position 21");
    let (_, second) = read_after_new_blocks(&sim, "c", 21, "text").await;
    assert_eq!(second.cache_read, 0, "21 new blocks");
}

#[tokio::test]
async fn a_run_of_tool_blocks_is_one_position() {
    let sim = sim().await;
    let (first, second) = read_after_new_blocks(&sim, "a", 30, "tool_use").await;
    assert_eq!(second.cache_read, first.cache_write, "30 tool_use blocks are one position");
    let (first, second) = read_after_new_blocks(&sim, "b", 30, "tool_result").await;
    assert_eq!(second.cache_read, first.cache_write, "30 tool_result blocks are one position");
}

#[test]
fn the_lookback_counts_positions_by_run() {
    use BlockKind::{Plain, ToolResult, ToolUse};
    let at = |kinds: &[BlockKind], marker: usize| lookback_reach(kinds, marker, 20);
    // 25 plain blocks: the breakpoint is position 1, so the earliest block is 19 before it.
    let plain = vec![Plain; 25];
    assert_eq!(at(&plain, 24), 5);
    // A short list reaches its start.
    assert_eq!(at(&plain[..3], 2), 0);
    // A run of tool_use blocks is one position.
    let mut kinds = vec![Plain; 3];
    kinds.extend(vec![ToolUse; 30]);
    kinds.push(Plain);
    assert_eq!(at(&kinds, 33), 0, "1 for the last block, 1 for the run, 3 for the plain blocks");
    // A run of tool_result blocks is one position.
    let mut kinds = vec![Plain; 30];
    kinds.extend(vec![ToolResult; 30]);
    assert_eq!(at(&kinds, 59), 30 - 19, "the run is position 1, so 19 plain blocks are in reach");
    // A tool_use run and a tool_result run next to each other are two positions.
    let mut kinds = vec![Plain; 30];
    kinds.extend(vec![ToolUse; 5]);
    kinds.extend(vec![ToolResult; 5]);
    assert_eq!(at(&kinds, 39), 30 - 18, "the two runs are positions 1 and 2, so 18 plain blocks are in reach");
}

#[tokio::test]
async fn an_entry_expires_after_its_ttl() {
    let sim = sim().await;
    let five = |tag: &str| body(vec![block(&filler(3000, tag), Some("5m"))], vec![message("user", vec![block("hi", None)])]);
    let one = |tag: &str| body(vec![block(&filler(3000, tag), Some("1h"))], vec![message("user", vec![block("hi", None)])]);
    let a = call(&sim, five("a")).await;
    let b = call(&sim, one("b")).await;
    sim.advance(Duration::from_secs(301));
    let a2 = call(&sim, five("a")).await;
    assert_eq!(a2.cache_read, 0, "the five minute entry expired");
    assert_eq!(a2.cache_write, a.cache_write);
    let b2 = call(&sim, one("b")).await;
    assert_eq!(b2.cache_read, b.cache_write, "the one hour entry survives 301 s");
    sim.advance(Duration::from_secs(3600));
    let b3 = call(&sim, one("b")).await;
    assert_eq!(b3.cache_read, 0, "the one hour entry expired too");
}

#[tokio::test]
async fn a_hit_refreshes_the_ttl() {
    let sim = sim().await;
    let req = || body(vec![block(&filler(3000, "a"), Some("5m"))], vec![message("user", vec![block("hi", None)])]);
    let first = call(&sim, req()).await;
    sim.advance(Duration::from_secs(200));
    assert_eq!(call(&sim, req()).await.cache_read, first.cache_write);
    sim.advance(Duration::from_secs(200));
    // 400 s after the write: it would have expired, but the hit at 200 s renewed it.
    assert_eq!(call(&sim, req()).await.cache_read, first.cache_write);
    sim.advance(Duration::from_secs(301));
    assert_eq!(call(&sim, req()).await.cache_read, 0);
}

#[tokio::test]
async fn the_call_kind_follows_the_last_user_message() {
    let sim = sim().await;
    let with = |text: &str| {
        body(
            vec![],
            vec![
                message("user", vec![block("hello", None)]),
                message("assistant", vec![block("a", None)]),
                message("user", vec![block(text, None)]),
            ],
        )
    };
    assert_eq!(call(&sim, with(FLUSH_REQUEST)).await.kind, CallKind::Flush);
    assert_eq!(call(&sim, with(SUMMARY_REQUEST)).await.kind, CallKind::Summary);
    assert_eq!(call(&sim, with("something else")).await.kind, CallKind::Run);
}

/// A user message that holds only `tool_result` blocks answers a tool call. The kind comes from
/// the user message before it, so the second call of a flush turn is still a `Flush`.
#[tokio::test]
async fn a_message_of_only_tool_results_does_not_set_the_call_kind() {
    let sim = sim().await;
    let tool_use = json!({"type": "tool_use", "id": "toolu_1", "name": "memory", "input": {"command": "view", "path": "/memories"}});
    let tool_result = json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"});
    let after_a_tool_call = |request: &str, last: Vec<Value>| {
        body(
            vec![],
            vec![
                message("user", vec![block("hello", None)]),
                message("assistant", vec![block("a", None)]),
                message("user", vec![block(request, None)]),
                message("assistant", vec![tool_use.clone()]),
                message("user", last),
            ],
        )
    };
    // The second call of a flush turn: the last user message holds only the tool result.
    let flush = call(&sim, after_a_tool_call(FLUSH_REQUEST, vec![tool_result.clone()])).await;
    assert_eq!(flush.kind, CallKind::Flush);
    // A summary request after a tool result, in the same user message: that message sets the kind.
    let summary = call(&sim, after_a_tool_call("something else", vec![tool_result.clone(), block(SUMMARY_REQUEST, None)])).await;
    assert_eq!(summary.kind, CallKind::Summary);
    // Control: only tool results after a run message give a `Run`.
    let run = call(&sim, after_a_tool_call("something else", vec![tool_result.clone()])).await;
    assert_eq!(run.kind, CallKind::Run);
}

#[tokio::test]
async fn the_reply_carries_the_usage_and_the_script_text() {
    let sim = CacheSim::start(
        CacheSimConfig::default(),
        Arc::new(|record: &CallRecord| {
            let seen = record.input;
            async move {
                SimReply::ToolUse {
                    id: "toolu_1".to_owned(),
                    name: "memory".to_owned(),
                    input: json!({"seen": seen}),
                }
            }
            .boxed()
        }),
    )
    .await;
    #[allow(deprecated)] // rustls 0.23.48 deprecates the ring provider; no PQ-capable ring provider exists
    let _ = rustls::crypto::ring::default_provider().install_default();
    let text = post(&sim, two_blocks("s", "u")).await;
    let record = sim.calls().pop().expect("a record");
    assert!(text.contains("\"name\":\"memory\""), "{text}");
    assert!(text.contains(&format!("\"cache_creation_input_tokens\":{}", record.cache_write)), "{text}");
    assert!(text.contains("\"cache_read_input_tokens\":0"), "{text}");
    assert!(record.output > 0);
    assert!(record.raw.starts_with(b"{"));
    assert_eq!(record.body["model"], MODEL);
}

#[tokio::test]
async fn the_usage_reaches_helikon_as_one_input_sum() {
    let sim = sim().await;
    #[allow(deprecated)] // rustls 0.23.48 deprecates the ring provider; no PQ-capable ring provider exists
    let _ = rustls::crypto::ring::default_provider().install_default();
    let model = AnthropicModel::messages(MODEL)
        .base_url(format!("http://{}", sim.addr))
        .api_key("sk-test")
        .cache_strategy(CacheStrategy::System)
        .build()
        .expect("a model");
    let request = || {
        let mut request = ModelRequest::new();
        request.messages = vec![
            Item::System {
                content: vec![ContentPart::Text { text: filler(3000, "s") }],
            },
            Item::UserMessage {
                content: vec![ContentPart::Text { text: "hi".to_owned() }],
            },
        ];
        request
    };
    let mut seen = Vec::new();
    for _ in 0..2 {
        let mut stream = model.invoke(request(), CancellationToken::new()).await.expect("invoke");
        let mut usage = None;
        while let Some(event) = stream.next().await {
            if let ModelEvent::Usage {
                input_tokens,
                cached_input_tokens,
                cache_creation_input_tokens,
                ..
            } = event.expect("an event")
            {
                usage = Some((input_tokens, cached_input_tokens, cache_creation_input_tokens));
            }
        }
        seen.push(usage.expect("a usage event"));
    }
    let calls = sim.calls();
    assert_eq!(calls.len(), 2);
    for (call, (input, read, write)) in calls.iter().zip(seen) {
        let uncached = call.input - call.cache_read - call.cache_write;
        assert_eq!(u64::from(input), uncached + call.cache_read + call.cache_write, "{call:?}");
        assert_eq!(u64::from(read.unwrap_or(0)), call.cache_read);
        assert_eq!(u64::from(write.unwrap_or(0)), call.cache_write);
    }
    assert_eq!(calls[0].cache_read, 0);
    assert!(calls[0].cache_write > 500);
    assert_eq!(calls[1].cache_read, calls[0].cache_write, "the same system block is read");
}

#[test]
fn weighted_cost_uses_the_spec_ratios() {
    let record = CallRecord {
        kind: CallKind::Run,
        raw: Vec::new(),
        body: Value::Null,
        at: Duration::ZERO,
        input: 100 + 40 + 1000,
        cache_read: 1000,
        cache_write: 40,
        output: 10,
    };
    // 100 uncached x 1 + 40 written x 1.25 + 1000 read x 0.1 + 10 output x 5.
    assert!((weighted_cost(&record) - 300.0).abs() < 1e-9, "{}", weighted_cost(&record));
    assert_eq!(raw_tokens(&record), 1150);
}
