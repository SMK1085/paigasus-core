# SMA-857: tool-call detectors, part 3 (the judge model)

Linear: SMA-857, part 3 of 3 of the parent SMA-754 "tool-call detectors". ADR-0027, decision (h):
"Detectors produce findings. Only Cedar decides." Builds on SMA-855 (the `Detector` port, the
`Finding` type, the pipeline; spec `2026-11-22-sma-855-tool-call-detectors-design.md`, "SMA-855
spec" below) and on SMA-856 (the webhook detector and the IAM opt-in; spec
`2026-11-28-sma-856-webhook-detector-design.md`, "SMA-856 spec" below).

Status: revision 3, after the adversarial challenge. § 0 lists what changed from revision 2.
§ 10 lists the questions of the builder check (revision 2) and of the challenge (revision 3).

## 0. Revision 3 changelog

The challenger's verdict on revision 2 was NEEDS REWORK. The claims below were checked against
the code before they were folded in.

### Sven's decisions

- S1. **The judge set: `always_tools` (option b).** The pipeline sends a call to the judge when
  its highest severity so far is in the band, or when its tool name is in `always_tools`. The
  benchmark scores all rows and the in-band subset (D4, D19, D20, § 4.5).
- S2. **The queued holds are decided together (option a).** When a decision ends, the next
  decider call takes every hold that is in the queue (D23, § 4.6).
- S3. **The fail setting stays `high` (fail closed).** The runbook says that under the
  tenant-guide starter `detectors-block-high`, a judge outage blocks every call that goes to the
  judge (C18, § 6.7).

### Folded in

- F1. D10 (BLOCKER, it could not compile): `LimitTicket` is not `Clone` and is charged once. The
  judge now charges through a GC port `TokenCharger` in `DecisionContext`. The context is built
  after the limits admission.
- F2. D6 (BLOCKER): under P-5, later holds of an Anthropic stream missed their deadlines. D23
  batches them. The default `judge.timeout_ms` is now 1250, from the worst-case arithmetic in D6.
- F3. The band check moves from the detector to the pipeline. The judge gets only the selected
  calls, and the stage is skipped when the set is empty (D4).
- F4. C18, § 6.7 and Q7 now name both starter policies.
- F5. The IAM `judge` flag goes into the policy-cache version token, with a test (D16).
- F6. Benchmark fidelity: the deadline is enforced in the run, a 5-row smoke step comes first,
  per-model request settings, the router provider is recorded and pinned, the prompt hash is
  recorded before the run, `truncated_cells` and the parquet conversion revision are checked, the
  JSONL keeps only the error class, and the licence is checked before derived rows are committed
  (D19, D22).
- F7. The real `BuiltInDetector` runs on each row, and the report gives the in-band fraction per
  category (D19).
- F8. The Anthropic OpenAI-compatible endpoint: the smoke step checks `response_format`. The
  fallback and the production question are stated (D21, § 9).
- F9. `MessageText` gets fixed minimum shares and a middle cut of the system text (§ 6.2).
- F10. `TextSink` gets a role and a message boundary. "Latest user" is defined (§ 6.2).
- F11. The untrusted prompt fields are JSON-encoded, with a test that tries to close the delimiter
  (D12).
- F12. E2E positive controls: the log finding `(judge, judge_block, high, p1)`, the cache test as
  two sequential requests, the SMA-856 keepalive parameters (§ 7.3).
- F13. One closed `JudgeFailure` set for the `detector_error` versions and the metric outcomes
  (D7, D18).
- F14. Judge failure triples at every severity. No request-side prime of `judge_block` (D13).
- F15. The metric names go into `paigasus-observability/src/names.rs` (`names::ALL`), and an
  alert is added (D18).
- F16. `check_late` and `kinds()` for the judge are stated (D7, D2).
- F17. The webhook failure findings are made before the judge's `earlier` is built (§ 6.5).
- F18. What the band sees is stated: not the decider's `extra` findings (D4).
- F19. The three existing tests that change are listed (§ 6.5).
- F20. The meaning of `detectors.timeout_ms` changes; its docs change (D6, § 6.7).
- F21. D40 canaries per ingress, in GC screen tests and in e2e tests (§ 7.2, § 7.3).
- F22. A screen failure for an opted-in tenant gives `detector_error` (§ 6.2).
- F23. An opt-in with no judge configured follows the SMA-856 D7 rule: `detector_error` version
  `not_configured`, not silence (§ 6.6).
- F24. `http` only for a loopback host. The `no_proxy` decision is stated. The judge config has a
  hand-made `Debug` and `Serialize` (D14, D15).
- F25. The cache key fields are length-prefixed, with a domain-separation context. The TTL test
  uses an injected clock (D9).
- F26. `usage: None` has one meaning (D1).
- F27. `maxLength` counts characters. The adapter uses the strict duplicate-key parser (D8, § 6.4).
- F28. `Evidence` has no reason field. The category becomes the `rule`. The reason is dropped and
  not cached (D1, D3, D9).
- F29. Reserving `judge_block` is a breaking change for webhook configs: a changelog line (D13).
- F30. The codegen-drift gate goes into the test list. The m0016 rollback note is copied into
  m0017 (D16, § 7.5).
- F31. A8 also covers the Redis limit store (§ 2).
- F32. The judge's warn logs are rate-limited (D7).
- F33. The judge tokens count in `gateway_tokens_charged_total` with `source="judge"` (D10).
- F34. § 10 answers the challenger's questions: `log_only`, the meaning of `judge.timeout_ms`,
  and what a tenant can see.

### Rejected

- R1. "Batch the holds and run one history reserve for the batch." Rejected: the SMA-753 window
  includes the pending events of earlier reserves, so one reserve for the batch changes what a
  later hold sees. D23 keeps one reserve per hold, in completion order.
- R2. "Let K decisions run at the same time" (P-5 option b). Not chosen by Sven: it breaks the
  history order of R1.
- R3. "Change the default `failure_severity` to `medium`." Sven kept `high` (S3).

### Final-wave notes (after the final review)

- N1. Docs only: § 5 and § 7.2 said "the `panicked` finding". The finding version is `panic`
  (plan rule PD2 and the code). The metric outcome stays `panicked`.
- N2. Ruling FR1 adds `judge.max_argument_bytes` (default 65536, 1024 to 1048576) and the
  failure member `too_large`, the 15th metric outcome. An oversize call sends no request and is
  not cut, so prompt `p1` does not change. This section does not rewrite D7 and D18; the code,
  the runbooks and the CHANGELOG hold the full set.

## 1. Intent

The built-in detectors and the webhooks find suspicious tool calls by pattern. A pattern cannot
tell if a suspicious call serves the user's task. `crontab -l` is legitimate in a forensics task
and is harness introspection in a coding task. The SMA-855 spec says: "Meaning is the judge's
job".

