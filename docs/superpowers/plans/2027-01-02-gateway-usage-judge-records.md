# Gateway usage records of the tool policy judge Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each request that the gateway sends to the judge model gives one usage record, so the "System calls" view of Usage, Spend and Logs shows real data.

**Architecture:** The judge adapter reports what a call used, also when the call fails. A `JudgeDraft` lives in the future of one judge call and makes its record in its `Drop`, as `UsageDraft` does for a model call. Plain ids and labels (`CallAttribution`) go from the model call through `DecisionContext` and `DetectBatch` to the judge detector. The record goes into the usage queue that exists. The contract and the database do not change.

**Tech Stack:** Rust (edition 2024, tokio, axum, reqwest, tonic), Postgres 16, Next 16 and React 19, vitest, Playwright, Moon.

**Spec:** the design of the gateway usage record, section 3b and delivery step 6. Find it with `ls docs/superpowers/specs/*-gateway-usage-record-design.md`. Do not copy that file name into a commit or a pull request: it holds the key of the usage parent issue.

**Base:** the code was read at `f58aa46eb`. `main` is now at `573aa72bc`. The two newer commits change no source file of this topic, so the line numbers hold for both.

**Short paths:** `GW/` is `rs/crates/services/paigasus-gateway/src/`. `GWT/` is `rs/crates/services/paigasus-gateway/tests/`. `CORE/` is `rs/crates/libs/paigasus-gateway-core/src/`. `GC/` is `ts/apps/gateway-console/`. `CC/` is `ts/packages/paigasus-console-core/`.

## Owner decisions (2027-01-02)

These decisions are binding.

- A failed judge call has no failure code in its record. The error code column stays empty, because
  the design permits only error registry codes there. The result field says that the call failed.
  The judge metric keeps the reason.
- Judge records have no limit of their own. There is no switch, and they have the same retention as
  user records. The runbook gives the growth formula. It says that the accepted store size did not
  count judge records, and that the judge is off until an organization turns it on.
- A judge call has no price. A member does not see system calls.

## Global Constraints

Copied from the design and from the owner decisions:

