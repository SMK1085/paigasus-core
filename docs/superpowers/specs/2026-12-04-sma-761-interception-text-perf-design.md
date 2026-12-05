# SMA-761: faster tool interception on text-only streams — design

Status: approved by Sven on 2026-12-04, after the spec challenge (see section 9).
Linear: SMA-761 (parent SMA-747, follows SMA-749).

## 1. Intent

With tool interception on, the gateway sends every stream record through the strict path of
`paigasus-gateway-core`. For a text-only stream, most of that work copies and parses records
that the gateway never holds. SMA-749 deferred two optimisations for this. This change makes
the text path cheaper and keeps every security property and every output byte the same.

The issue is done when:

- `tests/perf.rs` shows a clear gain over the baseline, and the PR records the numbers.
- All core properties, fixtures and goldens pass with no change to a test or a golden file.

## 2. Measurements (2026-12-04, this host, release build)

The issue quotes 22-26 MiB/s. On this host the same probe gives 72.5 MiB/s (13.8 ms per MiB;
5 runs: 13.68 to 14.69 ms). The issue does not say which build or host gave its numbers. The PR
records both and does not explain the difference.

Cost for each stage (Chat format). A temporary in-process harness measured each stage alone over
the whole input: 1 warm-up run, then the median of 9 runs. The total is 11.16 ms per MiB. The
probe's 13.8 ms is one cold pass; the difference of about 2.6 ms is warm-up, not a stage.

| Stage | ms per MiB | Share |
|---|---|---|
| `json::parse_strict` builds a `Value` (4.87), then the `Value` is dropped (0.80) | 5.67 | 51% |
| `SseSplitter::push`: a branch for each byte, a line `Vec`, then a copy into `data` | 3.19 | 29% |
| `meta_of` in `OpenAiStream::step`: clones the meta into a new map, then into `self.meta` | 0.96 | 9% |
| `classify::chunk` | 0.87 | 8% |
| `sse::frame` copy on release | 0.41 | 4% |

Interceptor bookkeeping (queue, release, actions) is within the noise for text-only input.

## 3. Goals, non-goals, anti-goals

Goals:

- G1. A clear gain on the Chat probe. The pass rule is in 5.6.
- G2. A gain for Anthropic and Responses text streams as well, measured by new probes. The pass
  rule is in 5.6.
- G3. The output bytes, the actions, the metrics and the decisions do not change for any input,
  including the `push` call at which each action is returned.

Non-goals:

- A second code path for text-only records (approach C). It can come later, on top of this.
- A typed skeleton that replaces `Value` in the classifiers (approach B).
- Changes to the public `Interceptor` API or the gateway relay.
- A gate on performance. The probes stay `#[ignore]`: they measure, they do not gate.

Anti-goals (a failure even if it is faster):

- Any relaxed strict-JSON rule (D5): duplicate keys, prototype keys and case-folded classifier
  keys must still be rejected at every depth where they are rejected today.
- Any change to SSE framing semantics (D2-D4): CR, LF and CRLF line ends, the BOM rule, the
  oversized-record rule (D8), the end-of-stream dispatch, comments and unknown fields dropped.
- Any change to the key order of an emitted frame, a rewritten frame or a notice.
  `serde_json`'s `preserve_order` stays.
- Unbounded memory: no buffer may grow past `max_record_bytes` while a line is open.

## 4. Approaches

- **A. The same structure, with cheaper parts (chosen).** One code path. Only the expensive
  parts change. Low risk, because one path is tested, and section 7 adds oracle tests for each
  changed part. Estimated gain: 1.5 to 2 times (not measured).
- **B. Validate, then use a borrowed `RawValue` skeleton in all three classifiers.** The largest
  estimated gain (3 to 4 times), but it rewrites the classifiers that hold the I1 parity rules.
  Rejected as a first step: the risk sits in the security-relevant code, and the issue is low priority.