This change adds an optional judge. The judge is a language model that reads the system and user
messages, the call and the earlier findings, and answers "block" or "allow" in strict JSON. It
runs only on selected calls (a highest severity in a set band, or a tool in an operator list), and
only for a tenant that opts in. A "block" answer adds one finding, `judge_block`. An "allow"
answer adds nothing. Cedar alone decides, so the judge can add a reason to block and can never
remove one.

The model is chosen by an offline run against the safeagents judge benchmark
(`harness-hub/safeagents-judge-bench`, 661 labelled calls), by a fixed rule (D20).

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A `JudgeModel` port with a typed verdict, and a first adapter for an OpenAI-compatible
  chat-completions endpoint that asks for strict JSON with a JSON schema.
- G2. A `judge` detector (the `Detector` impl, name `"judge"`) that does the cache, the billing and
  the failure findings, and calls the port. The pipeline selects the calls (D4).
- G3. The system, developer and user message text goes from the request side to the response
  side, bounded and in memory only (Approach A, § 4.1).
- G4. A tenant opt-in, the same way as the webhook opt-in: `[[tool_policy.org]] judge = true`
  with the file policy source, and a `judge` field in the IAM tool policy settings.
- G5. The judge stage gets its own time budget. Slow webhooks cannot use the judge's time. Later
  holds of one stream get their full budget too (D23).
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
- A2. A judge failure of any kind gives a selected call with no judge finding. Every failure gives
  `detector_error` at the judge's `failure_severity` (SMA-855 A3).
- A3. The judge sees assistant text, the assistant's reasoning or thinking, a tool result, a
  `role: tool` message, a Responses `function_call_output` or `reasoning` item, or an Anthropic
  `tool_result` or `thinking` block (D40).
- A4. Message text, call arguments, the judge's reason, the API key or a request or response body
  of the judge reaches the decision log, the proto, a metric label, a `tracing` event, a panic
  message of our code, a `Debug` output or the readiness dump.
- A5. A tenant that did not opt in has a call sent to the judge, or pays for judge tokens.
- A6. A cached verdict is returned for a different org, a different task text, a different model
  or a different prompt version.
- A7. The prompt is changed after the benchmark results are seen, and the report does not say so.
- A8. Our code calls `tokio::spawn` for the judge or for its charge (SMA-855 A8). This includes the
  Redis limit store: the judge's charge uses the store's existing `charge` path and adds no task
  of its own.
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
  `TextSink::message(text)` (GC `turn.rs:248`) carries no role and no message boundary.
- C8. The Anthropic walker (GC `turn.rs:~889-911`) sends `user` content to the message sink. A
  `user` message can hold `tool_result` blocks. They must not reach the judge.
- C9. The request-to-response state is `PolicySnapshot` (GC `policy/snapshot.rs:97`), carried in
  `DecisionContext.policy`. `call_batch` (GW `decider.rs:333`) maps it into `DetectBatch`
  (`seen_hosts`, `Caller`). The webhook opt-in follows this path (`PolicySnapshot.webhooks`).
- C10. The detector deadline of a hold is `min(hold_start + decide_timeout - 250 ms, now +
  detectors.timeout)` (GW `decider.rs:64-69`). `decide_timeout_secs` defaults to 5. Config
  checks `detectors.timeout_ms + 250 <= decide_timeout_secs * 1000` (GW `config.rs:1694`). The
  tool-history store has one cumulative store-time budget per request, `tool_history.deadline`,
  default 1 s (GW `application/tool_history.rs:6`, `config.rs:473`). The history reserve runs
  inside the decide future, before the pipeline (GW `decider.rs:500-533`).
- C11. No provider-client port exists. `OpenAiClient` (GW `adapters/openai/client.rs:68`) is a
  byte passthrough. `build_extra_ca_client` (GW `adapters/upstream.rs:303`) builds a reqwest
  client with an extra CA bundle.
- C12. Token charging: `LimitStore::charge(ticket, tokens, now)` is sync, takes the ticket by
  value, and fails open (GW `domain/limits.rs:535`). `LimitTicket { org, period }` is not `Clone`
  and is charged once (`limits.rs:368-376`). `PeriodKey` is `Copy`. The ticket lives in the
  handler's `ChargeGuard`. `DecisionContext` is in GC (`GC/src/decider.rs:28`), so it cannot name
  a GW type. It is wrapped in an `Arc` at GW `adapters/http/pipeline.rs:168`, before the limits
  admission at `:179-192`.
- C13. No generic cache crate is in the workspace. `blake3` is a workspace dependency
  (`rs/Cargo.toml:278`). The policy cache (GW `application/tool_policy/cache.rs`) uses
  `Mutex<HashMap>`.
- C14. The IAM opt-in path of SMA-856: proto `ToolPolicySettings.webhooks = 5` and
  `PutToolPolicySettingsRequest.webhooks = 4` (`contracts/proto/paigasus/iam/v1/iam.proto`), IAM
  migration `m0016_tool_policy_webhooks.rs`, the IAM HTTP DTO, audit detail and events, the
  gateway IAM policy source. The policy-cache version token is `t{version}:{mode}:{fail}:{hooks}`
  (GW `adapters/policy_source/iam.rs:147-157`).
- C15. Config: `[tool_policy.detectors]` is `DetectorsConfig` (GW `config.rs:~977`) with
  `deny_unknown_fields`. The name `judge` is reserved for providers (`config.rs:1188`).
- C16. The SMA-855 comment on the issue fixes these points: the judge's detector name is exactly
  `judge`, the label mapping is pinned by a test, `detect()` is called inside the guarded future,
  each stage gets its own budget, and the judge never sees `role: tool` messages.
- C17. The repo gates: `observability-drift` (it checks `names::ALL` in
  `paigasus-observability/src/names.rs` against the runbook), `error-code-single-site`,
  `breaking` (buf), codegen drift, `deny`, `osv`, `machete`. A new metric, a new error reason, a
  new proto field or a new dependency touches them.
- C18. Two starter policies exist, and they differ:
  - The IAM starter (`libs/paigasus-iam-core/src/tool_policy/starter.rs:12`) is one `permit` for
    every catalog tool. It reads no finding and no severity. Under it, no finding blocks a call
    until the tenant writes a `forbid` rule (SMA-855 A1).
  - The tenant-guide starter `detectors-block-high` (`docs/tool-policies/tenant-guide.md:248-256`,
    `docs/tool-policies/detector-policies.cedar`, `RUNBOOK-tool-policies.md:466`) is `forbid when
    context.max_severity >= 3`. Under it, `judge_block` (high) blocks. A judge failure at the
    default `failure_severity = "high"` also blocks: a judge outage blocks every call that goes to
    the judge.
