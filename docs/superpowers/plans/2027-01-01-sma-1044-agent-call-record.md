# SMA-1044: the record of each call to an external agent — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each authenticated `POST /agents/{label}/ag-ui` gives exactly one content-free record, and the
call never waits for the record.

**Architecture:** The handler makes one `AgentCallDraft` as its first step. Its `Drop` gives one record to
the port `AgentCallLog`. The port has a log-line adapter (the default) and an adapter on a second lane of
the decision log code: a queue in the process, a Redis stream, a relay, and the JetStream stream
`GATEWAY_AGENT_CALLS`. The two lanes share code and share no task, connection, key or metric.

**Tech Stack:** Rust (edition 2024, axum, tokio, prost, async-nats, redis), protobuf with buf, NATS
JetStream, Prometheus rules with promtool, bash.

**Spec:** `docs/superpowers/specs/2027-01-01-sma-1044-agent-call-record-design.md`. Sections 15, 18 and 19
win over the earlier sections.

`GW` is `rs/crates/services/paigasus-gateway`. `CORE` is `rs/crates/libs/paigasus-gateway-core/src`.

## Global Constraints

- One pull request with ordered commits. Nobody merges it in this plan.
- Work only in the worktree of the branch `feature/sma-1044-gateway-agent-call-audit-record`.
- Start each shell with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run `cargo` from `rs/`.
- Before each commit with Rust: `cargo fmt --check` and
  `cargo clippy --locked -p paigasus-gateway --all-targets -- -D warnings`. Dead code fails clippy. A `pub` item of
  the library crate is not dead code. A private item, a `pub(crate)` item and a field that nobody reads are.
- Use conventional commits with a workspace scope, in STE. End each message with
  `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Never use `--no-verify`.
- Each new source file starts with the SPDX header `Apache-2.0`.
- No agent host migration and no change of `agents.proto`. If a step needs one, stop and report.
- Keep the edits in `GW/src/application/agent_run.rs` and in `names.rs` local and additive: a different
  session will change these files later.
- The names, fields and exits of the lines `agent run ended` and `agent call refused` stay. They get only
  the new field `call_id`. The metric `gateway_agent_runs_total` and its 17 outcomes stay.
- The record holds no message text, tool argument, state, credential, agent URL or address, framework, agent
  error text, input rule text or client `threadId`.
- The call lane: Redis key `<key_prefix>:agent_calls`; stream `GATEWAY_AGENT_CALLS`; subjects
  `gateway.agent_call.<org>` and `gateway.agent_call._none`; user `gateway-agent-call-publisher`; inbox
  `_INBOX_GW_CALL`; breaker role `agent_call_log`; metrics `gateway_agent_call_log_*`.
- The stream: file storage, limits retention, 1 replica, discard old, 2592000 s, 5 % of the account disk,
  500000 messages for each subject, duplicate window 120 s, maximum message size 16384 bytes.
- The settings block is `[agents.call_log]`, default off. It reads no value of `[decision_log]`.
- The gateway never makes the stream and has no create grant.
- The decision lane does not change its behaviour. Its tests pass with no change of an assertion.
- A test reads Redis only through `redis-cli` (gate `repo:redis-connect-single-site`).
- To restore after a mutation check, apply the edit again by hand. Never use `git checkout --`.

## Review Focus

These cases follow from the spec, and the spec names no test for them. The owning task has the test.

1. **The body holds the key `resume` and a second fault** (bad JSON, or a duplicate key). The parser checks
   the keys first, so it can report the other fault. `resume` is then false. Task 9 pins this limit.
2. **A foreign entry is in the Redis key of the call lane** (bytes that are no `AgentCallEvent`, or an
   `org_id` that is no canonical UUID). The relay must delete the entry, count `publish_rejected` and go on. Task 11.
3. **A label that is not UTF-8, or that is 65 bytes long.** The record has an empty `label` and the reason
   `NO_ROUTE`. Task 9.
4. **The wall clock goes back during a call.** `duration_ms` comes from `Instant`, so it stays correct. Task 4.
5. **The second question to IAM fails after the first one said "yes"** (a person whose org was not known). The
   org stays confirmed, and the record goes to the subject of that org. Task 9.

---

### Task 1: Measure the two open questions of the code

Nobody verified these points (spec section 17). The results decide parts of Tasks 6, 8 and 9. All code of
this task is temporary. Only the section "Measurement results" of this plan goes into the commit.

**Files:**
- Modify: `docs/superpowers/plans/2027-01-01-sma-1044-agent-call-record.md` (section "Measurement results")
- Temporary: `GW/tests/measure_sma_1044.rs`, and a temporary guard in `GW/src/adapters/http/agents.rs`

**Interfaces:**
- Produces: the decisions M1 (form of the log line) and M2 (reason of a client that closes during the body).

- [ ] **Step 1: M1, the field count.** In the temporary test, write one `tracing::info!` event with 36 named
  fields plus the message, with the exact names of section "The fields of the line" in Task 6. Use
  `Option<&str>`, `Option<u64>`, `bool`, `u64` and `%Uuid` values, because the real line uses them. Capture it
  with `paigasus_logging::test_support::capture_json("info", None)`. The function is in
  `rs/crates/libs/paigasus-logging/src/test_support.rs:108`, not in the gateway as the spec says.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --test measure_sma_1044`.
  If it compiles, parse the line with `serde_json` and count the keys of `fields`: 36 and `message`. Then
  the line has **form A**: one field for each value. If it does not compile, or a key is missing, the line has
  **form B**: the ids as fields, and the other values as one JSON object in the field `record`.
- [ ] **Step 3: M2, the closed client.** Put a temporary guard into `run_ag_ui`. Its `Drop` prints
  `dropped`, and the handler prints the status when `EnvelopeBytes::from_request` returns an error. Use the
  helpers `serve` and `silent_client` of `GW/tests/agent_ag_ui.rs:966,1136` as the pattern. Send the request
  over a raw `TcpStream` with a partial body, wait 200 ms, and close. Measure four cases, 20 runs each:
  `Content-Length` and chunked, each with a normal close (FIN) and with a reset (`SO_LINGER` 0).
- [ ] **Step 4: Record** for each case the count of "the future was dropped" and "the body read failed".
  If one case gives the two results, the test of Task 9 must accept the two reasons for that case, and the
  plan says so. Do not select the more frequent one.
- [ ] **Step 5: Remove** the temporary test and the guard. `git status --short` shows only the plan file.
- [ ] **Step 6: Commit** `docs(rs): record the first measurements for the agent call record (SMA-1044)`.

---

### Task 2: The message `AgentCallEvent`

**Files:**
- Create: `contracts/proto/paigasus/gateway/v1/agent_call.proto`
- Modify: `contracts/buf.gen.yaml` (next to line 39)
- Generated, never by hand: `rs/crates/libs/paigasus-proto/src/generated/paigasus/gateway/v1/*`,
  `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/gateway/v1/__init__.py`,
  `ts/packages/paigasus-proto/src/generated/paigasus/gateway/v1/agent_call_pb.ts`
- Modify: this plan (M3 in "Measurement results")
- Test: `rs/crates/libs/paigasus-proto/tests/auditable_derive_drift.rs` (exists, no change)

**Interfaces:**
- Produces: `paigasus_proto::paigasus::gateway::v1::{AgentCallEvent, AgentCallReason, AgentCallStreamEnd,
  AgentCallCredentialType, AgentCallProtocol, AgentCallEntryPath}`.

The field numbers are fixed here:

| No. | Field | No. | Field |
|---|---|---|---|
| 1 | `string call_id` | 20 | `repeated string dropped_fields` |
| 2 | `paigasus.common.v1.AuditMetadata audit` | 21 | `uint32 dropped_fields_omitted` |
| 3 | `google.protobuf.Timestamp started_at` | 22 | `uint32 status` |
| 4 | `string org_id` | 23 | `AgentCallReason reason` |
| 5 | `string claimed_org_id` | 24 | `bool stream` |
| 6 | `string principal_prn` | 25 | `AgentCallStreamEnd stream_end` |
| 7 | `AgentCallCredentialType credential_type` | 26 | `optional uint64 first_byte_ms` |
| 8 | `string api_key_id` | 27 | `uint64 duration_ms` |
| 9 | `string scope_prn` | 28 | `optional uint64 request_bytes` |
| 10 | `optional string agent_id` | 29 | `uint64 response_bytes` |
| 11 | `string label` | 30 | `uint64 events` |
| 12 | `AgentCallProtocol protocol` | 31 | `uint64 dropped_events` |
| 13 | `optional int64 route_generation` | 32 | `string client_run_id` |
| 14 | `AgentCallEntryPath entry_path` | 33 | `string bound_thread_id` |
| 15 | `optional string agent_run_id` | 34 | `string request_id` |
| 16 | `string operation` | 35 | `string correlation_id` |
| 17 | `bool resume` | 36 | `string instance_id` |
| 18 | `optional string approval_id` | 37 | `uint64 sequence` |
| 19 | reserved (A2A task id digest) | 38 | reserved (A2A context id digest) |

