# SMA-760 Gateway Debug Redaction Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** No `Debug` output of a type in `paigasus-gateway-core` or `paigasus-gateway` prints tool arguments, raw frames, request or response content, or digest bytes.

**Architecture:** A hand-written `impl fmt::Debug` per content type (identity and lengths only), the removal of unneeded `Debug` derives, a compile-time guard against a new `Debug` on raw-content types, and canary tests at the unit and pipeline level.

**Tech Stack:** Rust (edition 2024, rust 1.95), `cargo nextest`, clippy with `-D warnings`.

**Spec:** `docs/superpowers/specs/2026-11-29-sma-760-gateway-debug-redaction-design.md`

## Global Constraints

- Every `Debug` impl uses `f.debug_struct(..)` (or `debug_tuple`), destructures `self` with no `..`, and ends with `finish_non_exhaustive()`.
- Every identifier (`name`, `id`, `namespace`, `item_id`, `event`, `key_id`) prints as `report::sanitize_name(x)` (re-exported as `paigasus_gateway_core::sanitize_name`). An `Option<String>` prints as `x.as_deref().map(sanitize_name)`.
- A length field has the suffix `_len` and counts bytes.
- No public field type changes. No new dependency. No `#[allow]` other than `dead_code` on the guard's marker type.
- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- Commits: conventional, scope `rs`, for example `fix(rs): …`, ending with the attribution line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Do not put a `#NNN` line in a commit body.
- Red first: each test task runs its new test against the old code and sees it fail before the impl.
- Run cargo from `rs/` with the proto shims on `PATH`: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Do not install host software. Do not `git commit --amend` or `git reset`.

## Review Focus

1. An identifier with a newline, a quote or non-ASCII text: `Debug` prints the sanitized form (`_` in place of each unsafe byte), so one log line stays one line. Tested in Tasks 2 and 3 (a name `"read file\n"` prints `"read_file_"`).
2. A very long caller name (1 MiB): `Debug` prints at most 128 bytes of it. Tested in Task 2 (a 4096-byte name prints a 128-byte name).
3. Empty arguments and `None` ids: `arguments_len: 0` and `id: None`, with no panic. Tested in Task 2.
4. A canary inside a nested container (`Vec<ToolCall>` in `Action::Decide`, `PriorCall` in `ToolTurn::Parsed`, the digest in `Action::Reported`): absent from the parent's `{:#?}` too. Tested in Tasks 2, 4 and 6.
5. A derive added later to a raw-content type: the build fails. Tested by the negative control in Task 1 and Task 9.

---

### Task 1: The compile-time guard in `paigasus-gateway-core`, and `Slot` without `Debug`

**Files:**
- Create: `rs/crates/libs/paigasus-gateway-core/src/debug_guard.rs`
- Modify: `rs/crates/libs/paigasus-gateway-core/src/lib.rs` (add `#[cfg(test)] mod debug_guard;`)
- Modify: `src/policy/raw.rs:154` (remove `Debug` from the `Slot` derive), and the `#[cfg(test)]` modules of `protocol.rs`, `body.rs`, `interceptor.rs`, `sse.rs`, `screen.rs`, `policy/raw.rs`, `anthropic/stream.rs`, `openai/stream.rs`, `openai/classify.rs`, `openai/assembly.rs`, `responses/stream.rs`, `responses/assembly.rs` (one macro call each; create the test module where a file has none)

**Interfaces:**
- Produces: `crate::debug_guard::assert_no_debug!(Type, Type, …);` — a test-only macro that fails compilation (E0283) when one of the types implements `Debug`.

- [ ] **Step 1: Write the macro** in `debug_guard.rs`, with a module doc comment that says what it does and why (spec § 5.1). Body: the `static_assertions::assert_not_impl_any!` technique, inline:

```rust
macro_rules! assert_no_debug {
    ($($ty:ty),+ $(,)?) => {
        const _: fn() = || {
            trait AmbiguousIfDebug<A> { fn some_item() {} }
            impl<T: ?Sized> AmbiguousIfDebug<()> for T {}
            #[allow(dead_code)]
            struct Invalid;
            impl<T: ?Sized + ::core::fmt::Debug> AmbiguousIfDebug<Invalid> for T {}
            $( let _ = <$ty as AmbiguousIfDebug<_>>::some_item; )+
        };
    };
}
pub(crate) use assert_no_debug;
```