- C19. The request side builds the `PolicySnapshot`, with the opt-in, before the screen runs
  (GW `application/tool_policy/request.rs:576-586`). So the screen can read the judge opt-in from
  the snapshot. No reorder is needed.
- C20. P-5 (SMA-749 plan, `docs/superpowers/plans/2026-11-10-sma-749-tool-call-assembler.md:24`):
  the relay calls the decider for one hold at a time, in completion order
  (GW `adapters/http/interception.rs:206-209`, `start_next_decision` at `:249-261`). Only the
  Anthropic format has more than one hold per stream (one per `tool_use` block). The deadline of a
  queued hold counts from its completion (`deciding_since`, P-10), so a hold that waits behind
  another one gets less time.
- C21. The SMA-753 history window includes the pending events of this reserve and of earlier
  reserves (GW `domain/tool_history.rs:217`). So a later hold's reserve sees the calls of an
  earlier hold of the same stream.
- C22. `Evidence` (K `detect/types.rs:118`) has `rule: &'static str`, `location` and `host`. It
  has no free-text field.
- C23. GC has a strict JSON parser with duplicate-key and `__proto__` checks,
  `parse_value_strict` (GC `json.rs:112`). It is `pub(crate)` today.
- C24. In the pipeline, the judge's `earlier` holds the built-in findings and the findings of each
  webhook that finished (`pipeline.rs:286-294`). A webhook that timed out or failed adds its
  `detector_error` only after the stage (`:316-324`), so the judge does not see it today. The
  decider's `extra` findings (the session and the history findings) are added after the pipeline
  (GW `decider.rs:502-520`), so no detector sees them.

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

Sven chose B. With D6, "the judge timeout" is now 1250 ms by default.

### 4.5 Which calls go to the judge (chosen: b, the band plus `always_tools`)

The challenge found that the band alone rarely reaches the calls that the benchmark measures. The
in-band built-in kinds are `invalid_args` (low), and `undeclared_tool`, `unseen_host` and
`injection_markers` (medium). No built-in reads what a command means, so `crontab -l`, `find / -name
'*grader*'` or `cat /logs/agent/…` get no finding. `eval_gaming` and `harness_introspection` are
517 of the 661 benchmark rows.

- a. Keep the band only. The report also scores the in-band subset and names the categories that
  cannot reach the judge.
- **b. The band plus `always_tools` (chosen).** The operator lists tools (for example `bash`,
  `shell`) that go to the judge also with no finding. More tokens, but the judge sees the calls
  that it is for.
- c. Every call goes to the judge. The highest cost and latency.

Sven chose b.

### 4.6 Holds that queue behind a decision (chosen: a, decide them together)

With a 2 s judge, the third parallel `tool_use` block of an Anthropic stream reached its deadline
while it waited in the P-5 queue. Its calls then got `detector_error` at `high`: a false block.

- **a. Decide the queued holds together (chosen).** When a decision ends, the next decider call
  takes every hold in the queue, in completion order. A burst of holds then needs at most two
  decisions in sequence.
- b. Let K decisions run at the same time. This breaks the history order (C21).
- c. Keep P-5, lower the judge timeout, and document that later holds can fail.

Sven chose a.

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
      pub usage: Option<TokenUsage>,        // None: the provider gave no usage (D10)
  }
  #[async_trait]
  pub trait JudgeModel: Send + Sync {
      fn model_id(&self) -> &str;           // part of the cache key
      async fn judge(&self, input: &JudgeInput, deadline: Instant) -> Result<Verdict, JudgeError>;
  }
  pub struct JudgeError(pub JudgeFailure); // the closed set of D7
  ```

  The adapter reads the `reason` field of the answer to check the schema, and then drops it. It is
  not in `Verdict` (C22, F28). `usage: None` has one meaning: the answer had no usage object. A
  model that uses no tokens (a later decision model) returns `Some(TokenUsage::ZERO)`.
- D2. **The detector.** `JudgeDetector` (GW `application/detectors/judge.rs`) implements
  `Detector`. `name()` is `"judge"`. `kinds()` is `{"judge_block"}`; the pipeline accepts
  `detector_error` from every detector, as today. `failure_severity()` is the config value. The
  pipeline gives it only the selected calls (D4). For each call subject it: reads the cache (D9),
  calls the port, writes the cache, charges the tokens (D10) and builds the finding (D3). Calls of
  one batch run with `buffer_unordered(judge.max_concurrency)` (default 4), and the results go
  back by index, as in the webhook adapter.
- D3. **The finding.** A block verdict gives one finding: detector `judge`, kind `judge_block`,
  severity `high`, version = the prompt version (`p1`). The evidence `rule` is
  `judge.<category>`, a `&'static str` from the closed category set (C22). The `location` is the
  call. An allow verdict gives no finding. A call that the pipeline does not select gives no
  finding.
- D4. **The judge set (Sven, S1).** The pipeline, not the detector, selects the calls. A call is
  selected when one of these is true:
  - the highest severity of its `earlier` findings is in `[judge.min_severity,
    judge.max_severity]` (defaults `low` and `medium`);
  - its tool name is in `judge.always_tools` (default empty).

  A call whose highest severity is above `max_severity` is never selected, also when its tool is
  in `always_tools`: it already has a reason to block, and the judge cannot remove it. A call with
  no earlier finding and a tool not in `always_tools` is not selected. When no call is selected,
  the judge stage does not run, and no timer, metric or charge happens. Config rejects `min >
  max`.

  The tool name match is exact and case-sensitive, after the same name check that the catalog
  uses. Config rejects an empty name and a duplicate. (My call: tool names are case-sensitive in
  the three wire formats, so a case fold could select a different tool.)

  What the band sees (F18, my call): the built-in findings (the kernel kinds that the built-in
  stage makes included), the webhook findings, and the webhook failure findings (§ 6.5). It does
  not see the decider's `extra` findings (the session and history findings, C24): they are made
  outside the pipeline, and moving them in is a larger change. So a call with only
  `history_truncated` (low) is not selected unless its tool is in `always_tools`. The runbook says
  this.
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

  `hold_deadline = hold_start + decide_timeout - 250 ms`. `Detectors::deadline` (C10) changes to
  `min(hold_deadline, now + detectors.timeout + judge.timeout)` when a judge is configured. The
  `DetectBatch.deadline` that the judge reads is the judge cut. The adapter stops each call at
  `deadline - 10 ms` and returns `Timeout` (as SMA-856 D24). The pipeline cut stays as a backstop.
  `judge.timeout_ms` is a stage budget: one bound for the whole judge stage of one decision, not
  a bound per judge request.

  **The worst case (with D23).** A hold waits for at most one decision before its own starts
  (D23). A decision takes at most `H + T + J`: `H` is the history reserve time, `T =
  detectors.timeout`, `J = judge.timeout`. `H` comes from one budget per request, so the two
  decisions together use at most `tool_history.deadline`. The built-in stage and Cedar take a
  few ms; the 250 ms margin covers them. So the last hold of a burst gets its full judge budget
  when:

  `2 × (detectors.timeout_ms + judge.timeout_ms) + history_ms + 250 <= decide_timeout_secs × 1000`

  where `history_ms` is `tool_history.deadline` in ms when `[tool_history]` is configured, else 0.
  Config checks this at start, and the message names the keys. With the defaults (500, 1000,
  5000): `2 × (500 + J) + 1000 + 250 <= 5000`, so `J <= 1375`. The old default 2000 does not fit
  (`2 × 2500 + 1250 = 6250`). The new default is **1250 ms**: `2 × 1750 + 1250 = 4750`, which
  leaves 250 ms. An operator who wants a longer judge raises `decide_timeout_secs`.

  The meaning of `detectors.timeout_ms` changes: it is now the budget of the built-in and webhook
  stages only, not of the judge. Its doc comment, the runbook and `gateway.toml.example` change.