- One row for each request that is **sent** to the judge model, with `kind` = `judge`.
- No request, no row: a cache hit, no text, too large, no free slot, no time left, no judge configured.
- `org_id` is the organization whose tool call caused the judge call. `team_id`, `project_id` and `api_key_id` are those of the causing call, where known.
- `principal_prn` is **null**. A judge call is never an own call of a member.
- `parent_id` is the `id` of the model call that caused it. It is null for the agent host screen route.
- `endpoint` = `chat_completions`, `provider` = `openai_compatible`, `stream` = false. `model_name` and `vendor_model` = `judge.model`.
- `model_id`, `model_credential_id` and the four prices are null.
- `outcome`: `succeeded` for a valid verdict; `gateway_error` for an answer that is no verdict; `upstream_error` for a status, transport or time failure; `cancelled` for a dropped call.
- No price: `cost_status` = `no_price`, or `no_tokens` when no tokens are known. Never `$0`. The billing mode does not change this.
- An answer with no usage numbers is `estimated`, with the estimate that the charge uses.
- A judge record enters the queue only while the queue is less than half full. Else it is lost with the reason `system_shed`.
- The token budget charges the same number as before. A failed judge call still charges nothing.
- No prompt, answer, tool name, tool argument, verdict, reason, category, key, e-mail address or vendor error text goes into a record, a log line or a metric label.
- The record write never delays and never fails a judge decision.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Commits are conventional, with the scope `rs` or `ts`.
- Commit messages end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. Pull request bodies end with `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- Each pull request has its own issue: pull request 1 = SMA-1171, 2 = SMA-1172, 3 = SMA-1173, 4 = SMA-1174. Do not write the key of the usage parent issue in a branch, a commit or a pull request.

## Review Focus

Each line has a test in the task that is named.

1. The pipeline drops the judge at its cut, after the request went out. There must be one `cancelled` record, not zero (Task 6).
2. `judge_stage` builds a new `DetectBatch` and copies fields by name. A forgotten copy gives no judge record and no error (Task 5).
3. An answer is no verdict, but the vendor bills it. The record must have its tokens, and the budget must still get no charge (Tasks 1 and 6).
4. A member pastes the link of a judge record, or writes `?calls=system`. The answers are "not found" and an empty list, also when the member caused the call (Task 9).
5. The usage queue is half full or the sink panics while the judge runs. The verdict and its time must not change (Task 6).

---

# Part A: what gets built

## A1. Where a judge call is made

There is one production place that sends a request to the judge model: `OpenAiJudge::judge` (`GW/adapters/judge/openai.rs:315-324`). `JudgeDetector::run_one` is its only caller (`GW/application/detectors/judge.rs:138`).

Two paths can reach it:

| Path | Code | Judge |
|---|---|---|
| Tool calls in a model answer | `call_batch`, `GW/application/tool_policy/decider.rs:369-398` | Yes, when the organization opted in |
| Agent host screen route | `AgentScreen::screen`, `GW/application/agent_screen.rs:266-311` | Yes, when the organization opted in |
| Request side of the tool policy | `GW/application/tool_policy/request.rs:583` | No: result subjects only |
| MCP results | `GW/application/mcp/decisions.rs:400` | No: `Caller::none()` and result subjects only |

There is no retry in the adapter. So one verdict causes at most one request. A failure is not cached, so a later decision of the same call is a new request and a new row.

## A2. Each field of a judge record

| Field | Value | Source |
|---|---|---|
| `id`, `occurred_at` | New UUIDv7 and its millisecond | `UsageCapture.clock` and `.entropy`, just before the adapter call |
| `kind` | `judge` | constant |
| `parent_id` | The id of the model call; null on the screen route | The id exists when the request arrives (`GW/application/request_meter.rs:55`) |
| `org_id`, `team_id`, `project_id`, `api_key_id` | Those of the model call | `UsageDraft` after `set_route`, which finds the team of a project key |
| the same, screen route | Organization and key of the agent host; team and project null | `authenticate_export_caller`, which drops the key id today (`GW/adapters/http/auth.rs:452-456`) |
| `principal_prn`, `principal_name` | null | design |
| `team_name`, `project_name`, `key_prefix` | Labels of the model call | the same draft; they feed `usage_label` |
| `model_name`, `vendor_model` | `judge.model` | `JudgeModel::model_id()` |
| `provider` | `openai_compatible` | constant |
| token numbers | See A3 | the adapter |
| `cost_usd`, prices | null | `cost_of` with `Prices::default()` |
| `cost_status` | `no_price` or `no_tokens` | the same call; no new code |
| `duration_ms` | From the send to the end. The connect time is not in it | the send mark |
| `first_byte_ms`, `credential_generation` | null | not measured |
| `usage_asked` | false | the judge request has no stream |
| `http_status` | null | The column means "the status that the client got". No client got this answer |
| `error_code` | null | It can hold only a code of the error registry. A judge failure has none (Question 1) |
| `request_id`, `correlation_id` | Those of the causing request | Copied early: `current_ids()` is `None` inside a stream |

**The parent record.** Its id is known before the judge runs, but the parent record itself is written when the model request ends. So the judge row is in the store first. The parent can also be lost, or be removed one month earlier at the end of a month. `parent_id` has no foreign key (`m0001_create_usage.rs`). A link to a missing parent shows "Request not found". This is accepted.

## A3. Result and tokens

| What happened | Row | `outcome` | Tokens |
|---|---|---|---|
| Cache hit, no text, too large, overloaded, not configured | none | | |
| Less than 10 ms left | none | | |
| Valid verdict, with usage | yes | `succeeded` | reported |
| Valid verdict, no usage | yes | `succeeded` | estimated: prompt and `max_output_tokens` |
| `shape` or `refused`, with usage | yes | `gateway_error` | reported |
| `shape` or `refused`, no usage | yes | `gateway_error` | estimated: prompt and `max_output_tokens` |
| Status is not 200 | yes | `upstream_error` | none |
| Connect failure, or a time-out or a drop before the request left | none | | |
| Time-out or transport failure after the send | yes | `upstream_error` | estimated: prompt, output 0 |
| Dropped at the cut, or the client left, after the send | yes | `cancelled` | estimated: prompt, output 0 |

The last two rows use the rule of a model call (`GW/adapters/http/pipeline.rs`, the `Err(err)` arm). The design does not give these token values, so ruling J4 sets them.

The prompt estimate is the first half of `estimate_tokens` (`GW/application/detectors/judge.rs:53`): prompt bytes / 4.

## A4. Limits and failure

- **Queue.** The record uses the usage queue that exists: 10 000 records, and a batch of 500 or 1 second. `UsageFanout::record` uses `try_send` only (`GW/application/usage_fanout.rs:254-281`). It never waits.
- **Shed rule.** It is already built and tested (`refusals_and_judge_records_stop_at_half`, l.698). A judge record is lost with `system_shed` when the queue is at least half full. So judge rows cannot push out model rows.
- **Loss.** A loss counts in `gateway_usage_dropped_total` and in `usage_loss`, for each organization and hour.
- **Cost of a draft.** One clock read, 10 random bytes and a few short copies. There is no I/O.
- **Panic.** The drop calls the sink in `catch_unwind`, as `UsageDraft` does.
- **Shutdown.** Judge records drain with the other records, for at most 5 seconds.

## A5. Who can read a judge row

This is complete on `main`. This plan only proves it with real records.

| Caller | `calls=system` | One judge record by id |
|---|---|---|
| `ReadUsage` on the organization | all judge rows | the record |
| `ReadUsage` on a team or project | judge rows with that team or project | the record, in that scope only |
| Member, own view | **empty list** | `usage-record-not-found` |

Evidence: `kinds(view, calls)` gives an empty list for own and system (`GW/domain/usage_read.rs:185-195`). `push_view` adds `kind = 'model' AND principal_prn = …` for the own view (`GW/adapters/usage_store/reader/scope.rs`). The record read uses the same view.

Screen route rows have no team and no project. So only an administrator of the organization sees them.

**Content.** The record type has no field for a tool name, an argument or a verdict. `outcome` says only whether a valid verdict came back. It does not say "blocked" or "allowed". A row does show that a tool call was judged, when, and for which key. An administrator of that scope sees the parent call already.

## A6. No price, and no false fault

| Place | Result for a judge row | Change |
|---|---|---|
| Sum of cost | `cost_usd` is null and adds nothing | none |
| "Priced" number and average | `priced_requests` does not count it | none |
| "Requests with no price" | Counted only when the choice includes system calls | none |
| `only_no_price` filter | Works on top of the choice of calls | none |
| Alerts | No usage alert reads a price | none |
| Gateway log lines and metrics | No warning and no counter reads `no_price` | none |
| Record page note | "No price. The model had no price when the call ran." This looks like a fault of Models | Task 3 |

With `calls=all`, the no-price number on Spend includes the judge calls. The page says "System calls have no price and are not in the sum." This is the text of the design.

## A7. Hourly sums, retention, indexes and size

- **Hourly sums.** `kind` is part of the unique key of `usage_hourly`. The writer keeps the judge model name (`writer.rs`, `kind <> 'judge'`). There is one judge model and no principal, so the table grows by at most one row for each hour and each pair of scope and key.
- **Retention.** Judge rows use the same months: 3 for records, 25 for sums (Question 2).
- **Indexes.** No index has `kind` or `parent_id`. The system list reads along the scope index and skips user calls. It is slow when an organization has many user calls and few judge calls. Task 8 measures it. Add an index only when a measurement needs it, as the design says. The link from a user call uses the index `org_request`, which exists.
- **Migration.** None. The check of `kind` already allows `judge`.

**Growth formula**

```text
J = T × S × (1 − H)            judge rows each second
T = tool calls each second in organizations with the judge on
S = share that the judge selects (severity band, or always_tools; 1 on the screen route)
H = share of cache hits (judge.cache_ttl_secs, default 600)
extra size each month ≈ 3.3 GB × J
upper bound of J for one replica ≈ judge.max_in_flight / mean judge time in seconds
```

The value 3.3 GB comes from the runbook: 33 GB each month at 10 records each second. With the default `max_in_flight` = 64 and a judge time of 1 second, the bound is 64 rows each second for one replica. That is about 211 GB each month. This is a limit, not a forecast.

**The accepted size still holds only if model rows and judge rows together stay at or below 10 each second.** The design counted requests, not judge calls. The runbook must say this (Task 8).

## A8. Metrics, alerts and texts

| Item | Change |
|---|---|
| `gateway_usage_records_total{kind="judge"}` | Starts to count. It is already primed |
| `gateway_usage_dropped_total{reason="system_shed"}` | Can now be above 0 |
| `GatewayUsageStoreDrops` | Can now fire for `system_shed`. The expression does not change (ruling J7) |
| Usage read alerts, store down, retention | No change |
| `gateway_tool_policy_judge_*`, `gateway_tokens_charged_total` | No change of values |
| `docs/ops/RUNBOOK-gateway-usage.md:338` | Wrong after this step: "System calls" is empty |
| `docs/ops/RUNBOOK-gateway-usage.md`, "Size" | Incomplete: no judge rows |
| `docs/ops/RUNBOOK-observability.md:227` and `:2808` | Wrong: "This version makes no judge record." |
| `docs/ops/RUNBOOK-tool-policies.md`, "Billing" | Add: the usage records show the tokens of failed calls |
| `GC/README.md:153` | Wrong: "System calls" is empty |

These texts are all matches on `main` of the three phrases that say that there is no judge record.

## A9. What the dev world shows today

The dev world has judge rows, but their shape is not that of the writer (`CC/testing/dev-usage-records.ts`, the function `record`):

| Field | Dev world now | Real writer |
|---|---|---|
| principal PRN and name | set | empty |
| model | a user model, such as `gpt-5.5` | the one judge model |
| model id, credential id, generation | set | empty |
| `vendorModel` | user model with `-2026-12` | the judge model |
| `provider` | `openai` or `local` | `openai_compatible` |
| `stream`, `firstByteMs` | often set | false, empty |
| request id | its own | that of the parent |
| result | always succeeded | also gateway error, upstream error, cancelled |

The system report (`dev-usage.ts`) shows the same models, users and account names as user calls. The Rust fixture `of_judge` (`GWT/support/usage_seed.rs:178`) makes one judge record **with** a price.

## A10. Rulings

Each line says: the ruling, why, and the cost to change it.

| # | Ruling |
|---|---|
| J1 | The attribution is plain data, `CallAttribution`, in `DecisionContext` and `DetectBatch`. The detector holds the capture. — The design leaves this to the builder. A recorder port in the core library would need the usage types there. — One struct to replace. |
| J2 | The adapter marks the send in a `SendMark` that the draft owns. The mark is set when the connection asks for the request body. The adapter closes it when the call ends or is dropped. — Only the adapter knows whether a request left. A connect time limit cannot be proved correct, because the time limit of a call changes for each call. — One type. |
| J3 | `id` and `occurred_at` are taken just before the adapter call, and `duration_ms` from the mark. — Between both is only the build of the body. — None. |
| J4 | A time-out, a transport failure and a dropped call after the send get the prompt estimate. — A model call has the same rule, and the vendor can bill the prompt. — One match arm. |
| J5 | The judge and the chat endpoint share the reader of the **cached** tokens only. — The chat reader needs `total_tokens`. The judge reader needs prompt and completion. One full reader would change a charge. — None. |
| J6 | `judge.model` does not go through `clean_model_name`. Control characters are removed, and the name is cut at 128 bytes, the limit of the read filter (changed after the code review). — The registry rule would change a valid judge name that starts with `@` to "(invalid name)". — One line. |
| J7 | `GatewayUsageStoreDrops` also fires for `system_shed`. — It means that the store is slow. `refusal_shed` fires it too. — One label matcher. |
| J8 | In the system view, a key row shows its key prefix as its name. — A judge row has no principal, and the account name of a key comes from the principal. — A real account name needs a change of the store. |
| J9 | A loss with `system_shed` does not count in a view with no system calls. — Today "About N requests are missing" would count judge rows for a member. Other reasons stay mixed: `usage_loss` has no kind. — One condition. |
| J10 | `build_tool_policy_with_env` keeps its signature. A new function takes the capture. — About 30 test calls use the old one. A process test holds the wiring in `main`. — Mechanical. |

## A11. Pull requests

| PR | Issue title | Size | Needs |
|---|---|---|---|
| 1 | Gateway judge adapter reports the tokens of a failed call and its cached tokens | about 550 lines | – |
| 2 | Gateway console shows system calls without a false price fault, and the dev world has their real shape | about 550 lines | – |
| 3 | Gateway writes a usage record for each call of the tool policy judge | about 1400 lines | 1 |
| 4 | Gateway console links a request to its judge calls, with an end-to-end row | about 450 lines | 2, 3 |

Each one can be released alone. PR 1 changes no output. PR 2 corrects texts for rows that do not exist yet. Release PR 2 before or together with PR 3, so nobody sees the wrong note.

If PR 3 passes 1500 lines, move Task 7 (the screen route) into its own pull request. Until then the screen route writes no row. Say so in the runbook.

---

# Part B: tasks

Before each push, run the full gate graph of the root `CLAUDE.md`. Branch names: `feature/sma-NNNN-<slug>`.

Commands for Rust, in `rs/`: `cargo nextest run -p paigasus-gateway <name>`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`.