- [ ] **Step 2: Remove `Debug` from `Slot`'s derive** (keep `Clone, PartialEq, Eq`).

- [ ] **Step 3: Call the macro** from each file's `#[cfg(test)] mod tests`, naming types through `super::`. The list (spec § 2): `Frame`, `Step` (protocol); `BodyCalls` (body); `Track`, `Interceptor` (interceptor); `SseSplitter`, `BomState` (sse); `Collect<'static>` (screen); `Slot`, `Member<'static>`, `RawObject<'static>`, `Element<'static>`, `RawArray<'static>`, `ObjectEdit<'static>`, `ArrayEdit<'static>`, `Pairs<'static>` (policy/raw; use the real lifetime arity of each); `AnthropicStream`; `OpenAiStream`; `Fragment`, `NameArgs`; `ChoiceAssembly`; `ResponsesStream`; `Assembly`. Above each call, one comment line: `// Holds raw content: a Debug must redact it (SMA-760).`

- [ ] **Step 4: Build the tests**

Run: `cd rs && cargo nextest run -p paigasus-gateway-core --no-run`
Expected: compiles.

- [ ] **Step 5: Negative control.** Add `#[derive(Debug)]` to `Frame` in `protocol.rs` (and to any field type it needs). Run Step 4 again.
Expected: FAIL with `error[E0283]: type annotations needed` at the guard line in `protocol.rs`. Then remove the derive and see Step 4 pass again. Record both outputs in the task report.

- [ ] **Step 6: Commit** — `test(rs): guard gateway-core raw-content types against a Debug derive (SMA-760)`

### Task 2: `ToolCall`, `PriorCall`, `ToolDefinition`

**Files:**
- Modify: `src/types.rs:76-96` (doc comment, derive, impl), tests at `src/types.rs:231`
- Modify: `src/turn.rs:136-177` (two doc comments, two derives, two impls), tests at `src/turn.rs:983`

**Interfaces:**
- Produces: the `Debug` formats below. Later tasks assert strings that contain them.

`ToolCall`: `ToolCall { choice: 0, position: 1, id: Some("call_1"), name: "read_file", namespace: None, kind: Function, arguments_len: N, .. }`
`PriorCall`: `PriorCall { id: Some("call_1"), name: "read_file", kind: Function, local_shell: false, item_id: None, arguments_len: N, .. }`
`ToolDefinition`: `ToolDefinition { name: "read_file", namespace: None, kind: Function, has_schema: true, .. }`

- [ ] **Step 1: Write the failing tests.** The canary is `const CANARY: &str = "CANARY-ARGS-7f3a";`. For each type, a test `debug_hides_<type>_content` builds a value with `arguments` (or `schema`) `= {"key":"CANARY-ARGS-7f3a"}` and asserts:
  - `format!("{v:?}") == <the exact string above, with arguments_len = args.len()>`;
  - `!format!("{v:#?}").contains(CANARY)`.
  
  Plus, in `types.rs`:
  - `debug_sanitizes_identifiers`: `name = "read file\n"`, `id = Some("call\"1")`, `namespace = Some("ns é")` print as `"read_file_"`, `Some("call_1")`, `Some("ns___")` (`é` is two bytes).
  - `debug_bounds_a_long_name`: a 4096-byte name of `a` prints exactly 128 `a`.
  - `debug_of_empty_arguments`: `arguments = ""`, `id = None` prints `id: None` and `arguments_len: 0`.
  
  In `turn.rs`: `debug_of_a_parsed_turn_hides_content` parses a chat request with `parse_request(Format::OpenAiChat, …)`. It has one tool with a canary in `parameters` and one earlier assistant call with canary arguments. It asserts that the canary is absent from `{:?}` and `{:#?}` of the `ToolTurn`.

- [ ] **Step 2: Run to see them fail**

Run: `cd rs && cargo nextest run -p paigasus-gateway-core -E 'test(debug_)'`
Expected: FAIL; the derived output contains `CANARY-ARGS-7f3a`.

- [ ] **Step 3: Implement** the three impls. Change the doc comments: replace each "never log … with `{:?}`" sentence with one sentence that says what `Debug` shows (for example: "`Debug` shows the sanitized identifiers, the kind and `arguments_len`, never the arguments.").

- [ ] **Step 4: Run the crate suite**