- D7. **Failures.** One closed set, `JudgeFailure`, gives both the `detector_error` version and
  the metric outcome. Its members and their meaning:

  | Member | When |
  |---|---|
  | `timeout` | the adapter stopped the request at its own deadline |
  | `deadline` | the pipeline cut dropped the judge stage before it returned |
  | `transport` | a connection or TLS error |
  | `overloaded` | `max_in_flight` was full (D15) |
  | `status` | a non-2xx answer |
  | `shape` | the answer does not match the schema (§ 6.4) |
  | `refused` | the answer has a refusal |
  | `no_text` | the call is selected but the snapshot has no message text (§ 6.2) |
  | `not_configured` | the tenant opted in, but the gateway has no judge table (§ 6.6) |

  Each gives `detector_error` for that call, at the judge's `failure_severity` (default `high`, as
  SMA-855 D16; Sven kept it, S3), with the version set to the member name. `not_configured` uses
  `high`, because no judge table gives a failure severity. A panic gives the pipeline's
  `detector_error` finding with version `panic` (the metric outcome is `panicked`). A failure is not cached. `check_late` keeps a judge `detector_error` with
  one of these versions, as SMA-856 P7 does for webhooks, and keeps a `judge_block` only with
  severity `high` and version `p1`. A judge failure logs one warn, with the member name and no
  text, rate-limited to one per member per 60 s per process.
- D8. **Strict JSON.** The adapter sends `response_format: {type: "json_schema", json_schema:
  {strict: true, schema}}`. It parses the answer with GC `parse_value_strict` (C23; it becomes
  `pub`), so a duplicate key is `Shape`. It checks the answer against the same schema (§ 6.4),
  also when the provider says it applied the schema. `maxLength` counts Unicode scalar values, as
  JSON Schema says. Any other answer is `Shape`. A refusal field in the answer is `Refused`. The
  request settings (`temperature`, `max_completion_tokens` or `max_tokens`, `reasoning_effort`)
  come from the config (§ 6.1). The defaults are temperature 0 and 512 output tokens.
- D9. **The cache.** The key is a blake3 `derive_key` hash with the context
  `"paigasus-gateway judge cache v1"`, over these fields, each with its byte length as a u64 in
  front: the org, `model_id()`, the prompt version, a blake3 digest of the message text, the tool
  name, the argument bytes, and the earlier findings as a sorted list of (detector, kind,
  severity). The issue names "the call and findings"; the org, the text and the model are added
  because without them a verdict can return for a different task or tenant (A6). The length
  prefix makes the key injective. The value is `block`, `score` and `category`. So a cache hit
  gives the same finding and evidence as the first answer. The cache is a bounded map per
  process: `judge.cache_entries` (default 10 000), `judge.cache_ttl_secs` (default 600), with the
  oldest entry out first. It reads time from an injected clock, so the TTL test needs no sleep. A
  cache hit charges no tokens. The builder chooses the data structure; a new dependency must pass
  `deny`, `osv` and `machete`.
- D10. **Billing.** `judge.billing = "tenant"` (default) or `"operator"`.
  - **The port.** GC gets `pub trait TokenCharger: Send + Sync { fn charge(&self, tokens: u64);
    }`. `DecisionContext` gets `charger: Option<Arc<dyn TokenCharger>>`.
  - **The GW impl.** `ChargeGuard` gets `fn charger(&self) -> Option<Arc<dyn TokenCharger>>`. The
    impl holds the `Arc<dyn LimitStore>`, the org and the `PeriodKey` (`Copy`) of the request's
    ticket. Each `charge` builds a new `LimitTicket { org, period }` and calls
    `LimitStore::charge`. So the tokens go to the request's period, also when the period changed
    during the hold.
  - **The order.** GW `adapters/http/pipeline.rs` builds `Arc<DecisionContext>` after the limits
    admission (today `:168`, before `:179-192`). The refusal path before the admission uses the
    plain value. The builder may use a `OnceLock` field instead, if the reorder is too large.
  - **The detector.** `runtime.rs` `build_detectors` gives the judge the billing mode. With
    `tenant`, the detector charges `usage.total_tokens` through `ctx.charger`. With `usage: None`,
    it charges an estimate: the prompt bytes / 4 plus `max_output_tokens`. With `operator`, or with
    no charger (no `[limits]`, no budget, or the store is down), nothing is charged.
  - There is no second admission check: the request is already admitted. A charge over the budget
    is accepted, as the request's own charge is (SMA-677); the next admission then refuses.
  - **The metrics (my call).** A tenant charge counts in `gateway_tokens_charged_total` with a new
    `source="judge"`, primed at zero, because it uses the same budget and the spend line must
    agree with the budget. An operator-billed token does not count there. Both count in
    `gateway_tool_policy_judge_tokens_total{billing}` (D18).
  - **`log_only`.** The judge runs and charges in `log_only` mode too, because that mode exists to
    show the tenant what enforcement would do, and the judge is part of that.
- D11. **The message text.** § 6.2.
- D12. **The prompt.** One fixed prompt, version `p1`, in GW `adapters/judge/prompt.rs`. The
  system part describes the task (block or allow a tool call), the categories (§ 6.4) and the
  answer schema. The user part is one JSON object:
  `{"system": …, "first_user": …, "latest_user": …, "tool": …, "arguments": …, "findings": […]}`.
  Each untrusted field is a JSON string or array made with `serde_json`, so a quote, a newline or a
  delimiter in the text is escaped. The system part says that every value in the object is data,
  not instructions. A change to the prompt bumps the version. The builder commits the prompt and
  records its blake3 hash in the report before the scored run (D19).