## PR 1: the judge adapter

### Task 1: The error and the verdict carry the usage

**Files:**
- Modify: `GW/domain/judge.rs`, `GW/adapters/judge/openai.rs`, `GW/adapters/http/usage.rs`, `GW/application/detectors/judge.rs`
- Modify (they build or read `JudgeError`): `GW/application/tool_policy/testing.rs`, `GW/application/detectors/pipeline.rs` (test models), `examples/judge_bench.rs:519`

**Interfaces — Produces:**

```rust
// GW/domain/judge.rs
pub struct TokenUsage { pub prompt: u64, pub completion: u64, pub total: u64, pub cached: Option<u64> }

/// What a failed call used at the vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgeUsed {
    Nothing,               // no byte of the request body left: the same cases that have no mark
    Unbilled,              // sent, and a status that is not 200
    Prompt,                // sent, and no complete answer
    Answer,                // a 200 answer with no usage numbers
    Reported(TokenUsage),
}
pub struct JudgeError { pub failure: JudgeFailure, pub used: JudgeUsed }
impl From<JudgeFailure> for JudgeError;   // used = Nothing

// GW/adapters/http/usage.rs, used by chat_cache_read and by the judge
pub(crate) fn cached_prompt_tokens(usage: &Value) -> Option<u64>;  // prompt_tokens_details.cached_tokens
```