Run: `cd rs && cargo nextest run -p paigasus-gateway-core`
Expected: PASS, every test.

- [ ] **Step 5: Commit** — `fix(rs): keep tool arguments and schemas out of gateway-core Debug output (SMA-760)`

### Task 3: `Record` and `Event`

**Files:**
- Modify: `src/sse.rs:16-21` (impl for `Record`; `SseItem` keeps its derive), tests at `src/sse.rs:234`
- Modify: `src/responses/classify.rs:198-204` (impl for `Event`), tests at `src/responses/classify.rs:247`

**Interfaces:**
- Produces: `Record { event: Some("message"), data_len: N, .. }`; `Event::Done` prints `Done`; `UpstreamError(..)`; `Known { ty: "response.output_item.added", .. }`.

- [ ] **Step 1: Failing tests.** `debug_hides_record_data`: a `Record` with `event = Some("message\n")` and `data = b"{\"a\":\"CANARY-ARGS-7f3a\"}"` gives exactly `Record { event: Some("message_"), data_len: 24, .. }` (assert `data_len` from `data.len()`), and `SseItem::Record(r)`'s `{:#?}` has no canary. `debug_hides_event_values`: each of the three `Event` variants, with the canary inside the `Value`, gives the exact string above.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway-core -E 'test(debug_hides)'`. Expected: FAIL (canary printed).
- [ ] **Step 3: Implement** both impls. `Event` uses `f.write_str("Done")`, `f.write_str("UpstreamError(..)")` and `debug_struct("Known").field("ty", ty).finish_non_exhaustive()`.
- [ ] **Step 4: Run the crate suite.** Expected: PASS.
- [ ] **Step 5: Commit** — `fix(rs): keep raw SSE data out of gateway-core Debug output (SMA-760)`

### Task 4: `Action`

**Files:**
- Modify: `src/interceptor.rs:48-63` (impl), and the test messages at about lines 919, 1258, 1263, 1531, 1553, 1568, 1578 and 1587 that print actions with `{acts:?}` or similar

**Interfaces:**
- Consumes: the `ToolCall` impl (Task 2).
- Produces: `Emit { len: N }`; `Decide { hold: …, calls: […] }`; `Wake(…)`, `Count(…)` and `Reported(…)` as the derive prints them.

- [ ] **Step 1: Failing tests.** `debug_hides_emitted_bytes`: `Action::Emit(Bytes::from_static(b"data: CANARY-ARGS-7f3a\n\n"))` gives exactly `Emit { len: 24 }` (assert from the byte length). `debug_of_decide_hides_arguments`: an `Action::Decide` with one `ToolCall` that holds the canary has no canary in `{:?}` or `{:#?}`, and contains `arguments_len:`.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement** the impl with a `match` over every variant (no `_` arm). In the test messages listed above, replace a printed action list with the output of the existing `emitted(&acts)` helper (about line 719), so that a failure still shows the frame text.
- [ ] **Step 4: Run the crate suite.** Expected: PASS.
- [ ] **Step 5: Commit** — `fix(rs): keep emitted frames out of the interceptor Action Debug output (SMA-760)`

### Task 5: `ArgumentDigest`

**Files:**
- Modify: `src/decision_log/record.rs:104-110` (impl), tests at `src/decision_log/record.rs:392`

**Interfaces:**
- Produces: `ArgumentDigest { key_id: "k1", hmac_sha256: .., .. }`. Write it with `debug_struct("ArgumentDigest").field("key_id", &sanitize_name(key_id)).field("hmac_sha256", &format_args!(".."))`, then `finish_non_exhaustive()`.

- [ ] **Step 1: Failing test.** `debug_hides_the_digest_bytes`: a digest with `hmac_sha256 = [0xab; 32]` and `key_id = "k1"` gives exactly `ArgumentDigest { key_id: "k1", hmac_sha256: .., .. }`. A `DecisionDetail` that holds it has no `171` (0xab in decimal) in `{:#?}`.
- [ ] **Step 2: Run.** Expected: FAIL (the derive prints `171, 171, …`).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run the crate suite.** Expected: PASS.
- [ ] **Step 5: Commit** — `fix(rs): keep the argument digest bytes out of Debug output (SMA-760)`

### Task 6: The pipeline canary test in `paigasus-gateway-core`

