// SPDX-License-Identifier: Apache-2.0

//! A simulator of the Anthropic prompt cache, in the form of a fake `POST /v1/messages` endpoint
//! (SMA-884, Task 11). The soak test sends its model calls to it and reads the token counts that
//! it reports.
//!
//! **The figures are a model of the documented rules. They are not a measurement.** The rules
//! come from the Helikon cache notes (`docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md`
//! in `paigasus-helikon`): N1 (the prefix order is tools, system, messages, and a moved marker is
//! not part of the prefix), N2 (the TTL of a marker), N4 (`input_tokens` is the uncached rest) and
//! N5 (the lookback is 20 positions; a run of `tool_use` blocks, and a run of `tool_result`
//! blocks, is one position), and the table of the minimum cacheable prefix for each model. A
//! token is a quarter of a character. The real tokenizer, the real eviction and the real
//! placement of the cache are not modelled.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::convert::Infallible;
use std::hash::{Hash, Hasher};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use futures::future::BoxFuture;
use paigasus_agent_host_core::compaction::{FLUSH_REQUEST, SUMMARY_REQUEST};
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use super::fake_gateway::{frames, render, text_sse, tool_use_sse};
use super::wire::without_cache_control;

/// The settings of the simulator.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone)]
pub struct CacheSimConfig {
    /// A fixed minimum of the cacheable prefix in tokens. `None` uses the table of the model of
    /// each request ([`min_cacheable_tokens_for`]).
    pub min_cacheable_tokens: Option<u64>,
    /// The most positions that a breakpoint looks back, the breakpoint itself included (N5).
    pub lookback_positions: usize,
    pub ttl_five_minutes: Duration,
    pub ttl_one_hour: Duration,
}

impl Default for CacheSimConfig {
    fn default() -> Self {
        Self {
            min_cacheable_tokens: None,
            lookback_positions: 20,
            ttl_five_minutes: Duration::from_secs(300),
            ttl_one_hour: Duration::from_secs(3600),
        }
    }
}

/// The minimum cacheable prefix of a model in tokens (live prompt caching page, 2026-11-30). A
/// dated id (`-YYYYMMDD`) is the id of its version. `None` for a model that is not in the table.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn min_cacheable_tokens_for(model: &str) -> Option<u64> {
    let id = match model.rsplit_once('-') {
        Some((head, tail)) if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => model,
    };
    let id = id.strip_prefix("claude-")?;
    match id {
        "fable-5" | "fable-5-1" | "fable-5-2" | "mythos-5" | "mythos-5-1" | "mythos-5-2" | "opus-5" | "opus-5-5" | "sonnet-5-5" | "haiku-5-5" => Some(512),
        "opus-4-8" | "sonnet-5" | "sonnet-4-6" | "sonnet-4-5" | "opus-4-1" | "opus-4" | "sonnet-4" => Some(1024),
        "opus-4-7" | "mythos-preview" => Some(2048),
        "opus-4-6" | "opus-4-5" | "haiku-4-5" => Some(4096),
        _ => None,
    }
}

/// What a call is for.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallKind {
    Run,
    Flush,
    Summary,
}

/// One call, with the token counts that the simulator reported for it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone)]
pub struct CallRecord {
    pub kind: CallKind,
    /// The request body as it came in, byte for byte.
    pub raw: Vec<u8>,
    pub body: Value,
    /// The simulated time of the call.
    pub at: Duration,
    /// The tokens of the whole request.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
}

/// The reply of the script.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub enum SimReply {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// An HTTP error with `body` as its JSON body. The call is recorded, and the output is 0.
    Error {
        status: u16,
        body: String,
    },
}

/// Decides the reply of a call. It sees the record with `output` still 0.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub type Script = Arc<dyn Fn(&CallRecord) -> BoxFuture<'static, SimReply> + Send + Sync>;

/// The kind of a block for the lookback count.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Plain,
    ToolUse,
    ToolResult,
}

/// The index of the earliest block that a breakpoint at `marker` reaches. The breakpoint is the
/// first position. A run of consecutive `tool_use` blocks is one position, and so is a run of
/// consecutive `tool_result` blocks (N5). Each other block is one position.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn lookback_reach(kinds: &[BlockKind], marker: usize, max_positions: usize) -> usize {
    let mut positions = 1;
    let mut reach = marker;
    while reach > 0 {
        let (here, next) = (kinds[reach - 1], kinds[reach]);
        let same_run = here == next && here != BlockKind::Plain;
        if !same_run {
            if positions >= max_positions {
                break;
            }
            positions += 1;
        }
        reach -= 1;
    }
    reach
}

struct Block {
    text: String,
    kind: BlockKind,
    /// The TTL of the marker on this block.
    marker: Option<Duration>,
}

struct Entry {
    expires: Duration,
    ttl: Duration,
}

struct Inner {
    cfg: CacheSimConfig,
    script: Script,
    state: Mutex<SimState>,
}

#[derive(Default)]
struct SimState {
    now: Duration,
    store: HashMap<u64, Entry>,
    calls: Vec<CallRecord>,
}

