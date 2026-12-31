# Ask for usage: the gateway and the model form (`SMA-1155`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An administrator turns on "Ask for usage in chat streams" for one model. The gateway then asks the vendor for the
real token numbers of each chat stream. The client does not see the extra usage record.

**Architecture:** The gateway makes two small byte edits, and only for a chat stream of a model with the setting. It adds
`stream_options.include_usage` to the vendor request as the last change of the body. It removes the usage record from the
answer after the usage scanner read it. The gateway console gets one checkbox in the model form.

**Tech Stack:** Rust (axum, futures, serde_json), Next 16, React 19, TypeScript, zod, vitest, Playwright.

**Spec:** the design "A usage record in the gateway, and the screens Usage, Spend and Logs" in `docs/superpowers/specs/`
(find it with `ls docs/superpowers/specs/*-gateway-usage-record-design.md`). Sections 3, 3a and 5, "Tests: Ask for usage", and
row 7 of "Delivery". The file name contains the key of a parent issue. Do not copy that name into a commit message, a branch
name or a pull request text.

**Base:** `main` at `919210940`. It contains `347cc39ab` (the setting in IAM and in the routes) and `d47c923bf` (the usage
capture). `SMA-1155` is the key of the new issue. Replace it before the first commit.

## What the gateway can use the numbers for today

`[usage] enabled = true` stops the boot until the Postgres store exists (row 5 of the design). So in a real deployment, only
the token budget of `[limits]` uses the numbers now. The usage record has them in the tests, and in production after row 5.
With no `[limits]` and usage off, the setting changes nothing.

## What each protocol needs

"Repo" means that a recording or a test in the repository shows it.

| Route | How usage arrives in a stream | Request option | This plan |
|---|---|---|---|
| Chat Completions, stream (`openai`, `openai_compatible`) | One last record with `"choices":[]` and a `usage` object, before `[DONE]`. Repo: 12 OpenAI, 15 vLLM 0.34.0 and 6 Ollama 0.40.21 recordings | `stream_options.include_usage: true`. Without it: no usage (repo: the `auto-think-nousage` recording of vLLM and of Ollama) | Both edits |
| Chat Completions, non-stream | `usage` in the body. Repo | None. vLLM refuses `stream_options` without `stream: true` (repo: `upstreams/README.md`) | No edit |
| Responses, stream | `response.usage` in the terminal event `response.completed`. Repo | None | No edit |
| Responses, non-stream | `usage` in the body. Repo | None | No edit |
| Messages (Anthropic), stream | Input in `message_start`, output in `message_delta`. Repo | None | No edit. IAM also refuses the setting |
| Messages, non-stream, and `count_tokens` | `usage` in the body. `count_tokens` has no record | None | No edit |

## The request edit (binding, design section 3a)

The edit runs only when all are true: chat completions, `stream` is true, the setting is on, and the meter is active.

| `stream_options` of the client | Vendor request | Answer filter | `usage_asked` |
|---|---|---|---|
| absent | `"stream_options":{"include_usage":true},` directly after the first `{` | on | true |
| an object with no `include_usage` | `"include_usage":true` directly after its `{`, with a `,` when the object has a member | on | true |
| an object with `include_usage: true` | no change | off | false |
| an object with another `include_usage` value, `false` included | the value becomes `true` (D18) | on | true |
| `null`, a text, a number, a boolean or a list | the value becomes `{"include_usage":true}` (D18) | on | true |
| `stream`, `stream_options` or `include_usage` twice, or in another letter case | 400 `invalid-request-body` (D19) | off | false |

So a client that asked for usage itself gets each record of the vendor, with the usage record. Each other client gets no
usage record, also a client that sent `false`: the setting of the administrator wins.

## What the client sees when the gateway asked

The client gets the bytes of the vendor stream, with these differences only:

1. The record with `"choices":[]` and a `usage` object is not there, with all its lines and its blank line.
2. A vendor that gets the option can send `"usage":null` in each other record. The gateway does not remove it (design).
   Repo: OpenAI sends it, vLLM and Ollama do not.
3. The transport chunks can have other borders. The filter holds an incomplete record until it is complete.

A record with choices **and** usage passes, so a vendor that puts usage there shows it to the client (design). The status, the
headers and each error stay the same.

## Vendor and stream cases

| Case | Client | Record | Token budget |
|---|---|---|---|
| The vendor sends the usage record | As above | `succeeded`, `reported`, asked | The reported total |
| The vendor ignores the option | The vendor stream | `succeeded`, `estimated`, asked | The estimate, as today |
| The vendor refuses the option (non-2xx) | The status and the body of the vendor, as today | `upstream_error`, source `none`, asked | No charge |
| The vendor refuses with an error record in a 200 stream | The error record | `upstream_error`, `estimated`, asked | As today |
| The client leaves before the end | – | `cancelled`, `estimated`, asked | The estimate |
| The stream breaks | The held bytes, then the terminal frame | `upstream_error`, `estimated`, asked | The estimate, or the total when it arrived |
| Refused before the send (limits, tool policy, key) | As today | `refused`, **not** asked | No charge |