- [ ] **Step 1: Write the proto file** in the style of `tool_decision.proto`. Put `reserved 19, 38;` in it.
  Each enum has `…_UNSPECIFIED = 0`, and each value has the prefix of its enum, for example
  `AGENT_CALL_REASON_NO_ORG = 1`. Use the order of spec section 6.3. The comments give the meaning of each
  field from section 6.2. Say that a reader removes duplicates by `call_id`.
- [ ] **Step 2: Generate without the derive line.** Run `moon run contracts:generate`. Never run a bare
  `buf generate`. If the remote plugin has a rate limit and a generated file is missing, run it again with `--force`.
- [ ] **Step 3: Run** `cargo nextest run --locked -p paigasus-proto --test auditable_derive_drift`.
  Expect FAIL for `AgentCallEvent`.
- [ ] **Step 4: Add the line** to `contracts/buf.gen.yaml`, then generate again:
  `- 'message_attribute=.paigasus.gateway.v1.AgentCallEvent=#[derive(::paigasus_proto::audit::Auditable)]'`
- [ ] **Step 5: Run** the drift test (expect PASS), `moon run contracts:lint contracts:fmt`, and
  `moon run paigasus-proto-rs:test paigasus-proto-py:test paigasus-proto-ts:test`. `contracts:breaking` fails inside a worktree on this host for a known
  reason (the git common directory). CI runs it. The change only adds a file.
- [ ] **Step 6: M3, the size.** In a temporary test, encode a typical record (UUIDs, one key, a PRN of a
  service account, no dropped field) and a record with each text field at its limit. The limits:
  a PRN 512 bytes (`MAX_LEN` in `rs/crates/libs/paigasus-kernel/src/resource_name.rs:10`), a label 64,
  16 dropped names of 64, a client run id 256, each UUID 36, and
  `api_key_id` 128. The gateway takes the key id from IAM with no check of its length, so Task 4 cuts it to 128 bytes. Record the two sizes.
- [ ] **Step 7: Compare with the spec.** The spec says: a typical record is about 0.5 KiB (8.3 and 12 point
  10), a record at its limits is about 2 KiB (12 point 10) and smaller than 8 KiB (6.2), and the message limit
  is 16 KiB (8.3). For each number that differs by more than 25 %, correct the sentence in the spec and name it in
  "Measurement results". If the maximum is 8 KiB or more, stop and report. Remove the temporary test.
- [ ] **Step 8: Commit** `feat(contracts): add the event for a call to an external agent (SMA-1044)`.

---

### Task 3: Two lanes in the decision log code, with no change of behaviour

The writer, the relay, the connect loop and the supervisor read fixed names today. They get a lane
description. This task makes only the decision lane. No assertion of an existing test changes, and the public
functions that the integration tests call keep their signatures.

**Files:**
- Create: `GW/src/adapters/decision_log/lane.rs`
- Modify: `GW/src/adapters/decision_log/{mod,writer,relay,jetstream,redis_conn,supervised}.rs`
- Test: unit tests in the same files. The Docker tests `GW/tests/decision_log_redis.rs`,
  `decision_log_e2e.rs`, `decision_export_nats.rs`, `agent_decisions_nats.rs` must pass with no edit.

**Interfaces:**
- Produces, in `lane.rs`:
  ```rust
  pub struct Lane {
      pub log_name: &'static str,        // "the decision log"
      pub setting: &'static str,         // "decision_log"
      pub breaker_role: &'static str,
      pub metrics: LaneMetrics,
      pub stream: &'static str,
      pub subject_prefix: &'static str,  // no dot at the end
      pub inbox_prefix: &'static str,
      pub client_name: &'static str,
      pub route: fn(&Bytes) -> Option<LaneRoute>,
      pub stream_mode: StreamMode,
      pub loss: LossCheck,
  }
  pub struct LaneRoute { pub subject: String, pub message_id: Option<String> }
  pub struct LaneMetrics { pub recorded: &'static str, pub written: &'static str, pub dropped: &'static str,
      pub task_restarts: &'static str, pub published: &'static str, pub publish_seconds: &'static str,
      pub backlog: &'static str }
  pub enum StreamMode { Create, WaitFor(fn() -> jetstream::stream::Config) }
  pub enum LossCheck { GenerationRecord, CountNoGroup(&'static str) }
  impl Lane { pub fn count_dropped(&self, reason: DropReason, n: u64); }
  pub static DECISIONS: Lane;
  pub struct LaneNats<'a> { pub url: &'a SecretString, pub creds_file: Option<&'a str>, pub ca_file: Option<&'a str> }
  ```
  The two paths are `Option<String>` in `DecisionLogNatsConfig` (`GW/src/config.rs:2879`).
- Produces: `run_lane_writer(lane: &'static Lane, rx, slot, s, shutdown, budget)`,
  `run_lane_relay(lane: &'static Lane, slot, js, s, violations, shutdown, budget)`,
  `connect_lane_redis(lane: &'static Lane, url, slot, shutdown)`,
  `jetstream::connect_lane(lane: &'static Lane, nats: LaneNats<'_>, violations) -> Result<Context, NatsError>`,
  `LaneQueue::new(lane, capacity) -> (LaneQueue, mpsc::Receiver<Bytes>)` with `push(&self, Bytes)`.
- Keeps as wrappers on `DECISIONS`: `run_writer`, `run_relay`, `connect_loop`, `jetstream::connect`,
  `count_dropped`, `run_supervised(task, …)`, `breaker_metrics()`, `RedisDecisionLog::new`, `WriterSettings`,
  `RelaySettings`, `subject_for`, `stream_config`, `route_violation(text, &v)`.

- [ ] **Step 1: Take the base.** Run `cargo nextest run --locked -p paigasus-gateway -E
  'test(decision_log) or binary(decision_log_redis) or binary(decision_log_e2e) or binary(decision_export_nats) or binary(agent_decisions_nats)'`
  with Docker and `PAIGASUS_REQUIRE_DOCKER=1`. Keep the count of tests.
- [ ] **Step 2: Write failing unit tests.** Each uses a second lane `TEST_LANE` in the test module, with
  other names, `StreamMode::WaitFor` and `LossCheck::CountNoGroup`:
  - `a_lane_counts_on_its_own_metrics_only`: a drop on `TEST_LANE` adds 1 to its counter and 0 to
    `gateway_decision_log_dropped_total`.
  - `a_refusal_on_the_prefix_of_a_lane_is_a_publish_violation_of_that_lane_only`: for each of the two lanes, the
    text `Permissions Violation for Publish to "<prefix>.x"` raises `publish`, and the text of the other lane does not.
    Copy the real text form from the existing tests of `route_violation`.
  - `a_nats_error_names_the_setting_of_the_lane`: a missing credential file gives an error with
    `<setting>.nats.creds_file` and without the URL.
  - `a_restart_of_a_lane_task_counts_on_the_lane`.
- [ ] **Step 3: Run** the four tests. Expect a compile FAIL (no `lane` module).
- [ ] **Step 4: Move the names.** The places that hold a fixed name today:
  - `writer.rs`: `WRITTEN_TOTAL` and each `count_dropped` call.
  - `relay.rs`: `publish_one` (decode, `subject_for`, `expected_stream(STREAM)`, publish histogram),
    `iteration` (published, `PublishRejected`), `claim_pages` (`RedisDeleted`), `sampler` (backlog gauge), the log texts.
    `claim_pages` is a free function, so it gets the lane as a parameter. Its unit
    tests call it directly: change only the call there.
  - `jetstream.rs`: `route_violation` (`"gateway.decision."`), `NatsError` (`decision_log.nats.*`), `INBOX_PREFIX`,
    `CLIENT_NAME`.
  - `redis_conn.rs`: the role and the two log texts. The line `the decision log connected to Redis` must keep its exact text:
    `decision_log_e2e.rs` waits for it.
  - `supervised.rs`: the restart counter.