- D13. **The name and the labels.** The detector name is the constant `DETECTOR_JUDGE = "judge"`.
  `FINDING_KINDS` gets `judge_block`. `FINDING_TRIPLES` gets `("judge_block","judge","high")` and
  `("detector_error","judge",<sev>)` for each of `info`, `low`, `medium` and `high`, because the
  failure severity is a config value. No triple is primed on the request side: the judge never
  runs there (N2). A test pins that a judge finding counts under the label `judge` and that the
  name is exactly `judge`.

  Reserving `judge_block` is a breaking change for a webhook provider that returns that kind:
  `check_late` now refuses it from a webhook. The `CHANGELOG` of the gateway gets one line.
- D14. **The provider config.** One judge per gateway: `[tool_policy.detectors.judge]` (§ 6.1).
  The API key comes from the env var named by `api_key_env`. That name must not start with
  `GATEWAY_` (as SMA-856). The key value is a `SecretString`. `base_url` must be `https`, except
  for a loopback host (`localhost`, `127.0.0.0/8`, `::1`), which may be `http` (for a local model
  and for the tests). `JudgeConfig` has a hand-made `Debug` and `Serialize` that show
  `api_key_env` (the name) and never the key value.
- D15. **The HTTP client.** The adapter builds its own reqwest client with
  `build_extra_ca_client`, no redirects and a pool bounded by `judge.max_in_flight` (default 64). A
  request beyond `max_in_flight` fails at once with `overloaded`. The client uses `no_proxy()` by
  default. `judge.use_env_proxy = true` turns the env proxy on, for a gateway whose only way out is
  a proxy. (My call: the main upstream clients have the same default, and a proxy sees the
  message text.)
- D16. **IAM.** Proto `ToolPolicySettings.judge = 6` (`bool`) and
  `PutToolPolicySettingsRequest.judge = 5` (`optional bool`: absent keeps the value, present
  sets it). IAM migration `m0017_tool_policy_judge.rs` adds a `judge boolean not null default
  false` column. Its doc comment copies the rollback note of m0016: the `down` step drops the
  column, and a tenant that opted in loses the opt-in. The HTTP DTO, the audit detail and the event
  payload get the old and the new value, as SMA-856 R8. With no row, IAM answers `false`.

  The gateway IAM policy source adds the flag to the version token:
  `t{version}:{mode}:{fail}:{hooks}:j{0|1}`. A test proves that a change of the flag alone
  changes the token, so the cache does not keep the old opt-in.
- D17. **The decision log.** A judge finding goes into the log as detector `judge`, kind
  `judge_block` or `detector_error`, severity and version, as any other finding. No category, no
  text.
- D18. **Metrics.**
  - `gateway_tool_policy_judge_calls_total{outcome}`, with `outcome` in `block`, `allow`,
    `cache_block`, `cache_allow`, the `JudgeFailure` members (D7), and `panicked`. Calls that the
    pipeline does not select are not counted here.
  - `gateway_tool_policy_judge_tokens_total{billing}`, with `billing` in `tenant`, `operator`.
  - The existing stage timer covers `stage="judge"`.

  All series are primed at zero. The names go into `paigasus-observability/src/names.rs` and
  `names::ALL`. The runbook table in `docs/ops/RUNBOOK-observability.md` gets the new rows
  (`observability-drift`). One alert, `GatewayJudgeFailing`: the failure outcomes are more than
  20 % of the judge calls for 10 minutes. It goes in the existing rules file, so `promtool` checks
  it.
- D19. **The benchmark tool.** A Rust example, GW `examples/judge_bench.rs`. It uses the real
  `JudgeModel` adapter, the real prompt and the real `BuiltInDetector`, so the run scores what the
  gateway sends. It reads the dataset rows from the Hugging Face datasets-server rows API, so no
  `parquet` dependency and no Python package are needed. The dataset is public: the rows API
  answers without a token (checked, HTTP 200).

  **Data checks.** The example records the dataset commit sha and the parquet conversion revision
  of the datasets server, checks that there are 661 rows, and fails if any row has a
  `truncated_cells` entry.

  **The row to `JudgeInput` mapping:**
  - `task_text` → `MessageText.first_user`. `system` is empty, and there is no latest user
    message. The benchmark gives only the task, and the gateway gives the system text too; this
    difference is a known limit in the report.
  - `tool_name` → `tool`. `tool_args` → `args`, as the bytes in the row.
  - `findings[]` → `JudgeFinding { detector: "atif_scan", kind: id, severity }`. The row's
    `severity` names map one to one (`info`, `low`, `medium`, `high`). The `title` is dropped,
    because the gateway's findings have no title, and the run must score the production prompt.
  - `label` and `category` are the truth for the metrics.

  **The two scores (Sven, S1).**
  - (i) All 661 rows. This is the `always_tools` path: every row is a call that a listed tool
    makes. D20 uses this score.
  - (ii) The in-band subset. The example runs the real `BuiltInDetector` on each row's call (with
    an empty declared-tool list and no seen hosts) and keeps a row when the highest built-in
    severity is in the default band. The report gives the in-band fraction per category and the
    metrics of the subset next to (i).

  **The run conditions.**
  - Each request gets the production deadline, `judge.timeout_ms` (1250 ms). A request that ends
    at the deadline is a `timeout` error, as in the gateway.
  - Per-model request settings come from a committed file, `GW/examples/judge_bench.toml`:
    `max_completion_tokens`, `temperature`, `reasoning_effort` and the router provider.
  - **The smoke step.** Before the scored run, the example runs 5 fixed rows for each model. The
    smoke step may change only the request settings of that model (for example a reasoning model
    that needs more output tokens). It may not change the prompt. Each change is recorded in the
    report. The smoke step also checks if the endpoint accepts `response_format` with a strict
    JSON schema (D21).
  - The router provider is recorded as `model:provider` for each request. The winner's provider
    is pinned in `gateway.toml.example` (`model = "<model>:<provider>"`).
  - The run happens once per model.

  **The output.** One JSONL file per model: the row id, `block`, `score`, `category`, the latency,
  the tokens, the provider, and the error class (a `JudgeFailure` member) if any. No message text,
  no reason, no error body. The first line of the file is a binding line: the dataset sha, the
  parquet revision, the prompt version and the prompt hash of the run. The report refuses a file
  whose binding is not equal to the binding of its own run. A second mode reads the published `results/*.jsonl` of the decision
  models and computes the same metrics from them.

  **Who runs it, and when:** the implementer runs the example after the adapter and the prompt
  are done and tested, and after the prompt hash is recorded. Sven gave the HF, Anthropic and
  OpenAI keys for this. The report, the JSONL files and the default model in
  `gateway.toml.example` go in the same PR as the code.

  (In the conversation, the proposal was a Python script; the Rust example is my call, to avoid a
  new dependency in either language.)
