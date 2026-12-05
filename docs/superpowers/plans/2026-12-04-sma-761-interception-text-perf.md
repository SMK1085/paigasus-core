# SMA-761 Interception Text-Path Performance Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `Interceptor::push` cheaper on text-only streams in all three formats, with no change to any output byte, action, metric or decision.

**Architecture:** One code path (approach A). The SSE splitter scans for line ends with `memchr2` and copies runs in bulk; the strict JSON visitor detects duplicate keys with the map it builds and drops its `HashSet`; the Chat stream updates its notice meta in place. Oracle tests keep the old splitter and the old meta loop in the test modules and compare them with the new code.

**Tech Stack:** Rust 2024 (rust-version 1.95), `serde_json` (`preserve_order`, `raw_value`), `memchr` 2, `proptest`, cargo-nextest, Moon.

**Spec:** `docs/superpowers/specs/2026-12-04-sma-761-interception-text-perf-design.md` (approved 2026-12-04). Read it before any task.

## Global Constraints

- Crate: `rs/crates/libs/paigasus-gateway-core` (Moon project `paigasus-gateway-core-rs`). Run cargo from `rs/`.
- Shell setup for every command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Do not put that export on the same line as a `git` command (the worktree sandbox refuses it).
- Use `CARGO_TARGET_DIR=/Users/smaschek/dev/paigasus/paigasus-core/rs/target-sma761` for the new code and `.../rs/target-sma761-base` for the baseline binary.
- Every cargo command passes `--locked`. Clippy: `cargo clippy -p paigasus-gateway-core --all-targets --locked -- -D warnings`.
- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- `serde_json` keeps the `preserve_order` and `raw_value` features.
- No new dependency except `memchr` (`memchr = "2"` in `[workspace.dependencies]`, `{ workspace = true }` in the crate). The `rs/Cargo.lock` diff must show only the new `memchr` edge of `paigasus-gateway-core`.
- No golden file, no fixture file and no existing test may change. Only additions. A golden diff is a defect.
- Conventional commits with scope `rs`, ending with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`, never `--amend`, never `git reset`.
- Do not install host software (no `brew`, no `cargo install`).

## Review Focus

1. A chunk that ends in a lone CR, then a chunk that starts with a byte that is not LF: one line end, not two, and not zero. → Task 2, `a_lone_cr_at_a_chunk_end_ends_one_line`.
2. A record that reaches the cap inside a comment or `event` line: `Oversized` at the same byte and the same `push` call as today. → Task 2 oracle, `max_record_bytes` in 0..=64.
3. A BOM split over three 1-byte chunks, and a partial BOM followed by data. → Task 2 oracle grammar (BOM whole or partial) plus `a_bom_split_into_single_bytes_is_stripped`.
4. A meta number that changes from `0.0` to `-0`: the notice prints `-0.0`. → Task 4, `a_negative_zero_meta_number_is_written`.
5. A queued frame released after later records changed the stream meta: the in-record notice uses the frame's own meta. → Task 4, `release_uses_the_meta_of_its_own_frame`.

---

### Task 1: Probes for all three formats, the nextest override, and the baseline binary

**Files:**
- Modify: `rs/crates/libs/paigasus-gateway-core/tests/perf.rs`
- Modify: `rs/.config/nextest.toml` (new `[[profile.default.overrides]]` block next to the gateway `perf` override)

**Interfaces:**
- Consumes: `paigasus_gateway_core::{Action, Format, Interceptor, Limits}`; `Format::{OpenAiChat, AnthropicMessages, OpenAiResponses}`; `Interceptor::new(format, limits, terminal: Bytes, now)`, `push(&[u8], now) -> Vec<Action>`, `finish(now) -> Vec<Action>`.
- Produces: test functions `one_mib_of_text`, `one_mib_of_anthropic_text`, `one_mib_of_responses_text`; a baseline test binary at `$BASE_BIN` (path recorded in the task report).

- [ ] **Step 1: Add a shared helper `fn measure(format: Format, name: &str, body: &str)` in `tests/perf.rs`**

It splits `body` into 4096-byte chunks and:
- runs 1 cold pass and prints the existing line format, with the format name added: `T-perf {name}: {n} records, {bytes} bytes; off {:?}, on {:?} ({mib_s:.1} MiB/s), ratio {:.1}x`;
- then runs 3 warm-up passes and 15 timed passes (a new `Interceptor` per pass) and prints `T-perf {name} warm: median {:.3} ms/MiB, min {:.3}, max {:.3} (15 passes)`;
- in every pass, calls `push` for each chunk and then `finish`, sums the `Action::Emit` lengths, asserts `emitted == body.len()`, and asserts that no `Action::Count(_)` occurred (the message names the format and prints the `Count`).

`one_mib_of_text` keeps its record text exactly and calls `measure(Format::OpenAiChat, "chat", ..)`. Note: today's probe asserts `emitted == body.len()` without `finish`; keep the cold-pass numbers comparable by timing only the `push` loop, and call `finish` outside the timed region.

- [ ] **Step 2: Add `one_mib_of_anthropic_text`**

Body: `message_start`, a text `content_block_start` (index 0), then `content_block_delta` records with `{"type":"text_delta","text":"lorem ipsum dolor "}` until the body is at least 1 MiB, then `content_block_stop`, `message_delta`, `message_stop`. Every record is `event: <type>\ndata: <one-line JSON>\n\n`, LF only. Copy the JSON shapes from `tests/fixtures/anthropic/conforming/` (a text-only file). `#[ignore = "a measurement, not a gate"]`.

