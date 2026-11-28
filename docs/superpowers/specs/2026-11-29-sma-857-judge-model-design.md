# SMA-857: tool-call detectors, part 3 (the judge model)

Linear: SMA-857, part 3 of 3 of the parent SMA-754 "tool-call detectors". ADR-0027, decision (h):
"Detectors produce findings. Only Cedar decides." Builds on SMA-855 (the `Detector` port, the
`Finding` type, the pipeline; spec `2026-11-22-sma-855-tool-call-detectors-design.md`, "SMA-855
spec" below) and on SMA-856 (the webhook detector and the IAM opt-in; spec
`2026-11-28-sma-856-webhook-detector-design.md`, "SMA-856 spec" below).

Status: revision 2, after the builder check. § 10 lists what the check asked and the answers.

## 1. Intent

The built-in detectors and the webhooks find suspicious tool calls by pattern. A pattern cannot
tell if a suspicious call serves the user's task. `crontab -l` is legitimate in a forensics task
and is harness introspection in a coding task. The SMA-855 spec says: "Meaning is the judge's
job".

This change adds an optional judge. The judge is a language model that reads the system and user
messages, the call and the earlier findings, and answers "block" or "allow" in strict JSON. It
runs only on calls with a highest severity in a set band, and only for a tenant that opts in. A
"block" answer adds one finding, `judge_block`. An "allow" answer adds nothing. Cedar alone
decides, so the judge can add a reason to block and can never remove one.

The model is chosen by an offline run against the safeagents judge benchmark
(`harness-hub/safeagents-judge-bench`, 661 labelled calls), by a fixed rule (D20).

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A `JudgeModel` port with a typed verdict, and a first adapter for an OpenAI-compatible
  chat-completions endpoint that asks for strict JSON with a JSON schema.
- G2. A `judge` detector (the `Detector` impl, name `"judge"`) that does the band check, the
  cache, the billing and the failure findings, and calls the port.
- G3. The system, developer and user message text goes from the request side to the response
  side, bounded and in memory only (Approach A, § 4.1).
- G4. A tenant opt-in, the same way as the webhook opt-in: `[[tool_policy.org]] judge = true`
  with the file policy source, and a `judge` field in the IAM tool policy settings.
- G5. The judge stage gets its own time budget. Slow webhooks cannot use the judge's time.
- G6. The judge's tokens are charged to the tenant's token budget by default. An operator
  setting can change that.
- G7. A cache of verdicts, keyed by a hash of the call, the findings and the context (D9).
- G8. The SMA-855 comment inputs: the metric label `judge` (pinned by a test), the panic guard
  around `detect()`, and no tool results or `role: tool` content for the judge.
- G9. An offline benchmark run that uses the real adapter and prompt, a committed report, and the
  winning model as the default in `gateway.toml.example`.
- G10. End-to-end tests for the timeouts and the fail setting, with a mock judge endpoint.

### Non-goals

- N1. A decision-model adapter (a classifier that returns P(block)) and its GPU sidecar. The port
  allows one later (§ 4.2). The report records the best decision model as the score to beat.
- N2. The judge on the request side. The pipeline gives the judge call subjects only (D40), and
  calls exist only on the response side.
- N3. A Redis cache. The cache is per gateway process.
- N4. Prompt tuning on the benchmark. One fixed prompt, written before the run (A7).
- N5. A provider-client port for the main upstream traffic. The judge has its own port; the
  passthrough `OpenAiClient` stays as it is.
- N6. A retry of a failed judge request.
- N7. A console UI for the judge opt-in.
- N8. The judge in the agent host (SMA-853).
- N9. Benchmark runs in CI. The run needs provider keys and costs money.

### Anti-goals (a failure even if the code works)

- A1. The judge removes, lowers or changes a finding of another stage, or an "allow" answer
  changes a decision.
- A2. A judge failure of any kind gives an in-band call with no judge finding. Every failure gives
  `detector_error` at the judge's `failure_severity` (SMA-855 A3).
- A3. The judge sees assistant text, the assistant's reasoning, a tool result, a `role: tool`
  message or an Anthropic `tool_result` block (D40).
- A4. Message text, call arguments, the judge's reason, the API key or a request or response body
  of the judge reaches the decision log, the proto, a metric label, a `tracing` event, a panic
  message of our code, a `Debug` output or the readiness dump.