- **C. A, plus a text-only fast path for each format,** cross-checked against the full path in
  the properties. Deferred: a second path must stay in step with the first. It is the next step
  if the gain from A is not enough.

Sven chose approach A on 2026-12-04. For the scope he chose all three stream formats (Chat,
Anthropic, Responses), not Chat only.

## 5. Design

### 5.1 The SSE splitter (`src/sse.rs`), all formats

Replace the loop over each byte with a scan for line ends:

- Find the next `\r` or `\n` with `memchr::memchr2`. Handle the bytes before it as one run.
- Append the run to `self.line` with one `extend_from_slice`. `self.line` keeps its capacity
  between lines. `self.data` is cleared in place by `reset_record`, but `dispatch` moves it out
  with `std::mem::take`, because the emitted `Record` owns its bytes (one allocation per record).
  Then `field()` handles the completed line as today. Before the data append, call
  `reserve(value.len() + 1)`, so that the push of `'\n'` does not reallocate.
- The cap check runs on each run, and finds the exact byte at which `record_bytes` passes
  `max_record_bytes`. `Oversized` is returned by the same `push` call as today. After each
  `push`, `self.line.len() <= max_record_bytes`.
- Every non-line-end byte counts toward `line_bytes` and `record_bytes`, as today. This includes
  the bytes of comment lines, `event` lines, `id` lines and unknown-field lines (today's
  `sse.rs:146-148`). Do not skip the count for a line that is dropped later.
- The CR state (`after_cr`, across chunk ends), the BOM state, `skipping` and `finish()` keep
  their present meaning.
- Optional second step: append a `data` value straight into `self.data` when its whole line is
  inside one chunk. Do it only if the base form above leaves a measured cost in the splitter,
  and in its own commit, with the oracle of 7.1 passing.

`memchr` becomes a direct dependency: `memchr = "2"` in `rs/Cargo.toml`
`[workspace.dependencies]`, and `memchr = { workspace = true }` in the crate. It is already in
`rs/Cargo.lock` through `serde_json`, at 2.8.3. The lock diff must show only the new
dependency edge of `paigasus-gateway-core`.

### 5.2 The strict parser (`src/json.rs`), all formats

Keep `StrictVisitor`, `next_key::<String>()` and the `Value` output. Make one change:

- Drop the `HashSet<String>` of seen keys and the key clone for each key. Detect a duplicate
  with the map under construction: `if out.insert(k, v).is_some()`, return the same
  `de::Error::custom("duplicate key")`. `parse_with` maps every error to `Malformed("json")`, so
  the result for a caller does not change.

Nothing else in the visitor changes: the modes, the data keys, the key checks, the number rule
and the trailing-bytes rule stay as they are. Keys stay owned `String`s: a borrowed key type
saves no allocation, because every accepted key goes into the map.

Every user of the visitor becomes faster, and the plan tests each of them:

- the stream parsers (`parse_strict`, `parse_strict_responses`);
- the request and body parsers (`parse_strict_anthropic_request`, the body path);
- the public `parse_value_strict`, which the gateway judge adapter uses
  (`rs/crates/services/paigasus-gateway/src/adapters/judge/openai.rs`). So the plan also runs
  `paigasus-gateway-rs:test`.

### 5.3 The Chat meta (`src/openai/stream.rs`), Chat only

Only the phase 2 loop of `step` changes (today `for (k, v) in meta_of(&value) { self.meta.insert(..) }`).
The new loop updates `self.meta` in place with these rules:

- Walk `META_KEYS` in its declared order.
- Read the key from the record's top-level object. Skip a missing or non-scalar value, and keep
  the old value in `self.meta`.
- If `self.meta` holds the key and both values are `Value::String` and byte-equal, skip the write.
- Otherwise call `self.meta.insert(key, value.clone())`. Under `preserve_order`, `insert` of a
  present key replaces the value in its position; a missing key goes to the end.