- [ ] **Step 3: Add `one_mib_of_responses_text`**

Body: `response.created`, `response.output_item.added` (a `message` item), `response.content_part.added`, then `response.output_text.delta` records with the same `item_id` until at least 1 MiB, then the closing events (`response.output_text.done`, `response.content_part.done`, `response.output_item.done`, `response.completed`). No `sequence_number` on any event. Same record form as Step 2. Copy the shapes from `tests/fixtures/responses/conforming/`.

- [ ] **Step 4: Add the nextest override**

```toml
[[profile.default.overrides]]
# SMA-761: the core timing probes run alone, so one probe never slows another.
filter = 'package(=paigasus-gateway-core) and binary(perf)'
threads-required = 'num-test-threads'
```

- [ ] **Step 5: Run the probes**

Run: `cd rs && CARGO_TARGET_DIR=.../target-sma761 cargo nextest run --release --locked -p paigasus-gateway-core --test perf --run-ignored only --no-capture`
Expected: 3 passed; six `T-perf` lines (a cold line and a warm line per format); no assertion failure. If a probe fails on `emitted` or `Count`, fix the record shapes, not the assertion.

- [ ] **Step 6: Update the doc comment of `tests/perf.rs`**

Name the three probes, the warm statistics, and the command from Step 5.

- [ ] **Step 7: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core/tests/perf.rs rs/.config/nextest.toml
git commit -m "test(rs): add Anthropic and Responses text probes and warm statistics (SMA-761)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

- [ ] **Step 8: Build and keep the baseline binary**

Run: `cd rs && CARGO_TARGET_DIR=/Users/smaschek/dev/paigasus/paigasus-core/rs/target-sma761-base cargo test --release --locked -p paigasus-gateway-core --test perf --no-run 2>&1 | grep -o '(.*perf-[0-9a-f]*)'`
Then copy that executable to `/Users/smaschek/dev/paigasus/paigasus-core/rs/target-sma761-base/perf-baseline`. Check it: `.../perf-baseline --ignored --test-threads 1 --nocapture` prints six `T-perf` lines. Record the path and the commit SHA in the task report. Do not commit anything in this step.

---

### Task 2: The `memchr` splitter and its oracle

**Files:**
- Modify: `rs/Cargo.toml` (`[workspace.dependencies]`: `memchr = "2"`, with a one-line comment: SMA-761, already locked through serde_json)
- Modify: `rs/crates/libs/paigasus-gateway-core/Cargo.toml` (`memchr = { workspace = true }`, with a one-line comment)
- Modify: `rs/Cargo.lock` (by cargo only)
- Modify: `rs/crates/libs/paigasus-gateway-core/src/sse.rs`

**Interfaces:**
- Consumes: nothing new.
- Produces: no signature change. `SseSplitter::new(usize)`, `push(&mut self, &[u8]) -> Vec<SseItem>`, `finish(&mut self) -> Vec<SseItem>`, `Record`, `SseItem` stay as they are.

- [ ] **Step 1: Copy today's splitter into the test module as the oracle**

In `sse.rs`'s `#[cfg(test)] mod tests`, add `mod oracle` holding a verbatim copy of today's `SseSplitter` (renamed `OldSplitter`, with `new`, `push`, `finish`, `byte`, `end_line`, `field`, `dispatch`, `reset_record`) and its `BomState`. It returns the crate's `SseItem`. Expose `pub(super) fn line_len(&self) -> usize` on the NEW splitter under `#[cfg(test)]` for the bound check.