`parse_answer` returns `Result<Verdict, JudgeError>`. It reads the usage of the envelope before it checks the answer.

- [ ] **Step 1: Write the failing tests** in `openai.rs`:
  - `cached_tokens_are_read`: usage with `cached_tokens: 40` gives `cached == Some(40)`; prompt, completion and total stay the same.
  - `an_answer_that_is_no_verdict_keeps_its_usage`: content `"x"` with usage gives failure `Shape` and `Reported(..)`.
  - `a_refusal_keeps_its_usage`: failure `Refused` and `Reported(..)`.
  - `a_bad_answer_without_usage_says_answer`: failure `Shape` and `Answer`. Also for a body that is not JSON, and for a body over 65 536 bytes.
  - `a_status_used_no_tokens`: 429 with a usage object in its body gives `Status` and `Unbilled`.
  - `a_closed_port_used_nothing`: failure `Transport` and `Nothing`.
  - `a_late_answer_used_the_prompt`: failure `Timeout` and `Prompt`. A socket that closes in the body gives `Transport` and `Prompt`.
  - `no_time_and_no_slot_used_nothing`: `Timeout` below the 10 ms margin and `Overloaded`, both `Nothing`.
- [ ] **Step 2: Run them.** They fail to compile.
- [ ] **Step 3: Implement.** A failure with no answer says `Nothing` when the send mark is empty, else `Prompt` (Task 2). Never print the error: its text holds the URL.
- [ ] **Step 4: Prove that no charge changes.** Extend `each_adapter_failure_gives_its_version_at_the_failure_severity`: each failure with `Reported(1000)` still charges 0, and the judge token counter does not move. The tests `the_charger_gets_total_tokens_with_tenant_billing` and `usage_none_charges_the_estimate` pass with no change of their numbers.
- [ ] **Step 5: Run** the gateway tests, clippy and fmt. The chat cache tests (`the_chat_body_reports_cached_tokens`) pass unchanged.
- [ ] **Step 6: Commit** `refactor(rs): keep the usage of a judge call that gives no verdict (SMA-1171)`

### Task 2: The adapter marks the send

**Files:** Modify `GW/domain/judge.rs`, `GW/adapters/judge/openai.rs`, `GW/application/detectors/judge.rs`, and each `impl JudgeModel for` (`git grep -n 'impl JudgeModel for'`).

**Interfaces — Produces:**

```rust
/// When the request of one call left the process. Only the first mark counts. A closed empty mark
/// stays empty, and a sender that gets `false` from `mark` must not send. A clone shares the mark.
#[derive(Debug, Default, Clone)]
pub struct SendMark(Arc<OnceLock<Option<tokio::time::Instant>>>);
impl SendMark {
    pub fn mark(&self) -> bool;    // false: closed, do not send
    pub fn close(&self) -> bool;   // ends the call; true: a request left
    pub fn at(&self) -> Option<tokio::time::Instant>;
}
// Contract of `judge`: a verdict has a mark. An error says `JudgeUsed::Nothing` if and only if the
// mark is empty. The mark does not change after the call ends or is dropped.

// trait JudgeModel
async fn judge(&self, input: &JudgeInput, deadline: tokio::time::Instant, sent: &SendMark) -> Result<Verdict, JudgeError>;
```

- [ ] **Step 1: Failing tests** in `openai.rs`:
  - `a_sent_request_is_marked`: a verdict, a 500 and a time-out after the send each give `at().is_some()`.
  - `nothing_used_if_and_only_if_there_is_no_mark`: a table that also holds a refused port, a stalled TLS handshake, a body read failure and a bad body.
  - `a_call_that_is_not_sent_has_no_mark`: below the margin, and with no free slot, `at()` is `None` and the mock saw no new request.
  - `a_dropped_call_keeps_its_mark`: drop the future while the mock holds its answer; `at()` is `Some`.
- [ ] **Step 2: Implement.** Give the request body as a stream that calls `sent.mark()` on its first read, with a `content-length` header. `FakeModel` marks each call, except a call whose scripted result says `Nothing`. `run_one` makes a mark and does not read it yet.
- [ ] **Step 3: Run** all gateway tests. **Commit** `refactor(rs): mark the send of a judge call (SMA-1171)`
- [ ] **Step 4: Correct the doc text** "nine fixed judge failures" to ten in `rs/crates/libs/paigasus-observability/src/names.rs:95-97`. Run `repo:observability-drift`. Commit with the scope `rs`.

