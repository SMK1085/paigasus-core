# Usage capture in the gateway (SMA-1122) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make one usage record for each model request, with tokens, prices, cost and result. Give it to a
port that never blocks and never fails.

**Architecture:** A `RequestMeter` holds the charge guard and a usage draft. The pipeline and the two
relays carry it where they carry the guard now. The draft makes the record in its `Drop`. `UsageFanout`
has a bounded queue and a worker for a `UsageBackend`. There is no store yet, so the switch is off, and a
backend in memory proves the path.

**Tech Stack:** Rust, tokio, axum, `metrics`, figment. No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, sections 1, 3, 4, 5
and 6, and "Tests", "Capture".

**Order:** Tasks 1 to 10 need no other sub-issue. **Task 11 starts only when SMA-1121 is on `main`.**
Rebase first. SMA-1121 and SMA-1124 also change literals in the gateway tests. The second one to merge
rebases. SMA-1123 is independent.

## Global Constraints

- Write only the key SMA-1122 in commit messages and in the pull request. Do not write the key of the
  parent issue. Linear closes a parent on the first pull request that names it.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: `feat(rs): …`, each line 100 characters or less, with the attribution trailer of your
  session. No `--no-verify`, no amend followed by reset.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Paths are relative to `rs/crates/services/paigasus-gateway/`, if a path does not start with `rs/` or
  `docs/`.
- **Out of scope:** the Postgres store and its metric `gateway_usage_store_up`, the read API, the
  capability `gateway.usage` in the descriptor, judge rows, "Ask for usage", the Langfuse export.
- **With usage off, nothing changes:** no byte, no charge, no log line, no parse. The rules of
  `ChargeGuard` do not change, and its existing tests stay as they are.
- No prompt, answer, tool argument, key, e-mail address or vendor text goes into a record or a log line.
  `UsageRecord` has a `Debug` that shows only `id`, `kind` and `outcome`.
- Names agree with `usage.proto` of SMA-1121: `UsageKind`, `UsageOutcome`, `UsageSource`, `CostStatus`
  and the field names of `UsageRecord`.
- The workspace has `warnings = "deny"`. Each task must compile with no unused item. A `pub` item of the
  library is not unused.
- Gates that this plan touches: `repo:observability-drift` (new metrics), the clippy and test tasks of
  the crate. Gates that must stay as they are: `repo:helm-render` (the chart does not deploy the
  gateway), `repo:input-liveness` (the new key is a service setting, not a gate input),
  `repo:error-code-single-site` (no new code), `contracts:breaking`, codegen drift, `repo:pyo3-stub-drift`.

## Parallel task map

| Wave | Tasks | Reason |
|---|---|---|
| 1 | 1 record and cost | No dependency |
| 2 | 2 chat split, 3 Responses split, 4 Anthropic split, 5 fan-out | All use Task 1. No shared file |
| 3 | 6 one split for each endpoint, and the meter | Uses 1 to 4 |
| 4 | 7 the relays carry the meter | Uses 6 |
| 5 | 8 the pipeline | Uses 7 |
| 6 | 9 end-to-end tests, 10 switch and shutdown | 9 uses 8. 10 uses 5 and 8 |
| 7 | 11 names and team | **Needs SMA-1121 on `main`** |
| 8 | 12 runbook and full check | Needs all |

## Review Focus

1. Usage on and `[limits]` off: the guard is `None`, and the record must still exist. Tasks 7 and 9.
2. A client that disconnects before the head, during a stream, and while an interception drains. Tasks 7
   and 9.
3. A queue that is full, and a backend that never answers. Task 5.
4. A cached number that is larger than the prompt number. Task 1.
5. A price of 0, and a missing price for a token kind that was not used. Task 1.
6. The charge of an existing request changes. It must not. Tasks 6 and 7.

---

### Task 1: The record, the ports and the cost

**Files:**
- Create: `src/domain/usage.rs`, `src/domain/usage_cost.rs`
- Modify: `src/domain/mod.rs`
- Test: in both files

**Interfaces:**
- Consumes: `Prices` and `Decimal` of `paigasus_iam_core::model_registry`.
- Produces, in `domain/usage.rs`:

```rust
pub enum UsageKind { Model, Judge }                                              // as_str: model, judge
pub enum UsageOutcome { Succeeded, UpstreamError, GatewayError, Cancelled, Refused } // snake_case as_str
pub enum UsageSource { Reported, Estimated, None }                               // reported, estimated, none
pub enum CostStatus { Priced, NoPrice, NoTokens }                                // priced, no_price, no_tokens

/// Four numbers that do not overlap. `None`: the vendor did not report the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenCounts { pub input: Option<u64>, pub output: Option<u64>, pub cache_read: Option<u64>, pub cache_write: Option<u64> }
impl TokenCounts {
    /// OpenAI counts the cached tokens inside the prompt: input = prompt - cached, never below 0.
    pub fn from_openai(prompt: Option<u64>, completion: Option<u64>, cached: Option<u64>) -> Self;
}

#[derive(Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub id: Uuid, pub occurred_at: SystemTime, pub kind: UsageKind, pub parent_id: Option<Uuid>,
    pub org_id: Uuid, pub team_id: Option<Uuid>, pub project_id: Option<Uuid>,
    pub principal_prn: Option<String>, pub api_key_id: Option<Uuid>,
    pub endpoint: &'static str, pub stream: bool, pub model_name: String,
    pub model_id: Option<Uuid>, pub model_credential_id: Option<Uuid>, pub credential_generation: Option<i64>,
    pub provider: Option<&'static str>, pub vendor_model: Option<String>,
    pub outcome: UsageOutcome, pub http_status: Option<u16>, pub error_code: Option<&'static str>,
    pub usage_source: UsageSource, pub usage_asked: bool, pub tokens: TokenCounts,
    pub prices: Prices, pub cost_usd: Option<CostUsd>, pub cost_status: CostStatus,
    pub duration_ms: u64, pub first_byte_ms: Option<u64>,
    pub request_id: Option<Uuid>, pub correlation_id: Option<Uuid>,
    pub team_name: Option<String>, pub project_name: Option<String>,
    pub principal_name: Option<String>, pub key_prefix: Option<String>,
}

/// Takes one record. It never blocks, never fails and never panics.
pub trait UsageSink: Send + Sync { fn record(&self, record: UsageRecord); }

pub enum UsageBackendError { Retry, Rejected, Refused }

#[async_trait]
pub trait UsageBackend: Send + Sync {
    /// Writes one batch, in full or not at all.
    async fn write(&self, batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError>;
}

/// The model name of a client: no control characters, at most 256 characters.
pub fn clean_model_name(name: &str) -> String;
```

- Produces, in `domain/usage_cost.rs`:

```rust
/// USD in units of 10^-12. `Display` gives decimal text with no trailing zero: "0.0123", "0".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CostUsd(u128);
pub fn cost_of(tokens: &TokenCounts, prices: &Prices) -> (Option<CostUsd>, CostStatus);
```

- Arithmetic: a price has at most 6 decimals, so it is a whole number of micro-USD for one million
  tokens. Tokens × micro-USD is the cost in units of 10^-12 USD, exactly. Use `u128` with saturating
  operations. No floating point.
- `NoTokens` when each number is `None` or 0. `NoPrice` when a number above 0 has no price. Then the cost
  is `None`, with no partial cost.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn the_cost_is_exact() {
    let p = prices(Some("2.5"), Some("10"), Some("0.25"), Some("3.75"));
    let (cost, status) = cost_of(&tokens(1_000, 200, 4_000, 100), &p);
    assert_eq!((cost.unwrap().to_string().as_str(), status), ("0.005875", CostStatus::Priced));
    let (cost, _) = cost_of(&tokens(1, 0, 0, 0), &prices(Some("0.000001"), None, None, None));
    assert_eq!(cost.unwrap().to_string(), "0.000000000001");
}
#[test]
fn a_price_of_zero_is_a_price() {
    let (cost, status) = cost_of(&tokens(10, 0, 0, 0), &prices(Some("0"), None, None, None));
    assert_eq!((cost.unwrap().to_string().as_str(), status), ("0", CostStatus::Priced));
}
#[test]
fn a_missing_price_counts_only_for_tokens_that_were_used() {
    let p = prices(Some("1"), Some("1"), None, None);
    assert_eq!(cost_of(&tokens(5, 5, 0, 0), &p).1, CostStatus::Priced);
    assert_eq!(cost_of(&tokens(5, 5, 1, 0), &p), (None, CostStatus::NoPrice));
    assert_eq!(cost_of(&TokenCounts::default(), &p), (None, CostStatus::NoTokens));
}
#[test]
fn very_large_numbers_do_not_panic() {
    assert!(cost_of(&tokens(u64::MAX, u64::MAX, u64::MAX, u64::MAX), &all("999999999.999999")).0.is_some());
}
#[test]
fn a_cached_number_above_the_prompt_does_not_underflow() {
    let t = TokenCounts::from_openai(Some(5), Some(1), Some(9));
    assert_eq!(t, TokenCounts { input: Some(0), output: Some(1), cache_read: Some(9), cache_write: None });
}
#[test]
fn a_model_name_is_cleaned() {
    assert_eq!(clean_model_name("gpt\n-4\u{7}o"), "gpt-4o");
    assert_eq!(clean_model_name(&"é".repeat(300)).chars().count(), 256);
}
#[test]
fn debug_hides_the_content() {
    let text = format!("{:?}", UsageRecord { model_name: "canary".into(), ..record() });
    assert!(!text.contains("canary"));
}
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway usage`. Expected: a compile error.
- [ ] **Step 3: Implement.** Say in the module doc that `mcp` and `agent` are reserved kinds.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add the usage record and its cost (SMA-1122)`

---

### Task 2: The split of the chat endpoint

**Files:**
- Modify and test: `src/adapters/http/usage.rs`

