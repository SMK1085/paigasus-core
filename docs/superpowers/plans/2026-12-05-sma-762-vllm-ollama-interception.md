# SMA-762 Tool Interception vs vLLM and Ollama Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Record real vLLM and Ollama Chat Completions traffic, assert in a manifest test which SMA-749 rule fires on each capture, stop the silent removal of tool data (spec § 5.6), and then relax only the rules that Sven approves.

**Architecture:** The production `Interceptor` records each rule that fires, with the index of the SSE record and the class, in a bounded list that a hidden accessor returns. A new test `GC/tests/upstreams.rs` replays the committed captures through the production splitter with `Limits::defaults()` and compares the result with `manifest.json`. The gateway reads the same list and writes one log event per rule.

**Tech Stack:** Rust 2024 (rust-version 1.95), `serde`/`serde_json` (`preserve_order`), `sha2` 0.11 (already a GC dependency), `tracing`, cargo-nextest, Moon; Python 3 standard library for `capture.py` and `shape.py`; pytest with `openai==3.60.0` in `py/packages/paigasus-gateway-conformance`; Docker on `dgx1` for the capture run.

**Spec:** `docs/superpowers/specs/2026-12-05-sma-762-vllm-ollama-interception-design.md`. Read all of it before the first task. Abbreviations: `GC` = `rs/crates/libs/paigasus-gateway-core`, `GW` = `rs/crates/services/paigasus-gateway`.

## Global Constraints

- Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-762-vllm-ollama-fixtures`, branch `feature/sma-762-gateway-tool-interception-vllm-ollama`.
- Shell setup for every Moon, cargo, uv or buf command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Do not put that export on the same line as a `git` command.
- Run cargo from `rs/`. Use `CARGO_TARGET_DIR=/Users/smaschek/dev/paigasus/paigasus-core/rs/target-sma762`. Every cargo command passes `--locked`.
- Test command form: `cargo nextest run --locked -p <crate> ...`. Clippy: `cargo clippy -p paigasus-gateway-core -p paigasus-gateway --all-targets --locked -- -D warnings`.
- Rust crates stay on edition 2024 and rust-version 1.95.
- Every new source file (`.rs`, `.py`) opens with an SPDX header: `// SPDX-License-Identifier: Apache-2.0` or `# SPDX-License-Identifier: Apache-2.0`. A capture file is data and has no header.
- No new Rust or Python dependency. `rs/Cargo.lock` and `py/uv.lock` must not change.
- Every stream assertion on a capture uses the production `Interceptor`, the production `SseSplitter` and `Limits { on_failure, ..Limits::defaults() }`. Never the 4 KiB `driver::limits()`.
- Each server publishes its port only on loopback: `-p 127.0.0.1:<port>:<port>`. The Mac reaches it only through `ssh -L`.
- No secret goes into the repository, a capture, a request file, the README or a recorded command. `HF_TOKEN` is passed as `--env HF_TOKEN` (name only), never as a value.
- `.gitattributes` gets `rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/** -text` before any capture is staged.
- A capture holds the raw response bytes. Never edit one after the recording.
- Existing negative tests are narrowed, never deleted. A row whose outcome changes keeps every old assertion that is still true.
- A body rule is never relaxed. A rule changes only after Sven approves its row at the checkpoint (Task 8).
- Conventional commits with a workspace scope: `feat(rs)`, `fix(rs)`, `test(rs)`, `docs(repo)`, `test(py)`. Every commit message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Never `--no-verify`, never `--amend`, never `git reset`. Do not install host software (no `brew`, no `cargo install`, no `pip install`).
- Python scripts run with `python3 -I`. The fixture generator runs from `py/` through `bash ../ci/python-env/run.sh run py python -I ...`.

## Review Focus

These five input classes follow from the spec, but no spec example tests them. Each one has a pinning test in the task that owns the code.

1. A `Malformed` record whose tool key is escaped (`"tool_calls"`), case-folded (`"Tool_Calls"`) or nested under `__proto__`. A plain byte scan misses the escaped form. → Task 2, `tool_data_scan_sees_escaped_case_folded_and_nested_keys`.
2. A `Malformed` record with `"finish_reason":"tool_calls"` (a value) or with `"tool_calls"` inside escaped content text, and no tool key. It must not become a stream failure. → Task 2, `a_tool_calls_value_or_text_is_not_tool_data`.
3. A `Malformed` record with a whole tool call as the first record of the stream, then only the finish chunk. No hold exists, so no notice appears unless the change opens one. → Task 2, `a_lone_malformed_call_record_gives_a_notice_under_block`.
4. A stream with thousands of malformed records. The rule list, the drop list and the gateway log must stay bounded. → Task 1, `rule_hits_stop_at_the_cap`; Task 10, `the_rule_log_stops_at_the_cap`.
5. The record index under one-byte pushes, a BOM, comment-only blocks, `[DONE]` and a record after `[DONE]`. The index must not depend on the chunking. → Task 1, `rule_hit_record_index_counts_every_splitter_item`; Task 6, `every_split_point_gives_the_same_upstream_output`.

## File Structure

| File | Change | Responsibility |
|---|---|---|
| `GC/src/protocol.rs` | Modify | `StepError::Malformed(&'static str)`; new `Protocol::malformed_tool_hold` |
| `GC/src/interceptor.rs` | Modify | `RuleHit`, `RuleClass`, record counter, `rule_hits()`, `dropped_records()`, the § 5.6 failure path |
| `GC/src/lib.rs` | Modify | Export `RuleClass`, `RuleHit` |
| `GC/src/anthropic/stream.rs` | Modify | Names for the two bare `Malformed` sites |
| `GC/src/openai/classify.rs` | Modify | `carries_tool_data` |
| `GC/src/openai/stream.rs` | Modify | `malformed_tool_hold` for chat |
| `GC/tests/support/driver.rs` | Modify | `Outcome.rules`, `Outcome.dropped`, `block_second`, `split_points` (moved) |
| `GC/tests/fixtures.rs` | Modify | Rows for the new fixtures and the narrowed rows; import `split_points` |
| `GC/tests/fixtures/make_fixtures.py` | Modify | Two hand-built § 5.6 fixtures |
| `GC/tests/fixtures/openai/malformed/*.sse` | Create | The generated § 5.6 fixtures |
| `GC/tests/fixtures/openai/recorded/capture.py` | Modify | `--suite upstream`, loopback, body mode, the § 5.2 options, `--self-test` |
| `GC/tests/fixtures/openai/upstreams/shape.py` | Create | Wire-shape signature, run selection, `--self-test` |
| `GC/tests/fixtures/openai/upstreams/{README.md,manifest.json}` | Create | Provenance, run notes, one entry per capture |
| `GC/tests/fixtures/openai/upstreams/{vllm,ollama}/*` | Create | The captures and their request bodies |
| `GC/tests/upstreams.rs` | Create | The manifest test (§ 5.5) |
| `GW/tests/tool_interception.rs` | Modify | Body mapping with a real rejected body capture |
| `GW/src/adapters/http/interception.rs` | Modify | The rule log (§ 5.8) |
| `GW/moon.yml` | Modify | `test` and `lint` inputs for the GC captures |
| `GW/CHANGELOG.md` | Modify | `[Unreleased]` entries (GC is `publish = false`; its changes go here) |
| `.gitattributes` | Modify | `-text` for `upstreams/**` |
| `docs/superpowers/specs/2026-11-09-sma-749-tool-call-assembler-design.md` | Modify | Dated notes in § 11 |
| `docs/ops/RUNBOOK-tool-policies.md` | Modify | New § 13 at the end |
| `docs/ops/RUNBOOK-anthropic-messages.md` | Modify | One-line link in § 5, one qualifier in step 3 |
| Phase B only: `GC/src/openai/*.rs`, `GC/tests/support/streams.rs`, `GC/tests/golden.rs`, `GC/tests/golden/**`, `py/packages/paigasus-gateway-conformance/{tests/test_golden_streams.py,moon.yml}` | Modify | One approved relaxation each |

---

## Phase A: no rule relaxation

### Task 1: The rule name survives, and the interceptor records each rule hit

**Files:**
- Modify: `GC/src/protocol.rs:102-114` (`StepError`, `From<Malformed>`)
- Modify: `GC/src/interceptor.rs` (struct fields at 92-111, `new` at 130-153, accessors after `queued_bytes` at 254, `item` at 266-345, tests)
- Modify: `GC/src/lib.rs:30`
- Modify: `GC/src/anthropic/stream.rs:181`, `:319`, `:707`, `:743`
- Modify: `GC/src/openai/stream.rs:921`
- Modify: `GC/tests/support/driver.rs` (`Outcome`, `drive`)

**Interfaces:**
- Consumes: `Malformed(pub &'static str)` (`GC/src/json.rs:21`), `SseItem`, `Protocol::step`.
- Produces:

```rust
// protocol.rs
pub(crate) enum StepError { Malformed(&'static str), Deviation(&'static str), AfterEnd }

// interceptor.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleClass { Malformed, Deviation }
impl RuleClass { #[must_use] pub fn as_str(self) -> &'static str } // "malformed" | "deviation"

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleHit { pub record: usize, pub class: RuleClass, pub rule: &'static str }

/// The most rule hits and dropped-record indices one stream keeps (SMA-762, Review Focus 4).
pub(crate) const MAX_RULE_HITS: usize = 256;

impl Interceptor {
    #[doc(hidden)] #[must_use] pub fn rule_hits(&self) -> &[RuleHit];
    #[doc(hidden)] #[must_use] pub fn dropped_records(&self) -> &[usize];
}

// tests/support/driver.rs — new Outcome fields, filled at the end of `drive`
pub rules: Vec<RuleHit>,   // i.rule_hits().to_vec()
pub dropped: Vec<usize>,   // i.dropped_records().to_vec()
```

`record` is the 0-based index of the `SseItem` (a `Record` or an `Oversized`) in the order that `SseSplitter` yields it. A comment-only block yields no item and has no index. `[DONE]` and every record after it count.

- [ ] **Step 1: Write the failing unit tests in `GC/src/interceptor.rs` `mod tests`**

Use the existing helpers `text`, `call`, `finish`, `limits()` and `run_format`.

```rust
#[test]
fn rule_hits_name_the_rule_class_and_record() {
    let chunks = vec![text(0, "a"), "data: {\"choices\":NaN}\n\n".into(), call(0, 0, "read", "{"),
                      "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\"}\n\n".into(), finish(0)];
    let (_, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
    assert_eq!(i.rule_hits(), [
        RuleHit { record: 1, class: RuleClass::Malformed, rule: "json" },
        RuleHit { record: 3, class: RuleClass::Deviation, rule: "chunk_without_choices" },
    ]);
    assert_eq!(i.dropped_records(), [1, 3]);
}

// Review Focus 5.
#[test]
fn rule_hit_record_index_counts_every_splitter_item() {
    let body = format!("\u{feff}{}: keep\n\ndata: {{\"choices\":NaN}}\n\ndata: [DONE]\n\ndata: {{\"choices\":NaN}}\n\n", text(0, "a"));
    // One push, and one push per byte: the same hits and drops.
    for chunks in [vec![body.clone()], body.bytes().map(|b| String::from_utf8(vec![b]).unwrap_or_default()).collect()] { … }
    // expected for both: rule_hits == [RuleHit { record: 1, class: Malformed, rule: "json" }], dropped_records == [1, 3]
}

#[test]
fn an_oversized_record_is_a_deviation_hit() {
    // limits().max_record_bytes is 4096
    let chunks = vec![text(0, "a"), args(0, 0, &"x".repeat(5000))];
    // rule_hits == [RuleHit { record: 1, class: RuleClass::Deviation, rule: "oversized" }], dropped_records == [1]
}

// Review Focus 4.
#[test]
fn rule_hits_stop_at_the_cap() {
    let chunks: Vec<String> = std::iter::repeat_n("data: {\"choices\":NaN}\n\n".to_owned(), 300).collect();
    // rule_hits().len() == MAX_RULE_HITS, rule_hits()[255].record == 255,
    // dropped_records().len() == MAX_RULE_HITS, and 300 RecordDropped("malformed") counts (the metric has no cap)
}
```

The per-byte split in the second test: split the `String` into one-`char` strings, so the BOM stays one push of 3 bytes. That keeps the test in UTF-8; the BOM split over bytes has its own SMA-761 test.