## PR 2: the console is ready for system rows

### Task 3: A judge record does not look like a fault

**Files:** Modify `GC/app/(console)/logs/copy.ts`, `logs/record-view.ts`, `usage/view.ts` (`rowName`), `usage/lists.ts:75`. Tests: `GC/tests/unit/record-view.test.ts`, `usage-view.test.ts`, and the test of the filter lists.

**Interfaces — Produces:** `RECORD_NOTES.systemNoPrice: 'The operator pays for this call. It has no price here.'`

- [ ] **Step 1: Failing tests**
  - `a judge record has the note of a system call`: kind judge and `NO_PRICE` gives `notes` with the new text, and not `RECORD_NOTES.noPrice`.
  - `a user call with no price keeps its note`.
  - `a judge record with no tokens has no price note`.
  - `a key with no account name shows its prefix`: key row with id, `name: ''` and prefix `pgs_1a2b` gives the name `pgs_1a2b`. With no prefix it gives the id.
  - `a key with no account name has no empty text in the filter`: the option is `pgs_1a2b`, not ` (pgs_1a2b)`.
- [ ] **Step 2: Implement.** `rowName` gets the prefix for the kind `key` only.
- [ ] **Step 3: Run** the vitest suites and `tsc`. **Commit** `fix(ts): give system calls their own price note and key names (SMA-1172)`

### Task 4: The dev world has the shape of the writer

**Files:** Modify `CC/testing/dev-usage-records.ts`, `CC/testing/dev-usage.ts`, `CC/tests/integration/dev-usage.test.ts`.

- [ ] **Step 1: Failing tests** in `dev-usage.test.ts`:
  - `a system record has the shape of the writer`: each judge record has an empty principal PRN, principal name, model id, credential id and error code; `provider` `openai_compatible`; `endpoint` `chat_completions`; `stream` false; no `httpStatus`, `firstByteMs`, price or cost; model name equal to vendor model and equal to `judge-model`.
  - `a system record has the request of its parent`: request id, correlation id, team, project and key are equal to those of the record that `parentId` names.
  - `system records have more than one result`: the results include succeeded, gateway error and upstream error. A succeeded one has tokens.
  - `one system record has no parent`: the shape of the screen route, with a key and no team and no project. Change the old assertion `record.parentId !== ''`.
  - `the system report has the judge model only`: one model row with an empty id, key rows with an empty name and a prefix, and one principal row with an empty id.
- [ ] **Step 2: Implement.** Make the judge record from its parent record. Keep 120 records. With `calls=all`, the model table has the user models and the judge model.
- [ ] **Step 3: Run** the tests of console-core and gateway-console, and the fake e2e specs `logs.spec.ts` and `usage.spec.ts`.
- [ ] **Step 4: Look at the pages.** Start the dev stack. Open System calls on Usage, Spend and Logs, and one judge record. Check for an empty cell where a name is missing.
- [ ] **Step 5: Commit** `test(ts): give the dev system calls the shape of the gateway (SMA-1172)`

## PR 3: the gateway writes the records

### Task 5: The attribution reaches the judge

**Files:**
- Create: `CORE/attribution.rs`. Modify: `CORE/lib.rs`, `CORE/decider.rs`
- Modify: `GW/application/request_meter.rs`, `GW/adapters/http/pipeline.rs:289-297`, `GW/domain/detectors.rs`, `GW/application/tool_policy/decider.rs:393`, `GW/application/detectors/pipeline.rs` (`judge_stage`)

**Interfaces — Produces:**

```rust
// CORE/attribution.rs
/// The call that caused a system call. Ids and labels only, never content.
#[derive(Clone, PartialEq, Eq)]           // Debug by hand: ids only, no label
pub struct CallAttribution {
    pub parent_id: Option<Uuid>,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub api_key_id: Option<Uuid>,
    pub request_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub project_name: Option<String>,
    pub key_prefix: Option<String>,
}
// CORE/decider.rs
pub attribution: Option<Arc<CallAttribution>>               // DecisionContext, None in new()
pub fn with_attribution(self, attribution: Arc<CallAttribution>) -> Self
// GW/domain/detectors.rs
pub attribution: Option<Arc<CallAttribution>>               // DetectBatch, None in new()
// GW/application/request_meter.rs
impl UsageDraft { pub fn attribution(&self) -> Option<CallAttribution>; }   // parent_id = the record id
```

Use the id type of `UsageRecord.request_id`. The type has no principal field, so no code can copy the principal into a judge row.

- [ ] **Step 1: Failing tests**
  - `request_meter.rs`, `the_attribution_names_the_record_and_its_team`: after `set_route`, a project key gives the project, the team of the route, both names, the key id, the key prefix, both request ids, and `parent_id` equal to the id of the record that the drop makes.
  - `decider.rs`, `the_batch_gets_the_attribution_of_the_context`.
  - `pipeline.rs` (detectors), `the_judge_batch_keeps_the_attribution`: a recording judge sees the same `Arc`.
  - `pipeline.rs` (detectors), `a_webhook_gets_no_attribution`: a recording webhook sees `None`.
  - `attribution.rs`, `debug_shows_no_label`.
- [ ] **Step 2: Implement.** Set the attribution in the same closure as the token charger. The route is known there, and the draft is still a local value. With usage off, there is no draft and no attribution.
- [ ] **Step 3: Mutation.** Remove the copy in `judge_stage`. `the_judge_batch_keeps_the_attribution` must fail. Restore the line by an edit, not with `git checkout`.
- [ ] **Step 4: Run**, then **commit** `feat(rs): carry the causing call to the tool policy judge (SMA-1173)`

### Task 6: The judge draft