**Interfaces:**
- Consumes: `TokenCounts::from_openai` (Task 1).
- Produces: `UsageScanner::token_counts(&self) -> Option<TokenCounts>` and
  `pub fn non_stream_tokens(body: &[u8]) -> Option<TokenCounts>`. `None` means that no final usage arrived.
- `Some` when the usage object holds `total_tokens`, so the source agrees with the charge
  (`BodyUsage::Reported`). The last usage record of a stream wins.
- `non_stream_usage`, `non_stream_cache`, `reported_total` and `cache_tokens` give the same results as
  before.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn the_chat_body_splits_into_numbers_that_do_not_overlap() {
    let body = br#"{"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120,"prompt_tokens_details":{"cached_tokens":60}}}"#;
    let t = non_stream_tokens(body).unwrap();
    assert_eq!(t, TokenCounts { input: Some(40), output: Some(20), cache_read: Some(60), cache_write: None });
    assert_eq!(BodyUsage::Reported(sum(&t)), non_stream_usage(body));
}
#[test]
fn an_absent_cache_number_is_not_zero() {
    let t = non_stream_tokens(br#"{"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#).unwrap();
    assert_eq!((t.input, t.cache_read), (Some(3), None));
}
#[test]
fn a_body_without_usage_has_no_split() {
    assert_eq!(non_stream_tokens(br#"{"choices":[]}"#), None);
    assert_eq!(non_stream_tokens(b"not json"), None);
}
// the_chat_stream_splits_its_last_usage_record: the same numbers in a stream, split byte by byte
assert_eq!(scanner.token_counts(), Some(expected));
assert_eq!(scan(&[&chunk("a", true)]).token_counts(), None);
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway adapters::http::usage`. Expected: a compile
  error.
- [ ] **Step 3: Implement.** The scanner keeps numbers only, never text. Its `Debug` does not show new
  bytes of the stream. Correct the exact text in `debug_of_a_new_scanner_is_exact` when a field is new.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): split the tokens of a chat answer (SMA-1122)`

---

### Task 3: The split of the Responses endpoint

**Files:**
- Modify and test: `src/adapters/http/responses_usage.rs`

**Interfaces:**
- Consumes: `TokenCounts::from_openai` (Task 1).
- Produces: `ResponsesUsageScanner::token_counts(&self) -> Option<TokenCounts>` and
  `pub fn non_stream_tokens(body: &[u8]) -> Option<TokenCounts>` beside `non_stream_usage` of this
  file.
- Fields: `input_tokens`, `output_tokens` and `input_tokens_details.cached_tokens` of the usage object.
  In a stream they are below `/response/usage/` of the terminal event.
- The byte scanner keeps its fixed state. The check `assert_no_heap_fields` must still compile, and
  `held_bytes` must not grow with a record.

- [ ] **Step 1: Write the failing tests**

```rust
let usage = r#""usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":60},"output_tokens":20,"output_tokens_details":{"reasoning_tokens":8},"total_tokens":120}"#;
// the_terminal_event_splits_the_tokens: one chunk, and byte by byte
assert_eq!(scanner.token_counts(), Some(TokenCounts { input: Some(40), output: Some(20), cache_read: Some(60), cache_write: None }));
// a_nested_output_tokens_key_is_not_the_total: a "output_tokens" key in the text and in a tool argument
assert_eq!(scanner.token_counts().unwrap().output, Some(20));
// the_key_order_does_not_matter: total_tokens first, then the others
// no_terminal_event_gives_no_split
assert_eq!(cut.token_counts(), None);
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway responses`. Expected: a compile error.
- [ ] **Step 3: Implement.** Extend `Capture` with the two new numbers.
- [ ] **Step 4: Run again,** with `--test responses_proxy`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): split the tokens of a Responses answer (SMA-1122)`

---

### Task 4: The split of the Anthropic endpoint

**Files:**
- Modify and test: `src/adapters/http/anthropic_usage.rs`

**Interfaces:**
- Consumes: `TokenCounts` (Task 1).
- Produces: `AnthropicUsageScanner::token_counts(&self) -> Option<TokenCounts>`,
  `AnthropicUsageScanner::is_final(&self) -> bool` and
  `pub fn non_stream_tokens(body: &[u8]) -> Option<TokenCounts>`.
- `token_counts` is `Some` after `message_start`. `is_final` is true after the usage of a `message_delta`.
  Before that, the record is `estimated`, although the input number is exact.
- `Counts` starts each number with 0 today. Keep that for the charge. Hold beside it which fields the
  vendor sent, so that an absent cache number is `None`.

- [ ] **Step 1: Write the failing tests**

```rust
// the_anthropic_stream_splits_the_four_numbers: start(10, 30, 60, 1), then delta output 25
assert_eq!(s.token_counts(), Some(TokenCounts { input: Some(10), output: Some(25), cache_read: Some(60), cache_write: Some(30) }));
assert!(s.is_final());
// a_stream_cut_after_message_start_is_not_final
assert_eq!((s.is_final(), s.token_counts().unwrap().input), (false, Some(10)));
// a_body_without_cache_fields_has_no_cache_numbers
assert_eq!((t.cache_read, t.cache_write), (None, None));
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway anthropic_usage`. Expected: a compile error.
- [ ] **Step 3: Implement.** Correct the exact text of `debug_of_a_new_scanner_is_exact`.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): split the tokens of an Anthropic answer (SMA-1122)`

---

### Task 5: The fan-out with its worker and metrics

**Files:**
- Create: `src/application/usage_fanout.rs`, `tests/usage_metrics_prime.rs`
- Modify: `src/application/mod.rs`, `src/main.rs` (`describe_gateway_metrics`, and its count of families),
  `rs/crates/libs/paigasus-observability/src/names.rs`, `docs/ops/RUNBOOK-observability.md` section 2.3
- Test: in `usage_fanout.rs`

**Interfaces:**
- Consumes: `UsageRecord`, `UsageSink`, `UsageBackend`, `UsageBackendError` (Task 1).
- Produces:

```rust
pub struct UsageQueueSettings { pub capacity: usize, pub batch: usize, pub flush: Duration, pub max_retry_delay: Duration }
// Default: 10_000, 500, 1 s, 30 s

/// The sink of the pipeline. A clone of the `Arc` of one record goes to each queue. One queue today: "store".
pub struct UsageFanout { /* private */ }
impl UsageFanout {
    /// Primes the metrics and starts the worker.
    pub fn start(store: Arc<dyn UsageBackend>, settings: UsageQueueSettings) -> (Arc<UsageFanout>, UsageTasks);
}
impl UsageSink for UsageFanout { /* record */ }

pub struct UsageTasks { /* private */ }
impl UsageTasks {
    /// Writes what is in the queue for at most `budget`. Counts the rest as `shutdown`.
    pub async fn drain(self, budget: Duration);
}
```

- Metric constants, all in `names::ALL`:

| Constant | Family | Labels |
|---|---|---|
| `GATEWAY_USAGE_RECORDS_TOTAL` | `gateway_usage_records_total` | `kind` |
| `GATEWAY_USAGE_WRITTEN_TOTAL` | `gateway_usage_written_total` | `sink` |
| `GATEWAY_USAGE_DROPPED_TOTAL` | `gateway_usage_dropped_total` | `sink`, `reason` |
| `GATEWAY_USAGE_QUEUE_DEPTH` | `gateway_usage_queue_depth` | `sink` |

- Reasons of the sink `store`, all primed at 0: `queue_full`, `refusal_shed`, `system_shed`, `rejected`,
  `shutdown`. The reasons `retries_exhausted`, `refused` and `target_changed` belong to the export. The
  sub-issue of the export adds them. No label holds an organization.
- Rules:
  - `record` uses `try_send` only. A full queue drops the new record.
  - Two records enter only while less than half of the queue is in use: the outcome `Refused` and the kind
    `Judge`.
  - A batch goes out at 500 records or after 1 second.
  - `Retry` and `Refused`: the worker keeps the batch and tries again without an end. The delay starts at
    1 second and doubles up to 30 seconds.
  - `Rejected`: the worker writes the records of the batch one by one. A record that is rejected alone is
    dropped with `rejected`.
  - A `warn` line for the first drop and then at most one each minute (`application/warn_limit.rs`). It has
    the reason and the number, and no organization.

- [ ] **Step 1: Write the failing tests** (`#[tokio::test(start_paused = true)]`, a `DebuggingRecorder`,
  and a `MemoryBackend` of the test module that keeps batches and follows a script)

```rust
// a_batch_goes_out_at_its_size_and_after_its_time
assert_eq!(backend.batch_sizes(), [500, 3]);
// a_full_queue_drops_and_counts: capacity 10, 17 records before the worker runs the first time
assert_eq!(dropped("queue_full"), Some(7));
// refusals_and_judge_records_stop_at_half: capacity 10, five in the queue
fanout.record(refused()); fanout.record(judge()); fanout.record(succeeded());
assert_eq!((dropped("refusal_shed"), dropped("system_shed"), depth()), (Some(1), Some(1), Some(6.0)));
// a_retry_keeps_the_batch: Retry, Refused, Ok
assert_eq!((backend.records().len(), written()), (3, Some(3)));
// a_rejected_batch_is_written_one_by_one: one bad record of three
assert_eq!((backend.records().len(), dropped("rejected")), (2, Some(1)));
// record_never_waits: a backend that never answers, 20_000 records, no await in the test
// the_drain_ends_in_its_budget: 42 records, a backend that never answers
assert!(started.elapsed() <= Duration::from_secs(5));
assert_eq!(dropped("shutdown"), Some(42));
```

`tests/usage_metrics_prime.rs` follows `tests/limits_metrics_prime.rs`. It starts a fan-out and asserts 0
for both kinds, for `written` and for the five reasons.

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway usage_fanout usage_metrics`. Expected: a
  compile error.
- [ ] **Step 3: Implement.** The depth counts the records in the queue and in the batch of the worker. Add
  the four rows to the runbook table. Say there that the families exist only when usage is on.
- [ ] **Step 4: Run again,** and `cargo nextest run -p paigasus-observability`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): queue the usage records for a backend (SMA-1122)`

---

### Task 6: One split for each endpoint, and the meter

**Files:**
- Create: `src/application/request_meter.rs`
- Modify: `src/application/mod.rs`, `src/adapters/http/usage.rs` (`StreamUsage`),
  `src/adapters/http/pipeline.rs` (`Endpoint`), `src/adapters/http/chat.rs`, `responses.rs`, `messages.rs`
  (the three descriptors)
- Test: `request_meter.rs`, `usage.rs`

**Interfaces:**
- Consumes: the readers of Tasks 2 to 4, `cost_of`, `UsageSink`, `ChargeGuard`, `Clock`, `Entropy`,
  `mint_uuid7`, `Selected`, `RequestIds`, `caller_scope_of`.
- Produces: `StreamUsage::token_counts(&self) -> Option<TokenCounts>` and `StreamUsage::is_final(&self) ->
  bool`. For the two OpenAI readers, `is_final` is `token_counts().is_some()`. `Endpoint` gets
  `pub non_stream_tokens: fn(&[u8]) -> Option<TokenCounts>`.
- Produces, in `application/request_meter.rs`:

```rust
/// What the pipeline needs to start a draft. `AppState` holds it in Task 8.
pub struct UsageCapture { pub sink: Arc<dyn UsageSink>, pub clock: Arc<dyn Clock>, pub entropy: Arc<dyn Entropy> }
impl UsageCapture {
    /// `None` for a caller scope that names no organization.
    pub fn draft(&self, caller: &CallerContext, endpoint: &'static str, model: &str, stream: bool, request_estimate: u64, ids: Option<RequestIds>) -> Option<UsageDraft>;
}

pub struct UsageDraft { /* private */ }
impl UsageDraft {
    pub fn set_route(&mut self, selected: &Selected);
    pub fn mark_sent(&mut self);
    /// The request used no tokens: a refusal, a connect failure, a non-2xx answer.
    pub fn mark_no_tokens(&mut self);
    pub fn set_tokens(&mut self, tokens: TokenCounts, is_final: bool);
    pub fn set_completion_estimate(&mut self, tokens: u64);
    pub fn set_status(&mut self, status: u16);
    pub fn finish(&mut self, outcome: UsageOutcome, error_code: Option<&'static str>);
    pub fn first_byte(&mut self);
}
impl Drop for UsageDraft { /* builds the record and gives it to the sink */ }

/// The guard and the draft of one request. With both absent, nothing is parsed.
pub struct RequestMeter { pub guard: Option<ChargeGuard>, pub usage: Option<UsageDraft> }
impl RequestMeter {
    pub fn is_active(&self) -> bool;
    pub fn set_stream_progress(&mut self, scan: &StreamUsage);
}
```

- The first `finish` wins. A draft with no `finish` is `Cancelled`, with one exception: when the final
  usage of the vendor arrived, it is `Succeeded`. A client can close the connection after the last record
  and before the end of the stream. The answer was complete then.
- `api_key_id` is the `key_id` as a uuid, else `None`. A team scope sets `team_id`. A project scope sets
  `project_id`, and `team_id` stays `None` until Task 11.
- Source and tokens in `Drop`:

| State | `usage_source` | Tokens |
|---|---|---|
| not sent, or `mark_no_tokens` | `None` | all `None` |
| final tokens | `Reported` | the four numbers |
| sent, tokens that are not final (Anthropic) | `Estimated` | the input and cache numbers of the vendor, and the larger of its output number and the estimate |
| sent, no tokens | `Estimated` | input = request estimate, output = completion estimate |

- `mark_no_charge` of the guard and `mark_no_tokens` of the draft are separate calls. A
  `gateway_error` after a 2xx keeps its tokens.

- [ ] **Step 1: Write the failing tests** (a `MemorySink`, `FixedClock` and the caller of
  `test_support.rs`)

```rust
// one_drop_gives_one_record
drop(draft); assert_eq!(sink.records().len(), 1);
// the_id_and_the_time_agree: occurred_at is the millisecond of the UUIDv7
// a_draft_with_no_finish_is_cancelled, the first finish wins,
// and a_drop_after_the_final_usage_is_succeeded
// the four rows of the table above, one test each. For example:
assert_eq!((r.usage_source, r.tokens.input, r.tokens.output), (UsageSource::Estimated, Some(12), Some(3)));
assert_eq!(r.usage_asked, false);
// a_project_key_has_no_team, a_key_id_that_is_no_uuid_gives_none, a_root_scope_gives_no_draft
// the_prices_of_the_route_give_the_cost
assert_eq!((r.cost_status, r.cost_usd.unwrap().to_string()), (CostStatus::Priced, "0.005875".into()));
// a_sink_that_panics_does_not_unwind_from_drop
// usage.rs: each_endpoint_splits_its_own_wire_format, in the form of each_endpoint_reads_the_cache_of_its_own_wire_format
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway request_meter usage`. Expected: a compile
  error.
- [ ] **Step 3: Implement.** `RequestMeter::set_stream_progress` makes the three guard calls of
  `feed_scan` with the same values, then the calls of the draft. `Drop` uses `catch_unwind` around the
  sink.
- [ ] **Step 4: Run again,** with all tests of the crate that need no Docker. Expected: PASS, and no change
  in a test of `charge_guard.rs`.
- [ ] **Step 5: Commit.** `feat(rs): add the meter of one model request (SMA-1122)`

---

### Task 7: The relays carry the meter

**Files:**
- Modify and test: `src/adapters/http/relay.rs`, `src/adapters/http/interception.rs`,
  `src/adapters/http/chat.rs` (its test helpers), `src/adapters/http/pipeline.rs` (the call sites)

**Interfaces:**
- Consumes: `RequestMeter` (Task 6).
- Produces: `terminal_sse_error_stream(inner, meter: RequestMeter, usage, terminal)`. In
  `interception.rs`, `intercepted_stream` and `relay` take `meter: RequestMeter` where they take the guard
  now. `feed_scan` and `finish_scan` take `&mut RequestMeter`.
- In this task the pipeline builds `RequestMeter { guard, usage: None }`. So nothing changes for a caller.
- Events:

| Event | Outcome |
|---|---|
| clean end of the vendor stream | `Succeeded` |
| first error of the vendor stream | `UpstreamError` |
| the interceptor is finished and the vendor stream is still open (an error record of the vendor during a hold) | `UpstreamError`, set before the drain |
| the interception blocks a call, also a malformed one, and the stream goes on | `Succeeded` at the end |
| the client drops the stream before the end | no `finish` (Task 6 gives the outcome) |

- With interception, call `finish(Succeeded)` when the client stream ends, and not when the vendor stream
  ends. A decision can still run then.
- `first_byte` is called when the first chunk goes to the client. A prelude comment does not count.
- `drain_for_billing` runs when the meter is active, and not only with a guard.

- [ ] **Step 1: Write the failing tests**

```rust
// relay.rs: with a draft and NO guard
// a_clean_stream_gives_one_succeeded_record
assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Succeeded, UsageSource::Reported));
// a_failed_stream_gives_one_upstream_error_record
// a_dropped_stream_gives_one_cancelled_record_with_an_estimate
assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Cancelled, UsageSource::Estimated));
// no_meter_reads_nothing: both None, the scanner has 0 completion records after the stream
// interception.rs
// the_rest_of_the_vendor_stream_is_read_for_the_record: the copy of the existing drain test, with a draft and no guard
assert_eq!((r.outcome, r.usage_source), (UsageOutcome::UpstreamError, UsageSource::Reported));
// the_first_byte_time_is_not_the_prelude
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway relay interception`. Expected: a compile
  error.
- [ ] **Step 3: Implement.** Existing tests change only `Some(guard)` to a meter with that guard. Do not
  change an expected charge or an expected byte.
- [ ] **Step 4: Run** all tests of the crate that need no Docker. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): carry the request meter through the stream relays (SMA-1122)`

---

### Task 8: The capture points of the pipeline

**Files:**
- Modify: `src/adapters/http/pipeline.rs`, `src/adapters/http/mod.rs` (`AppState`),
  `src/adapters/http/error.rs`, `src/main.rs`, and each `AppState` literal in `src/` and `tests/`
- Test: `tests/usage_capture.rs` (new), `tests/support/usage.rs` (new)

**Interfaces:**
- Consumes: `UsageCapture`, `RequestMeter` (Task 6), the relays (Task 7).
- Produces: `AppState.usage: Option<Arc<UsageCapture>>`. `None` in `main` and in each existing test.
- Produces: `GatewayError::code(self) -> Option<&'static str>`, the third value of `parts()`. The record
  uses only this code.
- Produces, in `tests/support/usage.rs`, for Task 9: `MemorySink` with `records() -> Vec<UsageRecord>` and
  `capture(&Arc<MemorySink>) -> Arc<UsageCapture>`.
- **The draft starts** after the parse, the streaming check and the duplicate-model check, and before
  `select`. A body that fails one of these three gives no row. `current_ids()` is read here.

| Point in `proxy` | Record |
|---|---|
| `select`, `route_client`, a missing cap, tool policy, `route_key`, `rewrite_model`, `admit_for` | `Refused`, no tokens, the code and the status of the answer |
| non-stream 2xx, answer forwarded | `Succeeded`, tokens of `non_stream_tokens`, else the estimate |
| non-stream 2xx, `BodyOutcome::Refuse` | `GatewayError`, the tokens stay |
| non-2xx, stream or not | `UpstreamError`, no tokens, the vendor status, no code |
| 2xx stream | the meter goes into the relay, status 200 |
| `BodyTooLarge` after a 2xx | `GatewayError`, the estimate of the charge |
| `BodyTooLarge` after a non-2xx | `UpstreamError`, no tokens |
| `Connect`, `Redirect` | `UpstreamError`, no tokens, the code of the answer |
| any other send error | `UpstreamError`, the request estimate |
| the handler future drops | `Cancelled`, `http_status` is `None` |

- `http_status` is the status that the client gets. After a send error it is the 502 or 504 of the gateway,
  and `error_code` is the code of that answer. "No code" applies only when the vendor answered.

- [ ] **Step 1: Write the failing tests** in `tests/usage_capture.rs`, with `[limits]` off

```rust
// a_chat_answer_gives_one_record
let r = only(&sink);
assert_eq!((r.outcome, r.http_status, r.usage_source), (UsageOutcome::Succeeded, Some(200), UsageSource::Reported));
assert_eq!((r.endpoint, r.stream, r.model_name.as_str(), r.vendor_model.as_deref()), ("chat_completions", false, "fast", Some("gpt-test")));
assert_eq!((r.org_id, r.principal_prn.as_deref()), (ORG_A, Some(SERVICE_ACCOUNT_PRN)));
assert!(r.request_id.is_some());
// an_unknown_model_is_a_refused_record
assert_eq!((r.outcome, r.error_code, r.http_status, r.model_id), (UsageOutcome::Refused, Some("model-not-configured"), Some(404), None));
// a_vendor_error_has_no_code_and_no_tokens
assert_eq!((r.outcome, r.http_status, r.error_code, r.usage_source), (UsageOutcome::UpstreamError, Some(429), None, UsageSource::None));
// no_record_for: a body that is no JSON, a duplicate model key, a 401, a denied InvokeModel, count_tokens, GET /v1/models
assert!(sink.records().is_empty());
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway --test usage_capture`. Expected: a compile
  error.
- [ ] **Step 3: Implement.** Use one helper for all refusals after the draft starts, so that no early
  `return` can miss the record. Do not change the order of the checks, a status or a body.
- [ ] **Step 4: Run** all tests of the crate that need no Docker. Expected: PASS. No existing assertion
  changes.
- [ ] **Step 5: Commit.** `feat(rs): record the usage of each model request (SMA-1122)`

---

### Task 9: The end-to-end tests

**Files:**
- Modify: `tests/usage_capture.rs`
- Create: `tests/usage_isolation.rs`

**Interfaces:**
- Consumes: `tests/support/usage.rs` (Task 8), `UsageFanout` (Task 5), the fake vendor servers of
  `tests/support/mod.rs`, the corpora of `tests/fixtures`.

- [ ] **Step 1: The matrix.** For `chat_completions`, `responses` and `messages`, each with `stream` true
  and false, and with `[limits]` on and off, assert **exactly one** record and its outcome:

| Case | Outcome | Source |
|---|---|---|
| 2xx with usage | `Succeeded` | `Reported` |
| vendor 500 | `UpstreamError` | `None` |
| no connection | `UpstreamError` | `None` |
| time-out of the first byte | `UpstreamError` | `Estimated` |
| the stream fails in the middle (stream only) | `UpstreamError` | `Estimated` |
| the client disconnects | `Cancelled` | `Estimated` |
| unknown model, tool policy refusal, no vendor key | `Refused` | `None` |
| limit refusal (`[limits]` on only) | `Refused` | `None` |

- [ ] **Step 2: Equal bytes and equal charges**

```rust
// the_bytes_do_not_change: the same request with usage off and on
assert_eq!(vendor_off.body, vendor_on.body);
assert_eq!((client_off.status, client_off.body), (client_on.status, client_on.body));
// the_charges_do_not_change: the numbers of ScriptedStore for each fixture, usage off and on
assert_eq!(charges_off, charges_on);
// the_four_numbers_add_up: each OpenAI fixture with usage
assert_eq!(sum(&r.tokens), total_tokens_of(&fixture));
```

- [ ] **Step 3: No content.** Put a different canary text into the prompt, a tool argument, the vendor
  error body, the answer and the vendor key. Compare all fields of the record and all captured log lines
  (`paigasus_logging::test_support::capture_logs`) with each canary. Expected: no match. The test destructures
  `UsageRecord` with no `..`, so a new field without a check does not compile.
- [ ] **Step 4: Isolation** in `usage_isolation.rs`. A `UsageFanout` with a backend that never answers and
  a queue of 1. Send 50 requests.

```rust
assert!(answers.iter().all(|a| a.status == StatusCode::OK));
assert_eq!(dropped_total(), 50 - in_the_queue_and_the_batch);
assert!(slowest < Duration::from_secs(2), "a request waited for the backend: {slowest:?}");
```

- [ ] **Step 5: Prove that the tests find a fault.** Set `finish` to an empty body, then run. The matrix
  must fail. Put the code back by hand and run again. Expected: PASS.
- [ ] **Step 6: Commit.** `test(rs): prove the usage capture on each endpoint (SMA-1122)`

---

### Task 10: The switch and the shutdown

**Files:**
- Modify and test: `src/config.rs`, `src/runtime.rs`
- Modify: `gateway.toml.example`, `src/main.rs`, `src/service_info.rs` (its `GatewayConfig` literal)

**Interfaces:**
- Consumes: `UsageTasks` (Task 5), `AppState.usage` (Task 8).
- Produces:

```rust
/// `[usage]`. A later version adds the store.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct UsageConfig { pub enabled: bool }
```

- `GatewayConfig.usage: UsageConfig`, environment variable `GATEWAY_USAGE__ENABLED`, default `false`.
- `GatewayConfig::validate` refuses `enabled = true` in this version. The message is
  "usage.enabled = true needs a usage store, and this version has none". So nobody can turn on a capture
  that writes nowhere.
- `runtime::supervise` gets `usage: Option<UsageTasks>` as its last argument, and
  `pub const USAGE_DRAIN_BUDGET: Duration = Duration::from_secs(5)`. The drain runs after the servers, at
  the same time as the drains of the charges and the history. `main` passes `None`.

- [ ] **Step 1: Write the failing tests**

```rust
// config.rs
assert!(!config.usage.enabled); // a valid configuration with no [usage] table
// usage_on_without_a_store_stops_the_boot
assert!(config.validate().unwrap_err().contains("needs a usage store"));
// the environment variable sets it, an unknown key below [usage] is refused, the example file parses with enabled = false
// runtime.rs: a_record_of_the_last_request_is_written_before_the_end
assert_eq!(backend.records().len(), 1);
```

`config` is the valid configuration that the other tests of `config.rs` build.

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway config runtime`. Expected: a compile error.
- [ ] **Step 3: Implement.** In `gateway.toml.example`, add `[usage]` with `enabled = false` and a comment:
  the store arrives in a later version, and `true` stops the boot until then.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add the usage switch, off by default (SMA-1122)`

---

### Task 11: The team and the names from IAM

**Start only when SMA-1121 is on `main`.** Rebase first.

**Files:**
- Modify: `src/domain/mod.rs`, `src/domain/model_routes.rs`, `src/adapters/http/auth.rs`,
  `src/adapters/model_source/iam.rs`, `src/application/model_routes/select.rs`,
  `src/application/request_meter.rs`, and the literals of `CallerContext`, `ScopeRoutes` and `Selected`
- Test: `tests/model_source_iam.rs`, `tests/usage_capture.rs`

**Interfaces:**
- Consumes (SMA-1121): `principal_name` and `key_prefix` of `IntrospectApiKeyResponse`, `team_id`,
  `team_name` and `project_name` of `GetScopeModelRoutesResponse`, and
  `paigasus_iam_core::model_registry::ScopeNames { team_id, team_name, project_name }`.
- Produces: `CallerContext.labels: CallerLabels`, with
  `#[derive(Debug, Clone, Default)] pub struct CallerLabels { pub principal_name: Option<String>, pub
  key_prefix: Option<String> }`. `Credential` does not change. A signed-in person has the default.
- Produces: `names: ScopeNames` on `ScopeRoutes` and on `Selected`.
- Empty text becomes `None`. A `team_id` that is no uuid becomes `None` with one `warn` line. It does not
  fail the routes.
- A refusal before the route is known has no team for a project key. The record of a wrong model name has
  the names only when `select_route` can return them with the error. Do not change the error type for it.

- [ ] **Step 1: Write the failing tests**

```rust
// a_project_key_gives_its_team_and_the_names
assert_eq!((r.team_id, r.project_id), (Some(TEAM), Some(PROJECT)));
assert_eq!((r.team_name.as_deref(), r.project_name.as_deref()), (Some("Search"), Some("Indexer")));
assert_eq!((r.principal_name.as_deref(), r.key_prefix.as_deref()), (Some("ci-runner"), Some("pgs_sk_0190a1b2")));
// an_older_iam_gives_the_own_id_only
assert_eq!((r.team_id, r.project_id, r.principal_name), (None, Some(PROJECT), None));
// a_signed_in_person_has_no_name_in_the_record
assert_eq!((r.principal_name, r.key_prefix, r.team_id), (None, None, None));
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway --test usage_capture --test
  model_source_iam`. Expected: a compile error.
- [ ] **Step 3: Implement.** Do not add a name to an existing log line.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): name the team and the caller in the usage record (SMA-1122)`

---

### Task 12: Runbook and the full check

**Files:**
- Modify: `docs/ops/RUNBOOK-observability.md`

- [ ] **Step 1: Write** one short section below the metric table. It says: the capture exists and is off,
  what each drop reason means, and that records in the queue are lost when the process stops hard.
- [ ] **Step 2: Full check**

```bash
(cd rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings)
(cd rs && cargo nextest run -p paigasus-observability)
(cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway)
moon run repo:observability-drift repo:error-code-single-site repo:promtool
/bin/bash ci/affected-graph/run.sh
git diff --stat origin/main -- rs/Cargo.lock contracts charts   # empty
```

Expected: all green. `ci/affected-graph/run.sh` needs the system bash 3.2 on this Mac.
- [ ] **Step 3: Commit.** `docs(repo): describe the usage metrics of the gateway (SMA-1122)`