- [ ] **Step 5: Add the two lane modes to the relay.**
  - `StreamMode::Create` is the code of today: `query_account`, then `get_or_create_stream`.
  - `StreamMode::WaitFor(want)`: `js.get_stream(lane.stream)` only. An error gives the same backoff as today. The
    drift check compares `subjects`, `retention`, `storage`, `max_age`, `discard`, `duplicate_window`, `max_message_size`
    and `max_messages_per_subject`. It does not compare `max_bytes`. It warns when the live `max_bytes` is 0 or less.
    It makes no call to `$JS.API.INFO`.
  - `LossCheck::GenerationRecord` is the code of today. `LossCheck::CountNoGroup(metric)`: `State.kv` is `None`, the sampler
    sets the gauge and starts no KV step, and `handle_nogroup` adds 1 to `metric` only when `gen_redis::ensure_group`
    returns `GroupOutcome::Created`. The first group at the start of the relay counts nothing.
- [ ] **Step 6: Make sure that no private item is dead.** `WaitFor` and `CountNoGroup` are `pub`, and the unit tests
  make them. So clippy passes before Task 6 uses them. Do not add `allow(dead_code)`.
- [ ] **Step 7: Run** the command of Step 1 again. Expect PASS, with the count of Step 1 plus the new tests.
  `git diff --stat -- GW/tests` must be empty. `git diff` of the test modules shows only
  added tests and the changed calls of `claim_pages`.
- [ ] **Step 8: Commit** `refactor(rs): give the decision log tasks a lane description (SMA-1044)`. The body says that the
  behaviour does not change.

---

### Task 4: The domain types, the port, the recorder and the draft

**Files:**
- Create: `GW/src/domain/agent_call.rs`, `GW/src/application/agent_call.rs`
- Modify: `GW/src/domain/mod.rs`, `GW/src/application/mod.rs`, `GW/src/test_support.rs`

**Interfaces:**
- Produces, in `domain/agent_call.rs`. Each enum has `pub const ALL` and `pub const fn as_str(self) -> &'static str`
  (the lower-case name):
  ```rust
  pub enum CallReason { NoOrg, RateLimit, StreamCap, RegistryUnavailable, IamUnavailable, IamRateLimit, CallerRefused,
      OrgRefused, NoRoute, Protocol, EntryPath, NoRight, BodyTooLarge, InputRefused, CredentialUnavailable,
      AddressRefused, Connect, Timeout, Redirect, UpstreamStatus, NotSse, CredentialRefused, ClientClosed,
      Internal, Unclassified }
  pub enum StreamEnd { Completed, AgentError, StreamLimit, IdleLimit, EventRefused, Broken, RouteChanged,
      RegistryUnavailable, ClientClosed }
  pub enum CredentialType { ApiKey, OidcBearer, OidcDpop }
  pub enum CallProtocol { AgUi, A2a }
  pub struct AgentCallRecord { /* one field for each row of spec 6.2, in the order of the proto */ }
  pub trait AgentCallLog: Send + Sync { fn record(&self, record: AgentCallRecord); }
  pub fn without_control(text: &str) -> String;
  pub fn caller_label(text: &str) -> Option<&str>;   // [A-Za-z0-9_-]{1,64}
  ```
  Types of the record: ids are `Uuid`, `org_id` and `claimed_org_id` are `Option<Uuid>`, times are `SystemTime`,
  `entry_path` is `domain::agent_routes::EntryPath`, `reason` is `Option<CallReason>`, `stream_end` is `Option<StreamEnd>`.
  `org_id` and `claimed_org_id` are never both present.
- Produces, in `application/agent_call.rs`:
  ```rust
  pub struct AgentCallRecorder { /* log, clock, entropy, instance_id, sequences */ }
  impl AgentCallRecorder {
      pub fn new(log: Arc<dyn AgentCallLog>, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>) -> Self;
      pub fn instance_id(&self) -> Uuid;
  }
  pub struct CallFacts { pub org: Option<Uuid>, pub org_confirmed: bool, pub principal_prn: String,
      pub scope_prn: String, pub credential: CredentialType, pub api_key_id: Option<String> }
  pub struct AgentCallDraft { /* private */ }
  impl AgentCallDraft {
      pub fn start(recorder: &Arc<AgentCallRecorder>, facts: CallFacts) -> Self;  // copies current_ids()
      pub fn call_id(&self) -> Uuid;
      pub fn request_ids(&self) -> Option<RequestIds>;
      pub fn caller_label(&mut self, text: &str);
      pub fn confirm_org(&mut self);
      pub fn route(&mut self, route: &AgentRoute);
      pub fn refuse(&mut self, reason: CallReason);      // the first reason stays
      pub fn body_read(&mut self, bytes: u64);
      pub fn input(&mut self, client_run_id: &str, dropped: &DroppedFields);
      pub fn resume_refused(&mut self);
      pub fn bound(&mut self, agent_run_id: Uuid, thread: &str);
      pub fn status(&mut self, status: u16);
      pub fn stream_started(&mut self);                  // status 200, first_byte_ms
      pub fn stream_ended(&mut self, end: StreamEnd);
      pub fn sent(&mut self, bytes: u64);
      pub fn counted(&mut self, events: u64, dropped: u64);
      pub fn returned(&mut self, status: u16);           // the handler gave an answer
  }
  ```
- Produces, in `GW/src/test_support.rs`: `MemoryAgentCallLog` with `records() -> Vec<AgentCallRecord>`.

- [ ] **Step 1: Write the failing tests** of the draft. Use `FixedClock` of `GW/src/test_support.rs`:
  - `a_dropped_draft_says_that_the_client_closed`: reason `ClientClosed`, status 0, `stream` false.
  - `a_draft_that_drops_in_a_panic_says_internal`: inside `catch_unwind`; reason `Internal`, status 0.
  - `an_error_answer_with_no_reason_is_unclassified`: `returned(404)` with no `refuse`; reason `Unclassified`, status 404,
    and one line of level ERROR.
  - `a_reason_wins_over_each_default`, and `the_first_reason_stays`.
  - `a_started_stream_has_an_end_and_no_reason`: for each of `StreamEnd::ALL`; `reason` is `None` and `stream` is true.
  - `a_started_stream_with_no_end_is_broken`: once for a normal drop and once for a drop in a panic.
  - `a_panic_of_the_port_does_not_leave_the_drop`.
- [ ] **Step 2: Write the failing tests** of the values:
  - `the_sequence_counts_for_each_confirmed_org_and_one_time_for_no_org`: orgs A, B, A, a claim of C, a claim of D
    give 1, 1, 2, 1, 2. The recorder has three counters, not five.
  - `two_recorders_have_two_instance_ids`.
  - `an_unconfirmed_org_is_a_claim`, and `confirm_org_moves_the_claim`.
  - `the_dropped_names_are_cut`: 20 names, two of them longer than 64 bytes, and 3 already omitted: 16 names, each of at most 64
    bytes, and `dropped_fields_omitted` 7.
  - `control_characters_go`: a table with `\n`, `\u{7f}`, `\u{85}`, and each listed code point of spec 6.2 at the first and the last
    place of its range. The characters before and after each range stay, where they are not in another range. A quote, a backslash, a
    space, `=` and `é` stay.
  - `a_label_of_the_caller_needs_the_pattern`: `a`, 64 characters and `A_b-9` pass. An empty text, 65 characters, `a b`, `a.b` and
    `é` do not.
  - `the_duration_does_not_follow_the_wall_clock`: with a paused tokio clock, advance 1500 ms and set the wall clock back by one
    hour; `duration_ms` is 1500.
  - `each_enum_has_each_value_in_all`: no two equal names, and the exact counts 25, 9, 3 and 2.
- [ ] **Step 3: Run** `cargo nextest run --locked -p paigasus-gateway agent_call`. Expect a compile FAIL.
- [ ] **Step 4: Implement.** Use `DecisionRecorder` (`GW/src/application/decision_log.rs`) for the sequence lock, the clock read
  inside the lock and `mint_uuid7`. Use `UsageDraft` (`GW/src/application/request_meter.rs`) for the `Drop` with `catch_unwind`.
  `Drop` decides in this order: stream started (given end, else `Broken`); given reason; panic (`Internal`); answer with a status
  of 400 or more (`Unclassified`); else `ClientClosed` with status 0. The draft never takes `AgentCaller`, because that holds the credential.
  Cut `api_key_id` to 128 bytes at a character boundary, and `principal_prn` and `scope_prn` to 512 bytes. This keeps the size bound true
  for each answer of IAM. A test `the_values_of_iam_have_a_limit` proves it.