There is one vendor request in each case. There is no automatic retry without the option (design). So there is no retry storm,
and no fallback to an estimate for a refused call: a refused call used no tokens.

## Size and split

One pull request, about 2100 changed lines, tests included. The design also plans one pull request for this row.

| Part | Tasks | Estimate |
|---|---|---|
| Gateway | 1 to 6 | 1500 |
| Gateway console | 7 to 10 | 600 |

If the diff passes 3000 lines, split after Task 6: pull request A has Tasks 1 to 6, pull request B has Tasks 7 to 10. Each part
is complete alone. A merges and deploys first. **No part touches `contracts/`, generated files, a migration, `Cargo.lock` or
`pnpm-lock.yaml`.** A change in one of them is a sign that something is wrong.

## Other callers that build a vendor request

| Caller | Change |
|---|---|
| Agent host | None. It calls the gateway, and it already sends `include_usage: true` on the chat route (`paigasus-agent-host/tests/gateway_model_pg.rs`). So the gateway changes nothing for it |
| Playground (`ts/apps/gateway-console/lib/chat-route.ts`) | None. It always sends the option. So a playground test shows if the server accepts it |
| Tool policy judge (`adapters/judge/openai.rs`) | None. It sends no stream, and it does not use a model of IAM |
| Vendor key test (`adapters/vendor_probe.rs`) | None. It sends `GET /v1/models` |
| MCP relay, external agents | None. They send no model request |

## Global Constraints

- Write only `SMA-1155` in commit messages, the branch name and pull request texts. Never write the key of a parent issue.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages are `feat(rs): …`, `feat(ts): …` or `docs(repo): …`, each line 100 characters or less, with the attribution trailer
  of your session. No `--no-verify`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- With the setting off, no byte, no charge and no log line changes. No code of this plan reads or copies the body then.
- No request text, answer text or vendor error text goes into a log, a metric or a record. A type that holds stream bytes has
  no `Debug` (`assert_no_debug!` of `debug_guard.rs`).
- In `src/adapters/http/`, no function has a parameter of the type `Bytes` (`repo:http-extractor-envelope`). Use `&[u8]`.
- No new metric, no new error code, no new configuration key.
- No console version change, no `CHANGELOG.md` change, no crate version change.
- Never edit a recording below `tests/fixtures/`.
- Console: run unit tests with `pnpm -C ts/apps/gateway-console exec vitest run <file>`. Run `tsc --noEmit`, eslint (with
  `TSESTREE_SINGLE_RUN=false`) and `prettier --check` too. No import of `@paigasus/proto` in a console.
- UI texts are in plain, short English and live in `MODELS_COPY`.

## Rulings

| # | Ruling and reason | Cost if wrong |
|---|---|---|
| D1 | The gateway inserts at the start of the object, not at the end. A member always follows (`model` is there), so the comma is always correct | One function |
| D2 | One finder for a top-level key, shared with `rewrite_model`. Two hand-written JSON scanners could read one body in two ways. The present tests of `rewrite_model` stay unchanged and are the control | One more refactor in the diff |
| D3 | The edit runs after the admission by the limits and directly before the send. It is then the last change (design), and a refused request is never "asked" | Some lines move |
| D4 | "A meter exists" is `RequestMeter::is_active()`. So `[limits]` with only request rates also counts, although no budget reads the number. This is the text of the design | One condition |
| D5 | The filter is a separate type. The relays call it after the scanner. The scanner keeps its rule "it changes no byte" | One parameter on two functions |
| D6 | The bound of the filter counts all held bytes, line ends included: more than 65 536 passes the record unchanged. The scanner counts without line ends, so near the bound the scanner can read a record that the filter passes. No vendor sends such a usage record | One constant |
| D7 | **Refines the design.** "At the end, held bytes go out first" has one exception: held bytes that are a complete usage record with no blank line are removed. The scanner closes such a record at the end, and the terminal frame closes it for the client. Else a client that did not ask would get the usage | One condition in `finish` |
| D8 | **Refines the design.** A record with a top-level `error` always passes, also with empty `choices` and usage. The client must see an error. It uses `is_error_record`, as the scanner does | One condition |
| D9 | A vendor that sends the usage record without being asked: with the setting on, the gateway removes it too, because it cannot know the difference. Such a model does not need the setting | None. It follows the text of the design |
| D10 | `usage_asked` is true from the edit on, for each outcome, also a connect failure. It says what the gateway did, not what the vendor did. The record page (row 11) shows its hint only for a non-2xx status | A condition in row 11 |
| D11 | The log line "chat completion proxied" gets `usage_asked = true`, only when the gateway asked. The stored record (row 5, on main) has the column `usage_asked`. The log line also explains a 400 when `[usage]` is off. A `None` field is not written, so other lines do not change | One field |
| D12 | No new metric. `gateway_tokens_charged_total{source}` shows the move from `estimated` to `reported`. A label for the setting would need a reason, and the design has none | One counter later |
| D13 | The form always sends `true` or `false` for an OpenAI-family key. An unchecked checkbox sends no field, and IAM would then keep a stored `true` | One hidden input |
| D14 | An edit that moves a model with the setting on to an Anthropic key sends `false`. Else IAM keeps the hidden value, and it comes back after a later key change. This is the rule of `apiSupport` | One hidden input |
| D15 | The checkbox also shows for a model with "Supported API" = Responses. The design shows it for each OpenAI-family key. The gateway refuses a chat call for such a model, so the setting has no effect there | One condition |
| D16 | The table shows the setting in the detail line of the row ("asks for usage"), only when it is on. No new column, because most models have it off. Each reader of the models sees it. It is not a secret | One line |
| D17 | No detection of an older IAM or gateway. An older IAM ignores the field: the save succeeds, and the row does not show "asks for usage". An older gateway ignores the value. This is the rule of `apiSupport`, and the runbook gives the deploy order | A capability in IAM and one condition |
| D18 | **Changes the design and the issue text** (ruling of the review of the pull request). With the setting on, the setting wins: each `include_usage` value that is not `true`, `false` included, becomes `true`, and the gateway removes the usage record. A `stream_options` that is not an object, `null` included, is replaced by `{"include_usage":true}`. Else a client with a token budget sends `false` and pays an estimate | A client that relied on its own value: it gets no vendor error for a wrong type, and a client that sent `"true"` or `1` gets no usage record. To undo it, one match arm |
| D19 | With the setting on, `stream`, `stream_options` or `include_usage` that is there twice, or in another letter case (Go reads it as the same key), gets 400 `invalid-request-body` before the limits. No rewrite is certain for each vendor | A client with such a body can no longer call a model with the setting on |
| D20 | With the setting off, D18 and D19 change no byte and refuse nothing. The token budget then charges an estimate that the client controls. That is the behaviour before this change | A budget that a client can pass for such a model |