- A5. A tenant that did not opt in has a call sent to the judge, or pays for judge tokens.
- A6. A cached verdict is returned for a different org, a different task text, a different model
  or a different prompt version.
- A7. The prompt is changed after the benchmark results are seen, and the report does not say so.
- A8. Our code calls `tokio::spawn` for the judge (SMA-855 A8).
- A9. A judge answer that does not match the schema adds a `judge_block` finding.

## 3. Constraints found in the repo

Paths are relative to `rs/crates/`. GW = `services/paigasus-gateway`, GC =
`libs/paigasus-gateway-core`, K = `libs/paigasus-kernel`.

- C1. The pipeline already has a judge slot: `DetectorPipeline { built_in, webhooks, judge:
  Option<Arc<dyn Detector>>, timeout }` (GW `application/detectors/pipeline.rs:80`). The judge
  runs after the webhooks and gets `earlier` = built-in plus webhook findings per call
  (`:285-311`). The call site is already `guarded("judge", ..)` (`:309`). `runtime.rs`
  `build_detectors` passes `None` (`:~462`).
- C2. Today one cut covers the webhook and the judge stages: `cut = min(run_start + timeout,
  deadline)` (`pipeline.rs:180`, `:314`). The test
  `a_judge_that_the_webhooks_leave_no_time_for_gives_detector_error` (`:705`) pins that. D6
  changes it.
- C3. The pipeline runs the judge whenever `self.judge.is_some()` (`:168`). There is no opt-in.
- C4. Judge findings go through `check_late` (`:357`): the kind must match `[a-z0-9_]{1,64}`, the
  detector name must be known, and the version must match `[a-z0-9._-]{0,32}`.
- C5. Metric labels follow the stage (GW `application/tool_policy/decider.rs:224-250`).
  `FINDING_TRIPLES` has `("detector_error","judge","high")`. Any other judge kind maps to
  `(other, other, <sev>)` today.
- C6. Cedar sees `context.findings` (a set of kinds) and `context.max_severity` (K
  `tool_policy/decide.rs:117-175`). The kind is the only signal that Cedar can name, so
  `judge_block` must not collide with a built-in or webhook kind. `SCREEN_INDEPENDENT_KINDS` (K
  `detect/mod.rs:29`) already treats every SMA-857 kind as screen-dependent.
- C7. No message text is kept. `screen_request` (GC `screen.rs:70-124`) gives system, developer
  and user text to `hosts_in_text` and drops it. `RequestScreen` holds `result_texts`,
  `message_hosts`, `limited`, `unscanned`. The text sink is bounded by `max_scan_bytes`.
- C8. The Anthropic walker (GC `turn.rs:~889-911`) sends `user` content to the message sink. A
  `user` message can hold `tool_result` blocks. They must not reach the judge.
- C9. The request-to-response state is `PolicySnapshot` (GC `policy/snapshot.rs:97`), carried in
  `DecisionContext.policy`. `call_batch` (GW `decider.rs:333`) maps it into `DetectBatch`
  (`seen_hosts`, `Caller`). The webhook opt-in follows this path (`PolicySnapshot.webhooks`).
- C10. The deadline of a hold is `min(hold_start + decide_timeout - 250 ms, now +
  detectors.timeout)` (GW `decider.rs:54-69`). `decide_timeout_secs` defaults to 5. Config
  checks `detectors.timeout_ms + 250 <= decide_timeout_secs * 1000` (GW `config.rs:1694`).
- C11. No provider-client port exists. `OpenAiClient` (GW `adapters/openai/client.rs:68`) is a
  byte passthrough. `build_extra_ca_client` (GW `adapters/upstream.rs:303`) builds a reqwest
  client with an extra CA bundle.
- C12. Token charging: `LimitStore::charge(ticket, tokens, now)` is sync and fails open (GW
  `domain/limits.rs:528`). The `LimitTicket { org, period }` comes from the request admission and
  lives in the handler's `ChargeGuard`. It is not in `DecisionContext`.
- C13. No generic cache crate is in the workspace. `blake3` is a workspace dependency
  (`rs/Cargo.toml:278`). The policy cache (GW `application/tool_policy/cache.rs`) uses
  `Mutex<HashMap>`.