- [ ] **Step 5: Run** the tests. Expect PASS. Then run fmt and clippy.
- [ ] **Step 6: Commit** `feat(rs): add the draft and the recorder of an agent call (SMA-1044)`.

---

### Task 5: The settings block and the refused addresses

**Files:**
- Modify: `GW/src/config.rs` (`AgentsConfig` 1750, `Default` 1785, `validate` 1887, near `DecisionLogNatsConfig` 2879),
  `GW/src/runtime.rs` (`agent_deny_lists` 304), `GW/src/debug_guard.rs` only if the test there lists each secret field
- Test: the unit tests of `config.rs` and `runtime.rs`

**Interfaces:**
- Produces: `AgentCallLogConfig { enabled: bool, redis_url: Option<SecretString>, key_prefix: String, stream_max_len: u64,
  queue_capacity: usize, nats: Option<AgentCallNatsConfig> }`, `AgentCallNatsConfig { url, creds_file, ca_file }`,
  `AgentsConfig::call_log`, and
  `AgentCallLogConfig::dependencies(&self) -> Result<Vec<DependencyHost>, String>`.
  The two URLs have `serialize_with`/`skip_serializing` as `decision_log.redis_url` and `decision_log.nats.url`.

- [ ] **Step 1: Write failing config tests.** One table test
  `each_bad_call_log_setting_is_an_error_that_names_the_key_and_no_value` has a row for each start check of spec 8.2. Each URL in
  the table holds `canary-secret`. The error holds the key and not the canary. The rows with a value check run with
  `enabled = true` and with `enabled = false`. Also: `the_call_log_defaults` (off, `paigasus:gateway`, 100000, 4096),
  `an_unknown_key_in_the_call_log_is_an_error`, `the_call_log_needs_no_tool_policy`, and `a_dump_of_the_config_has_no_call_log_url`.
- [ ] **Step 2: Write failing deny list tests.** Use `store_config`, `StoreName` and
  `the_usage_store_is_a_refused_address_with_and_without_agents` in `runtime.rs` as the pattern:
  - `a_call_log_name_that_does_not_resolve_does_not_stop_the_start`: `build_agents`, `build_model_clients` and the MCP client build
    give `Ok`.
  - `the_deny_lists_are_ready_while_a_call_log_name_does_not_resolve`: `denied.ready()` is true, and `holds_back` is true for the
    Redis port, the NATS port and the two host names.
  - `a_resolved_call_log_address_is_refused`: `denies` is true in the two lists, for the Redis address and the NATS address.
  - `the_call_log_is_not_in_the_list_that_stops_the_start`: `dependency_hosts_except` has no entry with the origin
    `agents.call_log.*`.
- [ ] **Step 3: Run** `cargo nextest run --locked -p paigasus-gateway -E 'test(call_log)'`. Expect FAIL.
- [ ] **Step 4: Implement.** `validate_events_nats(nats, key)` (`config.rs:2735`) takes only `IamEventsNatsConfig`, and its text for an empty URL
  names the invalidation events. Move its checks to a function with `(url, creds_file, ca_file, key)` and a text for the empty URL, and call
  it from the two places. The old error texts stay. Do not change `[decision_log.nats]`. In `agent_deny_lists`, add the two entries next to `store()`, with
  `wait: false`, in the two lists. The origins are `agents.call_log.redis_url` and `agents.call_log.nats.url`, and the default ports are 6379
  and 4222. Add the entries only with `enabled = true`. A URL with no host is an error that names only the key.
  `build_usage_deny_list` needs no change: it is for a gateway with the agents off.
- [ ] **Step 5: Run** the tests of Step 3, then `cargo nextest run --locked -p paigasus-gateway --lib`. Expect PASS. fmt, clippy.
- [ ] **Step 6: Commit** `feat(rs): add the settings of the agent call record (SMA-1044)`.

---

### Task 6: The metrics and the adapter `agent_call_log`

**Files:**
- Create: `GW/src/adapters/agent_call_log/{mod,proto}.rs`, `rs/crates/libs/paigasus-proto/tests/agent_call_contract.rs`
- Modify: `GW/src/adapters/mod.rs`, `rs/crates/libs/paigasus-observability/src/names.rs` (constants, `ALL`, a test as
  `the_gateway_decision_log_families_are_registered`), `GW/src/main.rs` (`describe_gateway_metrics`, and its family count in the doc)

**Interfaces:**
- Consumes: `Lane`, `LaneQueue` (Task 3), `AgentCallRecord`, `AgentCallLog` (Task 4), `AgentCallEvent` (Task 2).
- Produces:
  - `names::GATEWAY_AGENT_CALL_LOG_{RECORDED_TOTAL, WRITTEN_TOTAL, DROPPED_TOTAL, TASK_RESTARTS_TOTAL, PUBLISHED_TOTAL,
    REDIS_RESETS_TOTAL, PUBLISH_SECONDS, BACKLOG}` with the values `gateway_agent_call_log_*`.
  - `agent_call_log::AGENT_CALLS: Lane`, `agent_call_log::stream_config() -> Config` with the constants `STREAM`,
    `SUBJECT_PREFIX`, `INBOX_PREFIX`, `MAX_AGE_SECS`, `MAX_MSGS_PER_SUBJECT`, `DUPLICATE_WINDOW_SECS`, `MAX_MESSAGE_SIZE`.
  - `RedisAgentCallLog::new(queue_capacity: usize) -> (Self, mpsc::Receiver<Bytes>)`, `TracingAgentCallLog`,
    `prime_agent_call_log_metrics()`, `proto::to_event(&AgentCallRecord) -> pb::AgentCallEvent`.

- [ ] **Step 1: Write failing mapping tests** in `proto.rs`:
  - `each_reason_and_each_end_has_a_proto_value`: for each `ALL`, the value is not `UNSPECIFIED`, no two values are equal, and the
    proto name without its prefix, in lower case, is `as_str()`. The same for the three other enums.
  - `the_message_has_exactly_these_fields`: build one event with each field set, and compare the field names with a literal list of 36 names.
    Read the names from the generated constant `FILE_DESCRIPTOR_SET` with `prost_types::FileDescriptorSet`, as
    `rs/crates/libs/paigasus-proto/tests/usage_contract.rs` does. Put this one test into `rs/crates/libs/paigasus-proto/tests/agent_call_contract.rs`.
    This test is the proof of acceptance criterion 6 (no framework).
  - `a_record_at_its_limits_is_smaller_than_8_kib`: the values of Task 2, Step 6, and each integer at its maximum.
  - `an_absent_value_is_absent_on_the_wire`, and `the_audit_metadata_names_the_principal_and_the_end`: `created_at` is the time of the end, as
    `to_event` of the decision log maps its record.
- [ ] **Step 2: Write failing lane tests** in `mod.rs`:
  - `a_record_goes_to_the_subject_of_its_confirmed_org`, `a_claim_goes_to_none`, and
    `a_claimed_org_never_selects_the_subject` (the event has a valid `claimed_org_id` and an empty `org_id`).
  - `a_bad_event_has_no_route`: three random bytes, and an `org_id` with upper-case letters, give `None`.
  - `a_full_queue_drops_and_counts` and `a_closed_queue_drops_and_counts`, on the metrics of the call lane only.
  - `each_series_starts_at_zero`: 9 drop reasons, 2 tasks, and 4 counters with no label: 15 counter series.