## Mixed deployments

| Deployment | Behaviour |
|---|---|
| Older IAM, new gateway | The route has `false`. No edit |
| New IAM, older gateway | The gateway ignores the value. Streams stay as they are |
| Older console, new IAM | It sends no field. IAM keeps the stored value |
| New console, older IAM | See D17 |
| A replica with an old route cache | It uses the old value until the refresh (30 s, or the next policy event) |

## Vendor questions that the repository cannot answer

Check them in the documentation of the vendor before the merge. Put each answer, with its link and date, into the pull request.
No answer changes the code: the setting is off by default, and an administrator turns it off after a failure.

1. **OpenAI:** can a stream that OpenAI stops early (an error, or a cut connection) end with no usage record? Expected: yes. The
   record is then `estimated`.
2. **OpenAI:** does the API accept `include_usage` in one object with other members of `stream_options`, for example `include_obfuscation`?
3. **Azure OpenAI, LiteLLM, OpenRouter and each other `openai_compatible` server that a customer uses:** from which version does
   the server accept `stream_options.include_usage`? Does it refuse, ignore or serve an unknown option? Does it send the usage in a
   record with empty `choices`, or in the last record with choices? In the second case the client sees the usage.
4. **vLLM and Ollama:** the recordings prove only vLLM 0.34.0 and Ollama 0.40.21. From which version do they accept the option?

## Review Focus

1. **Record borders.** LF, CR and CRLF, a border inside a CRLF, each split of the bytes, and an LF that arrives after its
   removed record. Tests: Task 3.
2. **The same view of one stream.** The scanner and the filter must close a record at the same byte. Test: Task 3, all
   recordings.
3. **No empty transport chunk.** When the filter gives no bytes, the relay reads on. Test: Task 4.
4. **The early end of an intercepted stream.** The rest of the vendor stream goes to the scanner only. Test: Task 5.
5. **A setting that cannot be turned off.** An unchecked checkbox must send `false`. Tests: Tasks 8 and 9.

Path short forms: `GW/` = `rs/crates/services/paigasus-gateway/`, `HTTP/` = `rs/crates/services/paigasus-gateway/src/adapters/http/`,
`GC/` = `ts/apps/gateway-console/`, `CC/` = `ts/packages/paigasus-console-core/`.

---

### Task 1: One finder for a top-level key

**Files:**
- Create: `HTTP/json_member.rs`
- Modify: `HTTP/model_rewrite.rs`, `HTTP/mod.rs`

**Interfaces:**

```rust
// json_member.rs. It reads bytes and allocates no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Member {
    Absent,
    /// The byte range of the raw value, with no whitespace around it.
    One(std::ops::Range<usize>),
    Duplicate,
}
/// The member `key` of the one JSON object `object`. `None`: not one object. A key compares after JSON
/// unescaping. A nested key does not count.
pub(super) fn member(object: &[u8], key: &str) -> Option<Member>;
```

- `model_value_range` uses `member(body, "model")`. `None` is `Malformed`, `Absent` is `NoModel`, `Duplicate` is `Duplicate`, and a
  value that does not start with `"` is `NotAString`. The public functions of `model_rewrite.rs` do not change.