- Never remove a key. (`Map::remove` is a `swap_remove` under `preserve_order` and changes the order.)
- A `Value::Number` is always written again. `0.0 == -0.0` under serde_json's `Number` equality,
  but the two print differently, so a "differs" test on numbers would change notice bytes.

`meta_of` stays for `release`, which reads the meta of its own frame and not `self.meta`. Frames
can wait in the queue while later records change `self.meta`. `release` is a cold path.

Also correct the `META_KEYS` doc comment. It says "in upstream order", but the order is the
order in which each key is first seen, and each record adds keys in `META_KEYS` order.

### 5.4 Small removals of allocations

Allowed, when a change needs no change to a classifier rule and the goldens pass:

- `classify::chunk` (Chat): fewer `Vec` allocations.
- `AnthropicStream::step`, `content_block_delta`: today it clones the whole `delta` object and
  allocates `dty` for every record (`anthropic/stream.rs:292-293`). Clone the delta only in the
  arm that needs an owned copy, and use a `&str` for `dty`.

Each removal goes in its own commit, so the PR can show the gain of each step.

### 5.5 Frame bytes (the issue's `Cow` item)

The issue proposed to borrow frame bytes instead of copying them. After 5.1, a record costs one
bulk copy from the chunk into `Record.data`, and one copy into the emitted frame (0.41 ms per
MiB, 4%). Removing the second copy needs a lifetime on `Record`, `Frame` and the `Protocol`
trait, or more `Emit` actions per frame, which changes the chunks the relay writes. Both cost
more than 4% is worth. So this design does not borrow frame bytes. The PR says so.

### 5.6 Probes and measurement (`tests/perf.rs`, `rs/.config/nextest.toml`)

Probes:

- Keep `one_mib_of_text` (Chat). Its single cold pass and its output line stay, so that the
  numbers compare with the issue.
- Add `one_mib_of_anthropic_text` and `one_mib_of_responses_text`. Both formats re-frame each
  record as `event: <type>\ndata: <one-line JSON>\n\n`, so `emitted == body.len()` holds when
  every input record has that form, uses LF only, and has no comment or `id` line.
  - Anthropic: `message_start`, then a text `content_block_start` (index 0), then
    `content_block_delta` records with a `text_delta` until 1 MiB, then `content_block_stop`,
    `message_delta` and `message_stop`. Copy the shapes from `tests/fixtures/anthropic/`.
  - Responses: `response.created`, `response.output_item.added` (a message item),
    `response.content_part.added`, then `response.output_text.delta` records with the same
    `item_id` until 1 MiB, then the closing events. Copy the shapes from
    `tests/fixtures/responses/`. Leave out `sequence_number` on every event.
- Each probe also asserts that no `Action::Count` occurs, so that a dropped record fails with a
  clear message.
- Each probe runs 1 cold pass (printed as today), then 3 warm-up passes and 15 timed passes, and
  prints the median, the minimum and the maximum of the 15. Each output line names the format.
- Add a nextest override with the filter `package(=paigasus-gateway-core) and binary(perf)` and
  `threads-required = 'num-test-threads'`, so that the probes never run in parallel.

Measurement:

1. Commit the probes and the override first, before any production change. Build that commit
   into its own `CARGO_TARGET_DIR` and keep the test binary: this is the baseline binary.
2. After the change, build the new binary. In one session, on AC power, run the two binaries in
   turns (baseline, new, baseline, new, ...), 5 times each.
3. For each format, the PR reports the median of the five warm medians, and the minimum and
   maximum, for both binaries. It also reports the gain after each production commit (one
   probe run per commit), so the gain of each item shows.

Pass rules:

- G1: the new Chat warm median is at most 0.75 times the baseline Chat warm median.
- G2: for Anthropic and for Responses, the new maximum is below the baseline minimum.

If G1 fails, report the numbers and stop. Do not start approach C. Section 8 holds the open
question about what happens next.

## 6. Constraints