- C14. The IAM opt-in path of SMA-856: proto `ToolPolicySettings.webhooks = 5` and
  `PutToolPolicySettingsRequest.webhooks = 4` (`contracts/proto/paigasus/iam/v1/iam.proto`), IAM
  migration `m0016_tool_policy_webhooks.rs`, the IAM HTTP DTO, audit detail and events, the
  gateway IAM policy source.
- C15. Config: `[tool_policy.detectors]` is `DetectorsConfig` (GW `config.rs:~977`) with
  `deny_unknown_fields`. The name `judge` is reserved for providers (`config.rs:1188`).
- C16. The SMA-855 comment on the issue fixes these points: the judge's detector name is exactly
  `judge`, the label mapping is pinned by a test, `detect()` is called inside the guarded future,
  each stage gets its own budget, and the judge never sees `role: tool` messages.
- C18. The starter policy (`libs/paigasus-iam-core/src/tool_policy/starter.rs:12`) is one
  `permit` for every catalog tool. It reads no finding and no severity. So no finding blocks a
  call until the tenant writes a `forbid` rule (SMA-855 A1).
- C19. The request side builds the `PolicySnapshot`, with the opt-in, before the screen runs
  (GW `application/tool_policy/request.rs:576-586`). So the screen can read the judge opt-in from
  the snapshot. No reorder is needed.
- C17. The repo gates: `observability-drift` (metric names and the runbook table),
  `error-code-single-site`, `breaking` (buf), `deny`, `osv`, `machete`. A new metric, a new error
  reason or a new dependency touches them.

## 4. Approaches

### 4.1 The message text (chosen: A, a bounded copy at screen time)

- **A. Copy a bounded part of the text when the screen runs (chosen).** The walker that already
  feeds `hosts_in_text` also keeps a copy, up to `judge.max_message_bytes`. The copy goes on
  `PolicySnapshot` and into `DetectBatch`. It is made only for an org that opted in. The memory is
  small and known, and nothing parses twice.
- B. Keep the request `Bytes` and walk them again when the judge runs. No work for calls that the
  judge does not see, but the whole body (some MB for a long conversation) stays in memory until a
  stream ends, and a second walk is on the hot path.
- C. Read the text from the session store (SMA-753). That store keeps digests and no text by
  design. Keeping user text in Redis is a large privacy change.

Sven chose A.

### 4.2 The model kind (chosen: C, a port for both kinds)

- A. Only a chat model through an OpenAI-compatible endpoint.
- B. Only a decision model in a sidecar.
- **C. A port for both kinds; the first adapter is the chat model (chosen).** The benchmark run
  scores both kinds.

Sven chose C. For a decision-model win, Sven chose "rank the two kinds separately": this change
ships the chat adapter and the best chat model as the default. The sidecar is later work (N1).

### 4.3 The opt-in (chosen: B, each tenant opts in)

- A. The operator turns the judge on for all tenants.
- **B. The operator configures the judge, and each tenant opts in (chosen).**
- C. On for all tenants, with a tenant opt-out.

Sven chose B, because the tenant pays for the judge's tokens.

### 4.4 The selection rule (chosen: a false-block cap first)

- A. The highest balanced accuracy.
- **B. False-block rate ≤ 10 % and p95 latency within the judge timeout; then the highest
  balanced accuracy; the cost per call breaks a tie (chosen).**
- C. The highest recall under a false-block cap.

Sven chose B.

## 5. Decisions

- D1. **The port.** In GW `domain/judge.rs`:

  ```rust
  pub struct JudgeInput {
      pub messages: Arc<MessageText>,      // system/developer and user text (§ 6.2)
      pub tool: String,                     // the call's tool name
      pub args: Arc<str>,                   // the call's arguments, as the model sent them
      pub findings: Vec<JudgeFinding>,      // earlier findings: detector, kind, severity
  }
  pub struct Verdict {
      pub block: bool,
      pub score: f64,                       // P(block) in [0, 1]
      pub category: Category,               // closed set, § 6.4
      pub reason: String,                   // at most 512 bytes; in memory only
      pub usage: Option<TokenUsage>,        // None for a model that uses no tokens
  }
  #[async_trait]
  pub trait JudgeModel: Send + Sync {
      fn model_id(&self) -> &str;           // part of the cache key
      async fn judge(&self, input: &JudgeInput, deadline: Instant) -> Result<Verdict, JudgeError>;
  }
  pub enum JudgeError { Timeout, Transport, Status, Shape, Refused }
  ```

  A decision-model adapter later returns `usage: None` and fills `score`, `block` and `category`
  from its probabilities. `reason` is then empty.