- [ ] **Step 1: Write the failing tests** (`json_member.rs`)
  - `a_value_of_each_type_has_its_range`: for `{"a": 1 , "k" : V , "b":2}` with V = `null`, `true`, `-1.5e3`, `"x\"}"`, `{"k":1}`, `[{"k":1},2]`, the
    range gives exactly V.
  - `an_escaped_key_is_the_same_key`: `{"k":1,"\u006b":2}` is `Duplicate`.
  - `a_nested_key_and_a_text_do_not_count`: `{"x":{"k":1},"y":"\"k\":2"}` is `Absent`.
  - `a_body_that_is_not_one_object_is_none`: `[1]`, `{"k":1`, `{"k":1} {}`, an empty body.
- [ ] **Step 2: Run them.** `cargo nextest run --manifest-path rs/Cargo.toml -p paigasus-gateway json_member`. Expected: a compile failure.
- [ ] **Step 3: Implement.** Move the scanner of `model_rewrite.rs`. Do not write a second one.
- [ ] **Step 4: Run.** The same command with `-E 'test(json_member) or test(model_rewrite)'`. Expected: pass, with no change in the tests of `model_rewrite.rs`.
- [ ] **Step 5: Commit.** `refactor(rs): one finder for a top-level key of a request body (SMA-1155)`

---

### Task 2: The request edit

**Files:**
- Create: `HTTP/ask_usage.rs`
- Modify: `HTTP/mod.rs`

**Interfaces:**
- Consumes: `member` (Task 1).
- Produces:

```rust
/// `body` with `stream_options.include_usage` set to true, or `None` when the gateway changes nothing: the client
/// set `include_usage`, `stream_options` has another type, or a top-level `stream` or `stream_options` key is there twice.
/// Every other byte stays the same. The caller has checked that `stream` is true.
pub(super) fn ask_for_usage(body: &[u8]) -> Option<Bytes>;
```

- [ ] **Step 1: Write the failing tests.** One test for each row of the request table. Compare whole texts, not parsed values.

  | Test | Input | Expected |
  |---|---|---|
  | `an_absent_option_is_added_first` | `␣{ "model":"m","stream":true}⏎` (␣ and ⏎ are real whitespace) | `␣{"stream_options":{"include_usage":true}, "model":"m","stream":true}⏎` |
  | `a_null_is_replaced` | `{"model":"m","stream_options" : null ,"stream":true}` | `{"model":"m","stream_options" : {"include_usage":true} ,"stream":true}` |
  | `an_object_gets_the_member` | `…"stream_options":{"include_obfuscation":false}…` | `…"stream_options":{"include_usage":true,"include_obfuscation":false}…` |
  | `an_empty_object_gets_no_comma` | `{}` and `{ }` | `{"include_usage":true}` and `{"include_usage":true }` |
  | `the_choice_of_the_client_stays` | `include_usage` with `true`, `false`, `null`, `1`; also as `"include\u005fusage"`, and twice | `None` |
  | `another_type_stays` | `"x"`, `1`, `true`, `[]` | `None` |
  | `a_duplicate_key_stays` | two `stream`, two `stream_options` | `None` |
  | `a_nested_or_quoted_key_does_not_count` | `stream_options` inside `metadata` and inside a message text | The option is added at the top level |

  Also `the_edit_is_valid_json_and_changes_one_member`: for each edited case, parse both bodies, remove `stream_options` from both, and compare.