**Files:**
- Create: `rs/crates/libs/paigasus-gateway-core/tests/debug_canary.rs`

**Interfaces:**
- Consumes: the public API only: `Interceptor`, `Action`, `parse_request`, `parse_body`, `plan_request`, `decide_calls`, `Format`, `Limits`. Reuse helpers from `tests/support/` where they fit.

- [ ] **Step 1: Write the test** `no_debug_output_holds_a_canary`. For each of `Format::OpenAiChat`, `Format::AnthropicMessages` and `Format::Responses` (use the real variant names):
  - build a streamed response whose one tool call has the canary in its arguments, split across two deltas;
  - drive an `Interceptor` over it, answer each `Decide` with allow, and collect every `Action`;
  - build the matching complete body and `parse_body` it;
  - build a request with a canary tool schema, a canary earlier call and a canary tool result, then `parse_request`, `plan_request` and `decide_calls` it (with a snapshot from the existing test helpers, or the simplest available constructor).
  
  Format every collected value (actions, `BodyCalls.calls`, `ToolTurn`, `RequestPlan`, `CallOutcome`s) with `{:?}` and `{:#?}`, and assert that no output contains the canary. Also assert, so that the test is not vacuous, that the emitted bytes do contain the canary.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway-core --test debug_canary`. Expected: PASS (Tasks 2 to 5 are done).
- [ ] **Step 3: Prove it bites.** Put `#[derive(Debug)]` back on `ToolCall` in place of the impl, run again, and see FAIL. Restore the impl (delete the derive line; do not use `git checkout`). Record both outputs.
- [ ] **Step 4: Commit** — `test(rs): sweep gateway-core Debug output for a canary (SMA-760)`