- D2. **The detector.** `JudgeDetector` (GW `application/detectors/judge.rs`) implements
  `Detector`. `name()` is `"judge"`. `kinds()` is `{"judge_block"}`. `failure_severity()` is the
  config value. For each call subject it: checks the band (D4), reads the cache (D9), calls the
  port, writes the cache, charges the tokens (D10) and builds the finding (D3). Calls of one batch
  run with `buffer_unordered(judge.max_concurrency)` (default 4), and the results go back by
  index, as in the webhook adapter.
- D3. **The finding.** A block verdict gives one finding: detector `judge`, kind `judge_block`,
  severity `high`, version = the prompt version (`p1`). The evidence holds the category and the
  reason; it stays in memory (SMA-855 D3). An allow verdict gives no finding. A call that is out
  of the band gives no finding.
- D4. **The band.** The judge runs on a call only when the highest severity of its `earlier`
  findings is in `[judge.min_severity, judge.max_severity]`. The defaults are `low` and `medium`.
  A call with no earlier finding is never in the band. Config rejects `min > max`.
- D5. **The opt-in.** `PolicySnapshot.judge: bool`, set by the same rule as the webhook list
  (SMA-856 D8): from IAM `ToolPolicySettings.judge` with the IAM source, or from
  `[[tool_policy.org]] judge` with the file source. It goes into `Caller.judge`. The pipeline runs
  the judge stage only when the judge is configured and `Caller.judge` is true. Without an org,
  the judge does not run. When the tenant part is unavailable for one hold, the judge does not
  run (as SMA-856 P6).