- [ ] **Step 2: Run them.** `cargo nextest run --manifest-path rs/Cargo.toml -p paigasus-gateway ask_usage`. Expected: a compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(rs): add include_usage to a chat request body (SMA-1155)`

---

### Task 3: The answer filter

**Files:**
- Create: `HTTP/usage_filter.rs`
- Modify: `HTTP/usage.rs` (`has_usage_object` becomes `pub(super)`), `HTTP/mod.rs`

**Interfaces:**
- Consumes: `MAX_RECORD_BYTES`, `has_usage_object`, `is_error_record`.
- Produces:

```rust
/// Removes the usage record that the gateway asked for. It holds the bytes of one incomplete record, at most
/// MAX_RECORD_BYTES. It has no `Debug`: it holds answer text.
pub(crate) struct UsageRecordFilter { /* private */ }
impl UsageRecordFilter {
    pub(crate) fn new() -> Self;
    /// The bytes that can go to the client now. Empty: nothing yet.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Bytes;
    /// The upstream ended or failed. The held bytes, or nothing when they are a usage record (D7).
    pub(crate) fn finish(&mut self) -> Bytes;
}
```

- A record is removed when its `data` (the lines joined with LF) is JSON with `choices` = `[]`, `usage` = an object, and no `error`
  by `is_error_record`. All lines of the record go: `event:`, `id:` and comments too. `has_usage_object` runs before the parse, so
  a normal record is not parsed.
- An LF that ends the CR of a removed record is removed too, also in a later chunk.

- [ ] **Step 1: Write the failing tests**
  - `the_usage_record_is_removed_and_the_rest_stays`: content, usage, `[DONE]`. The output is content and `[DONE]`.
  - `these_records_pass`: choices with usage; empty `choices` with no usage; empty `choices` with `"usage":null`; usage with no `choices` key;
    `"choices":null`; empty `choices`, usage and an `error` object (D8); a comment; `[DONE]`; data that is not JSON.
  - `every_split_and_every_line_end_gives_the_same_bytes`: for LF, CR, CRLF, and for a comment line inside the usage record: push in two parts at each
    index, and byte by byte. The joined output is always the same.
  - `a_record_over_the_bound_passes`: a usage record of 70 000 bytes passes unchanged. The next usage record is removed.
  - `the_filter_holds_at_most_the_bound`: after 65 537 bytes with no blank line, `push` has given out all bytes.
  - `the_end_gives_the_held_bytes`: `data: {"cho` comes out of `finish()`. A second `finish()` is empty.
  - `the_end_removes_an_unterminated_usage_record` (D7).
  - `every_recording_loses_only_its_usage_record`: for each `.sse` file below `recorded/`, `upstreams/vllm/` and `upstreams/ollama/` of
    `rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/`, in chunks of 1, 7 and 4096 bytes. The expected output is made in the test: split at the blank
    lines, and drop each part whose JSON has empty `choices` and a usage object. Assert that exactly one part drops, and zero for the two
    `auto-think-nousage` files. Assert that the test read at least 30 files. Feed the original to `UsageScanner`: it reports a total for the
    first group. (`moon.yml` already has these files as inputs of `test` and `lint`.)
  - `assert_no_debug!(UsageRecordFilter);`
- [ ] **Step 2: Run them.** `cargo nextest run --manifest-path rs/Cargo.toml -p paigasus-gateway usage_filter`. Expected: a compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass. **Prove the control:** make the filter keep each record. The first, the split and the recording test must
  fail. Undo the change by hand.
- [ ] **Step 5: Commit.** `feat(rs): remove the usage record that the gateway asked for (SMA-1155)`

---

### Task 4: The relays and the draft

**Files:**
- Modify: `HTTP/relay.rs`, `HTTP/interception.rs`, `GW/src/application/request_meter.rs`
- Modify (one new argument `None` in tests): `HTTP/chat.rs`, `HTTP/responses.rs`, `HTTP/messages.rs`

**Interfaces:**

```rust
pub(crate) fn terminal_sse_error_stream(inner: UpstreamByteStream, meter: RequestMeter, usage: StreamUsage,
    filter: Option<UsageRecordFilter>, terminal: &'static str) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static;
// intercepted_stream and relay get `filter: Option<UsageRecordFilter>` directly after `usage`.
impl UsageDraft {
    /// The gateway added `include_usage` to the vendor request (design section 3a).
    pub fn set_usage_asked(&mut self);
}
```

- **Order for each chunk:** `feed_scan`, then the filter, then the client or `Interceptor::push`.
- **Plain relay:** with no filter, the code path and the chunk are the same as now. With a filter and an empty result, read the next chunk
  in the same poll loop. Never yield an empty chunk. `first_byte()` runs only for a chunk that goes to the client.
- **End:** `finish_scan`, then `filter.finish()`. The outcome of the draft is set before the held bytes go out. On an error, the held bytes and the terminal
  frame go out in this order.
- **Interception:** at the end or an error, push the held bytes into the interceptor, then call `finish` or `abort`. `drain_for_billing` does not use the
  filter.

- [ ] **Step 1: Write the failing tests**
  - `relay.rs`, `a_filtered_stream_hides_the_usage_and_reports_it`: `USAGE_STREAM` with a filter. The client gets the content and `[DONE]`. The record is `Succeeded`, `Reported`,
    input 10, output 2.
  - `relay.rs`, `a_removed_chunk_is_not_an_empty_chunk`: content, usage and `[DONE]` in three chunks give exactly two items, and none is empty.
  - `relay.rs`, `held_bytes_go_out_before_the_terminal_frame`: `data: {"cho` and then an error give `data: {"cho` + `TERMINAL_SSE_ERROR`.
  - `relay.rs`, `held_bytes_go_out_at_a_clean_end`: the same bytes and a clean end.
  - `relay.rs`, `a_client_that_leaves_a_filtered_stream_is_cancelled`: one content chunk, then drop. `Cancelled`, `Estimated`.
  - `relay.rs`, `a_filtered_stream_charges_the_reported_total`: with `sent_guard`, the charge is `[12]`.
  - `interception.rs`, `the_interceptor_does_not_see_the_usage_record`: a chat stream with one tool call, under allow-all and under a decider that blocks. The
    output with the usage record and a filter is equal to the output of the same stream with no usage record and no filter.
  - `interception.rs`, `the_rest_of_a_filtered_stream_is_read_for_the_record`: a chat stream with an open tool call, an error record, and then the usage record. The
    outcome is `UpstreamError` and the source is `Reported` when `[DONE]` or a clean end follows.
  - `request_meter.rs`: `usage_asked` is false with no call, and true after it.
- [ ] **Step 2: Run them.** `cargo nextest run --manifest-path rs/Cargo.toml -p paigasus-gateway --lib`. Expected: a compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** The same command. Expected: pass. No old expectation changes.
- [ ] **Step 5: Commit.** `feat(rs): the relays can hide the usage record (SMA-1155)`

---

### Task 5: The pipeline

**Files:**
- Modify: `HTTP/pipeline.rs`, `GW/tests/support/model_iam.rs`, `GW/tests/support/mod.rs`, `GW/tests/usage_capture.rs`,
  `GW/tests/model_source_iam.rs` (one comment)
- Create: `GW/tests/support/usage_world.rs`, `GW/tests/ask_stream_usage.rs`

**Interfaces:**
- Move `Ep`, `World`, `request`, `send`, `only`, `limits_on`, `interception`, `tool_call_stream` and `enforce_policy` from `usage_capture.rs` to
  `support/usage_world.rs` with no change except `pub`. Both test files use them.
- `StaticRoutes` gets `pub ask_stream_usage: bool`. It sets the field on **each** model, the Anthropic ones too. `for_tests()` has `false`.
- In `proxy`, after `let mut meter = …` and before the send:

```rust
let asks = stream && endpoint.upstream == Upstream::OpenAi(UpstreamRoute::ChatCompletions)
    && selected.route.model.ask_stream_usage && meter.is_active();
let asked = asks.then(|| ask_for_usage(&body)).flatten();
let usage_asked = asked.is_some();
```

  When `asked` is `Some`, it replaces `body`, and the draft gets `set_usage_asked()`. The stream arm passes
  `usage_asked.then(UsageRecordFilter::new)` to both relays. Both log lines get `usage_asked = usage_asked.then_some(true)`.

- [ ] **Step 1: Write the failing tests** in `ask_stream_usage.rs`, through the real router and `MockOpenAi`

  | Test | Assertions |
  |---|---|
  | `with_the_setting_off_no_byte_changes` | For each endpoint, stream and non-stream, `[limits]` on and off: the vendor body is **equal to the bytes of the client**, and the client body is equal to the bytes of the vendor, usage record included. `usage_asked` is false. The model name of the client is the vendor name |
  | `the_gateway_asks_and_hides_the_answer` | Setting on, chat stream. The vendor body is the text of Task 2, row 1. The client body is the vendor stream without the usage record. The record is `succeeded`, `reported`, input 7, cache read 3, output 5, `usage_asked` true |
  | `only_a_chat_stream_is_changed` | Setting on: chat non-stream, Responses and Messages, stream and non-stream. All bytes as with the setting off. `usage_asked` false |
  | `the_choice_of_the_client_stays` | `include_usage: true`: the vendor body is unchanged, and the client **gets** the usage record. `false`: the body is unchanged, and with a stream with no usage the record is `estimated`. `usage_asked` false in both |
  | `a_vendor_that_refuses_the_option` | 400 with a JSON body: the client gets the same status and body. `request_count()` is 1. The record is `upstream_error`, source `none`, `usage_asked` true, status 400. The budget has no charge |
  | `a_vendor_that_ignores_the_option` | A stream with no usage: the client bytes are the vendor bytes. `succeeded`, `estimated`, `usage_asked` true |
  | `an_error_record_reaches_the_client` | A 200 stream with `data: {"error":{…}}`: the client gets it. `upstream_error` |
  | `a_client_that_leaves_and_a_stream_that_breaks` | `cancelled` and `upstream_error`, both `estimated` and `usage_asked` true. The upstream request stops when the client leaves (`spawn_abortable_stream`) |
  | `the_budget_charges_the_reported_total` | `[limits]` on and usage **off**, a fixed store: 15 with the setting on. With it off and a vendor stream with no usage: the estimate |
  | `with_no_meter_nothing_changes` | Setting on, no `[limits]`, usage off: the vendor body is that of the client |
  | `a_refused_request_is_not_asked` | A limit of one request: the second call gives `refused`, `usage_asked` false |
  | `the_edit_comes_after_the_rewrite_and_the_tool_policy` | The model `fast` (vendor `gpt-test`) and a tool policy that removes one tool: the vendor body has the option, the vendor name and not the tool |
  | `interception_gives_the_same_bytes` | Interception on, `tool_call_stream()`: the client body is equal to the body with the setting off and a vendor stream with no usage record. With `"usage":null` in the other vendor records, the client gets them, and nothing else differs |
  | `the_log_line_says_that_the_gateway_asked` | With `capture_logs`: `usage_asked` is in the line with the setting on, and is not in the line with it off. No prompt text is in the log |

- [ ] **Step 2: Run them.** `cargo nextest run --manifest-path rs/Cargo.toml -p paigasus-gateway --test ask_stream_usage --test usage_capture`. Expected: `usage_capture`
  passes after the move, and the tests with the setting on fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `cargo nextest run --manifest-path rs/Cargo.toml -p paigasus-gateway` (needs Docker), `cargo clippy --manifest-path rs/Cargo.toml -p paigasus-gateway --all-targets -- -D warnings`,
  `cargo fmt --manifest-path rs/Cargo.toml --all --check`. Expected: pass. **Prove the controls:** remove the filter argument, and then the condition on `ask_stream_usage`. Tests 2 and 1 must fail.
  Undo each change by hand.
- [ ] **Step 5: Commit.** `feat(rs): the gateway asks for usage in a chat stream (SMA-1155)`

---

### Task 6: The texts of the gateway

**Files:**
- Modify: `GW/src/lib.rs` (section "Limits"), `HTTP/usage.rs` (module comment), `HTTP/relay.rs` (module comment), `HTTP/chat.rs` and `HTTP/pipeline.rs` (the sentences that say that the
  original bytes go upstream unchanged and that a stream is forwarded verbatim), `GW/gateway.toml.example` ("Charging"), `docs/ops/RUNBOOK-observability.md` ("Other known limits"),
  `docs/ops/RUNBOOK-model-credentials.md`

- [ ] **Step 1: The rule text.** Each place that says "the gateway does not change the bytes" gets the one exception: a chat stream of a model with `ask_stream_usage`. Say that it is off by default,
  and that an administrator of the owner turns it on.
- [ ] **Step 2: `RUNBOOK-model-credentials.md`.** In section 4.7, replace "The gateway does not use the setting yet." with the gateway version that uses it. In section 12.3, add "Ask for usage in chat streams":
  - What the gateway adds and removes, and that `"usage":null` can stay in the other records.
  - When to turn it on: the server accepts the option, and the estimate is not good enough.
  - How to test: send a message in the playground first. The playground always sends the option.
  - What a refusal looks like: chat streams fail, usually with 400, and the log line has `usage_asked=true`. Turn the setting off. The change applies after 30 s at the latest.
  - The token budget then charges the reported total. It can be higher or lower than the estimate.
  - The deploy order: IAM, the gateway, the console. Read the versions from the release pull requests. Do not guess them.
- [ ] **Step 3: Check.** `git grep -n "does not use the setting yet\|No gateway code acts on it yet"`. Expected: no result outside `docs/superpowers/`.
- [ ] **Step 4: Commit.** `docs(repo): explain the setting that asks for usage (SMA-1155)`

---

### Task 7: The fake IAM of the consoles

**Files:**
- Modify: `CC/testing/model-world.ts`, `GC/tests/e2e/support/model-routes.ts`
- Test: `CC/tests/integration/model-world.test.ts`

**Interfaces:** `SeedModel` gets `readonly askStreamUsage?: boolean` (the stored value, default false). `Model`, `ModelWrite` and `modelView` get the field. `routeModel` data of `model-routes.ts` sends it.

- [ ] **Step 1: Write the failing tests.** The rules of IAM (`paigasus-iam/src/application/models/models.rs`):
  - A create with no field stores false. An update with no field keeps `true`. An update with `false` clears it.
  - `true` with an Anthropic key: `model-field-invalid`, field `ask_stream_usage`. `false` is accepted.
  - A move of a model with `true` to an Anthropic key with no field: the read gives false. A move back gives true again.
- [ ] **Step 2: Run them.** `pnpm -C ts/packages/paigasus-console-core exec vitest run tests/integration/model-world.test.ts`. Expected: fail, because the fake drops the field.
- [ ] **Step 3: Implement.** Mirror the code for `apiSupport`.
- [ ] **Step 4: Run.** The full suite of the package and `tsc --noEmit`. Expected: pass.
- [ ] **Step 5: Commit.** `test(ts): the fake IAM keeps ask_stream_usage (SMA-1155)`

---

### Task 8: The commands and the view

**Files:**
- Modify: `GC/app/(console)/models/model-commands.ts`, `actions.ts` (`MODEL_FIELDS`), `view.ts`, `load.ts`
- Modify (fixtures): the `ModelRowView` objects in `GC/tests/unit/{confirm-dialog-refusal,form-refusal,grant-panel,model-panel,model-sections}.test.tsx`
- Test: `GC/tests/integration/{model-commands,model-actions,models-load}.test.ts`

**Interfaces:**

```ts
// addModelForm (editModelForm extends it)
askStreamUsage: z.enum(['true', 'false']).nullish().transform((value) => (value == null ? undefined : value === 'true')),
// IAM_FIELDS: askStreamUsage: 'ask_stream_usage'
// ModelRowView: the value that applies. An older IAM sends false.
readonly askStreamUsage: boolean;
```

- `formRecord` sends `askStreamUsage` only when it is not `undefined`. `false` is a value and must be sent. `setModelState` sends no field.
- No permission code changes. IAM decides (`ManageModels` at the owner scope), and the form shows only with `canManage`.

- [ ] **Step 1: Write the failing tests**
  - `it.each([['true', true], ['false', false]])('sends askStreamUsage %s')`: the request of `models.putModel` has the boolean, and the stored model has it.
  - `'omits askStreamUsage when the form has none'`, with `undefined` and `null`: the request has `undefined`, and a stored `true` stays.
  - `'refuses a value that is not in the list, at its field'`: `'on'` gives `MODEL_FIELD_INVALID` with the field `ask_stream_usage`.
  - `'setModelState sends no askStreamUsage'`: a stored `true` stays after Disable.
  - `'passes askStreamUsage through the action'` in `model-actions.test.ts`.
  - `'maps askStreamUsage'` in `models-load.test.ts`: true, false, and a message with no field gives false.
- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/integration/model-commands.test.ts tests/integration/model-actions.test.ts tests/integration/models-load.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): send ask_stream_usage from the model commands (SMA-1155)`

---

### Task 9: The checkbox and the row

**Files:**
- Modify: `GC/app/_components/model-form.tsx`, `GC/app/_components/model-table.tsx`, `GC/app/(console)/models/copy.ts`
- Test: `GC/tests/unit/model-panel.test.tsx`, `GC/tests/unit/model-sections.test.tsx`

**Texts (`MODELS_COPY`)**

| Key | Text |
|---|---|
| `askUsageLabel` | `Ask for usage in chat streams` |
| `askUsageHelp` | `Turn this on to get the real token numbers of the server and not an estimate. The gateway then adds stream_options.include_usage to each chat stream. Not all servers accept this option. If chat streams of this model fail, turn it off. The token budget then uses the real numbers too.` |
| `asksForUsage` | `asks for usage` |

**Behaviour**
- The checkbox is directly below "Supported API", only for an OpenAI-family key. It is off for a new model, and has the stored value in an edit.
- It is controlled, has no `name`, and is `disabled` during a save. A hidden input `askStreamUsage` has `true` or `false` (D13).
- With another key, there is no checkbox. When the stored value is true and a key is selected, a hidden input sends `false` (D14). Else no field.
- `@paigasus/ui` has no checkbox. Use a native one in a `<label>`, with the help text and the error in `aria-describedby` and `aria-invalid`, as `entryPaths` in
  `ts/apps/agents-console/app/_components/external-agent-view.tsx`. Do not add a primitive.
- `FIELDS` gets `ask_stream_usage: 'askStreamUsage'`, so an error of IAM shows at the checkbox.
- The detail line of the row has `asks for usage` after the context, only when the value is true.

- [ ] **Step 1: Write the failing tests** (`describe('ask for usage')`)
  - `'shows the checkbox only for an OpenAI-family key, off by default'`: `key-3` and `key-4` yes; `key-1`, `key-5` and no key no.
  - `'describes the checkbox with the help text'`: the accessible description is `askUsageHelp`.
  - `'sends true when it is on, and false when it is off'`: exact payloads of an add.
  - `'an edit can turn it off'`: a row with `askStreamUsage: true` starts checked, and a click and a save send `false`. **This is the control on D13.**
  - `'an edit with no change sends the stored value'`.
  - `'sends false when the key changes to Anthropic'`, and `'sends no field for an Anthropic model'`.
  - `'keeps the choice when the key changes and comes back'`.
  - `'shows the error of IAM for ask_stream_usage at the checkbox'`: `aria-invalid` is `true`.
  - `'is disabled during a save'`.
  - `model-sections.test.tsx`: `asks for usage` is in the row with true, and not in the row with false, also with no controls.
  - The old test `sends the supported API for an OpenAI key` gets `askStreamUsage: 'false'` in its payload. No other old expectation changes.
- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/unit/model-panel.test.tsx tests/unit/model-sections.test.tsx`. Expected: fail.
- [ ] **Step 3: Implement.** Update the header comment of `model-form.tsx`.
- [ ] **Step 4: Run.** All unit and integration tests of the console, `tsc --noEmit`, eslint and `prettier --check`. Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): ask for usage in the model form (SMA-1155)`

---

### Task 10: The e2e row and the full gates

**Files:**
- Modify: `GC/tests/e2e/playground-models.spec.ts`, `GC/tests/unit/e2e-rows.test.ts`, `GC/README.md` (the list of rows)

- [ ] **Step 1: Write the row.** Use the next free number. It is `R50` on `919210940`.

  `R50: an admin turns ask for usage on and off again`. Sign in as the administrator of R35 and add an OpenAI key and a model with the checkbox on. The row shows `asks for usage`. Reload, and open "Edit": the checkbox
  is checked. Turn it off and save. Reload: the row does not show `asks for usage`. Use `waitForHydration` after each load.

  The row does not check the vendor request: the playground always sends the option itself. Task 5 checks the vendor request.
- [ ] **Step 2: Run.** `moon run gateway-console-ts:test-e2e` (needs Docker). Expected: pass, and `e2e-rows.test.ts` passes.
- [ ] **Step 3: Full gates.** Run the `moon ci` command between the `ci-targets` markers in the root `CLAUDE.md`. Read its notes about the bash version of single gates first.
- [ ] **Step 4: Check the scope.** `git diff --stat origin/main` shows no file in `contracts/`, no `generated/` file, no migration and no lockfile.
- [ ] **Step 5: Commit.** `test(ts): e2e row for ask for usage (SMA-1155)`
- [ ] **Step 6: A manual check before the merge, if a server is available.** Run one chat stream through the gateway with the setting on against OpenAI, vLLM or Ollama. Write the server and its version into the pull
  request. If nobody can do it, the pull request says so.

---

## Not in this plan

- The Postgres store, the record page and its hint for a refused option (rows 5 and 11 of the design).
- The text "12% of the requests are estimated" of the Usage page exists already. It needs no change.
- **An observation for a later step:** recordings of `gpt-6.1-terra` have `prompt_tokens_details.cache_write_tokens`. The design stores null as the cache write number of each OpenAI answer. The tokens then count as input. This
  plan does not change it.

## Open questions for the owner

None. The design decides the behaviour of the setting, the visible `"usage":null`, and that there is no automatic retry. The rulings decide the rest. D7 and D8 refine two sentences of the design. The owner can reject each one
with one condition in one file.