- [ ] **Step 2: Write the oracle property and the fixed cases**

```rust
proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]
    #[test]
    fn the_new_splitter_matches_the_old_one_at_every_push(input in sse_grammar(), cuts in prop::collection::vec(any::<prop::sample::Index>(), 1..=8), max in 0usize..=64) {
        // split `input` at the sorted, deduplicated cut positions
        // for each piece: assert_eq!(new.push(piece), old.push(piece)); prop_assert!(new.line_len() <= max);
        // then: assert_eq!(new.finish(), old.finish());
    }
}
```

`sse_grammar()` builds a `Vec<u8>`: an optional BOM prefix (none, whole, or its first 1 or 2 bytes), then 0 to 12 lines. A line is one of `data:`, `data: `, `data`, `event:`, `:comment`, `id:`, `retry: 5`, `x-unknown: v`, or empty, followed by a value of 0 to 20 bytes drawn from `[a-z :{}"]`, then one line end from {`\r`, `\n`, `\r\n`}. Optionally no line end on the last line.

Fixed tests:
- `a_lone_cr_at_a_chunk_end_ends_one_line`: push `b"data: a\r"`, then `b"data: b\n\n"`; expect one record with data `a\nb`. Both splitters give the same items.
- `a_bom_split_into_single_bytes_is_stripped`: push `\xEF`, `\xBB`, `\xBF`, then `b"data: x\n\n"`; expect one record `x`.
- `the_cap_is_reached_inside_a_comment_line`: `max = 10`, push `b": 0123456789ab\ndata: x\n\n"`; expect the same items as the old splitter, with `Oversized` first.

- [ ] **Step 3: Run the new tests against the unchanged splitter**