- [ ] **Step 3: Write failing tests of the line.** Use `capture_json("info", None)`, and compare the JSON object `fields` only:
  - `the_line_has_each_field`: it first asserts that exactly one line `agent call record` exists, then compares the set of keys with a literal list.
  - `a_run_id_with_special_characters_stays_the_same`: the `runId` is `a "b" \ c=d`, and `fields.client_run_id` equals the exact value.
  - `an_absent_value_is_not_in_the_line`, `the_dropped_names_are_one_json_array`, and `the_times_are_rfc_3339`.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway agent_call_log`. Expect a compile FAIL.
- [ ] **Step 5: Implement.** The `match` of each enum has no default arm. The lane has `StreamMode::WaitFor(stream_config)`,
  `LossCheck::CountNoGroup(names::GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL)`, the setting `agents.call_log` and the client name
  `paigasus-gateway-agent-call-relay`. Use form A or form B of M1 for the line.
- [ ] **Step 6: Run** the tests, `cargo nextest run --locked -p paigasus-observability -p paigasus-proto`, fmt and clippy for the three crates. Expect PASS.
- [ ] **Step 7: Commit** `feat(rs): map an agent call to its event, its lane and its log line (SMA-1044)`.

**The fields of the line** (form A). The level is `info`. `call_id`, `created_at`, `started_at`, `org_id`, `claimed_org_id`, `principal`,
`credential_type`, `api_key_id`, `scope_prn`, `agent_id`, `label`, `protocol`, `route_generation`, `entry_path`, `agent_run_id`,
`operation`, `resume`, `approval_id`, `dropped_fields`, `dropped_fields_omitted`, `status`, `reason`, `stream`, `stream_end`,
`first_byte_ms`, `duration_ms`, `request_bytes`, `response_bytes`, `events`, `dropped_events`, `client_run_id`, `bound_thread_id`,
`request_id`, `correlation_id`, `instance_id`, `sequence`.

---

### Task 7: The tasks of the call lane in the gateway process

**Files:**
- Modify: `GW/src/runtime.rs` (`supervise` 393, near `build_decision_log` 522), `GW/src/main.rs` (206-235, 468)
- Test: the unit tests of `runtime.rs`

**Interfaces:**
- Consumes: `run_lane_writer`, `run_lane_relay`, `connect_lane_redis`, `connect_lane` (Task 3), `AGENT_CALLS` (Task 6).
- Produces: `pub struct AgentCallRuntime { pub recorder: Arc<AgentCallRecorder>, pub tasks: Option<DecisionLogTasks> }`,
  `pub async fn build_agent_calls(config: &GatewayConfig, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>) -> anyhow::Result<AgentCallRuntime>`,
  and `supervise(servers, shutdown, tx, charges, history, decision_log, agent_calls: Option<DecisionLogTasks>, usage)`.

- [ ] **Step 1: Write failing tests:**
  - `the_call_log_off_makes_no_task`: `tasks` is `None`, and one record gives the line `agent call record`.
  - `a_broker_that_is_down_does_not_stop_the_start_of_the_call_log`: dead Redis and NATS addresses, and the build ends in 5 s.
  - `a_missing_creds_file_of_the_call_log_is_a_start_error`: the error names `agents.call_log.nats.creds_file` and holds no URL
    (pattern: `a_missing_creds_file_is_a_boot_error_without_the_url`).
  - `the_two_lanes_drain_at_the_same_time`: with a paused clock, each lane has a task that ends only at the abort. The drain takes
    `DECISION_LOG_DRAIN_BUDGET + DECISION_LOG_DRAIN_GRACE`, not two times this.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --lib -E 'test(call_log) or test(two_lanes)'`. Expect a compile FAIL.
- [ ] **Step 3: Implement.** The body follows `build_decision_log`, with a `Violations` of its own and a `RedisSlot` of its own. The consumer
  name is `recorder.instance_id()`. In `supervise`, drain the two lanes with one `tokio::join!` after the other drains. Change the 8 calls of
  `supervise` in the tests of `runtime.rs`: add one `None`. Change no assertion. In `main.rs`, build the calls after
  `build_decision_log` and give `tasks` to `supervise`. Task 8 uses the recorder; `recorder` is a `pub` field, so clippy passes.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway --lib`. Expect PASS. fmt, clippy.
- [ ] **Step 5: Commit** `feat(rs): run the lane of the agent call records (SMA-1044)`.

---

### Task 8: One draft for each call

This is the largest change of the call path. Steps 1 and 2 are a commit of their own with no change of behaviour.

**Files:**
- Modify: `GW/src/application/agent_run.rs`, `GW/src/adapters/http/agents.rs`, `GW/src/adapters/agent_client.rs`,
  `GW/src/runtime.rs` (`AgentRuntime::proxy` 205), `GW/src/main.rs` (235)
- Create: `GW/tests/support/agent_calls.rs`
- Modify: `GW/tests/support/mod.rs`, `GW/tests/support/agent_proxy.rs`, `GW/tests/agent_ag_ui.rs` (only the log test at 475)

**Interfaces:**
- Consumes: `AgentCallDraft`, `AgentCallRecorder`, `CallReason`, `StreamEnd` (Task 4).
- Produces:
  - `AgentCallError::reason(self) -> CallReason`.
  - `AgentProxy::new(…, settings, calls: Arc<AgentCallRecorder>)`, `AgentProxy::calls(&self) -> &Arc<AgentCallRecorder>`,
    `AgentRuntime::proxy(&self, config, lookup, authz, credentials, calls: Arc<AgentCallRecorder>)`.
  - `AgentProxy::admit(&self, caller, org, label, draft: Option<&mut AgentCallDraft>)`,
    `AgentProxy::run(&self, caller, org, route, body, draft: &mut Option<AgentCallDraft>)`.
  - Test support: `agent_calls::MemoryAgentCallLog`, and `Setup.calls: Calls` with
    `enum Calls { Memory, Tracing, Port(Arc<dyn AgentCallLog>) }` (default `Memory`), and `TestGateway.calls: Arc<MemoryAgentCallLog>`.

- [ ] **Step 1: Use the enums in the relay.** `type Failure` gets `StreamEnd` as its first value. `Relay::run` computes a `StreamEnd`, and
  the log line and the metric read `StreamEnd::as_str()`. Keep `OUTCOMES`, `AgentCallError::outcome()` and each string. Add the test
  `each_stream_end_is_a_primed_outcome`: for each of `StreamEnd::ALL`, `OUTCOMES` contains `as_str()`. Add
  `AgentCallError::reason()` with no default arm: `Address` to `AddressRefused`, `Credential` to `CredentialRefused`, `Status` to
  `UpstreamStatus`, and the other four to the same name.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway -E 'test(agent_run) or binary(agent_ag_ui)'`. Expect PASS with no changed assertion.
  Commit `refactor(rs): name the ends of an agent stream with an enum (SMA-1044)`.
- [ ] **Step 3: Write failing tests** in `GW/tests/agent_ag_ui.rs`. Task 9 adds the other cases:
  - `a_completed_run_gives_one_record_with_each_field`: one assertion for each field of spec 6.2 that applies. `response_bytes` equals the
    length of the body that the client got. `request_bytes` equals the length of the sent body.
  - `the_line_agent_call_started_has_exactly_these_fields`: the keys of `fields` in the JSON line are `message`, `agent_run_id`, `call_id`,
    `request_id`, `correlation_id`, `org`, `principal`, `agent` and `agent_id`. The agent blocks its answer, and the line exists before the agent answers.
  - `the_two_old_lines_have_the_call_id`: `agent run ended` and `agent call refused` have the `call_id` of the record.
- [ ] **Step 4: Change the log test** `each_run_has_its_own_id_in_the_log_and_the_log_has_no_content` (475). Use `Calls::Tracing`. First
  assert that two lines `agent call record` exist and that each one holds `client-run`. Then the loop forbids `client-run` in each
  other line of `paigasus_gateway`. Each other forbidden text stays forbidden in each line, the record line included.
- [ ] **Step 5: Run** the four tests. Expect a compile FAIL, then FAIL.
- [ ] **Step 6: The handler** (`agents.rs`). `run_ag_ui` first takes the caller. With no proxy or no caller it returns `Internal`, and no record
  exists: the auth layer always sets the caller, so this cannot occur after the authentication. Then it makes the draft from `CallerContext` and the
  kind of `CallerCredential`, puts it into `let mut slot = Some(draft)`, and calls a private
  `run_call(…, slot: &mut Option<AgentCallDraft>) -> Response`. After it, `if let Some(mut d) = slot { d.returned(status) }`.
  `org_confirmed` is `caller.org_known`, which is always true for an API key.
- [ ] **Step 7: The shared `admit`** of `agents.rs` gets `Option<&mut AgentCallDraft>`. `describe` passes `None`, so `GET` gives no record, and its refusal
  line has no `call_id`. Read the label before the rate check and give it to `draft.caller_label`. Set the reasons: no org `NoOrg`; a limit refusal
  `RateLimit` for `RateLimited`, else `Internal`. The order of the checks and each answer stay.
- [ ] **Step 8: `AgentProxy::admit`.** The address list not ready and a failed route load give `RegistryUnavailable`. An error of `ask` maps with one
  function: `IamUnavailable` to `IamUnavailable`, `RateLimited` to `IamRateLimit`, `InvalidCredential` and `InvalidDpopProof` to `CallerRefused`,
  and each other value to `Internal` (`auth.rs:1117-1131` gives only these). Each "yes" of `ask` calls `confirm_org`. A found route calls
  `draft.route(r)` before the reason is set. The pairs of string and reason: `org`/`OrgRefused`, `no_route`/`NoRoute`, `protocol`/`Protocol`,
  `entry_path`/`EntryPath`, `right`/`NoRight`. The client still sees the same 404.