- Rust edition 2024, rust-version 1.95, SPDX headers, `-D warnings` clippy.
- `serde_json` keeps the `preserve_order` and `raw_value` features.
- No new dependency except `memchr` (already locked).
- No golden file and no fixture changes. A golden diff is a defect in this change.

## 7. Proof

### 7.1 Splitter oracle

Keep a copy of today's byte-wise splitter in the `sse.rs` test module only. A property test
compares the two:

- Inputs come from a grammar, not random bytes: lines from {`data:`, `data: `, `data`, `event:`,
  `:comment`, `id:`, an unknown field, an empty line}, with values that include `:` and spaces;
  line ends from {CR, LF, CRLF}; an optional BOM, whole or partial; 1 to 8 random cut points.
- `max_record_bytes` is drawn from 0 to 64, so inputs often reach exactly the cap and the cap + 1.
- The test asserts an equal `Vec<SseItem>` for each `push` call and for `finish`, not only for
  the joined output.
- After each `push`, it asserts `line.len() <= max_record_bytes` on the new splitter.
- A fixed case: a chunk that ends in a lone CR, then a chunk that starts with a byte that is not LF.

### 7.2 Strict parser

- The existing tests stay, including `escaped_duplicates_and_escaped_prototype_keys_are_malformed`.
- Add: a duplicate key where the escaped copy comes first (the JSON text
  `{"\u0061":1,"a":2}`), in `Mode::Envelope`, in `parse_value_strict` (`Mode::Data`), and in one
  Responses mode.

### 7.3 Chat meta oracle

Keep today's `meta_of` plus insert loop in the test module. A property test runs both over the
same record sequence and compares `serde_json::to_vec(&meta)` byte for byte after each step.
Records have subsets of `META_KEYS` in mixed order, scalar and non-scalar values, the numbers
`0`, `0.0`, `-0` and `1.0`, and some rejected records. A unit test sends `"created":0.0` and
then `"created":-0`.

### 7.4 Unchanged suites

All tests of `paigasus-gateway-core` (unit, fixtures, goldens, properties, oracle) and
`paigasus-gateway-rs:test` pass with no change to a test file or a golden file, except the
additions above. Then the full gate graph from the root `CLAUDE.md` runs before the push.

## 8. Decision: a gain below the G1 rule

If the Chat gain is real but below the G1 rule (for example 10% to 25% less time), the PR
opens anyway with the numbers. Sven decides at the review-loop gate whether it merges or
approach C follows. (Sven, 2026-12-04.)

## 9. Spec challenge, 2026-12-04 (verdict: approve with changes)

Folded in:

- Splitter oracle compares each `push` call; grammar inputs; small caps; buffer bound; dropped
  lines count toward the cap (MAJOR) → 5.1, 7.1.
- `-0` and `0.0` compare equal but print differently (MAJOR) → 5.3: numbers are always written.
- Meta key order rules, and a meta oracle (MAJOR) → 5.3, 7.3.
- A borrowed `Cow` key saves no allocation (MAJOR) → 5.2 keeps `String` keys; only the `HashSet`
  goes.
- Measurement bias: parallel probes, baseline and change measured apart, cold single passes, no
  G2 rule (MAJOR) → 5.6.
- `release` keeps `meta_of` for its own frame (MINOR) → 5.3.
- The escape example was lost when the file was written; the test exists already (MINOR) → 7.2.
- A simpler splitter shape first; direct append only as a measured second step (MINOR) → 5.1.
- The dependency style and the lock diff (MINOR) → 5.1.
- The Anthropic delta clone (MINOR) → 5.4.
- The probe record shapes and a `Count` assertion (MINOR) → 5.6.
- The gateway judge adapter uses `parse_value_strict` (MINOR) → 5.2.

Answered:

- The source of the stage table, and the 2.6 ms difference → section 2.
- The build that gave the issue's numbers is unknown → section 2. The PR records both.

Decided: the 10%-25% case → section 8.

Rejected: none.