Run: `cargo nextest run --locked -p paigasus-gateway-core -E 'test(/sse::tests/)'`
Expected: PASS (the oracle compares today's code with its own copy). This proves the oracle and the grammar compile and run.

- [ ] **Step 4: Add `memchr` to the two manifests, and let cargo update the lock**

Run: `cd rs && cargo metadata --format-version 1 >/dev/null` (this updates the lock with the new edge), then `git diff rs/Cargo.lock`.
Expected: one added line `"memchr",` in the `paigasus-gateway-core` dependency list, and nothing else.

- [ ] **Step 5: Rewrite `SseSplitter::push` and the line handling**

Rules (spec 5.1):
- Find the next `\r` or `\n` with `memchr::memchr2`. Bytes before it are one run.
- Handle `after_cr` at the start of each chunk: if set and the first byte is `\n`, skip it.
- For a run: add its length to `line_bytes` and `record_bytes`. If `skipping`, drop the run. Else, if `record_bytes` passes `max_record_bytes` inside the run, do exactly what `byte()` did at that byte (set `skipping`, clear `line`, `reset_record`, push `Oversized`), and drop the rest of the run. Else `self.line.extend_from_slice(run)`.
- At a line end, call `end_line` as today. `end_line` uses `self.line` in place and clears it; it does not `mem::take` it. `dispatch` still moves `data` out with `std::mem::take`, because the emitted `Record` owns its bytes (one allocation per record). `reset_record` clears `data` in place.
- `field()` calls `self.data.reserve(value.len() + 1)` before the data append.
- The BOM path feeds the pending head through the same run logic. `finish()` keeps its present behaviour.

- [ ] **Step 6: Run the splitter tests**

Run: `cargo nextest run --locked -p paigasus-gateway-core -E 'test(/sse::tests/)'`
Expected: PASS, every existing test and the new oracle.

- [ ] **Step 7: Run the whole crate and clippy**

Run: `cargo nextest run --locked -p paigasus-gateway-core` and the clippy command from Global Constraints.
Expected: all pass, no warning; `git status` shows no change under `tests/golden/` or `tests/fixtures/`.

- [ ] **Step 8: Run the probes once and record the numbers in the task report**

Run: the Task 1 Step 5 command. Record the six lines.

- [ ] **Step 9: Commit**

```bash
git add rs/Cargo.toml rs/Cargo.lock rs/crates/libs/paigasus-gateway-core/Cargo.toml rs/crates/libs/paigasus-gateway-core/src/sse.rs
git commit -m "perf(rs): scan SSE lines with memchr instead of one byte at a time (SMA-761)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: The strict parser without the seen-key `HashSet`

**Files:**
- Modify: `rs/crates/libs/paigasus-gateway-core/src/json.rs` (`StrictVisitor::visit_map`, the `use std::collections::HashSet` line, the tests)

**Interfaces:**
- Consumes: nothing new.
- Produces: no signature change. `parse_strict`, `parse_strict_responses`, `parse_strict_anthropic_request`, `parse_value_strict` return the same results for every input.

- [ ] **Step 1: Write the new tests**

```rust
#[test]
fn an_escaped_duplicate_that_comes_first_is_malformed() {
    assert!(parse_strict(br#"{"\u0061":1,"a":2}"#).is_err());
    assert!(parse_value_strict(br#"{"\u0061":1,"a":2}"#).is_err());
    assert!(parse_value_strict(br#"{"x":{"\u0061":1,"a":2}}"#).is_err());
    assert!(parse_strict_responses(br#"{"type":"x","\u0061":1,"a":2}"#, ResponsesDoc::Event).is_err());
}
```

(The raw string holds a backslash and `u0061`, not the letter `a`. Check the bytes after you write the file.)

- [ ] **Step 2: Run them against the unchanged code**

Run: `cargo nextest run --locked -p paigasus-gateway-core -E 'test(an_escaped_duplicate_that_comes_first_is_malformed)'`
Expected: PASS (today's code rejects these). The test guards the change in Step 3.

- [ ] **Step 3: Replace the `HashSet` in `visit_map`**

Remove `let mut seen = HashSet::new();` and the `seen.insert(k.clone())` check. After `let v = map.next_value_seed(Strict(child))?;`, write `if out.insert(k, v).is_some() { return Err(de::Error::custom("duplicate key")); }`. Remove the now unused `HashSet` import. Keep `next_key::<String>()` and every mode rule.

- [ ] **Step 4: Run the crate tests, the gateway tests and clippy**

Run: `cargo nextest run --locked -p paigasus-gateway-core`, then `cargo nextest run --locked -p paigasus-gateway --no-tests=pass -E 'not binary(perf)'`, then clippy.
Expected: all pass. The gateway suite needs Docker for its Redis binaries; if Docker is not running, say so in the report, and do not set `PAIGASUS_SKIP_DOCKER`.

- [ ] **Step 5: Run the probes once and record the numbers**

- [ ] **Step 6: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core/src/json.rs
git commit -m "perf(rs): detect duplicate JSON keys with the map under construction (SMA-761)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: The Chat meta, updated in place

**Files:**
- Modify: `rs/crates/libs/paigasus-gateway-core/src/openai/stream.rs` (the phase 2 meta loop in `step`, the `META_KEYS` doc comment, the tests)

**Interfaces:**
- Consumes: nothing new.
- Produces: a private `fn update_meta(meta: &mut Map<String, Value>, v: &Value)`. `meta_of` stays and `release` keeps calling it.

- [ ] **Step 1: Write the oracle and the fixed tests**

In the test module: `fn old_update(meta: &mut Map<String, Value>, v: &Value)` that does today's `for (k, x) in meta_of(v) { meta.insert(k, x); }`.

```rust
proptest! {
    #[test]
    fn update_meta_matches_the_old_loop(records in prop::collection::vec(meta_record(), 1..12)) {
        // for each record: old_update(&mut a, &r); update_meta(&mut b, &r);
        // prop_assert_eq!(serde_json::to_vec(&a).unwrap(), serde_json::to_vec(&b).unwrap());
    }
}
```

`meta_record()` builds a top-level JSON object with a random subset of `META_KEYS` plus `object` and `choices`, in shuffled order. Values are drawn from: a short string, `0`, `0.0`, `-0` (parsed from text, so it is `-0.0`), `1.0`, `7`, `null`, `[]`, `{}`. About one record in ten is a non-object (`[]`).

Fixed tests:
- `a_negative_zero_meta_number_is_written`: feed two accepted Chat records through `OpenAiStream::step` with `"created":0.0`, then `"created":-0`; then block a call so a closing notice is emitted; assert that the notice contains `"created":-0.0`.
- `release_uses_the_meta_of_its_own_frame`: step a record with `"id":"a"` that opens a call (so it is queued), then a record with `"id":"b"`; give the hold a blocking verdict; `release` the first frame; assert its in-record notice contains `"id":"a"` and not `"id":"b"`.

Use the existing test helpers in `openai/stream.rs` (`rec`, `chunk`, `run`, `start_call`) where they fit.

- [ ] **Step 2: Run the new tests against the unchanged code**

Expected: the fixed tests PASS; the oracle does not compile yet (no `update_meta`). Add `update_meta` as a one-line wrapper over the old loop first, so the oracle runs and passes, then go to Step 3.

- [ ] **Step 3: Implement `update_meta` with the spec 5.3 rules**

Walk `META_KEYS` in order; read the key from the top-level object; skip a missing or non-scalar value; skip the write when the stored value and the new value are both `Value::String` and equal; otherwise `meta.insert(k.to_owned(), x.clone())`. Never `remove`. Replace the phase 2 loop in `step` with `update_meta(&mut self.meta, &value)`.

Note: `insert` with a `String` key allocates the key. To avoid it on the common path, use `if let Some(slot) = meta.get_mut(k) { *slot = x.clone() } else { meta.insert(k.to_owned(), x.clone()); }`. Both keep the position under `preserve_order`.

- [ ] **Step 4: Fix the `META_KEYS` doc comment**

It says "in upstream order". Write: the keys a notice copies; the stream meta keeps the order in which each key is first seen, and each record adds keys in this order.

- [ ] **Step 5: Run the crate tests and clippy**

Expected: all pass; no golden or fixture change.

- [ ] **Step 6: Run the probes once and record the numbers**

- [ ] **Step 7: Commit**

```bash
git add rs/crates/libs/paigasus-gateway-core/src/openai/stream.rs
git commit -m "perf(rs): update the Chat notice meta in place (SMA-761)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: Small allocation removals (optional, each in its own commit)

**Files:**
- Modify: `rs/crates/libs/paigasus-gateway-core/src/anthropic/stream.rs:292-293` (the `content_block_delta` arm)
- Modify: `rs/crates/libs/paigasus-gateway-core/src/openai/classify.rs` (`chunk`), only if the change is local

**Interfaces:** no signature change visible outside the module.

- [ ] **Step 1: Anthropic delta**

Keep a borrowed `&Map<String, Value>` for the delta and a `&str` for `dty`. Clone the delta only inside the arm that stores an owned copy. Run the crate tests and clippy; run the probes; commit as `perf(rs): borrow the Anthropic text delta instead of cloning it (SMA-761)`.

- [ ] **Step 2: Chat `classify::chunk`**

Only when the Vec allocations can be avoided without a change to any classifier rule (for example `Vec::with_capacity` from the array length, or no `fragments` Vec for a choice without `tool_calls`). If the change needs more than that, skip this step and say why in the report. If you do it: tests, clippy, probes, commit as `perf(rs): allocate less in the Chat chunk classifier (SMA-761)`.

- [ ] **Step 3: Keep a step only if it gains**

If the warm median of the affected format does not drop by more than the min-max spread of its 15 passes, revert that step with `git revert --no-edit <sha>` and report it.

---

### Task 6: Measurement, the full gate graph and the results file

**Files:**
- Create: `docs/superpowers/plans/2026-12-04-sma-761-results.md` (the numbers for the PR)

- [ ] **Step 1: Build the new binary**

Same command as Task 1 Step 8, with `CARGO_TARGET_DIR=.../target-sma761`; copy the executable to `.../target-sma761/perf-new`.

- [ ] **Step 2: Run the two binaries in turns**

On AC power, in one session: `perf-baseline`, `perf-new`, `perf-baseline`, `perf-new`, ... 5 times each, each run `--ignored --test-threads 1 --nocapture`. Save every output to the scratchpad.

- [ ] **Step 3: Write the results file**

For each format and each binary: the median of the five warm medians, the minimum and the maximum; the cold MiB/s; the ratio new/baseline. Add the per-commit probe lines from Tasks 2 to 5. State the host (`sysctl -n machdep.cpu.brand_string`), and the issue's 22-26 MiB/s next to this host's baseline. Then state the verdicts:
- G1: new Chat warm median ≤ 0.75 × baseline Chat warm median.
- G2: for Anthropic and Responses, new maximum < baseline minimum.
If G1 fails, write the numbers and the verdict, and continue to Step 4 (spec section 8: the PR opens anyway).

- [ ] **Step 4: Run the full gate graph**

Run the command between the `ci-targets` markers of the root `CLAUDE.md` (`moon ci ... --base origin/main --include-relations`), from the worktree root. Then re-run directly the gates that need a different bash, as the root `CLAUDE.md` "This development Mac only" section says. If a gate fails, follow the root `CLAUDE.md` diagnosis procedure, starting with Step 0 (copy the evidence before any re-run).
Expected: every gate passes, or each failure is shown to be a known host artifact with the evidence named.

- [ ] **Step 5: Commit**

```bash
git add docs/superpowers/plans/2026-12-04-sma-761-results.md
git commit -m "docs(rs): record the SMA-761 probe results" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```