- [ ] **Step 9: The body.** `RequestTooLarge` and `InputError::TooLarge` give `BodyTooLarge` with no `request_bytes`. Each other body error and each other
  input rule give `InputRefused`. `InputError::Resume` also calls `resume_refused()`. A body that the gateway read sets `request_bytes`.
- [ ] **Step 10: `AgentProxy::run`.** `StreamCap` and the failed `Prn::parse` (`Internal`) set the reason on the slot. `RunRecord::new` takes the draft out of the
  slot with `take()`. It does this at the two places where a `RunRecord` exists today: the credential that does not open, and the call.
  Write the line `agent call started` immediately before `clients.start`. On an error, set `status` and `e.reason()` on the draft of the record
  before the return. On success, call `stream_started()` before the spawn.
- [ ] **Step 11: The relay.** Count the bytes of each `place.send(frame)`, of each `KEEPALIVE` whose `try_send` gives `Ok`, and of the frames in `ready` that
  go to `rest`. Count the last group before `drop(record)`, and only if the client did not close (`frames.is_closed()` is false). Call
  `stream_ended` only in `Relay::run`, so a panic of the task leaves no end and the record has `Broken`. The line and the metric keep `client_closed`
  for a panic. The unit test helper `Running::start_with` gives `RunRecord::new` a draft on `MemoryAgentCallLog`.
- [ ] **Step 12: The test support.** `TestGateway` builds the recorder from `Setup.calls` and gives it to `runtime.proxy`. In its `Drop`, when the thread does not
  panic, it asserts that no record has the reason `Unclassified`. So each route test checks this.
- [ ] **Step 13: Run** `cargo nextest run --locked -p paigasus-gateway`. Expect PASS. fmt, clippy.
- [ ] **Step 14: Commit** `feat(rs): record each call to an external agent (SMA-1044)`. The body says that the default writes two new log lines.

---

### Task 9: The tests of the acceptance criteria

**Files:**
- Create: `GW/tests/agent_call_record.rs`
- Modify: `GW/src/application/agent_run.rs` (unit tests only)

**Interfaces:**
- Consumes: `TestGateway`, `Setup.calls`, `TestGateway.calls.records()` (Task 8). Move a helper of `agent_ag_ui.rs` (`input`, `request`, `send`,
  `serve`, `silent_client`, `holding`, `sealed_route`) to `GW/tests/support/agent_proxy.rs` when the two binaries need it. Do not copy it.

- [ ] **Step 1: `each_refusal_gives_one_record_with_its_reason`.** A table with one row for each reason that a route test can make. Each row checks
  `reason`, `status`, `stream == false`, `stream_end == None`, `agent_id` (present only after a found route), `label`, the org rule and the count 1.
  The four necessary rows are `NO_RIGHT`, `NO_ROUTE`, `ADDRESS_REFUSED` and `RATE_LIMIT`. Add a comment for each reason with no row and why
  (`INTERNAL`, `UNCLASSIFIED`; Task 4 has their tests). Use different labels, orgs and principals in the rows.
- [ ] **Step 2: `each_stream_end_gives_one_record_at_the_end`** in the unit tests of `agent_run.rs`, with a paused clock: one case for each of `StreamEnd::ALL`. While
  the stream is open, `records()` is empty. After the end, it has one record with the correct `stream_end` and the exact `duration_ms`. For
  `BROKEN`, one case is a broken connection, and one case is a panic of the relay task with the line outcome `client_closed`. Verify first how a test can
  make the relay panic: an upstream stream whose `poll_next` panics.
- [ ] **Step 3: `the_bytes_are_the_bytes_of_the_answer`** in the unit tests: a run with keep-alive comments, and a run that the gateway ends with a final error frame. `response_bytes`
  equals the sum of the frames that the client read.
- [ ] **Step 4: `no_canary_is_in_a_record_or_in_the_log`.** Five sources: the request body (message text, a tool argument, a dropped value, the client `threadId`),
  the answer of the agent (event text, an error body), the agent credential and the caller credential, each with its own string. Three calls: completed, refused and failed.
  Search the encoded bytes of each record and the log lines of `paigasus_gateway`. Run it with `Calls::Memory` and with `Calls::Tracing`.
  **Positive control:** the same search function finds the label in the same bytes and in the same lines.
- [ ] **Step 5: `a_closed_client_gives_exactly_one_record`.** Four points: before the admission ends (IAM blocks), during the body read, while the gateway waits for the
  agent, and during the stream. Use a real socket (`serve`). Wait for the first record, then wait 300 ms more and assert that the count is still 1. The
  values: `CLIENT_CLOSED` with status 0; the result of M2 for the body read; `CLIENT_CLOSED` with status 0; `stream_end = CLIENT_CLOSED` with status 200.
- [ ] **Step 6: The org.** `a_stranger_leaves_a_claim_and_no_record_of_the_org`: `ORG_REFUSED` and `RATE_LIMIT` for a person whose org is not known. `org_id` is empty and
  `claimed_org_id` is the named org. `a_yes_of_iam_confirms_the_org`, also when the second question to IAM then fails (Review Focus 5).
- [ ] **Step 7: The input.** `a_resume_key_is_in_the_record`: `"resume": null` and `"resume": [{}]` give `resume = true` and `INPUT_REFUSED`.
  `a_body_with_a_second_fault_can_hide_the_resume`: a body with `resume` and a duplicate key, and one with `resume` and bad JSON, give `INPUT_REFUSED` and
  `resume = false` (Review Focus 1). `check_keys` runs before the `resume` check (`CORE/agui/input.rs:181,199`).
  `a_label_outside_the_pattern_is_not_in_the_record`: `%FF`, 65 characters and `a%20b` (Review Focus 3).
- [ ] **Step 8: The store.** `a_port_that_drops_or_panics_does_not_change_the_answer`: the status, the headers (without the two ids) and the body are the same as with a good port.
  `a_get_gives_no_record`. `a_call_log_name_that_does_not_resolve_does_not_stop_a_call`: the settings name a Redis and a NATS host that do not resolve, and the call
  gets its 200. This is the second deny list test of spec 8.2.
- [ ] **Step 9: The log with the record path on.** With `Calls::Memory`, no line has `client-run`, and no line `agent call record` exists.
- [ ] **Step 10: Run** `cargo nextest run --locked -p paigasus-gateway --test agent_call_record` and the unit tests. Expect PASS, because Task 8 built the behaviour.
- [ ] **Step 11: Prove that the tests can fail.** One at a time, apply a mutation that compiles, run the named test, see it FAIL, and apply the original edit again by hand:
  (a) put the client `threadId` into `client_run_id` (Step 4 fails); (b) give a second record when `RunRecord::new` takes the draft (Step 5 fails); (c) remove the
  `Drop` body of the draft (Steps 1, 2 and 5 fail); (d) remove the byte count of the `rest` frames (Step 3 fails). Then run the full binary again. Write the four results into the commit body.
- [ ] **Step 12: Commit** `test(rs): prove the record of each agent call (SMA-1044)`.

---

### Task 10: The NATS stream, the user and its grants

**Files:**
- Modify: `ops/nats/subjects.env`, `ops/nats/test/accounts.conf.tmpl`, `ops/nats/check-subjects.sh` (123), `ops/nats/provision-decisions.sh`,
  `ops/nats/provision.sh` (93-98), `ops/nats/permissions.md` (300-385), `ops/nats/README.md` (18)
- Modify: `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`, `GW/src/adapters/agent_call_log/mod.rs` (the pin test)

**Interfaces:**
- Produces, in `subjects.env`:
  ```bash
  AGENT_CALLS_STREAM_NAME="GATEWAY_AGENT_CALLS"
  AGENT_CALLS_SUBJECTS="gateway.agent_call.>"
  AGENT_CALLS_MAX_AGE_SECS=2592000
  AGENT_CALLS_MAX_BYTES=$(( DECISIONS_ACCOUNT_DISK_BYTES * 5 / 100 / 1048576 * 1048576 ))
  AGENT_CALLS_MAX_MSGS_PER_SUBJECT=500000
  AGENT_CALLS_DUPE_WINDOW_SECS=120
  AGENT_CALLS_MAX_MSG_SIZE=16384
  GW_CALL_PUBLISHER_INBOX_PREFIX="_INBOX_GW_CALL"
  GW_CALL_PUBLISHER_PUB=( "gateway.agent_call.>" '$JS.API.STREAM.INFO.'"$AGENT_CALLS_STREAM_NAME" )
  GW_CALL_PUBLISHER_SUB=( "$GW_CALL_PUBLISHER_INBOX_PREFIX.>" )
  ```
  The size goes down to a full MiB, because the `nats` CLI refuses a large value that is no multiple of 1024. With the default disk it is exactly 1 GiB.