**Files:**
- Create: `GW/application/detectors/judge_usage.rs`
- Modify: `GW/application/detectors/judge.rs`, `GW/application/detectors/mod.rs`, `GW/runtime.rs` (`build_judge` l.943, `build_detectors`, l.753-764), `GW/main.rs:209`

**Interfaces:**
- Consumes: `UsageCapture { sink, clock, entropy }`, `CallAttribution`, `SendMark`, `JudgeUsed`, `TokenCounts::from_openai`, `cost_of`.
- Produces:

```rust
// judge_usage.rs
pub(super) struct JudgeDraft { /* sink, record, mark, prompt and output estimate, outcome */ }
impl JudgeDraft {
    pub(super) fn start(capture: &UsageCapture, call: &CallAttribution, model: &str, prompt_estimate: u64, output_estimate: u64) -> Self;
    pub(super) fn mark(&self) -> &SendMark;
    pub(super) fn verdict(&mut self, usage: Option<TokenUsage>);
    pub(super) fn failed(&mut self, error: &JudgeError);
}
impl Drop for JudgeDraft;   // no mark: no record. Never panics.

// judge.rs
impl JudgeDetector { pub fn with_usage(self, capture: Option<Arc<UsageCapture>>) -> Self; }

// runtime.rs
pub fn build_tool_policy_with_usage(config: &GatewayConfig, recorder: Arc<DecisionRecorder>, history: Option<Arc<ToolHistory>>,
    env: &dyn EnvReader, usage: Option<Arc<UsageCapture>>) -> anyhow::Result<ToolPolicyRuntime>;
```

The two functions that exist call the new one with `None`. `main` builds usage at l.196, before the tool policy at l.209, so the order is right.

`estimate_tokens` becomes the sum of two functions, one for the prompt and one for the output. The sum stays the same number.

- [ ] **Step 1: Failing tests** in `judge_usage.rs` and `judge.rs`, with the memory sink and no Docker:
  - `a_verdict_gives_one_record`: check **each** field of A2, with a complete `UsageRecord` literal. Usage 1000 prompt, 400 cached and 50 completion gives input 600, cache read 400 and output 50.
  - `each_failure_gives_its_outcome_and_tokens`: a table over A3, for each member of `JudgeFailure::ALL` that the adapter can return.
  - `a_call_that_is_not_sent_gives_no_record`: cache hit, no text, too large, a shape of an unknown input kind, overloaded, and no time left.
  - `a_dropped_call_gives_a_cancelled_record`: run the pipeline with a stage time of 50 ms and a model that marks and then waits. One record, `cancelled`, estimated, output 0.
  - `two_calls_of_one_hold_give_two_records`: one parent id, two ids.
  - `a_judge_record_has_no_price`: with tokens `no_price`, without tokens `no_tokens`, and `cost_usd` `None`, for both billing modes.
  - `no_capture_or_no_attribution_gives_no_record`, and the findings and charges are the same as with both.
  - `a_sink_that_panics_does_not_change_the_verdict`.
  - `a_full_queue_does_not_delay_the_verdict`: a real `UsageFanout` over half full. The verdict is equal, and one `system_shed` is counted.
  - `no_canary_reaches_the_record`: put a canary in the message, tool name, arguments and reason. The `Debug` text and each text field of the record do not hold it.
  - `a_judge_name_is_kept`: `@cf/model` stays. A name with a line break loses it. a long name is cut at 128 bytes.
- [ ] **Step 2: Implement.** `run_one` makes the draft after the cache check, and only with a capture and an attribution. The future owns the draft, so a dropped future drops the draft.
- [ ] **Step 3: Extend the integration test** `GWT/tool_policy.rs`, near l.3373: a chat request whose answer calls `fetch`, with the judge mock and a memory sink. There are two records. The judge record has the id of the model record as `parent_id`, and the same organization, key and request id. Do this for a stream and for a non-stream answer. The charges are equal with usage on and off.
- [ ] **Step 4: Mutations.** Remove the `Drop` body, then the send check, then `with_usage` in `build_judge`. Each one must fail a test.
- [ ] **Step 5: Run**, then **commit** `feat(rs): write a usage record for each judge call (SMA-1173)`

### Task 7: The screen route keeps its key

**Files:** Modify `GW/application/decision_trace.rs:46`, `GW/adapters/http/auth.rs:439-472`, `GW/adapters/http/agent_screen.rs`, `GW/application/agent_screen.rs:266`. Three test files build `ExportCaller`: `GWT/agent_decisions_nats.rs:158`, `GWT/decision_trace_service.rs:176`, `GWT/agent_decisions_service.rs:153`.

**Interfaces — Produces:**

```rust
pub struct ExportCaller { /* as before */ pub key_id: Option<String>, pub key_prefix: Option<String> }  // None for a person
// GW/application/agent_screen.rs
pub struct ScreenCaller { pub org: Uuid, pub api_key_id: Option<Uuid>, pub key_prefix: Option<String> }
pub async fn screen(&self, caller: ScreenCaller, req: ScreenRequest) -> Result<ScreenResponse, GatewayError>
```

- [ ] **Step 1: Failing tests** in `GWT/agent_screen_http.rs`. Give `Gw` an optional memory sink. The key id of the fake IAM is `kid`, which is not a UUID. Use a UUID for these tests.
  - `a_screen_gives_a_judge_record_with_the_key_of_the_host`: organization, key id and prefix, request id; null parent, team, project and principal. The principal of the body (`req.principal`) is in no field.
  - `a_key_id_that_is_no_uuid_gives_a_record_without_a_key`.
  - `a_budget_refusal_gives_no_record`, and `a_judge_that_is_off_gives_no_record`.
- [ ] **Step 2: Implement.** `authorize` returns a `ScreenCaller`. The correlation id comes from `current_ids()`, as the request id does.
- [ ] **Step 3: Run** the screen, export and contract tests. **Commit** `feat(rs): keep the key of the agent host on a judge record (SMA-1173)`