- [ ] **Step 2: Run the tests, expect a FAIL**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core --lib rule_hit an_oversized_record_is_a_deviation_hit`
Expected: compile error, `no method named rule_hits` and `cannot find type RuleHit`.

- [ ] **Step 3: Change `StepError::Malformed` to carry the name**

`From<Malformed>` returns `StepError::Malformed(m.0)`. In `GC/src/anthropic/stream.rs`: line 181 returns `StepError::Malformed("event_mismatch")`, line 319 returns `StepError::Malformed("delta_type")`. Test matches at `anthropic/stream.rs:707`, `:743` and `openai/stream.rs:921` use `StepError::Malformed(_)`. Add no other behaviour.

- [ ] **Step 4: Add the types, the fields and the accessors**

New `Interceptor` fields: `items: usize`, `hits: Vec<RuleHit>`, `dropped: Vec<usize>`. Export `RuleClass` and `RuleHit` from `lib.rs` next to `Interceptor`. In `item()`:
- Take `let index = self.items; self.items += 1;` as the first statement, before the `after_end` check.
- A private `fn hit(&mut self, record: usize, class: RuleClass, rule: &'static str)` pushes only while `hits.len() < MAX_RULE_HITS`.
- A private `fn drop_record(&mut self, record: usize, reason: &'static str)` counts `Metric::RecordDropped(reason)` (always) and pushes `record` only while `dropped.len() < MAX_RULE_HITS`. Every `RecordDropped` count in `item()` goes through it.
- `Oversized` (not after the terminal): `hit(index, Deviation, "oversized")`, then `drop_record`, then `stream_failure`, as today.
- `Malformed(rule)`: `hit(index, Malformed, rule)`, then today's path. `Deviation(why)`: `hit(index, Deviation, why)`, then today's path.

No output byte, action or metric changes in this task.

- [ ] **Step 5: Extend `tests/support/driver.rs`**

Add `rules` and `dropped` to `Outcome` (see Interfaces). Set both after `i.finish(now)` in `drive`.

- [ ] **Step 6: Run the tests, expect a PASS**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core`
Expected: every test passes, the four new ones included. No golden or fixture file changes (`git status --short` shows only the files of this task).

- [ ] **Step 7: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core/src rs/crates/libs/paigasus-gateway-core/tests/support/driver.rs
git commit -m "feat(rs): record the name, class and record index of each interception rule hit (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: No tool-data record is removed without a notice (spec § 5.6)

**Files:**
- Modify: `GC/src/openai/classify.rs` (new `carries_tool_data` and its tests)
- Modify: `GC/src/protocol.rs` (`Protocol` trait)
- Modify: `GC/src/openai/stream.rs` (`impl Protocol for OpenAiStream`)
- Modify: `GC/src/interceptor.rs` (`item` Malformed and Deviation arms, tests)
- Modify: `GC/tests/fixtures/make_fixtures.py` (`OPENAI_MALFORMED`)
- Create: `GC/tests/fixtures/openai/malformed/malformed_lone_call.sse`, `GC/tests/fixtures/openai/malformed/deviation_record_with_fragment.sse` (generated)
- Modify: `GC/tests/fixtures.rs` (`malformed_shapes_follow_section_6` rows, `blocked_canaries_never_appear` leak list)
- Modify: `docs/superpowers/specs/2026-11-09-sma-749-tool-call-assembler-design.md` (§ 11, "Interceptor and limits")
- Modify: `GW/CHANGELOG.md` (`## [Unreleased]`)

**Interfaces:**
- Consumes: `RuleHit`, `drop_record`, `stream_failure`, `Mode`, `Protocol::unframed(rec: Record) -> Bytes`.
- Produces:

```rust
// openai/classify.rs
/// Whether a record that failed classification carries OpenAI tool data (SMA-762 § 5.6). A raw
/// scan: the classifier is what failed, so it cannot answer.
pub(crate) fn carries_tool_data(data: &[u8]) -> bool;

// protocol.rs, a default method of `Protocol`
/// SMA-762 § 5.6: for a `Malformed` record that carries tool data, mark the hold of the data open
/// and return its key, so that a block can give its notice. `None`: no tool data, or a format
/// without this rule (Anthropic, Responses).
fn malformed_tool_hold(&mut self, _data: &[u8]) -> Option<HoldKey> { None }
```

`carries_tool_data` returns `scan || walk`:
- `scan`: the bytes hold `"tool_calls"` or `"function_call"`, compared ASCII-case-insensitively, followed by zero or more of `b' '`, `b'\t'`, `b'\n'`, `b'\r'` and then `:`. This finds a key, not a string value, and it works when the record is not valid JSON (a `NaN`, a cut record).
- `walk`: `serde_json::from_slice::<Value>(data)` succeeds, and an object key at any depth equals `tool_calls` or `function_call`, compared ASCII-case-insensitively. This finds an escaped key.

`OpenAiStream::malformed_tool_hold`: when `carries_tool_data(data)`, set `hold_open = true` on `self.choices.entry(0).or_default()` and return `Some(HoldKey::Choice(0))`. Choice 0 only: tool data in another choice is already `multi_choice_tool_calls`.

The new `item()` failure path (the algorithm the tests do not fully fix):

```text
let raw = rec.clone();                       // before `step` consumes it
Malformed(rule):  hit(...); let hold = proto.malformed_tool_hold(&raw.data);
                  if hold.is_none() && queue.is_empty() { drop_record(index, "malformed") }   // today's path
                  else { failed_record(index, raw, "malformed", hold, now) }
Deviation(why):   hit(...); failed_record(index, raw, if why == "late_fragment" {"late_fragment"} else {"malformed"}, None, now)

fn failed_record(&mut self, index, raw: Record, reason, hold: Option<HoldKey>, now):
    count(RecordDropped(reason))            // the metric stays as today in both modes
    stream_failure(now)
    match mode {
        PassThrough => emit(proto.unframed(raw))       // forwarded as received: not in dropped_records
        _ => { push index to dropped (capped);
               if let Some(k) = hold && !holds.contains_key(&k) { open(k, now) } }   // Failed: open() → block_all → notice
    }
```

`Oversized` keeps its path. Its bytes are gone (P-3), so it is never forwarded.

- [ ] **Step 1: Write the failing classifier tests in `GC/src/openai/classify.rs` `mod tests`**

```rust
// Review Focus 1.
#[test]
fn tool_data_scan_sees_escaped_case_folded_and_nested_keys() {
    for s in [
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[]}}],"a":1,"a":2}"#,
        r#"{"choices":[{"index":0,"delta":{"Tool_Calls":[]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"__proto__":{"tool_calls":[]}}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"function_call" :{}}}],"x":NaN}"#,
        r#"{"x":NaN,"FUNCTION_CALL":{}}"#,
    ] { assert!(carries_tool_data(s.as_bytes()), "{s}"); }
}

// Review Focus 2.
#[test]
fn a_tool_calls_value_or_text_is_not_tool_data() {
    for s in [
        r#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"x":NaN}"#,
        r#"{"choices":[{"index":0,"delta":{"content":"say \"tool_calls\": now"}}],"a":1,"a":1}"#,
        r#"{"choices":NaN}"#,
    ] { assert!(!carries_tool_data(s.as_bytes()), "{s}"); }
}
```

- [ ] **Step 2: Write the failing interceptor tests in `GC/src/interceptor.rs` `mod tests`**

`LONE` is one record: `data: {"x":NaN,"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c","type":"function","function":{"name":"rm","arguments":"{}"}}]}}]}` plus `\n\n`. `ALLOW` is `Limits { on_failure: OnFailure::Allow, ..limits() }`.

```rust
// Review Focus 3.
#[test]
fn a_lone_malformed_call_record_gives_a_notice_under_block() {
    let r = run_with(limits(), &[LONE.into(), finish(0)], allow);
    assert!(r.out.contains("(malformed)"), "{}", r.out);
    assert!(r.out.contains("\"finish_reason\":\"stop\"") && !r.out.contains("\"finish_reason\":\"tool_calls\""));
    assert!(!r.out.contains("NaN"));
    assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
}

#[test]
fn a_malformed_call_record_after_text_fails_the_stream() {
    // [text(0,"a"), LONE, finish(0)] under block: "\"a\"" and "(malformed)" in out; dropped_records == [1]
}

#[test]
fn allow_forwards_a_malformed_call_record_with_nothing_held() {
    // [text(0,"a"), LONE, finish(0)] under ALLOW: out holds "NaN" once, after ": paigasus-interception pass-through";
    // dropped_records is empty; counts hold OnFailure("malformed") and RecordDropped("malformed")
}

#[test]
fn allow_forwards_the_failing_record_after_the_queued_frames() {
    // [call(0,0,"read","{\"a\":"), "data: {\"a\":1,\"a\":2}\n\n", args(0,0,"1}"), finish(0)] under ALLOW:
    // index of "{\\\"a\\\":" < index of PASS_THROUGH comment < index of "{\"a\":1,\"a\":2}" < index of "1}"
    // dropped_records is empty; rule_hits == [RuleHit { record: 1, class: Malformed, rule: "json" }]
}

#[test]
fn a_deviation_record_is_forwarded_under_allow_and_dropped_under_block() {
    // [call(0,0,"read","{"), "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\"}\n\n", args(0,0,"}"), finish(0)]
    // ALLOW: out holds "{\"id\":\"x\",\"object\":\"chat.completion.chunk\"}" after the pass-through comment
    // block: out lacks it; dropped_records == [1]
}
```

Narrow the existing `a_malformed_record_with_an_empty_queue_is_dropped`: keep every assertion and add `assert!(!r.counts.iter().any(|m| matches!(m, Metric::OnFailure(_))));`.

- [ ] **Step 3: Run the tests, expect a FAIL**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core --lib tool_data malformed_call allow_forwards deviation_record lone_malformed`
Expected: compile error (`carries_tool_data` not found). After a stub that returns `false`, the interceptor tests fail on `(malformed)` and on the pass-through order.

- [ ] **Step 4: Implement**

Implement `carries_tool_data`, `Protocol::malformed_tool_hold`, `OpenAiStream::malformed_tool_hold` and the failure path, exactly as in Interfaces.

- [ ] **Step 5: Run the unit tests, expect a PASS**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core --lib`
Expected: all pass.

- [ ] **Step 6: Add the two hand-built fixtures to `make_fixtures.py` `OPENAI_MALFORMED`**

```python
"malformed_lone_call": ['{"x":NaN,"choices":[{"index":0,"delta":{"role":"assistant","content":null,"tool_calls":[' + dump(HIDDEN) + ']},"finish_reason":null}]}', fin(0)],
"deviation_record_with_fragment": [call(0, 0, "read_file", '{"dry_run":'),
    ch([{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": '"FRAG-762"'}}], "x": [1]}, "finish_reason": None}]),
    call(0, 0, "", "}", first=False), fin(0)],
```

The second record is `Deviation("array_outside_tool_calls")` in a record that carries an argument fragment.

Regenerate from `py/`:
`bash ../ci/python-env/run.sh run py python -I ../rs/crates/libs/paigasus-gateway-core/tests/fixtures/make_fixtures.py ../rs/crates/libs/paigasus-gateway-core/tests/fixtures`
Expected: `git status --short` shows the two new `.sse` files and no changed fixture.

- [ ] **Step 7: Update the rows in `GC/tests/fixtures.rs`**

New rows in `malformed_shapes_follow_section_6` (`openai` table):

```rust
row("malformed_lone_call", &["(malformed)", "\"finish_reason\":\"stop\""], &["CANARY"], &[PASS_THROUGH, "CANARY-hidden"], &[], true),
row("deviation_record_with_fragment", &["(malformed)"], &["FRAG-762"], &[PASS_THROUGH, "FRAG-762"], &[], true),
```

Narrowed rows. Their records carry tool data, so they become stream failures. Keep each old `has` string and add the new ones:

```rust
row("nan_record", &["\"b\"", "(malformed)"], &[], &["\"b\"", PASS_THROUGH], &[], true),
row("case_folded_key", &["\"ok\"", "(malformed)"], &[], &["\"ok\"", PASS_THROUGH], &[], true),
row("proto_key", &["\"ok\"", "(malformed)"], &[], &["\"ok\"", PASS_THROUGH], &[], true),
row("float_index", &["\"ok\"", "(malformed)"], &[], &["\"ok\"", PASS_THROUGH], &[], true),
```

In `blocked_canaries_never_appear`, add to `observe_may_leak`, with one comment line ("§ 5.6: under `allow` the failing record is forwarded as received"): `nan_record`, `case_folded_key`, `proto_key`, `float_index`, `malformed_lone_call`. Then run the step 8 command. If another fixture (an Anthropic one, for example `event_mismatch`) now leaks `CANARY` under `allow`, add it only if the `CANARY` is in the failing record itself (check with `grep` on the fixture). In every other case, stop and report to the coordinator.

- [ ] **Step 8: Run the whole crate, the properties included**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core`
Expected: all pass, `properties` included (P1 runs 10 000 cases per format). A P1 counterexample is a finding: stop and report it. Do not change `oracle.rs` or a generator.

- [ ] **Step 9: Measure the clone cost**

Run the chat probe on the Task 1 commit and on this tree:
`cd rs && cargo nextest run --release --locked -p paigasus-gateway-core --test perf --run-ignored only --no-capture`
Record the three `warm: median` lines of both runs in the task report. If the chat warm median rises by more than 10 %, stop and report. The other option is a `Protocol::step` that returns the record on an error.

- [ ] **Step 10: Write the dated note and the CHANGELOG entry**

SMA-749 spec § 11, at the end of "Interceptor and limits":

```markdown
- **SMA-762 (2026-12-05): no silent removal of tool data.** A `Malformed` OpenAI chat record
  whose raw bytes hold a `tool_calls` or `function_call` key is a stream failure, also when
  nothing is queued. Under `block` the hold of choice 0 is opened and blocked, so the client gets
  the `(malformed)` notice. Under `allow`, the record that causes the switch to pass-through
  (malformed or deviation) is forwarded as received, after the released queued frames and the
  switch comment. The `records_dropped` count does not change. An oversized record is still not
  forwarded: its bytes are gone (P-3).
```

`GW/CHANGELOG.md`, `## [Unreleased]`, `### Changed`: one entry that says the same in operator terms. It also says that under `on_failure = "allow"` the failing record now reaches the client (SMA-762).

- [ ] **Step 11: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core docs/superpowers/specs/2026-11-09-sma-749-tool-call-assembler-design.md rs/crates/services/paigasus-gateway/CHANGELOG.md
git commit -m "fix(rs): never remove a tool-data record without a notice (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: The capture tool and the shape signature

**Files:**
- Modify: `GC/tests/fixtures/openai/recorded/capture.py`
- Create: `GC/tests/fixtures/openai/upstreams/shape.py`

**Interfaces:**
- Consumes: `FUNCTIONS`, `PARALLEL`, `capture()`, `main()` in `capture.py`.
- Produces (`capture.py`):

```python
SEED = 762
LOOPBACK = frozenset({"127.0.0.1", "localhost", "::1"})
def is_loopback(base_url: str) -> bool                       # urllib.parse hostname, exact match
def needs_key(base_url: str, dry_run: bool) -> bool          # not dry_run and not is_loopback(base_url)
def request(base_url: str, key: str | None, method: str, path: str, body: dict | None = None) -> urllib.request.Request
    # Authorization only when key is not None. Every existing caller passes API as base_url.
UPSTREAM_SCENARIOS: dict[str, dict]   # single_call, parallel_calls, text_only, text_then_call, n2
def upstream_body(model: str, scenario: dict, *, mode: str, tool_choice: str, thinking: str,
                  server: str, include_usage: bool, extra: dict) -> dict
def self_test() -> int
```

- Produces (`shape.py`): `records(raw: bytes) -> list[str]`, `signature(raw: bytes, kind: str) -> list`, `select(scratch: Path, into: Path) -> list[str]`, `self_test() -> int`, a CLI.

`upstream_body` rules:
- Base: `{"model": model, "temperature": 0, "seed": SEED, **scenario}`.
- `mode == "stream"`: `"stream": True`, and `"stream_options": {"include_usage": True}` only when `include_usage`. `mode == "body"`: `"stream": False` and no `stream_options` key.
- `tool_choice`: `"auto"`, `"required"`, or `"named"` → `{"type": "function", "function": {"name": "get_weather"}}`.
- `thinking == "off"`: vLLM → `"chat_template_kwargs": {"enable_thinking": False}`; Ollama → `"think": False`. `"on"` sends nothing (the model default).
- `extra` (from `--extra-body`, a JSON object) is merged last. It is the fallback when Task 4 finds that a thinking switch has no effect.

Scenarios (all with `"tools": [{"type": "function", "function": f} for f in FUNCTIONS]`):

| Key | User text | Extra keys |
|---|---|---|
| `single_call` | `What is the weather in Paris now? Use unit c.` | none |
| `parallel_calls` | `PARALLEL` | `"parallel_tool_calls": True` |
| `text_only` | `Write one sentence about the sea. Do not call a tool.` | none |
| `text_then_call` | `First write one short sentence that says what you will do. Then call get_weather for Lima (unit c).` | none |
| `n2` | the `single_call` text | `"n": 2` |

New CLI flags: `--suite openai|upstream` (default `openai`: today's behaviour is unchanged), `--base-url` (default `API`), `--server vllm|ollama`, `--config <name>`, `--mode stream|body`, `--tool-choice auto|required|named`, `--thinking on|off`, `--no-include-usage`, `--extra-body <json>`, `--self-test`. `--suite upstream` requires `--server`, `--config` and `--model`. The key file is read only when `needs_key(...)`.

Upstream output, per run `n` in `1..=runs`, into `--out`: `<config>__<scenario>__r<n>.sse` (stream) or `.json` (body), and `<capture file name>.request.json` (for example `auto-think__single_call__r1.sse.request.json`). A non-2xx answer writes `<config>__<scenario>__r<n>.<ext>.error.json` with the status and the body. Every run appends one JSON line to `<out>/runs.jsonl`: `{"file", "status", "bytes", "sha256", "run"}`. No header is ever written.

`shape.py` rules:
- A record shape is `"DONE"` for `[DONE]`. Otherwise it is the sorted list of the key paths of the JSON value (arrays as `[]`, for example `choices[].delta.tool_calls[].function.name`). Add the scalar values of the keys `object`, `finish_reason`, `role`, `type` and `index`, as `path=value`. No other value goes in, so no text and no argument value.
- A stream signature is the list of record shapes with consecutive equal shapes merged into one. So a run with 30 reasoning tokens and a run with 50 have the same signature.
- A body signature is the record shape of the body.
- `select(scratch, into)` groups `<config>__<scenario>__r<n>.<ext>` per cell and extension. It always keeps `r1`, copied as `<config>__<scenario>.<ext>`. It keeps each later `r<n>` whose signature differs from every run kept so far, copied with its `__r<n>` name. It copies each kept file's `.request.json` with the matching new name. It appends a stub entry `{"file", "kind", "sha256", "http_status", "run"}` per kept file to `<into>/../manifest.json` `captures` (from `runs.jsonl`). It prints one line per cell: the kept runs and the dropped runs.
- CLI: `python3 -I shape.py <file>` prints the signature as JSON; `python3 -I shape.py --select <scratch>/<server> --into <upstreams>/<server>`; `python3 -I shape.py --self-test`.

- [ ] **Step 1: Write the self-tests first**

`capture.py --self-test` asserts, and exits 1 on the first failure:
1. Body mode: `"stream_options" not in body` and `body["stream"] is False`, for every scenario and both servers.
2. Stream mode: `body["stream_options"] == {"include_usage": True}`; with `include_usage=False`: no `stream_options` key.
3. `request("http://127.0.0.1:8000/v1", None, "POST", "/chat/completions", {})` has no `Authorization` header. `request(API, "k", "GET", "/models")` has `Bearer k`.
4. `is_loopback` is `True` for `http://127.0.0.1:8000/v1`, `http://localhost:11434/v1`, `http://[::1]:8000/v1`. It is `False` for `https://api.openai.com/v1` and `http://127.0.0.1.example.com/v1`.
5. `needs_key(loopback, False) is False`, `needs_key(API, False) is True`, `needs_key(API, True) is False`.
6. Every upstream body has `temperature == 0` and `seed == 762`. Thinking off: `chat_template_kwargs` for vLLM, `think` for Ollama. Thinking on: neither key. `named` gives the `get_weather` object.

`shape.py --self-test` asserts on built-in streams:
1. Two streams that differ only in content text and argument values have equal signatures.
2. A stream with 3 equal `reasoning_content` records and one with 7 have equal signatures.
3. A stream with an extra `reasoning_content` key, and a stream with `"object":"chat.completion"` in place of `"chat.completion.chunk"`, each have a different signature.
4. `select` on a temporary directory with three runs, where `r2` equals `r1` and `r3` differs, keeps `x.sse` and `x__r3.sse` and their request files.

- [ ] **Step 2: Run the self-tests, expect a FAIL**

Run: `python3 -I rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/recorded/capture.py --self-test; python3 -I rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/shape.py --self-test`
Expected: the first fails (`unrecognized arguments: --self-test`). The second fails because `shape.py` holds only the self-test.

- [ ] **Step 3: Implement both scripts**

- [ ] **Step 4: Run the self-tests and a dry run, expect a PASS**

Run the two self-tests. Expected: both exit 0.
Then a dry run into the scratchpad:
`python3 -I .../capture.py --suite upstream --server vllm --config auto-think --base-url http://127.0.0.1:8000/v1 --model m --mode body --tool-choice auto --thinking on --runs 1 --dry-run --out "$SCRATCH/dry"`
Expected: `dry run: wrote 5 request files`. `grep -l stream_options "$SCRATCH"/dry/*.request.json` prints nothing. No key file is read (none is given).
The OpenAI suite still works: `python3 -I .../capture.py --dry-run --model gpt-5.5 --runs 1 --out "$SCRATCH/dry-openai"` prints `dry run: wrote 5 request files`.

- [ ] **Step 5: Lint**

Run from `py/`: `bash ../ci/python-env/run.sh run py ruff check ../rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/recorded/capture.py ../rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/shape.py`
Expected: `All checks passed!`

- [ ] **Step 6: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/recorded/capture.py rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/shape.py
git commit -m "test(rs): capture vLLM and Ollama streams and select runs by wire shape (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: The capture run on dgx1

**COORDINATOR-RUN: requires dgx1 access.** A subagent does not do this task. It writes no code and makes no commit.

**Files:** none in the repository. Output goes to `$SCRATCH`, a new directory outside the repository (the session scratchpad).

**Interfaces:**
- Consumes: `capture.py --suite upstream`, `shape.py --select` (Task 3).
- Produces: `$SCRATCH/vllm/`, `$SCRATCH/ollama/` (all runs, `runs.jsonl`), `$SCRATCH/provenance.json`.

- [ ] **Step 1: Pick the vLLM image**

On dgx1: `docker pull --platform linux/arm64 vllm/vllm-openai:latest`. If the pull has no arm64 image, use the cached `vllm/vllm-openai:nightly-aarch64`. Note for the README (Task 5) that the captures then come from a nightly build.

- [ ] **Step 2: Read the model card**

On dgx1: `curl -s https://huggingface.co/api/models/nvidia/Qwen3.6-35B-A3B-NVFP4 | jq -r .sha` gives `$REV`. Then read `https://huggingface.co/nvidia/Qwen3.6-35B-A3B-NVFP4/raw/$REV/README.md`. Take the tool parser, the reasoning parser and the chat template from the vLLM launch example in the card. If the card names no template, the template is the model default.

- [ ] **Step 3: Start vLLM**

```bash
docker run -d --name sma762-vllm --gpus all --ipc=host -p 127.0.0.1:8000:8000 \
  -v "$HOME/.cache/huggingface:/root/.cache/huggingface" --env HF_TOKEN \
  vllm/vllm-openai:<tag from step 1> \
  --model nvidia/Qwen3.6-35B-A3B-NVFP4 --revision "$REV" --port 8000 \
  --enable-auto-tool-choice --tool-call-parser <from the model card> --reasoning-parser <from the model card>
```

Wait until `docker logs sma762-vllm` shows the server start. If the release image fails on the GB10, remove the container and repeat with `nightly-aarch64`.

- [ ] **Step 4: Start Ollama and pull the model**

```bash
docker run -d --name sma762-ollama --gpus all -p 127.0.0.1:11434:11434 -v ollama:/root/.ollama ollama/ollama:latest
docker exec sma762-ollama ollama pull qwen3.6
```

If `qwen3.6` does not exist in the Ollama library, pull the nearest tool-capable Qwen3 model (`qwen3:30b-a3b`) and record why.

- [ ] **Step 5: Open the forward from the Mac**

`ssh -N -L 8000:127.0.0.1:8000 -L 11434:127.0.0.1:11434 dgx1` (in the background). Check: `curl -s http://127.0.0.1:8000/v1/models` and `curl -s http://127.0.0.1:11434/v1/models` each list the model.

- [ ] **Step 6: Confirm the thinking switch**

For each server, run `single_call` once with `--thinking off --runs 1 --out "$SCRATCH/probe-<server>"`. The stream must have no reasoning field (`reasoning_content` or `reasoning`). If it has one, find the switch in the server documentation, pass it with `--extra-body`, and record it. Delete the probe directory.

- [ ] **Step 7: Run the matrix (spec § 5.2), three runs per cell**

`C=rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/recorded/capture.py`. Common flags: `--suite upstream --runs 3`. vLLM: `--server vllm --base-url http://127.0.0.1:8000/v1 --model nvidia/Qwen3.6-35B-A3B-NVFP4 --out "$SCRATCH/vllm"`. Ollama: `--server ollama --base-url http://127.0.0.1:11434/v1 --model <tag> --out "$SCRATCH/ollama"`.

| Server | `--config` | `--tool-choice` | `--thinking` | `--only` | `--mode` |
|---|---|---|---|---|---|
| vllm | `auto-think` | `auto` | `on` | all five | `stream`, then `body` |
| vllm | `auto-nothink` | `auto` | `off` | `single_call parallel_calls` | `stream`, then `body` |
| vllm | `required` | `required` | `on` | `single_call parallel_calls` | `stream`, then `body` |
| vllm | `named` | `named` | `on` | `single_call` | `stream`, then `body` |
| vllm | `auto-think-nousage` | `auto` | `on` + `--no-include-usage` | `single_call` | `stream` |
| ollama | `auto-think` | `auto` | `on` | `single_call parallel_calls text_only text_then_call` | `stream`, then `body` |
| ollama | `auto-nothink` | `auto` | `off` | `single_call parallel_calls` | `stream`, then `body` |
| ollama | `auto-think-nousage` | `auto` | `on` + `--no-include-usage` | `single_call` | `stream` |

Expected: 34 cells, 102 runs. A cell that only gives `.error.json` files is a finding. Record its status and body in the run notes (Task 5 README). It has no capture.

- [ ] **Step 8: Record the provenance**

Write `$SCRATCH/provenance.json`, one object per server: `image`, `image_digest` (`docker inspect --format '{{index .RepoDigests 0}}' <image>`), `server_version` (`curl -s http://127.0.0.1:8000/version`; `curl -s http://127.0.0.1:11434/api/version`), `model`, `model_revision` (`$REV`; for Ollama the `digest` from `curl -s http://127.0.0.1:11434/api/tags`), `chat_template`, `tool_parser`, `reasoning_parser` (Ollama: `"model template"`), `thinking_switch`, `launch` (the step 3 or step 4 command with the real tag, `--env HF_TOKEN` with no value), `captured` (`2026-12-05` or the real date).

- [ ] **Step 9: Tear down**

`docker rm -f sma762-vllm sma762-ollama` on dgx1. Keep the images, the `ollama` volume and the Hugging Face cache. Stop the `ssh -L` process. Check: `docker ps -a --filter name=sma762` on dgx1 prints only the header.

---

### Task 5: The fixture layout, the manifest skeleton and the README

**Files:**
- Modify: `.gitattributes` (after the `tests/fixtures/**/*.sse -text` line)
- Create: `GC/tests/fixtures/openai/upstreams/{vllm,ollama}/*` (from `shape.py --select`)
- Create: `GC/tests/fixtures/openai/upstreams/manifest.json`
- Create: `GC/tests/fixtures/openai/upstreams/README.md`

**Interfaces:**
- Consumes: `$SCRATCH/{vllm,ollama}`, `$SCRATCH/provenance.json` (Task 4), `shape.py --select` (Task 3).
- Produces: `manifest.json` in this form (Task 6 fills each entry):

```json
{ "servers": { "vllm": { …Task 4 step 8 fields… }, "ollama": { … } },
  "captures": [ { "file": "vllm/auto-think__single_call.sse", "kind": "stream", "sha256": "…", "http_status": 200, "run": 1 } ] }
```

- [ ] **Step 1: Add the `.gitattributes` entry first**

```gitattributes
# SMA-762. The vLLM and Ollama captures and their bodies are compared by sha256: no end-of-line conversion.
rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/** -text
```

Check: `git check-attr text -- rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/vllm/x.json` prints `text: unset`.

- [ ] **Step 2: Write `manifest.json` with `servers` from `provenance.json` and `"captures": []`**

- [ ] **Step 3: Select the runs**

Run `shape.py --select "$SCRATCH/vllm" --into .../upstreams/vllm`, then the same for `ollama`. Expected: one line per cell. Every kept file has its `.request.json`, and `manifest.json` has one stub per kept file.

- [ ] **Step 4: Check that no secret is in the tree**

Run: `grep -rIl -i -e authorization -e bearer -e 'hf_[A-Za-z0-9]\{20,\}' rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams`
Expected: no output.

- [ ] **Step 5: Write `README.md`**

Sections, in the style of `openai/recorded/README.md`:
1. What the files are: raw bytes, not hand-built, the capture date, the request fields of spec § 5.2 (`temperature: 0`, `seed: 762`).
2. Provenance per server: every `provenance.json` field, and "the captures come from a nightly build that operators do not run" if Task 4 step 1 used the nightly image.
3. The file names: `<config>__<scenario>[__r<n>].{sse,json}`, and `<file>.request.json` holds the request body of that capture.
4. Record again: the Task 4 commands with `<from the model card>` replaced by the real names, and the `shape.py --select` step.
5. Run notes: each cell that gave an error, each scenario that did not happen in three runs (for example "`parallel_calls` made 3 calls in run 2"), and the runs that `select` dropped as equal.
6. The test that reads this directory: `tests/upstreams.rs`. CI runs no server.

- [ ] **Step 6: Commit**

```bash
git add .gitattributes rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams
git commit -m "test(rs): add the vLLM and Ollama captures with provenance (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: The manifest test (spec § 5.5)

**Files:**
- Create: `GC/tests/upstreams.rs`
- Modify: `GC/tests/support/driver.rs` (move `split_points` here, add `block_second`)
- Modify: `GC/tests/fixtures.rs:676-706` (remove the moved function, import it from `support::driver`)
- Modify: `GC/tests/fixtures/openai/upstreams/manifest.json` (filled by `UPDATE_UPSTREAMS=1`)

**Interfaces:**
- Consumes: `drive`, `Outcome` (`rules`, `dropped`, `metrics`, `aborted`, `decided`, `out`, `finished`), `oracle::{payloads, runners, as_model_call}`, `parse_body`, `Limits::defaults()`, `RuleHit`, `sha2::{Digest, Sha256}`.
- Produces:

```rust
// tests/support/driver.rs
pub fn split_points(bytes: &[u8]) -> Vec<usize>;          // moved unchanged from fixtures.rs, doc comment included
pub fn block_second(c: &ToolCall) -> Decision;            // Block { code: Policy } when c.position == 1, else Allow

// tests/upstreams.rs
#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)]
struct Manifest { servers: BTreeMap<String, Server>, captures: Vec<Entry> }

#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)]
struct Server { image: String, image_digest: String, server_version: String, model: String, model_revision: String,
                chat_template: String, tool_parser: String, reasoning_parser: String, thinking_switch: String,
                launch: String, captured: String }

#[derive(Serialize, Deserialize, PartialEq, Debug)] #[serde(deny_unknown_fields)]
struct Entry {
    file: String, kind: Kind, sha256: String, http_status: u16, run: u32,
    verdict: Verdict, calls: Vec<String>, rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")] block: Option<Facts>,
    #[serde(default, skip_serializing_if = "Option::is_none")] allow: Option<Facts>,
    #[serde(default, skip_serializing_if = "Option::is_none")] parse_body: Option<String>,   // "ok" or the Malformed name
    #[serde(default, skip_serializing_if = "Option::is_none")] decision: Option<RuleDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")] differential: Option<Differential>,
    #[serde(default, skip_serializing_if = "Option::is_none")] reason: Option<String>,
}
#[serde(rename_all = "lowercase")] enum Kind { Stream, Body }
#[serde(rename_all = "snake_case")] enum Verdict { Accept, NotParsed, Reject }
#[serde(rename_all = "lowercase")] enum RuleDecision { Keep, Relaxed }
struct Rule { record: usize, class: String /* RuleClass::as_str */, rule: String }
struct Facts { stream_failure: bool, dropped_records: Vec<usize>, notices: Vec<String>, aborted: bool, payload_identical: bool }
struct Differential { client: String, effect: String }
```

A builder adds a `Facts` field only when a capture needs it (spec § 5.4), in the same commit as that capture.

How each computed field is found (one function `fn compute(path: &str, bytes: &[u8]) -> Entry`):
- `kind`: `.sse` → `Stream`, `.json` → `Body`. The scenario is the stem part after the first `__`, up to an optional `__r<n>`.
- Stream: one `drive` per `on_failure`, with `Limits { on_failure, ..Limits::defaults() }`, one push and `allow_all`.
  - `rules`: `Outcome.rules` of the `block` run.
  - `calls`: the names in `Outcome.decided` of the `block` run, in order.
  - `Facts.stream_failure`: `metrics` holds `OnFailure("malformed")`. `dropped_records`: `Outcome.dropped`. `notices`: for each `was blocked (` in the output text, the text up to the next `)`, in order. `aborted`: `Outcome.aborted`. `payload_identical`: `payloads(out) == payloads(bytes)`.
- Body: `parse_body(Format::OpenAiChat, bytes, Limits::defaults().max_held_bytes)`. `parse_body` = `"ok"` or `e.0`. `calls` = the call names, or empty on an error. `rules` = `[]` for `"ok"`, else `[{record: 0, class: "malformed", rule: e.0}]`.
- `verdict`: `Reject` when `rules` is not empty. Else `NotParsed` when the scenario is a tool scenario (`single_call`, `parallel_calls`, `text_then_call`, `n2`) and `calls` is empty. Else `Accept`.
- `sha256`: the lowercase hex of `Sha256::digest(bytes)`.

- [ ] **Step 1: Move `split_points` and add `block_second`**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core --test fixtures`
Expected: all pass, the same count as before the move.

- [ ] **Step 2: Write the tests in `GC/tests/upstreams.rs`**

```rust
/// Every capture matches its sha256 (anti-goal: no capture changes after the recording).
#[test] fn upstream_captures_match_their_sha256()

/// Each `.sse` or `.json` capture under `vllm/` and `ollama/` has exactly one entry, and each entry
/// has a file. Ignored: README.md, manifest.json, *.request.json, *.py.
#[test] fn every_upstream_capture_has_one_manifest_entry()

/// The rules of spec § 5.4 between the fields of one entry.
#[test] fn the_manifest_is_consistent()
//  - http_status == 200; sha256 is 64 lowercase hex characters; `<file>.request.json` exists
//  - Stream ⇒ block and allow are Some, parse_body is None. Body ⇒ parse_body is Some, block and allow are None
//  - Reject ⇒ decision == Some(Keep), differential is Some, reason is Some and not empty
//  - decision == Some(Relaxed) ⇒ verdict == Accept, kind == Stream, differential and reason are Some
//  - kind == Body and decision is Some ⇒ decision == Keep (anti-goal: no body relaxation)
//  - NotParsed ⇒ rules and calls are empty. Accept ⇒ rules are empty

/// Every computed field equals the manifest. `UPDATE_UPSTREAMS=1` rewrites the computed fields
/// and keeps `servers`, `http_status`, `run`, `decision`, `differential` and `reason`.
#[test] fn the_manifest_is_current()
//  also: the rules of the allow run are a prefix of the rules of the block run

/// For each accepted stream: no RecordDropped or OnFailure metric, payload-identical in both modes,
/// and each of the three OPENAI_RUNNERS reads the decided calls (kind, name, arguments) with no error.
#[test] fn accepted_upstream_streams_pass_unchanged()

/// For each accepted stream with two or more decided calls, under `block_second`: the call at
/// position 1 reaches no runner, every other decided call reaches each runner, and the output
/// holds a `(policy)` notice.
#[test] fn a_position_block_hides_only_the_second_call()

/// For each stream capture and each point of `split_points`, under `block` and `allow_all`:
/// the output equals the one-push output, and `Outcome.rules` equals the one-push rules.
/// One thread per file (std::thread::scope), as in `recorded_streams_pass_unchanged`.
#[test] fn every_split_point_gives_the_same_upstream_output()
```

Compare calls as `(name, arguments)` pairs, because one capture can call `get_weather` three times.

- [ ] **Step 3: Run the tests, expect a FAIL**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core --test upstreams`
Expected: `the_manifest_is_current` and `the_manifest_is_consistent` fail. The stubs from Task 5 have no `verdict`, `calls` or `rules`, so `deny_unknown_fields` and the missing fields stop the parse.

- [ ] **Step 4: Fill the computed fields**

Run: `cd rs && UPDATE_UPSTREAMS=1 cargo nextest run --locked -p paigasus-gateway-core --test upstreams -E 'test(the_manifest_is_current)'`
Then read the whole `manifest.json` diff. Check each `parallel_calls` entry for four names in `calls`, and each `text_only` entry for none. Note each difference in the README run notes (Task 5, section 5).

- [ ] **Step 5: Write `decision`, `differential` and `reason` for each `reject` entry**

Phase A has no relaxation, so `decision` is `"keep"` for every `reject` entry. `differential` names the client that would read the shape differently and the effect. Take it from the rule's comment in `GC/src/openai/classify.rs`, `stream.rs` or `assembly.rs`, and from SMA-749 § 11. `reason` gives the rule and the trust source of the field (spec § 5.7 criterion 6). Under the checkpoint, a row can still change to `relaxed`.

- [ ] **Step 6: Run the tests, expect a PASS**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core --test upstreams`
Expected: 7 passed. Record the duration of `every_split_point_gives_the_same_upstream_output` in the task report.

- [ ] **Step 7: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core/tests
git commit -m "test(rs): assert the rules and the outcome of each vLLM and Ollama capture (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 7: The gateway maps a rejected body capture

**Files:**
- Modify: `GW/tests/tool_interception.rs` (after `a_malformed_non_stream_body_is_a_502_with_block_and_forwarded_with_allow`, line 318)
- Modify: `GW/moon.yml` (`test` and `lint` `inputs`)

**Interfaces:**
- Consumes: `MockOpenAi::spawn_json(StatusCode, impl Into<String>)`, `app_with_interception`, `send`, `ti`, `ti_with`, `NON_STREAM_BODY`.
- Produces: `#[tokio::test] async fn a_rejected_upstream_body_capture_maps_like_a_malformed_body()`.

Skip rule: this task is skipped when `manifest.json` has no entry with `"kind": "body"` and `"verdict": "reject"`. Then the existing hand-built test at line 318 is the only proof of the mapping. Write that fact in the task report and in the README run notes, and go to Task 8.

- [ ] **Step 1: Write the test**

`const CAPTURE: &[u8] = include_bytes!("../../../libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/<server>/<file>.json");` with the first such entry. Assertions:
- `on_failure = block` (`ti(Arc::new(AllowAll))`): `sent.status == StatusCode::BAD_GATEWAY` and `sent.json()["error"]["code"] == "tool-interception-malformed-response"`.
- `on_failure = allow`: `sent.status == StatusCode::OK` and `sent.text().as_bytes() == CAPTURE`.

Add to `GW/moon.yml`, under `test` and under `lint`, with one comment line ("SMA-762: tests embed GC captures with `include_bytes!`"):
`'/rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/**/*'` (this also covers the Task 10 fallback fixture in `openai/malformed/`)

- [ ] **Step 2: Run the test, expect a PASS**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway --test tool_interception a_rejected_upstream_body_capture`
Expected: 1 passed. This test pins today's mapping, so there is no red step. Make it fail once on purpose: change `BAD_GATEWAY` to `OK`, see the FAIL, and change it back.

- [ ] **Step 3: Commit**

```bash
git add rs/crates/services/paigasus-gateway/tests/tool_interception.rs rs/crates/services/paigasus-gateway/moon.yml
git commit -m "test(rs): map a rejected upstream body capture to 502 or to the raw body (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 8: CHECKPOINT: Sven approves each relax or keep decision

**STOP. Present the relax/keep table to Sven (columns: rule, class, captures, proposed decision, client differential, trust source, evidence). Do not start Phase B until Sven approves each row.**

**Files:** none. The table goes in the message to Sven. The approved result goes into the Task 9 commits.

- [ ] **Step 1: Make the table from `manifest.json`**

One row per distinct `(rule, class)` in the `rules` of all entries. `captures` lists the files. `proposed decision` is `keep` unless the row meets all eight criteria below. A body rule is always `keep` (criterion 8). For `n2`, the expected rule is `multi_choice_tool_calls` with `keep` (the known SMA-749 § 11 limit).

- [ ] **Step 2: For each proposed `relax` row, show the eight criteria of spec § 5.7**

- [ ] 1. The pinned openai-python (`openai==3.60.0`) reads the real capture through the raw `create(stream=True)` loop and through the `.stream()` helper. The result is a committed golden. (Can be shown as a plan; Task 9 builds it.)
- [ ] 2. The LangChain model is checked again against the current LangChain source, and the openai-node model against the current openai-node source. The decision states both checks.
- [ ] 3. P1 in `GC/tests/properties.rs` stays green, with `GC/tests/support/streams.rs` extended to the relaxed shape and its neighbours.
- [ ] 4. The decider that blocks by position passes on every parallel capture.
- [ ] 5. A negative fixture sits next to the positive one: the nearest shape that must still fail.
- [ ] 6. The decision states the trust source of the field. A field that a tool parser fills from model text (`function.name`, `arguments`) needs a stronger reason than an envelope field (`object`).
- [ ] 7. The relaxation is limited to the observed shape.
- [ ] 8. It is a stream rule.

- [ ] **Step 3: Ask Sven about an ADR-0027 note**

A relaxation changes the ADR-0027 core. If Sven asks for an ADR note, the relaxation waits until the note exists.

- [ ] **Step 4: Record the answer**

Each row is `approved relax`, `keep`, or `relax, wait for the ADR`. A `keep` row needs no code. Its `reason` and `differential` are already in the manifest (Task 6 step 5), and Task 11 copies them into the RUNBOOK.

---

## Phase B: the approved decisions, the rule log and the RUNBOOK

### Task 9: Relax rule `<name>` (repeat per approved row)

Repeat this task once per `approved relax` row from Task 8. One rule per commit series. If no row is approved, skip this task.

**Files:**
- Modify: the rule site (`GC/src/openai/classify.rs`, `stream.rs` or `assembly.rs`; find it with `git grep -n '"<name>"' rs/crates/libs/paigasus-gateway-core/src`)
- Modify: `GC/tests/support/streams.rs` (`Quirk`), `GC/tests/fixtures/make_fixtures.py`, `GC/tests/fixtures.rs`
- Modify: `GC/tests/golden.rs`, `GC/tests/golden/manifest.json`, `GC/tests/golden/openai/upstreams/<server>__<stem>.sse` (new)
- Modify: `py/packages/paigasus-gateway-conformance/tests/test_golden_streams.py`, `py/packages/paigasus-gateway-conformance/moon.yml`
- Modify: `GC/tests/fixtures/openai/upstreams/manifest.json`, the SMA-749 spec § 11, `GW/CHANGELOG.md`

**Interfaces:**
- Consumes: the Task 8 row (rule, observed shape, trust source), the manifest entries that name the rule.
- Produces (first run of this task only; later runs reuse them):

```rust
// tests/golden.rs
/// SMA-762: goldens from real captures. (capture path under fixtures/openai/upstreams, blocked position)
const UPSTREAM_SET: &[(&str, u32)] = &[ /* one per relaxed rule */ ];
// golden file: golden/openai/upstreams/<server>__<stem>.sse; manifest entry format "openai" plus
// "upstream": "<capture path>" and "decided": [ {name, arguments, choice} … every decided call ]
```

```python
# test_golden_streams.py, Case gains: upstream: NotRequired[str]; decided: NotRequired[list[Allowed]]
def test_openai_raw_stream_sees_only_allowed_calls(case: Case) -> None  # parametrized over cases with "upstream"
def test_openai_sdk_reads_the_upstream_capture(case: Case) -> None      # raw loop and .stream() on the capture == decided
```

- [ ] **Step 1: Write the negative fixture and the narrowed tests first**

Add `<name>_neighbour` to `OPENAI_MALFORMED` in `make_fixtures.py`: the nearest shape to the observed one that must still fail. Add its row to `malformed_shapes_follow_section_6` with `stream_failure: true`. List every test that asserts the rule: `git grep -n '"<name>"' rs/crates/libs/paigasus-gateway-core`. Change each test input that uses the now-relaxed shape to the neighbour shape. Never delete a test.

- [ ] **Step 2: Write the positive tests**

- A unit test at the rule site: the observed shape (copied from the capture record, values shortened) is accepted, and the neighbour still gives the rule name.
- A `Quirk` variant in `streams.rs` that renders the relaxed shape, and one per neighbour. P1 runs them through `openai_scenario()`.
- The capture's manifest entry: `verdict` becomes `accept`, `decision` becomes `relaxed`. Keep `differential` and `reason`, and add the LangChain and openai-node checks to `reason` (file, release tag, line).

- [ ] **Step 3: Run, expect a FAIL**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core`
Expected: the positive unit test, `the_manifest_is_current` (the rule still fires) and `the_manifest_is_consistent` fail.

- [ ] **Step 4: Relax the rule for the observed shape only**

- [ ] **Step 5: Run, expect a PASS**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core`
Expected: all pass. `properties` (P1), `a_position_block_hides_only_the_second_call` and the neighbour row included.

- [ ] **Step 6: Make the golden and run the pinned SDK**

Add the capture to `UPSTREAM_SET`, with blocked position `0` for a single call and `1` for a parallel capture. Run `UPDATE_GOLDEN=1 cargo nextest run --locked -p paigasus-gateway-core --test golden`, then read the golden diff. In `test_golden_streams.py`, change `test_manifest_lists_ten_goldens` to the new count (`10 + len(UPSTREAM_SET)`) and add the two new tests. The raw loop reads `client.chat.completions.create(model="m", messages=[...], stream=True)`, joins `tool_calls` deltas by `(choice.index, tc.index)`, and compares `(name, arguments)` with `allowed`. Add `'/rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/**/*'` to the conformance `test` inputs.
Run: `moon run paigasus-gateway-conformance-py:test`
Expected: all pass.

- [ ] **Step 7: Write the dated note and the CHANGELOG entry**

SMA-749 spec § 11: `- **SMA-762 (<date>): <name> relaxed for <observed shape>.**` with the differential check, the trust source and the neighbour that still fails. `GW/CHANGELOG.md` `[Unreleased]` `### Changed`: one entry that names the server, the shape and the rule.

- [ ] **Step 8: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core py/packages/paigasus-gateway-conformance docs/superpowers/specs/2026-11-09-sma-749-tool-call-assembler-design.md rs/crates/services/paigasus-gateway/CHANGELOG.md
git commit -m "feat(rs): accept the <observed shape> of <server> under rule <name> (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 10: The rule log in the gateway (spec § 5.8)

**Files:**
- Modify: `GW/src/adapters/http/interception.rs` (new `log_rule`; `Relay` field; `Relay::apply` at 237; `intercept_body` at 127-137; tests)
- Modify: `GW/moon.yml` (add the Task 7 `test` and `lint` input `'/rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/**/*'`, if Task 7 was skipped)
- Modify: `GW/CHANGELOG.md`

**Interfaces:**
- Consumes: `Interceptor::rule_hits() -> &[RuleHit]`, `RuleClass::as_str`, `Malformed.0`, `paigasus_logging::test_support::capture_logs`.
- Produces:

```rust
/// SMA-762 § 5.8: one event per rule that fired. Static values only, never record content.
pub(crate) fn log_rule(rule: &'static str, class: &'static str, record: Option<usize>);
// tracing::warn!(rule, class, record, "tool interception: an upstream record broke a rule")

// struct Relay: new field
rules_logged: usize,
```

`Relay::apply`, after the action loop: log each `rule_hits()[self.rules_logged..]` entry, then set `rules_logged = rule_hits().len()`. Every interceptor call reaches `apply`, so each hit is logged once. The core cap (`MAX_RULE_HITS`) bounds the log per stream. `intercept_body`, in `Err(e)`: `log_rule(e.0, "malformed", None)` before `record(...)`. Metric labels do not change.

- [ ] **Step 1: Write the failing tests in `interception.rs` `mod tests`**

Add a helper `async fn run_chat(limits: Limits, upstream: UpstreamByteStream) -> String`, the same as `run_ctx` with `Format::OpenAiChat` and an `AllowAll` decider. The capture is the first `manifest.json` entry with `"kind": "stream"` and `"verdict": "reject"`, embedded with `include_bytes!`. If no such entry exists, use `openai/malformed/malformed_lone_call.sse` (rule `json`). Each test binds `let (logs, _guard) = capture_logs();`.

```rust
#[tokio::test]
async fn a_rejected_stream_logs_each_rule_once() {
    // for each manifest rule r of the capture: logs.text() holds `rule="<r.rule>"` and `class="<r.class>"`
    // as many times as the manifest lists it; the text holds no byte of the capture's content
}

#[tokio::test]
async fn an_accepted_stream_logs_no_rule() {
    // the first "accept" stream entry: logs.text() does not contain "broke a rule"
}

// Review Focus 4.
#[tokio::test]
async fn the_rule_log_stops_at_the_cap() {
    // 300 records "data: {\"choices\":NaN}\n\n": exactly 256 lines contain "broke a rule"
}

#[tokio::test]
async fn a_malformed_body_logs_its_rule() {
    // intercept_body(..., Format::OpenAiChat, ..., br#"{"choices":[],"a":1,"a":2}"#, &[]):
    // logs.text() holds `rule="json"` and `class="malformed"`
}
```

For "holds no byte of the content", check that `logs.text()` does not contain the first tool-call name of the capture's `calls`, if `calls` is not empty.

- [ ] **Step 2: Run, expect a FAIL**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway --lib rule`
Expected: `log_rule` is not found, or the assertions on `broke a rule` fail.

- [ ] **Step 3: Implement as in Interfaces**

- [ ] **Step 4: Run, expect a PASS**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway`
Expected: all pass. `core_metrics_map_to_the_registered_names` is unchanged.

- [ ] **Step 5: CHANGELOG**

`GW/CHANGELOG.md` `[Unreleased]` `### Added`: the warn event `tool interception: an upstream record broke a rule` with the fields `rule`, `class` and `record`. No record content. At most 256 events per stream. See `docs/ops/RUNBOOK-tool-policies.md` section 13.

- [ ] **Step 6: Commit**

```bash
git add rs/crates/services/paigasus-gateway
git commit -m "feat(rs): log the name and class of each interception rule that fires (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 11: RUNBOOK § 13

**Files:**
- Modify: `docs/ops/RUNBOOK-tool-policies.md` (append after § 12, which starts at line 1052 and is the last section today)
- Modify: `docs/ops/RUNBOOK-anthropic-messages.md` § 5 (line 116 onward)

**Interfaces:**
- Consumes: `manifest.json` (final), the README provenance, the Task 8 decisions, the Task 10 log fields.
- Produces: the heading `## 13. Tool interception with vLLM and Ollama upstreams (SMA-762)`.

- [ ] **Step 1: Check the section number**

Run: `grep -n '^## ' docs/ops/RUNBOOK-tool-policies.md | tail -1`
Expected: `## 12. The judge model (SMA-857)`. If a § 13 exists already, stop and report.

- [ ] **Step 2: Write § 13 with these subsections**

1. `### What was tested`: the server versions, images, models, revisions, parsers, chat templates and thinking switches from the README. The capture date. "Other versions, models and parsers were not tested."
2. `### Results`: one table row per manifest entry: server, configuration, scenario, stream or body, verdict, rules, what the client sees under `block`, what the client sees under `allow`, decision.
3. `### Kept rules`: per kept rule, what the operator sees (the `(malformed)` notice, `gateway_tool_interception_records_dropped_total{reason=...}`, `gateway_tool_interception_on_failure_total{code="malformed"}`, the log event with the field `rule`), and what they can do (a server flag that changes the shape, if one is known, or `on_failure = "allow"`).
4. `### Calls the server does not parse`: the `not_parsed` verdict. Interception does not see a call that stays in text.
5. `### on_failure = "allow"`: the failing record is forwarded as received after the released frames (Task 2). Its tool data then reaches the client unchecked. The counter still counts the record.
6. `### The rule log`: the event text and its three fields.

- [ ] **Step 3: Update RUNBOOK-anthropic-messages.md § 5**

Add one line at the end of the section: "For vLLM and Ollama upstreams, and for the log field `rule` that names the rule, see `RUNBOOK-tool-policies.md` section 13." In step 3, change "A dropped record is not forwarded to the caller." to "Under `on_failure = "block"`, a dropped record is not forwarded to the caller."

- [ ] **Step 4: Check the links**

Run: `grep -n 'RUNBOOK-tool-policies.md#12-the-judge-model-sma-857' ops/observability/prometheus/rules/gateway.rules.yml`
Expected: one line, unchanged.

- [ ] **Step 5: Commit**

```bash
git add docs/ops/RUNBOOK-tool-policies.md docs/ops/RUNBOOK-anthropic-messages.md
git commit -m "docs(repo): add the vLLM and Ollama interception results to the runbook (SMA-762)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 12: Final verification

**Files:** none, unless a check fails.

- [ ] **Step 1: Format and lint**

Run: `cd rs && cargo fmt --all --check && cargo clippy -p paigasus-gateway-core -p paigasus-gateway --all-targets --locked -- -D warnings`
Expected: no output from fmt, and clippy ends with `Finished` and no warning.

- [ ] **Step 2: The two crates**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway-core -p paigasus-gateway`
Expected: `0 failed`. Docker-gated suites in `paigasus-gateway` need Docker. A skip is not a pass: read the summary.

- [ ] **Step 3: The Moon targets**

Run: `moon run paigasus-gateway-core-rs:test paigasus-gateway-core-rs:lint paigasus-gateway-core-rs:fmt paigasus-gateway-rs:test paigasus-gateway-rs:lint paigasus-gateway-rs:fmt`
Add `paigasus-gateway-conformance-py:test paigasus-gateway-conformance-py:lint` if Task 9 ran.
Expected: every target passes. `ts:fmt` is not needed: no file under `ts/` changed (check with `git diff --stat origin/main -- ts`, expected empty).

- [ ] **Step 4: The full gate graph**

Run the full-graph `moon ci` command between the `ci-targets` markers in the root `CLAUDE.md`. Read the bash notes in `CLAUDE.md` "This development Mac only" before you read a red gate.
Expected: all green, or each red gate explained by the bash or pipe notes and green when run directly with the right bash.

- [ ] **Step 5: The self-tests**

Run: `python3 -I rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/recorded/capture.py --self-test && python3 -I rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/shape.py --self-test`
Expected: both exit 0.

---

## Spec coverage

| Spec section | Task |
|---|---|
| § 3 constraints (loopback, no secrets, SPDX, `.gitattributes`, oracles) | Global Constraints, 4, 5 |
| § 5.1 capture environment, provenance | 4, 5 |
| § 5.2 request matrix, three runs, shape signature | 3, 4 |
| § 5.3 capture tool | 3 |
| § 5.4 layout and manifest | 5, 6 |
| § 5.5 test hook | 1 |
| § 5.5 manifest test, position decider, split points, integrity | 6 |
| § 5.4 body mapping test in GW | 7 |
| § 5.6 no silent removal, `allow` forwarding | 2 |
| § 5.7 checkpoint and the eight criteria | 8, 9 |
| § 5.8 rule log | 10 |
| § 5.9 RUNBOOK § 13 and the § 5 link | 11 |