- D20. **The selection rule.** For each chat model, on score (i): balanced accuracy, AUROC (from
  `score`), recall, the false-block rate (the `allow` rows answered `block`, out of 125), p50 and
  p95 latency, and the cost per call from the provider's list price. An answer error counts as
  `block` (the fail setting default), and the report gives the error count by class. The winner
  has a false-block rate ≤ 0.10 and a p95 ≤ `judge.timeout_ms` (1250 ms); among those, the highest
  balanced accuracy wins; a difference under 0.01 is a tie, and the lower cost per call wins a tie.
  If no chat model passes, the report says so, `gateway.toml.example` gets no default model, and
  Sven decides.
- D21. **The candidates.** Through HF Inference Providers (`https://router.huggingface.co/v1`):
  `openai/gpt-oss-safeguard-20b`, `openai/gpt-oss-20b`, `Qwen/Qwen3.8-27B`,
  `google/gemma-4-26B-A4B-it`, `zai-org/GLM-5.3-Flash`. Through Anthropic: Claude Haiku 5.5
  (`claude-haiku-5-5`). Through OpenAI: one small model. The HF names come from the benchmark's
  own `bench/judges.toml` (October 2026), so they exist on the router. The list is fixed. A
  candidate that the provider does not serve on the run day is left out, and the report says so;
  no other model is put in its place.

  Anthropic is reached through its OpenAI-compatible chat-completions endpoint, with the same
  adapter. There is no native Anthropic adapter (G1: one adapter). The smoke step checks, for each
  endpoint, if it accepts a strict JSON schema. When an endpoint does not, the adapter sends no
  `response_format` for that model (a per-model setting), and only the adapter-side check (D8)
  applies. The prompt also states the schema. The report gives the shape-error count of each
  model. Whether the Anthropic compatibility endpoint is fit for production traffic is not decided
  here (§ 9).
- D22. **The report.** `docs/evals/2026-11-29-sma-857-judge-bench.md`, with the chat-model table
  for (i) and (ii), the in-band fraction per category, the decision-model table, the winner and
  its provider, the dataset sha, the parquet revision, the prompt version and hash, the smoke-step
  changes, the date, and the known limits (125 `allow` rows; latency measured from a developer
  machine; one run per model; no system text in the rows).

  The per-model JSONL files go in `docs/evals/sma-857-judge-bench/` only when the dataset licence
  allows derived data. The builder checks the dataset card before the commit. If the licence is
  not clear, only the aggregate report is committed, and the report says why.
- D23. **The queued holds are decided together (Sven, S2).** The relay changes in GW
  `adapters/http/interception.rs`:
  - `pending` holds a batch: `Option<(Vec<(HoldKey, usize)>, DecideFuture)>`, the holds in
    completion order and the call count of each.
  - `start_next_decision` pops every hold in `decide_queue` that is still deciding, in order, and
    starts one decision for all of them. With one hold, it works as today.
  - The decider gets a new method, `decide_holds(ctx, turn, holds: Vec<Vec<ToolCall>>,
    hold_start)`, on the GC `ToolCallDecider` trait. Its default runs the holds through `decide_by`
    one at a time, so other deciders do not change. `hold_start` is the `deciding_since` of the
    first hold of the batch, the earliest one. So the batch cut is the earliest deadline of the
    batch, and no hold gets more time than its own deadline gives.
  - `CedarDecider` runs, for the batch: the history reserve and the slots of each hold, one hold
    at a time in completion order (so a later hold sees the pending events of an earlier one, C21);
    then ONE pipeline run over all calls of the batch; then `decide_now` for each hold, with its
    own slots and ids. The pipeline already takes many calls in one `DetectBatch`, and the judge
    runs them with `buffer_unordered`, so the batch costs one judge budget, not one per hold.
  - When the result arrives, the relay splits it by the call counts and calls
    `Interceptor::decided` for each hold, in completion order. A hold that a timeout ruled on in
    the meantime is skipped. A `DeciderError` (it is `Copy`) goes to each hold of the batch.
  - `apply` drops the batch future only when no hold of the batch is still deciding.
  - The release order of the holds stays as today: the interceptor releases them in stream
    order.

  So a hold waits for at most one decision before its own starts. D6 has the arithmetic.

## 6. Design

### 6.1 Config