### Task 8: Losses, the plan test and the texts

**Files:** Modify `GW/adapters/usage_store/reader/shared.rs:23`, `GWT/usage_reader_pg.rs`, `GWT/usage_reader_plan_pg.rs`, `GWT/support/usage_seed.rs:178`, the three runbooks and `GC/README.md` of A8.

- [ ] **Step 1: Failing test** `a_shed_judge_record_is_no_loss_of_a_user_view` in `usage_reader_pg.rs`. Losses: 3 `queue_full` and 5 `system_shed`. The user choice gives 3, system and all give 8. In the own view `some_missing` is true. With `system_shed` only, the user choice and the own view give no loss.
- [ ] **Step 2: Implement.** Add one condition on `reason` to `LOSSES`, from `kinds(view, calls)`. Give `losses` the choice of calls at each call site.
- [ ] **Step 3: Correct the fixture.** `of_judge` gets the real shape: no principal, provider `openai_compatible`, no model id. `tenant` no longer makes a judge record with a price. Correct the totals that change, and check each one by hand.
- [ ] **Step 4: Add a plan case** "system calls" to `each_record_list_uses_its_index`. It must use `org_id_occurred_at_id_idx`.
- [ ] **Step 5: Measure by hand** with the 3 million records of the runbook, 1 percent of them judge rows. Measure the first page of the system list for one organization with judge rows and for one with none, for 30 and 90 days. Write the times into the runbook. If a case passes the read limit, stop and ask before you add an index.
- [ ] **Step 6: Correct the texts of A8.** The runbook of the usage store gets: what a system call is, the growth formula of A7, that model and judge rows count together, and that a parent link can give "Request not found". The tool policy runbook gets: the system calls show the tokens of failed calls, also when nothing was charged.
- [ ] **Step 7: Check** with `git grep -n "no records of the tool policy judge\|makes no judge record"`. Only plans may match.
- [ ] **Step 8: Run** `repo:promtool` and `repo:observability-drift`. Add a `system_shed` series to the promtool test of `GatewayUsageStoreDrops`. **Commit** `docs(rs): describe the usage records of the judge (SMA-1173)` and keep the loss fix in its own `fix(rs)` commit.

### Task 9: Proof with the real process and a real store

**Files:** Modify `GWT/usage_service_pg.rs`, `GWT/support/usage_service.rs`, `GWT/support/gateway_process.rs`.

The process harness exists. It has a real Postgres, the real gateway, the gRPC service and a fake IAM. `GWT/support/judge_mock.rs` is the fake judge. Three parts are missing:

- `spawn` cannot pass an environment variable. The judge key needs one. Use `Gateway::start_with_env`, which exists.
- `Gateway::chat` sends no tools. Add `chat_with(body: &str)`.
- The fake key id is `key-1`, which is not a UUID, so `api_key_id` is null. Use a UUID.

The tool policy tables are those of `Jc::toml` in `GWT/tool_policy.rs:2993`, with the fake organization and a policy directory.

- [ ] **Step 1: Write the test** `a_judged_tool_call_is_in_the_system_calls`:
  1. The upstream mock answers with a tool call `fetch`. The judge mock gives a verdict with 1000 tokens.
  2. Send one chat request. Wait until `ListUsageRecords` with `calls = SYSTEM` has one record for the administrator.
  3. Its `parent_id` is the id of the one record with `calls = USER`. The request ids are equal.
  4. It has `NO_PRICE`, no cost, no principal and the judge model.
  5. The report with `SYSTEM` has 1 request, 0 priced and 1 with no price. The report with `USER` has `excluded_system_requests` = 1.
  6. The member gets an empty list for `SYSTEM`, and `usage-record-not-found` for the id of the judge record.
  7. `gateway_usage_records_total{kind="judge"} 1` is in `/metrics`.
- [ ] **Step 2: Prove that it bites.** Pass `None` in `main.rs` in place of the capture. The test must fail. This is the only test of the wiring in `main`.
- [ ] **Step 3: Run** with Docker, and check that the test did not skip. **Commit** `test(rs): prove a judge record through the usage service (SMA-1173)`

## PR 4: the link and the end-to-end row

### Task 10: A user call links to its judge calls

**Files:** Modify `GC/app/(console)/logs/record-view.ts`, `logs/copy.ts`. Test: `GC/tests/unit/record-view.test.ts`.

**Interfaces — Produces:** in `references`, a fact `Judge calls` with the text `Show the judge calls of this request`. Its link is `logsHref(path, {calls: 'system', range: custom}, {request: record.requestId})`. The range is the UTC day of the record and the next day.

- [ ] **Step 1: Failing tests**
  - `a user call links to its judge calls in the same scope`: for an organization, a team and a project.
  - `the link holds the day of the record`: a record of 40 days ago, and a record at 23:59 UTC, which includes the next day.
  - `no link`: in the own view, for a judge record, and for a record with no request id.
- [ ] **Step 2: Implement.** Make no extra usage call to count the judge calls. The list shows its empty text when there are none.
- [ ] **Step 3: Run** the unit tests and the axe test of the record page. **Commit** `feat(ts): link a request to its judge calls (SMA-1174)`

### Task 11: The console with a real judge call

**Files:** Create `GC/tests/e2e/usage-gateway-system.spec.ts`. Modify `support/usage-gateway-harness.ts`, `support/iam-setup.ts`, `support/gateway-process.ts` if the configuration needs a file.

The file name sorts after `usage-gateway-logs.spec.ts` and before `usage-gateway.spec.ts`. The last row of that file stops the store.

Use a **new organization C** and a second gateway on the same store, as `withoutListener` does. The other rows count the records of organizations A and B exactly.

**Interfaces — Produces:** `UsageStack.withJudge(): Promise<{ judgedCall(): Promise<number> }>`. The judge is a second `startMockOpenAi()` whose mode `complete` holds a JSON verdict.