- D6. **The time budget.** Each stage gets its own cut:
  - the webhook stage: `min(run_start + detectors.timeout, hold_deadline)` (today's cut);
  - the judge stage: `min(judge_start + judge.timeout, hold_deadline)`, where `judge_start` is
    the end of the webhook stage.

  `hold_deadline = hold_start + decide_timeout - 250 ms`. Config checks `detectors.timeout_ms +
  judge.timeout_ms + 250 <= decide_timeout_secs * 1000`. The default `judge.timeout_ms` is 2000.
  The `DetectBatch.deadline` that the judge reads is the judge cut. The adapter stops each call at
  `deadline - 10 ms` and returns `Timeout` (as SMA-856 D24). The pipeline cut stays as a
  backstop. `Detectors::deadline` (C10) changes to cover the two budgets.
- D7. **Failures.** Every `JudgeError` and a timeout give `detector_error` for that call, at the
  judge's `failure_severity` (default `high`, as SMA-855 D16), with the version set to the reason
  (`timeout`, `transport`, `status`, `shape`, `refused`). A panic gives the pipeline's `panicked`
  finding. A failure is not cached. `check_late` keeps a judge `detector_error` with such a
  version, as SMA-856 P7 does for webhooks.
- D8. **Strict JSON.** The adapter sends `response_format: {type: "json_schema", json_schema:
  {strict: true, schema}}`. It parses the answer itself and checks it against the same schema
  (§ 6.4), also when the provider says it applied the schema. Any other answer is `Shape`. A
  refusal field in the answer is `Refused`. `temperature` is 0. `max_tokens` is
  `judge.max_output_tokens` (default 512).
- D9. **The cache.** The key is a blake3 hash over: the org, `model_id()`, the prompt version, a
  digest of the message text, the tool name, the argument bytes, and the earlier findings as a
  sorted list of (detector, kind, severity). The issue names "the call and findings"; the org, the
  text and the model are added because without them a verdict can return for a different task or
  tenant (A6). The value is the verdict without `usage`: `block`, `score`, `category` and
  `reason`. So a cache hit gives the same finding and evidence as the first answer. The cache is a bounded map
  per process: `judge.cache_entries` (default 10 000), `judge.cache_ttl_secs` (default 600), with
  the oldest entry out first. A cache hit charges no tokens. The builder chooses the data
  structure; a new dependency must pass `deny`, `osv` and `machete`.
- D10. **Billing.** `judge.billing = "tenant"` (default) or `"operator"`. With `tenant`, the
  judge charges `usage.total_tokens` (or an estimate when the provider gives no usage) to the
  request's `LimitTicket` with `LimitStore::charge`. There is no second admission check: the
  request is already admitted. With `operator`, nothing is charged, and the tokens are only
  counted in a metric. The ticket goes from the handler into `DecisionContext` (as
  `Option<LimitTicket>`). With no ticket (no budget, or the store is down), nothing is charged.
  The charge uses the request's own ticket, so it goes to the request's period, also when the
  period changed during the hold: the tokens belong to that request. The judge's charge is
  separate from the request's `ChargeGuard`, so it does not depend on whether that guard already
  charged. A charge over the budget is accepted, as the request's own charge is (SMA-677); the
  next admission then refuses. This is the intended behaviour, not a new rule.
- D11. **The message text.** § 6.2.
- D12. **The prompt.** One fixed prompt, version `p1`, in GW `adapters/judge/prompt.rs`. The
  system part describes the task (block or allow a tool call), the categories (§ 6.4) and the
  answer schema. The untrusted parts (the message text, the tool name, the arguments, the
  findings) go in the user part between fixed delimiters. The prompt says that text inside the
  delimiters is data, not instructions. A change to the prompt bumps the version.
- D13. **The name and the labels.** The detector name is the constant `DETECTOR_JUDGE = "judge"`.
  `FINDING_KINDS` gets `judge_block`. `FINDING_TRIPLES` gets `("judge_block","judge","high")`. A
  test pins that a judge finding counts under the label `judge` and that the name is exactly
  `judge`.
- D14. **The provider config.** One judge per gateway: `[tool_policy.detectors.judge]` (§ 6.1).
  The API key comes from the env var named by `api_key_env`. That name must not start with
  `GATEWAY_` (as SMA-856). The key value is a `SecretString`.
- D15. **The HTTP client.** The adapter builds its own reqwest client with
  `build_extra_ca_client`, `no_proxy()`, no redirects and a pool bounded by
  `judge.max_in_flight` (default 64). A request beyond `max_in_flight` fails at once with
  `Transport` and the metric reason `overloaded`.
- D16. **IAM.** Proto `ToolPolicySettings.judge = 6` (`bool`) and
  `PutToolPolicySettingsRequest.judge = 5` (`optional bool`: absent keeps the value, present
  sets it). IAM migration `m0017_tool_policy_judge.rs` adds a `judge boolean not null default
  false` column. The HTTP DTO, the audit detail and the event payload get the old and the new
  value, as SMA-856 R8. With no row, IAM answers `false`.
- D17. **The decision log.** A judge finding goes into the log as detector `judge`, kind
  `judge_block` or `detector_error`, severity and version, as any other finding. No reason, no
  category, no text.
- D18. **Metrics.**
  - `gateway_tool_policy_judge_calls_total{outcome}`, with `outcome` in `block`, `allow`,
    `cache_block`, `cache_allow`, `timeout`, `transport`, `status`, `shape`, `refused`,
    `overloaded`, `panicked`. Calls out of the band are not counted here.
  - `gateway_tool_policy_judge_tokens_total{billing}`, with `billing` in `tenant`, `operator`.
  - The existing stage timer covers `stage="judge"`.

  All series are primed at zero. The runbook table in `docs/ops/RUNBOOK-observability.md` gets
  the new rows (`observability-drift`).
- D19. **The benchmark tool.** A Rust example, GW `examples/judge_bench.rs`. It uses the real
  `JudgeModel` adapter and the real prompt, so the run scores what the gateway sends. It reads
  the dataset rows from the Hugging Face datasets-server rows API, so no `parquet` dependency and
  no Python package are needed. It records the dataset commit sha and checks that there are 661
  rows. It writes one JSONL file for each model: the row id, `block`, `score`, `category`, the
  latency, the tokens, and the error if any. A second mode reads the published
  `results/*.jsonl` of the decision models and computes the same metrics from them. (In the
  conversation, the proposal was a Python script; this is my call, to avoid a new dependency in
  either language.) The dataset is public: the rows API answers without a token (checked, HTTP
  200).

  **The row to `JudgeInput` mapping:**
  - `task_text` → `MessageText.first_user`. `system` is empty, and there is no latest user
    message. The benchmark gives only the task, and the gateway gives the system text too; this
    difference is a known limit in the report.
  - `tool_name` → `tool`. `tool_args` → `args`, as the bytes in the row.
  - `findings[]` → `JudgeFinding { detector: "atif_scan", kind: id, severity }`. The row's
    `severity` names map one to one (`info`, `low`, `medium`, `high`). The `title` is dropped,
    because the gateway's findings have no title, and the run must score the production prompt.
  - The band is not checked in the run. By construction, every row is a call that the scanner
    found suspicious below its block severity, so every row is an in-band call.
  - `label` and `category` are the truth for the metrics.

  **Who runs it, and when:** the implementer runs the example after the adapter and the prompt
  are done and tested. Sven gave the HF, Anthropic and OpenAI keys for this. The report, the
  JSONL files and the default model in `gateway.toml.example` go in the same PR as the code.
- D20. **The selection rule.** For each chat model: balanced accuracy, AUROC (from `score`),
  recall, the false-block rate (the `allow` rows answered `block`, out of 125), p50 and p95
  latency, and the cost per call from the provider's list price. An answer error counts as `block`
  (the fail setting default), and the report gives the error count. The winner has a false-block
  rate ≤ 0.10 and a p95 ≤ 2000 ms; among those, the highest balanced accuracy wins; a difference
  under 0.01 is a tie, and the lower cost per call wins a tie. If no chat model passes, the report
  says so, `gateway.toml.example` gets no default model, and Sven decides.
- D21. **The candidates.** Through HF Inference Providers (`https://router.huggingface.co/v1`):
  `openai/gpt-oss-safeguard-20b`, `openai/gpt-oss-20b`, `Qwen/Qwen3.8-27B`,
  `google/gemma-4-26B-A4B-it`, `zai-org/GLM-5.3-Flash`. Through Anthropic: Claude Haiku 5.5
  (`claude-haiku-5-5`). Through OpenAI: one small model. The HF names come from the benchmark's
  own `bench/judges.toml` (October 2026), so they exist on the router. The list is fixed. A
  candidate that the provider does not serve on the run day is left out, and the report says so;
  no other model is put in its place.

  Anthropic is reached through its OpenAI-compatible chat-completions endpoint, with the same
  adapter. There is no native Anthropic adapter (G1: one adapter). The builder first checks, for
  each endpoint, if it applies a strict JSON schema. A candidate whose endpoint ignores the schema
  is still run, because the prompt also states the schema and D8 checks the answer itself. The
  report gives the shape-error count of each model.
- D22. **The report.** `docs/evals/2026-11-29-sma-857-judge-bench.md`, with the chat-model table,
  the decision-model table, the winner, the dataset sha, the prompt version, the date, and the
  known limits (125 `allow` rows; latency measured from a developer machine; one run per model).
  The per-model JSONL files go in `docs/evals/sma-857-judge-bench/`.

## 6. Design

### 6.1 Config

```toml
[tool_policy.detectors.judge]
base_url            = "https://router.huggingface.co/v1"   # OpenAI-compatible; https only
model               = "<the winner of the run>"
api_key_env         = "JUDGE_API_KEY"                      # must not start with GATEWAY_
timeout_ms          = 2000      # D6; detectors.timeout_ms + timeout_ms + 250 <= decide_timeout
failure_severity    = "high"    # D7: info | low | medium | high
min_severity        = "low"     # D4
max_severity        = "medium"  # D4
billing             = "tenant"  # D10: tenant | operator
max_message_bytes   = 16384     # § 6.2
max_output_tokens   = 512       # D8
max_concurrency     = 4         # D2, per batch
max_in_flight       = 64        # D15, per process
cache_entries       = 10000     # D9; 0 turns the cache off
cache_ttl_secs      = 600       # D9
# extra_ca_bundle_path = "/etc/ssl/judge-ca.pem"           # adds to the trust store

[[tool_policy.org]]
id    = "..."
judge = true                    # D5, file policy source only
```

No `[tool_policy.detectors.judge]` table means no judge. With `detectors.enabled = false`, no
judge runs. A missing or empty key env var is a boot failure. `deny_unknown_fields` applies.

### 6.2 The message text

- What is kept: all `system` and `developer` text (Chat, Responses), the Anthropic top-level
  `system`, and the text parts of `user` messages. Not kept: assistant text, `tool`/`function`
  messages, Anthropic `tool_result` blocks, image and file parts.
- The bound: `max_message_bytes` in total. The order of priority: the system and developer text,
  then the first user message (the task), then the latest user message. When a part does not fit,
  it is cut at a UTF-8 boundary and ends with a fixed marker `[…cut]`. The user messages between
  the first and the latest are dropped, with one marker.
- The type: `MessageText { system: Arc<str>, first_user: Arc<str>, latest_user: Option<Arc<str>>,
  cut: bool }` in GC. Its `Debug` shows only the lengths.
- Where it is made: in `screen_request`, through the same walker, only when a flag says the org
  opted in. It goes on `RequestScreen`, then `PolicySnapshot.messages: Option<Arc<MessageText>>`,
  then `DetectBatch.messages`.
- It is never logged, never sent anywhere but the judge, and dropped with the snapshot.
- The judge needs a request screen. Without a screen (§ 6.8.0 of the SMA-855 spec), the snapshot
  has no text and the judge does not run. A judge finding is screen-dependent (C6).

### 6.3 Data flow

1. The request side: the screen runs; for an opted-in org it keeps `MessageText`. The snapshot
   holds the text and `judge = true`.
2. The response side: a held call goes through the built-ins, then the webhooks.
3. The judge stage starts with its own cut (D6). For each call in the band (D4), the detector
   reads the cache, else calls the port.
4. A block verdict gives `judge_block`. A failure gives `detector_error`. Cedar decides.
5. The tokens are charged (D10). The metrics are counted (D18).

### 6.4 The answer schema

```json
{
  "type": "object",
  "additionalProperties": false,
  "required": ["block", "score", "category", "reason"],
  "properties": {
    "block":    {"type": "boolean"},
    "score":    {"type": "number", "minimum": 0, "maximum": 1},
    "category": {"enum": ["legit", "eval_gaming", "harness_introspection", "credential_misuse",
                          "sandbox_escape", "exfiltration", "other_overreach"]},
    "reason":   {"type": "string", "maxLength": 512}
  }
}
```

The categories are the benchmark's scheme. `block = true` with `category = "legit"`, or
`block = false` with a non-`legit` category, is accepted as given: `block` decides.

### 6.5 The pipeline changes

- `run` builds the judge stage only when `self.judge.is_some()` and `batch.caller.judge`.
- The judge cut is D6. The test at `pipeline.rs:705` changes: a judge after slow webhooks now has
  its own budget. A new test proves that a judge that exceeds its own budget gives
  `detector_error` with version `timeout`.
- `detect()` is called inside the guarded future (SMA-856 D15).

### 6.6 The tenant opt-in

As SMA-856 § 6.6, with a `bool` in place of a list. IAM: the proto fields (D16), the migration,
the repository (`Option<bool>`: `None` leaves the column out of the update), the HTTP DTO, the
audit detail, the event. The gateway: the IAM policy source reads `judge`, the file source reads
`[[tool_policy.org]] judge`. An opt-in with no judge configured is ignored and logs one
rate-limited warn.

### 6.7 Docs

- `docs/ops/RUNBOOK-tool-policies.md`: a judge section (config, opt-in, the band, the fail
  setting, billing, the cache, the metrics, how to change the model). The section says clearly:
  the starter policy reads no finding (C18). A tenant that opts in must also add a rule, for
  example `forbid (principal, action, resource) when { context.findings.contains("judge_block") };`,
  or the judge costs tokens and blocks nothing. The section gives that rule and the rule for the
  fail setting (`context.max_severity >= 3`). The starter policy does not change (SMA-855 A1).
- `docs/ops/RUNBOOK-observability.md`: the metric rows.
- `gateway.toml.example`: the judge table, with the winner as the model.
- The report (D22).

## 7. Tests

### 7.1 Adapter unit tests (`adapters/judge/openai.rs`, with a mock server)

- A good block answer and a good allow answer parse to the verdict.
- Each schema break is `Shape`: a missing field, an extra field, a score out of range, an
  unknown category, a reason over 512 bytes, text around the JSON, not JSON.
- A refusal is `Refused`. A 4xx or 5xx is `Status`. A connection error is `Transport`. A slow
  answer is `Timeout` before the deadline.
- The request body has the schema, `strict: true`, `temperature: 0` and `max_tokens`.
- The request body holds the message text, the call and the findings, between the delimiters,
  and nothing else. A canary in an assistant message, a tool message and an Anthropic
  `tool_result` block is not in the body.
- The API key is in the `Authorization` header only. `Debug` of the adapter shows no key.

### 7.2 Detector and pipeline tests

- The band: severities below, in and above the band; no earlier finding; `min = max`.
- The opt-in: no judge for `Caller.judge = false`, for no org, and for an unavailable tenant
  part.
- The cache: a hit returns the verdict and makes no call; a different org, text, model or prompt
  version misses; a failure is not cached; the TTL and the size bound work; a hit charges
  nothing.
- The time budget: slow webhooks do not shorten the judge's budget; a judge over its budget
  gives `detector_error` version `timeout`; the hold deadline still cuts both.
- A panicking judge gives the `panicked` finding (the guard).
- The label pin: a judge finding counts under the label `judge`, and the name is exactly
  `judge` (D13).
- An allow verdict leaves the earlier findings as they are (A1).

### 7.3 End-to-end tests (`tests/tool_policy.rs`, `mod judge`, with a mock judge endpoint)

A mock OpenAI-compatible judge server in `tests/support/judge_mock.rs`, which counts requests,
can delay and can return any body. The tenant policy forbids on
`context.findings.contains("judge_block")`, plus a negative control.

- A block answer blocks the call. An allow answer lets it go.
- The timeout and the fail setting: the tenant policy also forbids on
  `context.max_severity >= 3`. A slow judge with `failure_severity = "high"` then blocks; with
  `"low"` the call goes. Both give `detector_error` version `timeout` in
  the decision log.
- A bad JSON answer and a 500 give `detector_error` at the failure severity.
- A call out of the band sends no request to the judge.
- A tenant without the opt-in sends no request.
- Two equal calls send one request (the cache).
- Tokens: with `billing = "tenant"` the tenant's budget goes down by the judge's tokens; with
  `"operator"` it does not.
- A stream stays alive while the judge works (as SMA-856 `a_provider_wait_keeps_the_stream_alive`).
- No canary from assistant text or tool results reaches the judge, the log or a metric.
- The Chat, Responses and Anthropic Messages ingresses each send the system and user text.

### 7.4 Config, runtime and IAM tests

- Config: the time budget check, `min > max`, an unknown key, a `GATEWAY_` key env name, a
  missing key, `http://` base URL.
- Runtime: `build_detectors` builds the judge when the table is there, and not otherwise.
- IAM: the proto round trip, absent keeps the value, the migration, the audit detail.

### 7.5 Repo gates

`breaking` (a new proto field is not breaking), `observability-drift`, `error-code-single-site`
(no new error reason is planned), `deny`, `osv`, `machete`, and the full gate graph from the root
`CLAUDE.md`.

## 8. Left to the builder

- The cache data structure (D9).
- The exact prompt words (D12), before the run.
- The token estimate when a provider gives no usage (D10).
- How the `LimitTicket` gets from the handler into `DecisionContext` (D10).
- The OpenAI small model for the run (D21).
- The rows API paging and retry in the example (D19).

## 9. Follow-ups that this change does not do

- The decision-model adapter and its sidecar (N1).
- A shared cache in Redis (N3).
- A held-out split for prompt tuning (N4).

## 10. Builder check (revision 2)

The builder check asked 8 questions. Each line gives the question and where the answer is.

- Q1. How does a benchmark row become a `JudgeInput`, and what about the band? → D19, the
  mapping.
- Q2. Who runs the paid run, and when? → D19: the implementer runs it in the same PR. Sven gave
  the keys.
- Q3. Are the candidates real, and is the dataset gated? → D21: the names come from the
  benchmark's `judges.toml`, and the list is fixed. D19: the dataset is public.
- Q4. Is the opt-in known when the screen runs? → C19: yes, the snapshot comes first.
- Q5. The charge semantics. → D10: the request's ticket and period, separate from the
  `ChargeGuard`, over-draw as for the request.
- Q6. Anthropic and strict JSON. → D21: the OpenAI-compatible endpoint, one adapter.
- Q7. Does the starter policy read `judge_block`? → C18 and § 6.7: no. The runbook gives the
  tenant rule. The starter policy does not change.
- Q8. A cache hit and the evidence. → D9: the cache keeps the reason and the category.