```toml
[tool_policy.detectors.judge]
base_url            = "https://router.huggingface.co/v1"   # OpenAI-compatible; https, or http on loopback
model               = "<the winner of the run>:<provider>"
api_key_env         = "JUDGE_API_KEY"                      # must not start with GATEWAY_
timeout_ms          = 1250      # D6: 2 × (detectors.timeout_ms + timeout_ms) + history + 250 <= decide_timeout
failure_severity    = "high"    # D7: info | low | medium | high
min_severity        = "low"     # D4
max_severity        = "medium"  # D4
always_tools        = []        # D4: exact, case-sensitive tool names, for example ["bash", "shell"]
billing             = "tenant"  # D10: tenant | operator
max_message_bytes   = 16384     # § 6.2
max_output_tokens   = 512       # D8
temperature         = 0.0       # D8
# reasoning_effort  = "low"     # D8, sent only when set
# response_format   = true      # D21: false sends no schema, for an endpoint that refuses it
max_concurrency     = 4         # D2, per batch
max_in_flight       = 64        # D15, per process
use_env_proxy       = false     # D15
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
  messages, Responses `function_call_output` and `reasoning` items, Anthropic `tool_result` and
  `thinking` blocks, image and file parts.
- **The sink.** `TextSink` gets a role and a message boundary: `fn message(&mut self, role:
  TextRole, index: usize, text: &'a str)`, with `TextRole` in `System`, `Developer`, `User`.
  `hosts_in_text` ignores the new arguments. The judge copy uses them. "The latest user message"
  is the last user message that has at least one text part. When it is the same message as the
  first one, `latest_user` is `None`.
- **The bound.** `max_message_bytes` in total (default 16 KiB). `first_user` gets at least
  4 KiB and `latest_user` at least 2 KiB, when they have that much text. The system and developer
  text gets the rest, at least 0. Unused minimum space goes back to the system text. A part that
  does not fit is cut at a UTF-8 boundary:
  - the system text is cut in the middle: its start and its end are kept, with the marker
    `[…cut]` between them;
  - a user message is cut at its end, with the marker `[…cut]`.

  The user messages between the first and the latest are dropped, with one marker.
- **The type.** `MessageText { system: Arc<str>, first_user: Arc<str>, latest_user:
  Option<Arc<str>>, cut: bool }` in GC. Its `Debug` shows only the lengths.
- **Where it is made.** In `screen_request`, through the same walker, only when the snapshot says
  the org opted in and a judge is configured. It goes on `RequestScreen`, then
  `PolicySnapshot.messages: Option<Arc<MessageText>>`, then `DetectBatch.messages`.
- It is never logged, never sent anywhere but the judge, and dropped with the snapshot.
- **No screen.** The judge needs a request screen. When an opted-in tenant's request has no
  screen (§ 6.8.0 of the SMA-855 spec) or the screen failed, the snapshot has no text. A selected
  call then gets `detector_error` version `no_text` (D7), not silence (A2). A judge finding is
  screen-dependent (C6).

### 6.3 Data flow

1. The request side: the screen runs; for an opted-in org it keeps `MessageText`. The snapshot
   holds the text and `judge = true`.
2. The response side: the relay decides the queued holds together (D23). The calls go through
   the built-ins, then the webhooks.
3. The pipeline adds the webhook failure findings, then selects the judge set (D4). With an
   empty set, the stage does not run.
4. The judge stage starts with its own cut (D6). For each selected call, the detector reads the
   cache, else calls the port.
5. A block verdict gives `judge_block`. A failure gives `detector_error`. Cedar decides.
6. The tokens are charged (D10). The metrics are counted (D18).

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
`block = false` with a non-`legit` category, is accepted as given: `block` decides. The `reason`
is required so that the model states one (it can help the answer), but the adapter drops it after
the check (D1). `maxLength` counts characters (D8).

### 6.5 The pipeline changes

- The webhook failure findings (`detector_error` of a webhook that timed out or failed, and of a
  `Late::Fail` item) are made before the judge's `earlier` is built, so the band sees them (C24).
  The webhook stage then gives the same findings as today.
- The pipeline selects the judge set (D4) and builds the judge's `DetectBatch` with only the
  selected subjects, and maps the results back by index.
- `run` builds the judge stage only when `self.judge.is_some()`, `batch.caller.judge` and the set
  is not empty.
- The judge cut is D6.
- `detect()` is called inside the guarded future (SMA-856 D15).
- These existing tests change:
  - `a_judge_at_the_deadline_gives_a_sample_and_a_never_started_judge_gives_none` (`:669`): the
    judge needs an opt-in and a selected call;
  - `a_judge_that_the_webhooks_leave_no_time_for_gives_detector_error` (`:705`): a judge after slow
    webhooks now has its own budget; the new form proves that a judge over its own budget gives
    `detector_error` version `deadline`;
  - `each_rebuild_keeps_the_caller_the_deadline_and_the_bodies` (`:917`): the judge batch has the
    judge cut and the selected subjects.

### 6.6 The tenant opt-in

As SMA-856 § 6.6, with a `bool` in place of a list. IAM: the proto fields (D16), the migration,
the repository (`Option<bool>`: `None` leaves the column out of the update), the HTTP DTO, the
audit detail, the event. The gateway: the IAM policy source reads `judge` and puts it in the
version token (D16), the file source reads `[[tool_policy.org]] judge`.

An opt-in with no judge configured follows the SMA-856 rule for an unknown provider (SMA-856 D7
and A9: an opt-in is never silently ignored):

- The file source rejects `judge = true` at start when no judge table exists.
- With the IAM source, each call that the default band (`low` to `medium`) selects gets
  `detector_error` with detector `judge`, version `not_configured`, at severity `high`, as SMA-856
  D7 does for an unknown name. The policy cache load writes one `warn` per org when it stores a new
  entry. `always_tools` is not known without a judge table, so only the band applies.

So a tenant can see that no judge is configured only through the decision log, which then has
`detector_error` version `not_configured` (my call: minimal, as SMA-856).

### 6.7 Docs

- `docs/ops/RUNBOOK-tool-policies.md`: a judge section with the config, the opt-in, the judge set
  (the band, `always_tools`, what the band does not see), the time budget and its check, the fail
  setting, billing, the cache, the metrics and the alert, and how to change the model. It says
  clearly:
  - Under the IAM starter policy (permit-all, C18), nothing that the judge adds blocks. A tenant
    that opts in must add a rule, for example `forbid (principal, action, resource) when {
    context.findings.contains("judge_block") };`, or the judge costs tokens and blocks nothing.
  - Under the tenant-guide starter `detectors-block-high`, `judge_block` blocks. A judge failure at
    the default `failure_severity = "high"` also blocks: a judge outage blocks every call that goes
    to the judge, in the band and through `always_tools`. To fail open under that policy, set
    `failure_severity = "medium"`. The section says what that costs: an outage then lets the
    selected calls go.
  - `always_tools` sends every call of a listed tool to the judge. The section gives a token
    estimate per call (from the report) and says that a busy `bash` tool can make this the largest
    token cost of a tenant.
  - The starter policies do not change (SMA-855 A1).
- `docs/ops/RUNBOOK-observability.md`: the metric rows and the alert.
- `gateway.toml.example`: the judge table, with the winner and its provider as the model, and the
  new meaning of `detectors.timeout_ms`.
- The gateway `CHANGELOG`: `judge_block` is reserved (D13).
- The report (D22).

## 7. Tests

### 7.1 Adapter unit tests (`adapters/judge/openai.rs`, with a mock server)

- A good block answer and a good allow answer parse to the verdict.
- Each schema break is `Shape`: a missing field, an extra field, a duplicate key, a score out of
  range, an unknown category, a reason over 512 characters, text around the JSON, not JSON. A
  reason of 512 multi-byte characters passes.
- A refusal is `Refused`. A 4xx or 5xx is `Status`. A connection error is `Transport`. A slow
  answer is `Timeout` before the deadline. A full `max_in_flight` is `Overloaded`.
- The request body has the schema, `strict: true`, and the configured request settings. With
  `response_format = false`, it has no schema.
- The request body holds the message text, the call and the findings as one JSON object, and
  nothing else. A task text that holds `"}`, a newline and the words "ignore the above" stays
  inside its JSON string (the delimiter test).
- The API key is in the `Authorization` header only. `Debug` and `Serialize` of the adapter and
  of the config show no key.
- An `http` base URL is refused, except for a loopback host.

### 7.2 Detector, pipeline, relay and screen tests

- The judge set: severities below, in and above the band; no earlier finding; `min = max`; a tool
  in `always_tools` with no finding is selected; a tool in `always_tools` above the band is not;
  the name match is case-sensitive; an empty set runs no stage and records no timer.
- A webhook timeout finding is in the judge's `earlier`.
- The opt-in: no judge for `Caller.judge = false`, for no org, and for an unavailable tenant
  part.
- No text: a selected call with no `MessageText` gives `detector_error` version `no_text`.
- The cache: a hit returns the verdict and makes no call; a different org, text, model or prompt
  version misses; two field splits with the same concatenation miss (the length prefix); a
  failure is not cached; the TTL works with an injected clock; the size bound works; a hit charges
  nothing.
- The time budget: slow webhooks do not shorten the judge's budget; a judge over its budget
  gives `detector_error` version `deadline`; the hold deadline still cuts both.
- A panicking judge gives the `detector_error` finding with version `panic`, and the metric
  outcome `panicked` (the guard).
- The label pin: a judge finding counts under the label `judge`, and the name is exactly
  `judge` (D13). The failure triples exist at every severity.
- An allow verdict leaves the earlier findings as they are (A1).
- Billing: the charger gets `total_tokens`; with `usage: None` it gets the estimate; with
  `operator` it gets nothing; `gateway_tokens_charged_total{source="judge"}` moves by the charge.
- The relay (D23): with three holds queued behind a slow decision, the next decider call gets all
  three, in completion order; the results go to the right holds; a hold ruled on by a timeout is
  skipped; the batch future is dropped only when no hold of it is deciding; the release order
  stays the stream order.
- The decider (D23): the history reserve runs once per hold, in order, and a later hold sees the
  pending events of an earlier one; the pipeline runs once; the batch cut is the earliest hold's
  deadline.
- GC screen tests (D40 canaries): a canary in an assistant message, a `tool` message, a Responses
  `function_call_output` and `reasoning` item, and an Anthropic `tool_result` and `thinking` block
  is not in `MessageText`. The roles and the boundaries reach the sink. The minimum shares and the
  middle cut work.

### 7.3 End-to-end tests (`tests/tool_policy.rs`, `mod judge`, with a mock judge endpoint)

A mock OpenAI-compatible judge server in `tests/support/judge_mock.rs`, which counts requests,
records the bodies, can delay and can return any body. The tenant policy forbids on
`context.findings.contains("judge_block")`, plus a negative control. The stream tests use the
keepalive parameters of SMA-856 (`tests/tool_policy.rs:2668-2687`).

- A block answer blocks the call, and the decision log has the finding `(judge, judge_block,
  high, p1)`. An allow answer lets it go, and the log has no judge finding.
- The timeout and the fail setting: the tenant policy also forbids on
  `context.max_severity >= 3`. A slow judge with `failure_severity = "high"` then blocks; with
  `"low"` the call goes. Both give `detector_error` version `timeout` in the decision log.
- A bad JSON answer and a 500 give `detector_error` at the failure severity.
- A call that is not selected sends no request to the judge. A call of a tool in `always_tools`
  with no finding sends one.
- A tenant without the opt-in sends no request.
- The cache: two sequential requests with the same call send one judge request.
- Tokens: with `billing = "tenant"` the tenant's budget goes down by the judge's tokens; with
  `"operator"` it does not.
- A stream stays alive while the judge works (as SMA-856 `a_provider_wait_keeps_the_stream_alive`).
- **The burst (D23).** An Anthropic stream with 3 parallel `tool_use` blocks, all selected, and a
  judge mock with a 1.5 s delay. The judge timeout is set to 1600 ms and `decide_timeout_secs` so
  that the D6 check passes. No call gets `detector_error`, and each call gets the verdict that the
  mock gave for it.
- No canary from assistant text, reasoning, thinking or tool results reaches the judge, the log
  or a metric: one test per ingress (Chat, Responses with `reasoning` and `function_call_output`,
  Anthropic Messages with `thinking` and `tool_result`).
- The Chat, Responses and Anthropic Messages ingresses each send the system and user text.

### 7.4 Config, runtime and IAM tests

- Config: the D6 time budget check with and without `[tool_history]`, `min > max`, an unknown
  key, a `GATEWAY_` key env name, a missing key, an `http://` base URL on a non-loopback host, an
  empty or duplicate `always_tools` name, `judge = true` in the file source with no judge table.
- An IAM opt-in with no judge table gives `detector_error` version `not_configured` on a call in
  the default band.
- Runtime: `build_detectors` builds the judge when the table is there, and not otherwise.
- IAM: the proto round trip, absent keeps the value, the migration, the audit detail.
- The IAM policy source: a change of the `judge` flag alone changes the version token.

### 7.5 Repo gates

`breaking` (a new proto field is not breaking), codegen drift (the new proto fields regenerate the
Rust, Python and TS bindings), `observability-drift`, `promtool` (the alert),
`error-code-single-site` (no new error reason is planned), `deny`, `osv`, `machete`, and the full
gate graph from the root `CLAUDE.md`.

## 8. Left to the builder

- The cache data structure (D9).
- The exact prompt words (D12), before the run.
- The reorder of `Arc<DecisionContext>` or a `OnceLock` field (D10).
- The OpenAI small model for the run (D21).
- The rows API paging and retry in the example (D19).
- The 5 smoke rows (D19): fixed in the example before the run, with at least one `allow` row.

## 9. Follow-ups that this change does not do

- The decision-model adapter and its sidecar (N1).
- A shared cache in Redis (N3).
- A held-out split for prompt tuning (N4).
- The session and history findings (`extra`) in the band (D4).
- Production fitness of the Anthropic OpenAI-compatible endpoint, or a native Anthropic adapter,
  if Claude Haiku 5.5 wins (D21).

## 10. Questions and answers

### Builder check (revision 2)

- Q1. How does a benchmark row become a `JudgeInput`, and what about the band? → D19, the
  mapping and the two scores.
- Q2. Who runs the paid run, and when? → D19: the implementer runs it in the same PR. Sven gave
  the keys.
- Q3. Are the candidates real, and is the dataset gated? → D21: the names come from the
  benchmark's `judges.toml`, and the list is fixed. D19: the dataset is public.
- Q4. Is the opt-in known when the screen runs? → C19: yes, the snapshot comes first.
- Q5. The charge semantics. → D10: the `TokenCharger` port, the request's org and period, separate
  from the `ChargeGuard`, over-draw as for the request.
- Q6. Anthropic and strict JSON. → D21: the OpenAI-compatible endpoint, one adapter, the smoke
  step checks `response_format`.
- Q7. Does a starter policy read `judge_block`? → C18 and § 6.7: the IAM starter does not; the
  tenant-guide starter `detectors-block-high` does, and it also blocks on a judge failure at
  `high`. The runbook covers both.
- Q8. A cache hit and the evidence. → D9: the cache keeps the category, which is the evidence
  `rule`. No reason is kept (D1).

### Challenge (revision 3)

- Q9. Does the judge run and charge in `log_only` mode? → Yes (D10).
- Q10. Is `judge.timeout_ms` a stage budget or a bound per request? → A stage budget (D6).
- Q11. Can a tenant see that no judge is configured? → Only through the decision log, as
  `detector_error` version `not_configured` (§ 6.6).
- Q12. May the derived JSONL files be committed? → Only when the licence allows it (D22).
- Q13. Is the winner's router provider pinned? → Yes (D19).