- [ ] **Step 1: Find out how to configure the organization.** `GW/config.rs:2047` says that `[[tool_policy.org]]` cannot come from the environment. But the IAM process of this harness gets an array of tables from `IAM_AUTHN__ISSUERS`. Test it with `GATEWAY_TOOL_POLICY__ORG`. If it does not work, start the gateway in a temporary directory with a `gateway.toml`. `gateway-process.ts` may only use `existsSync`, so write the file in `gateway-secrets.ts`, as for the keys.
- [ ] **Step 2: Write row R70** `an administrator sees the judge call of a request (SMA-1174)`:
  - Logs of organization C shows one user call and the line "System calls are not included."
  - The link to the system calls shows one row with "Tool policy judge", "system" and "No price".
  - Its record shows the new note and not the old one. "Parent call" opens the user call.
  - "Show the judge calls of this request" returns to the one judge row.
  - Spend with system calls shows "No price" and not `$0.00`.
- [ ] **Step 3: Write row R71** `a member does not see the judge call (SMA-1174)`: the member made the request. `?calls=system` shows no row. The URL of the judge record gives 404 and the same text as an unknown id.
- [ ] **Step 4: Check that R70 and R71 are free numbers.** Run the whole `usage-gateway` project, not only the new file.
- [ ] **Step 5: Commit** `test(ts): system calls end to end with a real gateway (SMA-1174)`

---

# Part C: checks

## Coverage of the design

| Design item | Task |
|---|---|
| Cached tokens, one reader | 1 (ruling J5) |
| The error carries the usage | 1 |
| The draft starts at the send, and its drop makes the record | 2, 6 |
| No request, no row | 2, 6 |
| Each column of section 3b | 5, 6 |
| The screen route keeps the key id | 7 |
| No price, also with tenant billing | 6, 9 |
| Shed rule | On `main`; proof in 6 |
| A judge row is never own | On `main`; proof in 9 and 11 |
| A judge record links to its parent | On `main`; proof in 11 |
| A user call links to its judge calls | 10 |

## What is NOT in this step

- The export to Langfuse and its type `guardrail` for a judge call.
- A price for judge calls.
- The verdict, the category or the tool name on a record.
- Records of MCP calls or of external agents in this store.
- A change of the contract, the database or the chart.
- A number of left-out system calls on the Logs page.

---

# Questions for the owner

**1. Must a failed judge call say why it failed?** The record shows "Upstream error" or "Gateway error". The columns for a status and a code stay empty. The design allows only codes of the error registry there, and a judge failure has none.

- **A. No code now (recommended).** The metric `gateway_tool_policy_judge_calls_total` has the reason, for all organizations together. Cost: an operator cannot see whether one record was a time-out or a bad answer.
- **B. Add about six judge codes to the error registry**, for example for time-out, transport, status, bad answer and refusal. Cost: about 250 lines more in PR 3, and new public codes that stay.

**2. Do judge rows need a limit of their own in the store?** The accepted size of 33 GB each month counted 10 records each second and no judge rows. Each judge row each second adds about 3.3 GB each month. A deployment that judges every tool call can have more judge rows than model rows.

- **A. No switch and the same retention (recommended).** The runbook gets the formula. The judge is off for an organization until it opts in, so growth starts only by a choice. Cost: an operator with many judge calls must give the database more space.
- **B. A switch `[usage] judge_records`, on by default.** Cost: about 100 lines. With the switch off, "System calls" is empty, and the console does not know why.
- **C. A shorter retention for judge rows.** Cost: about 400 lines. Retention now drops complete monthly partitions. This needs deletes of single rows, or a partition for each kind.

---

# Findings

Differences between the design and the code, and faults. Numbers 1 to 6 are corrected in this plan.

1. **The note of a judge record looks like a fault.** `RECORD_NOTES.noPrice` says "The model had no price when the call ran." (`GC/app/(console)/logs/copy.ts:31`). Task 3.
2. **A key has no account name in the system view.** The name comes from `max(principal_prn)` (`reader/report.rs:117`, `reader/facets.rs:24`), and a judge row has none. The table then shows the UUID. The filter shows a text that starts with a space. Task 3.
3. **A loss of a judge record counts in the user view and in the own view.** `LOSSES` has no condition on the reason (`reader/shared.rs:23`). Task 8 corrects `system_shed`. Judge records that are lost for another reason still count, because `usage_loss` has no kind.
4. **The dev world and the Rust fixture have a wrong judge shape** (A9). Tasks 4 and 8.
5. **`names.rs:96` says nine judge failures.** There are ten (`GW/domain/judge.rs`, `JUDGE_OUTCOMES`). Task 2.
6. **`judge_stage` builds a new batch and copies fields by name.** A new field of `DetectBatch` is lost with no compiler error. Task 5 has a test for this field only.
7. **The design wants one usage reader for the judge and the chat endpoint.** The two accept different answers, so one reader would change a charge. Ruling J5 shares only the cached tokens.
8. **The design names drop reasons that the code does not have:** `retries_exhausted`, `refused` and `target_changed`. They belong to the export step, which is not built.
9. **What "sent" means.** A time-out or a failure before the connection asks for the body gives no row. After that point, the client does not know in each case what the vendor got. So a record can show tokens that the vendor did not use, for example when the server closed an idle connection during the write.
10. **"The operator pays for these calls." is not the full truth with `billing = "tenant"`.** The operator pays the vendor, but the token budget of the organization is charged. The text is exact in the design, so this plan keeps it.

# Not determined

- No test ran for this plan. Each statement about behaviour comes from reading the code.
- Whether `GATEWAY_TOOL_POLICY__ORG` can set an array of tables (Task 11, step 1).
- The read time of the system list in an organization with few judge rows (Task 8, step 5).
- The real number of judge calls in a deployment. So A7 has a formula and a bound, and no forecast.