### Task 7: Service request types: the DTOs, `EnvelopeBytes`, `RequestOutcome`

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/dto.rs:21-71`, tests at `:75`
- Modify: `src/adapters/http/bytes.rs:56`, tests at `:77`
- Modify: `src/application/tool_policy/request.rs:100-110`, tests at `:343`

**Interfaces:**
- Produces:
  - `ChatCompletionRequest { model: "gpt-x", stream: true, messages_len: 2, extra_len: 1, .. }`
  - `ResponsesRequest { model: Some("gpt-x"), stream: None, background: None, has_input: true, has_previous_response_id: false, has_conversation: false, has_prompt: false, extra_len: 0, .. }`
  - `MessagesRequest { model: "claude-x", stream: Some(true), messages_len: 1, extra_len: 1, .. }`
  - `EnvelopeBytes { len: N }`
  - `RequestOutcome { body_len: N, entries: […], snapshot: …, session: …, history: …, .. }`
  
  `model` prints as-is (spec § 5.2). `has_x` is `x.is_some()`.

- [ ] **Step 1: Failing tests**, one per type, named `debug_hides_<type>_content`. Deserialize each DTO from JSON with the canary in every content field (`messages`, `input`, `prompt`, `conversation`, `previous_response_id`, and one `extra` field such as `"tools"`). Assert the exact string above and the absence of the canary in `{:#?}`. For `EnvelopeBytes`, use a canary body. For `RequestOutcome`, reuse the test module's existing fixture that builds one, with a canary body, and assert `body_len` and the absence of the canary.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-gateway -E 'test(debug_hides)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the five impls.
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-gateway --lib`. Expected: PASS.
- [ ] **Step 5: Commit** — `fix(rs): keep request bodies out of gateway Debug output (SMA-760)`

### Task 8: Service stream readers and `Forward`

**Files:**
- Modify: `src/adapters/http/usage.rs:130` (`UsageScanner`; `StreamUsage` keeps its derive), tests at `:263`
- Modify: `src/adapters/http/anthropic_usage.rs:48`, tests at `:297`
- Modify: `src/adapters/http/responses_usage.rs:42` (`ResponsesUsageScanner`), and remove `Debug` from the derives of `JsonScan` and `TypeBuf` (`:283`, `:297`) when nothing else needs it; tests in that file
- Modify: `src/adapters/anthropic/client.rs:41` (`Forward`); create its `#[cfg(test)] mod tests`

**Interfaces:**
- Produces:
  - `UsageScanner { line_len, after_cr, data_len, has_data, record_bytes, oversized, records, reported, .. }`, where `data_len` is `data.len()` (the buffered bytes)
  - `AnthropicUsageScanner { line_len, after_cr, data_len, has_data, record_bytes, oversized, line_head_len, saw_data, counts, started, delta_seen, records, .. }`
  - `ResponsesUsageScanner { line_started, after_cr, line, prefix_len, has_data, data_len, records, reported, .. }`, with no `head` and no `json`
  - `Forward { query_len: Some(N), headers: ["anthropic-beta", …], .. }` (header names as `&str`)
  
  Keep every number, `bool` and closed-set enum field. `Counts` and `LineState` print as their derive does, if they hold no bytes. Check this and report it.

- [ ] **Step 1: Failing tests** `debug_hides_stream_bytes`, one per scanner: feed `b"data: {\"x\":\"CANARY-ARGS-7f3a\"` (no terminator, so the bytes stay buffered), then assert the absence of the canary in `{:?}` and `{:#?}`, and the presence of `data_len:`. For `ResponsesUsageScanner`, feed a record whose `type` and key bytes start with `CANARY`. `debug_hides_forward_values`: a `Forward` with query `"k=CANARY-ARGS-7f3a"` and an `anthropic-beta: CANARY-ARGS-7f3a` header gives exactly `Forward { query_len: Some(18), headers: ["anthropic-beta"], .. }`. Build it through its real constructor.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-gateway --lib`. Expected: PASS. The two compile-time checks on `ResponsesUsageScanner` (it is `Copy` and smaller than 1024 bytes) still hold.
- [ ] **Step 5: Commit** — `fix(rs): keep upstream SSE bytes and forwarded values out of gateway Debug output (SMA-760)`

### Task 9: The service guard and the end-to-end sweep

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/debug_guard.rs` (the macro from Task 1, Step 1, copied; its doc comment says that `paigasus-gateway-core/src/debug_guard.rs` holds the twin)
- Modify: `src/lib.rs` (`#[cfg(test)] mod debug_guard;`), and the test modules of `adapters/http/interception.rs` (`Relay`), `adapters/http/relay.rs` (`Relay`), `adapters/http/anthropic_passthrough.rs` (`Call`), `adapters/http/mod.rs` (`AppState`), `adapters/history/body.rs` (`Body`), `adapters/history/memory.rs` (`Body`, `State`)
- Modify: `tests/tool_policy.rs:2161-2212` (`no_canary_reaches_any_output`)

- [ ] **Step 1: Add the guard calls**, with the same comment line as Task 1, Step 3.
- [ ] **Step 2: Negative control.** Add `#[derive(Debug)]` to the `anthropic_passthrough` `Call`, build with `cargo nextest run -p paigasus-gateway --no-run`, and see E0283. Remove it and see the build pass. Record both.
- [ ] **Step 3: Extend the sweep.** After `let ToolTurn::Parsed(facts) = parse_request(…)`, push `format!("{facts:?}")` and `format!("{facts:#?}")`. Also push the `{:?}` of the `ChatCompletionRequest` deserialized from the same body (it is `pub` through the crate's test-visible path; if it is not reachable from an integration test, put this part in Task 7's unit test instead and say so). If `injected_body` puts the `secret_args()` canary into no earlier call, add one earlier assistant call with `secret` as its arguments to the body this block uses.
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-gateway --test tool_policy -E 'test(no_canary_reaches_any_output)'`. Docker is not needed for this test, but check this. Expected: PASS.
- [ ] **Step 5: Commit** — `test(rs): guard gateway raw-content types and sweep the parsed turn for a canary (SMA-760)`

### Task 10: Whole-branch verification

- [ ] **Step 1:** `cd rs && cargo fmt --check`. Expected: no output.
- [ ] **Step 2:** `cargo clippy --workspace --all-targets --locked -- -D warnings`. Expected: no warning.
- [ ] **Step 3:** `cargo nextest run --locked -p paigasus-gateway-core -p paigasus-gateway --no-tests=pass`. Expected: PASS. A Docker-backed suite may skip only when Docker is down. Say so in the report if it does.
- [ ] **Step 4:** `grep -rn "never log" rs/crates/libs/paigasus-gateway-core/src rs/crates/services/paigasus-gateway/src`. Expected: no warning comment that this change made obsolete.
- [ ] **Step 5:** If a step changed a file, commit with `style(rs): …` or `fix(rs): …`, as fits.