- [ ] **Step 1: Write failing tests** in `nats_permissions.rs`. The fixture makes a key `gw_call_publisher` and replaces `{{GW_CALL_PUBLISHER_NKEY}}`. The provisioner identity makes the stream:
  - `the_call_publisher_publishes_with_an_ack`: one org subject and `_none`, with `Nats-Expected-Stream`; and it reads the stream info.
  - `the_call_publisher_has_no_other_right`: denied are `$JS.API.STREAM.CREATE.GATEWAY_AGENT_CALLS`, `…STREAM.UPDATE…`, `…STREAM.DELETE…`, `…STREAM.PURGE…`,
    `…CONSUMER.CREATE…`, `$JS.API.INFO`, `gateway.decision.<org>`, `$KV.GATEWAY_DECISIONS_GEN.x`, `$JS.API.DIRECT.GET.KV_GATEWAY_DECISIONS_GEN.x`, and a subscribe on `gateway.agent_call.>`.
  - `no_other_publisher_writes_a_call_record`: `gateway-decision-publisher` and `agent-host-decision-publisher` are denied on `gateway.agent_call.<org>`.
  - `the_decision_readers_cannot_read_the_call_records`: the reader and the exporter are denied on `$JS.API.CONSUMER.CREATE.GATEWAY_AGENT_CALLS` and its `.>` form.
  - `the_account_holds_the_three_streams`: the decision stream, the bucket and the new stream exist at the same time.
- [ ] **Step 2: Write the failing pin test** `the_call_stream_matches_subjects_env` in the gateway, in the form of `the_stream_config_matches_subjects_env` (`jetstream.rs`). It compares
  each constant of Task 6 and the inbox prefix.
- [ ] **Step 3: Run** the two tests from `rs/`. The NATS tests need Docker:
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test nats_permissions --profile iam-nats`. Expect FAIL.
- [ ] **Step 4: Change the files.** The fixture: `max_streams: 3`, and the stanza of the new user last. `check-subjects.sh`: the line of `agent-host-decision-publisher` gets
  `'{{GW_CALL_PUBLISHER_NKEY}}'` as its end, and the new line is last with `''`.
- [ ] **Step 5: Change `provision-decisions.sh`.** `--js-streams 3`. The space check compares `DISK - DECISIONS_MAX_BYTES` with the sum of the bucket and the new stream, and refuses a new stream smaller than 1 MiB.
  Add the user with `add_user … edit`. Make the stream only when it is absent, with `--max-msgs-per-subject`. For an existing stream, `check_stream_shape` also compares `max_bytes` and `max_msgs_per_subject` of
  the new stream only, and refuses a difference. It changes no live stream. The provisioner needs no new grant: it has `$JS.API.STREAM.>`. Correct the counts of users and streams in the header, in the last lines,
  in `provision.sh` and in `README.md`, which says "four" users and is wrong today.
- [ ] **Step 6: Change `permissions.md`:** the new user, its grants, and the reason for no create grant (D20). Say that, with the limit 3, the account no longer refuses a further create until the three streams exist.
- [ ] **Step 7: Run the gate in its two halves.** `/opt/homebrew/bin/bash ops/nats/check-subjects.sh`, then, from `rs/`,
  `cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats`. Under bash 3.2 the script stops with `needs bash >= 4.3`; that is no finding.
- [ ] **Step 8: Run the provision script against a real broker**, two times with `PUSH=1`, in the `natsio/nats-box:0.20.2` image with a `nats:2.10.14` broker in operator mode. Do it for a new account, and for an account
  that the script of `origin/main` made. Compare `nats stream info GATEWAY_AGENT_CALLS --json` and the user grants after run 1 and run 2: no difference. The credentials stay in the scratch directory. If this is not possible on the host, say so in the PR. Do not claim it.
- [ ] **Step 9: Commit** `feat(rs): add the NATS stream and the user of the agent call records (SMA-1044)`.

---

### Task 11: The lane with a real Redis and a real NATS

**Files:**
- Create: `GW/tests/agent_call_lane.rs` (Docker)
- Modify: `rs/.config/nextest.toml` (add `binary(agent_call_lane)` to the gateway filter that has `binary(decision_log_redis)`), `rs/CLAUDE.md` (the sentence about the Redis test binaries of the gateway)

**Interfaces:**
- Consumes: `build_agent_calls`, `build_decision_log`, `run_lane_writer`, `run_lane_relay`, `AGENT_CALLS`, `TestGateway` with `Calls::Port`.

Use the helpers of `decision_log_e2e.rs` and `decision_log_redis.rs` as the pattern (`redis_cli`, `wait_for`, the broker config). This binary has a broker config of its own: `max_streams: 3`, the exact grants of
`gateway-agent-call-publisher` and `gateway-decision-publisher` from `subjects.env`, and an operator user. The broker configs of the other tests do not change.
The writer drops a batch while it has no Redis connection, so wait for the line of the connect loop before the first call.

- [ ] **Step 1: Write the tests:**
  - `a_call_goes_from_the_router_to_the_stream`: the record is on `gateway.agent_call.<org>`, its bytes decode to `AgentCallEvent`, and `Nats-Msg-Id` is its `call_id`.
  - `an_absent_call_stream_does_not_stop_the_decisions`: the decision records arrive, and the call records stay in Redis (`XLEN`). Then the operator makes the stream, and the call records arrive.
  - `the_relay_never_makes_the_stream`: after the wait of the test above, the operator sees no stream `GATEWAY_AGENT_CALLS`.
  - `a_refused_call_publish_does_not_reject_a_decision`, and the other direction. Remove one publish grant in the broker config. The refused lane counts `publish_rejected`; the other lane delivers each event.
  - `a_dead_redis_of_the_call_lane_does_not_stop_the_decisions`: two Redis containers, one stopped. The calls get their answers, and a drop counter of the call lane rises.
  - `one_redis_for_two_lanes_with_a_broken_call_key`: `SET <prefix>:agent_calls x` makes each `XADD` fail with `WRONGTYPE`. The decision records still arrive.
  - `a_full_loss_of_redis_counts_one_reset`: `FLUSHALL`, and `gateway_agent_call_log_redis_resets_total` is 1. `a_first_start_counts_no_reset`.
  - `a_foreign_entry_is_rejected_and_the_next_one_arrives` (Review Focus 2): three entries: random bytes, an `org_id` that is no canonical UUID, and a good event.
  - `the_call_lane_warns_on_a_stream_with_no_size_limit_and_on_a_different_subject_limit`.
  - `an_absent_stream_info_grant_keeps_the_records_in_redis`: the publish grant exists, and nothing is dropped.
  - `a_full_backlog_drops_each_new_record`: `stream_max_len = 3` and no NATS.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-gateway --test agent_call_lane`. Expect PASS. A failure is a defect of Task 3, 6 or 7: correct it there, with a unit test.
- [ ] **Step 3: Prove the isolation.** Give the two lanes one shared `Violations` by a temporary edit. `a_refused_call_publish_does_not_reject_a_decision` must FAIL in one direction. Apply the original edit again.
- [ ] **Step 4: Run** `cargo nextest list -E 'package(=paigasus-gateway) and binary(agent_call_lane)'`, and run the decision log binaries of Task 3, Step 1 again. Expect PASS.
- [ ] **Step 5: Commit** `test(rs): prove the lane of the agent call records with Redis and NATS (SMA-1044)`.

---

### Task 12: The four alerts

**Files:**
- Modify: `ops/observability/prometheus/rules/gateway.rules.yml` (after the decision log alerts, line 80),
  `ops/observability/prometheus/rules/tests/gateway.test.yml`, `docs/ops/RUNBOOK-observability.md` (a section "Gateway agent call log" after "Gateway decision log", with four headings)

**Interfaces:**
- Produces the alerts, each with `severity: warning` and a `runbook_url` to its heading:

| Alert | Expression | `for` |
|---|---|---|
| `GatewayAgentCallLogDrops` | `sum(increase(gateway_agent_call_log_dropped_total{reason!="shutdown"}[15m])) > 0` | `0m` |
| `GatewayAgentCallLogRelayStalled` | `(max(gateway_agent_call_log_backlog) > 0 and sum(increase(gateway_agent_call_log_published_total[5m])) == 0) or max(gateway_agent_call_log_backlog) > 50000` | `5m` |
| `GatewayAgentCallLogRedisBreakerOpen` | `max by (job, role) (gateway_redis_breaker_state{role="agent_call_log"}) != 0` | `2m` |
| `GatewayAgentCallLogTaskRestarts` | `sum(increase(gateway_agent_call_log_task_restarts_total[15m])) > 0` | `0m` |

- [ ] **Step 1: Write the failing promtool tests** in the form of the tests at lines 209-546: for each alert one case that fires and one that stays quiet. Also: a rise of `reason="shutdown"` is quiet; an open breaker
  of `decision_log` does not fire the new breaker alert, and the other direction; a stalled call relay does not fire `GatewayDecisionLogRelayStalled`.
- [ ] **Step 2: Run** `moon run repo:promtool`. Expect FAIL. **Step 3:** add the rules and the runbook headings. The drift test
  `every_runbook_url_anchor_is_a_heading_of_its_file` checks each anchor.
- [ ] **Step 4: Run** `moon run repo:promtool repo:observability-drift`. Expect PASS.
- [ ] **Step 5:** The text of the stall alert names an absent stream, an absent stream info grant and a NATS outage. The text of the drop alert names an absent publish grant, which deletes the records. The
  runbook says that no alert shows records that `discard old` removed.
- [ ] **Step 6: Commit** `feat(rs): add the alerts of the agent call records (SMA-1044)`.

---

### Task 13: The documents

**Files:**
- Modify: `docs/ops/RUNBOOK-external-agents.md` (a new section 8 "The call record"; section 6 names it), `docs/ops/RUNBOOK-nats.md` (after section 10),
  `GW/gateway.toml.example` (after `[agents.host.tls]`, line 483), `rs/CLAUDE.md` (the CA bundle count),
  `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md` (11.3, line 1609)

- [ ] **Step 1: `RUNBOOK-external-agents.md`.** The section has the schema, the values of `reason` and `stream_end`, each of the 12 limits of spec section 12, the table of spec section 9, the settings, and the rollout and the
  rollback of spec section 14. It must say these points in clear words:
  - An update with `[agents] enabled = true` writes two new log lines with the default setting. The line `agent call record` holds the client `runId` and a label that the registry does not know. Nothing limits its volume.
  - The limit for each subject does not isolate the orgs. One org can push out the records of other orgs, and no alert shows this.
  - The new credential file must exist before the switch goes on. Before a rollback, remove the block `[agents.call_log]`.
  - How to find a lost record from the line `agent call started`: first exclude an open call (as long as 3600 s) and a record that waits in Redis.
  - A panic of the relay has `BROKEN` in the record and `client_closed` in the log line.
- [ ] **Step 2: The example query.** Write a query for the records of one org with the `nats` CLI and decode one with `buf convert`. Run it against the stream of Task 11 with the operator identity. Put it into the runbook only
  after it worked, and name the tool versions.
- [ ] **Step 3: `RUNBOOK-nats.md`.** The stream, the user, the rule that an operator tool makes the stream, the Redis rules for a Redis that only this lane uses, the key `<key_prefix>:agent_calls:gen`
  (the group script writes it, and the lane does not read it), and the memory of a full backlog: 100000 records times the size of M3.
- [ ] **Step 4: `gateway.toml.example`.** Each setting of spec 8.2 as a comment, with its default and its environment name, in the form of the block `[decision_log]` (389-404).
- [ ] **Step 5: `rs/CLAUDE.md`.** Twenty becomes twenty-one, "a twenty-first knob" becomes "a twenty-second knob", and "Ten REPLACE it" becomes "Eleven REPLACE it" with `agents.call_log.nats.ca_file`. Count the knobs of the gateway in
  `config.rs` first: a different change can have added one.
- [ ] **Step 6: Part 1, section 11.3.** Add one note that points to the spec of SMA-1044 for the facts that differ (its section 4.1). Change no other text there.
- [ ] **Step 7: Correct two facts in the SMA-1044 spec:** `capture_json` is in `paigasus-logging`, not in the gateway (7.3), and the limit of Review Focus 1 for `resume` (6.2).
- [ ] **Step 8: Run** `moon run repo:observability-drift` (it reads each runbook). Expect PASS.
- [ ] **Step 9: Commit** `docs(rs): document the record of an agent call (SMA-1044)`.

---

### Task 14: The full gates and the pull request

- [ ] **Step 1:** `git fetch origin`, and merge `origin/main` if it moved. The merge message is `chore(repo): merge main into the branch`. Run `moon run contracts:generate` again if a proto file changed on `main`, and check that `git status` is clean.
- [ ] **Step 2: Run the full graph.** Use the command between the `ci-targets` markers in the root `CLAUDE.md`, exactly as it stands there. Do not copy it into a file.
- [ ] **Step 3: Read a red gate with the rules of the root `CLAUDE.md`.** No single local bash runs every gate. `repo:affected-smoke` needs `/bin/bash` 3.2. `repo:nats-permissions`, `repo:ruff-ci`, `repo:next-public-free`,
  `repo:publish-metadata` and `repo:version-lockstep` need bash 4 or later. Run such a gate again with the correct bash, and read that result. `contracts:breaking` can fail in a worktree; then CI decides.
- [ ] **Step 4: Check the limits of the change.** These commands print nothing:
  `git diff --name-only origin/main -- rs/crates/services/paigasus-agent-host contracts/proto/paigasus/agents`, and
  `git diff origin/main -- GW/tests/decision_log_redis.rs GW/tests/decision_log_e2e.rs GW/tests/decision_export_nats.rs GW/tests/agent_decisions_nats.rs` (write the full path in place of `GW`).
- [ ] **Step 5: Run the gateway suite one time with Docker:** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-gateway`. Expect PASS with no FLAKY row of a new test.
- [ ] **Step 6: Open the pull request.** The title is `feat(rs): record each call to an external agent (SMA-1044)`. The body has: the two new log lines with the default setting and the text that a caller selects, the four
  rollout steps with step 2 before step 4, the rollback step, the accepted limits N1 to N3, the results of M1 to M3, the mutation results, and each check that did not run. Do not merge it.

---

## Measurement results

Tasks 1 and 2 fill this table. Until then the result is open. A later task must not assume a value.

| # | Question | Result | It changes |
|---|---|---|---|
| M1 | Can one `tracing` event hold 36 fields and the message? | Yes: **form A**. The test compiled, and `fields` of the JSON line had 37 keys: the 36 names and `message`. All `Option` values were `Some`. A second event showed that a field with `None` is not in the line. `tracing` 0.1.45, `tracing-core` 0.1.36 (`rs/Cargo.lock`). | Task 6, Steps 3 and 5: form A or form B. Task 8, Step 4: how the test finds the record line. |
| M2 | Which reason does a client give that closes during the body read, for each of the four cases? | The body read fails in all four cases (400 `BadRequestBody`). The future is not dropped. Counts as "dropped" / "body read failed": `Content-Length` FIN 0/20, `Content-Length` reset 0/20, chunked FIN 0/20, chunked reset 0/20. A `current_thread` runtime and a `multi_thread` runtime (4 workers) each gave these counts. Measured on macOS only, not on Linux. | Task 9, Step 5: the expected reason. Task 13, Step 1: the text about `INPUT_REFUSED`. |
| M3 | The encoded size of a typical record and of a record at its limits | Typical: **785 bytes**. At the limits: **3626 bytes** (less than 8192). Method: `prost` `encoded_len` of `AgentCallEvent` in a temporary test. Both: `audit` with `created_at` and `creator`, as `ToolDecisionEvent`. Typical: a completed AG-UI stream, an API key, a service account PRN (as principal and creator), a project PRN as scope, UUIDs of 36 bytes, a 14 byte label, no dropped field. Limits: 3 PRNs of 512 bytes (principal, scope, creator), `api_key_id` 128, label 64, 16 dropped names of 64, `client_run_id` 256, each UUID 36 (also `claimed_org_id` and `approval_id`), each optional field present, each integer at its maximum. The subject and the NATS headers are not in the sizes. The spec numbers 0.5 KiB (8.3, 12 point 10) and 2 KiB (12 point 10) differed by more than 25 %. The sentences now say 0.8 KiB, 1.4 million calls, 0.5 calls for each second, three full subjects and 3.5 KiB. | Spec 6.2, 8.3 and 12 point 10. Task 6, Step 1: the bound. Task 13, Steps 1 and 3: the size and the memory. |