/// The simulator. It serves `POST /v1/messages`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct CacheSim {
    pub addr: SocketAddr,
    inner: Arc<Inner>,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl CacheSim {
    pub async fn start(cfg: CacheSimConfig, script: Script) -> Self {
        let inner = Arc::new(Inner { cfg, script, state: Mutex::default() });
        let app = Router::new().route("/v1/messages", post(messages)).with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind the cache simulator");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve the cache simulator") });
        Self { addr, inner }
    }

    /// Move the simulated clock forward.
    pub fn advance(&self, by: Duration) {
        self.lock().now += by;
    }

    pub fn calls(&self) -> Vec<CallRecord> {
        self.lock().calls.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SimState> {
        self.inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `uncached x 1 + cache_write x 1.25 + cache_read x 0.1 + output x 5` (spec section 14.2). A test
/// measure, not a price.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[allow(clippy::cast_precision_loss, reason = "token counts of a test are far below 2^52")]
#[must_use]
pub fn weighted_cost(c: &CallRecord) -> f64 {
    let uncached = c.input.saturating_sub(c.cache_read).saturating_sub(c.cache_write);
    uncached as f64 + c.cache_write as f64 * 1.25 + c.cache_read as f64 * 0.1 + c.output as f64 * 5.0
}

/// `input + output`: what the gateway charges.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn raw_tokens(c: &CallRecord) -> u64 {
    c.input + c.output
}

#[derive(Deserialize)]
struct WireBody {
    model: String,
    #[serde(default)]
    tools: Vec<Box<RawValue>>,
    #[serde(default)]
    system: Option<Box<RawValue>>,
    #[serde(default)]
    messages: Vec<WireMessage>,
}

#[derive(Deserialize)]
struct WireMessage {
    role: String,
    content: Box<RawValue>,
}

/// The raw blocks of a field that is a block list or a string.
fn raw_blocks(raw: &RawValue) -> Vec<String> {
    if raw.get().trim_start().starts_with('[') {
        let list: Vec<Box<RawValue>> = serde_json::from_str(raw.get()).expect("a block list");
        list.iter().map(|b| b.get().to_owned()).collect()
    } else {
        vec![raw.get().to_owned()]
    }
}

fn make_block(label: &str, raw: &str, cfg: &CacheSimConfig) -> Block {
    let value: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    let kind = match value["type"].as_str() {
        Some("tool_use") => BlockKind::ToolUse,
        Some("tool_result") => BlockKind::ToolResult,
        _ => BlockKind::Plain,
    };
    let marker = value.get("cache_control").map(|c| if c["ttl"] == "1h" { cfg.ttl_one_hour } else { cfg.ttl_five_minutes });
    let bare = String::from_utf8(without_cache_control(raw.as_bytes())).expect("UTF-8");
    Block {
        text: format!("{label}:{bare}"),
        kind,
        marker,
    }
}

/// The blocks of a request in the order of N1: tools, system, messages.
fn blocks_of(body: &WireBody, cfg: &CacheSimConfig) -> Vec<Block> {
    let mut out = Vec::new();
    for tool in &body.tools {
        out.push(make_block("tool", tool.get(), cfg));
    }
    if let Some(system) = &body.system {
        for raw in raw_blocks(system) {
            out.push(make_block("system", &raw, cfg));
        }
    }
    for (i, message) in body.messages.iter().enumerate() {
        let label = format!("{}#{i}", message.role);
        for raw in raw_blocks(&message.content) {
            out.push(make_block(&label, &raw, cfg));
        }
    }
    out
}

/// Tokens of a text of `chars` characters: a quarter of a character, rounded up.
fn tokens(chars: usize) -> u64 {
    chars.div_ceil(4) as u64
}

struct Usage {
    input: u64,
    read: u64,
    write: u64,
    /// The entries that the request stores. The caller publishes them when the reply is not an error.
    pending: Vec<(u64, Entry)>,
}

/// Read the cache for one request, and find the entries that it writes. It renews the entries that
/// it reads. It does not store the new entries.
fn apply(blocks: &[Block], model: &str, min: u64, now: Duration, cfg: &CacheSimConfig, store: &mut HashMap<u64, Entry>) -> Usage {
    let mut hasher = DefaultHasher::new();
    model.hash(&mut hasher);
    let mut hashes = Vec::with_capacity(blocks.len());
    let mut prefix_tokens = Vec::with_capacity(blocks.len());
    let mut chars = 0usize;
    for (i, block) in blocks.iter().enumerate() {
        block.text.hash(&mut hasher);
        hashes.push(hasher.clone().finish());
        // The block texts are joined with one separator.
        chars += block.text.chars().count() + usize::from(i > 0);
        prefix_tokens.push(tokens(chars));
    }
    let kinds: Vec<BlockKind> = blocks.iter().map(|b| b.kind).collect();
    let markers: Vec<usize> = (0..blocks.len()).filter(|&i| blocks[i].marker.is_some()).collect();

    // Read: each breakpoint takes the longest stored prefix in its lookback, and renews it.
    let mut read = 0;
    for &m in &markers {
        let reach = lookback_reach(&kinds, m, cfg.lookback_positions);
        for j in (reach..=m).rev() {
            if let Some(entry) = store.get_mut(&hashes[j])
                && entry.expires > now
            {
                entry.expires = now + entry.ttl;
                read = read.max(prefix_tokens[j]);
                break;
            }
        }
    }

    // Write: each breakpoint over the minimum that is not stored (or expired) is stored.
    let mut last_eligible = 0;
    let mut pending = Vec::new();
    for &m in &markers {
        if prefix_tokens[m] < min {
            continue;
        }
        let ttl = blocks[m].marker.expect("a marker");
        if store.get(&hashes[m]).is_none_or(|e| e.expires <= now) {
            pending.push((hashes[m], Entry { expires: now + ttl, ttl }));
        }
        last_eligible = prefix_tokens[m];
    }
    Usage {
        input: prefix_tokens.last().copied().unwrap_or(0),
        read,
        write: last_eligible.saturating_sub(read),
        pending,
    }
}

/// True when every block of a message is a `tool_result`: the message only answers a tool call.
fn only_tool_results(message: &WireMessage) -> bool {
    let blocks = raw_blocks(&message.content);
    !blocks.is_empty() && blocks.iter().all(|b| serde_json::from_str::<Value>(b).is_ok_and(|v| v["type"] == "tool_result"))
}

/// The kind of a call, from the last user message that is not only tool results. So the second
/// call of a flush turn (after a `memory` tool call) is still a `Flush`.
fn kind_of(body: &WireBody) -> CallKind {
    let Some(last) = body.messages.iter().rev().find(|m| m.role == "user" && !only_tool_results(m)) else {
        return CallKind::Run;
    };
    let text = last.content.get();
    if text.contains(FLUSH_REQUEST) {
        CallKind::Flush
    } else if text.contains(SUMMARY_REQUEST) {
        CallKind::Summary
    } else {
        CallKind::Run
    }
}

fn bad_request(message: &str) -> Response {
    Response::builder().status(StatusCode::BAD_REQUEST).body(Body::from(message.to_owned())).expect("response")
}

async fn messages(State(inner): State<Arc<Inner>>, body: Bytes) -> Response {
    let wire: WireBody = match serde_json::from_slice(&body) {
        Ok(w) => w,
        Err(e) => return bad_request(&format!("the cache simulator cannot read the body: {e}")),
    };
    let Some(min) = inner.cfg.min_cacheable_tokens.or_else(|| min_cacheable_tokens_for(&wire.model)) else {
        return bad_request(&format!("the cache simulator has no minimum prefix for the model {}", wire.model));
    };
    let blocks = blocks_of(&wire, &inner.cfg);
    let (record, index, pending, now) = {
        let mut state = inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = state.now;
        let usage = apply(&blocks, &wire.model, min, now, &inner.cfg, &mut state.store);
        let record = CallRecord {
            kind: kind_of(&wire),
            raw: body.to_vec(),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            at: now,
            input: usage.input,
            cache_read: usage.read,
            cache_write: usage.write,
            output: 0,
        };
        state.calls.push(record.clone());
        (record, state.calls.len() - 1, usage.pending, now)
    };
    let reply = (inner.script)(&record).await;
    // An error reply stores no entry: a retry of the same prefix gets no read. The entries
    // carry the start time of the request.
    if !matches!(reply, SimReply::Error { .. }) {
        let mut state = inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (hash, entry) in pending {
            // An entry that another call stored meanwhile and that is still live stays.
            if state.store.get(&hash).is_none_or(|e| e.expires <= now) {
                state.store.insert(hash, entry);
            }
        }
    }
    let (sse, output) = match &reply {
        SimReply::Text(text) => (text_sse(text), tokens(text.chars().count())),
        SimReply::ToolUse { id, name, input } => (tool_use_sse(id, name, input), tokens(input.to_string().chars().count())),
        SimReply::Error { status, body } => {
            return Response::builder()
                .status(StatusCode::from_u16(*status).expect("an HTTP status"))
                .header("content-type", "application/json")
                .body(Body::from(body.clone()))
                .expect("response");
        }
    };
    inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).calls[index].output = output;
    let uncached = record.input.saturating_sub(record.cache_read).saturating_sub(record.cache_write);
    // Anthropic semantics: `input_tokens` is the uncached rest (N4).
    let mut all = frames(&sse);
    for (_, data) in &mut all {
        let usage = match data["type"].as_str() {
            Some("message_start") => data["message"]["usage"].as_object_mut(),
            Some("message_delta") => data["usage"].as_object_mut(),
            _ => None,
        };
        if let Some(usage) = usage {
            usage.remove("cache_creation");
            usage.insert("input_tokens".to_owned(), uncached.into());
            usage.insert("cache_read_input_tokens".to_owned(), record.cache_read.into());
            usage.insert("cache_creation_input_tokens".to_owned(), record.cache_write.into());
            if data["type"] == "message_delta" {
                data["usage"]["output_tokens"] = output.into();
            }
        }
    }
    let stream = futures::stream::once(async move { Ok::<_, Infallible>(Bytes::from(render(&all))) });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .expect("response")
}
