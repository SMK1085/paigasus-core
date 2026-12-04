# SMA-791 PR B — Compaction with flush to memory: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When a thread is near its threshold after a run, the agent host gives the agent one flush turn to write to memory, then summarizes the old history or rotates the thread. A soak test of 100 runs proves a flat per-run cost, a working cache and a fact that survives the compaction.

**Architecture:** A pure core module `compaction/` decides the trigger, the guard, the cut and the size estimates over stored rows. The worker calls it after a committed `Completed` or `Stopped` run, outside the run duration. Five port methods do the I/O: `AgentRunner::flush`, `Summarizer::summarize`, `SessionReader::{read_guard, read_tail}`, and four `RunCommitter` writes, each with its own lease fence. Migration `m0008` stores the compaction policy, the thread guard and `covers_through_sequence`. `PgRunSession` projects the latest summary as one user-role item with stored bytes.

**Tech Stack:** Rust 2024 (rust-version 1.95), Helikon (the PR H release), sea-orm on Postgres, tonic/prost, axum, `metrics`, buf, proptest.

**Spec:** `docs/superpowers/specs/2026-11-30-sma-791-context-window-design.md` (§7 row B, §9 PR B half, §13, §14). Read §4, §5 and §16 too. Read the PR A plan `docs/superpowers/plans/2026-11-30-sma-791-pr-a-caching.md` and the PR H plan `docs/superpowers/plans/2026-11-30-sma-791-pr-h-helikon.md`: this plan uses their names as written.

**Path aliases:** `HOST` = `rs/crates/services/paigasus-agent-host`, `CORE` = `rs/crates/libs/paigasus-agent-host-core`, `OBS` = `rs/crates/libs/paigasus-observability`. Every path is relative to the worktree root `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-791-context-window`.

## Decisions that this plan settles

- **D1 Clearing a nullable field in a partial update.** PR A uses `Option<T>` in `ContextPolicyPatch` for "absent". `compact_at_tokens` is nullable, so its patch field is `Option<Option<u32>>`: `None` = absent (keep or default), `Some(None)` = clear (use `0.6 × room`), `Some(Some(n))` = set. REST: an absent key keeps the value, `null` clears it, a number sets it. Proto has no null for a scalar, so `optional uint32 compact_at_tokens = 4`: absent keeps the value, an explicit `0` clears it, `n > 0` sets it. `0` is never a valid threshold (the validation needs `threshold > overhead + summary ≥ 257`), so the sentinel takes no valid value. In an `Agent` answer, the proto field is absent and the REST value is `null` when the stored value is empty.
- **D2 Model limits.** The plan uses PR A's names: `RunCapabilities::model_limits(&str) -> Option<ModelLimits>` and `ModelLimits::input_room()`. It does not add the spec's `context_window(model)`. PR A Task 4 already made `[[models]].context_window_tokens` required, so PR B has no config task (spec §9 "in PR B" is done by PR A).
- **D3 Minimum cacheable prefix.** The cache simulator takes the minimum as a parameter, `CacheSimConfig.min_cacheable_tokens`, default `512`. Source: PR H Task 1 notes file `docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md` (in the `paigasus-helikon` repository; finding "minimum cacheable prefix"), which records 512 tokens for Opus 5.5 and Sonnet 5.5. Spec §5 says 1024/2048. If the notes file records another value, use that value as the default and cite it.
- **D4 Context size.** The trigger reads `input_tokens` of `RunResult.last_call_usage` (PR H, H3). `classify` copies it into `RunOutput.last_call_usage: Option<RunUsage>`. `None` (no model call) never triggers.
- **D5 Threshold rule and `off`.** The validation `overhead_budget_tokens + summary_max_tokens < threshold ≤ room` runs only when `compaction != off`, because `off` uses no threshold. A later update to `summarize` or `rotate` runs the rule again on the merged policy. PR A Task 5 tests that use the models `w10k` and `w2k` set `compaction: Some(Compaction::Off)` and `summary_max_tokens: Some(256)` in their patches, so they keep their meaning (Task 1 changes them). `Off` skips only rule 5. Rule 4 still runs, and both models have `max_output_tokens = 1000`, below the default 4096.
- **D6 The measured check of §13.6.** The worker reads the thread guard (`compaction_failures`, `compacted_at_tokens`, `open_deferral`, `closed`) after each `Completed` or `Stopped` run when `compaction != off`. One primary-key read per run. When `compacted_at_tokens` is set and the context is below the threshold, the compaction was effective: the worker clears the mark. When it is set and the context is in `[threshold, compacted_at_tokens + threshold / 5)`, the worker waits and counts `ineffective` on each such run (the spec counts the first run only; one count per waiting run is simpler and also visible). At or above the margin, it compacts again.
- **D7 Three failures.** When a `failed` outcome makes `compaction_failures` reach 3, the worker rotates at once: one more flush, then `close_thread`. A failed flush in this forced rotate does not stop the close. The counter records `{policy="rotate", outcome="done"}` and a `WARN`.
- **D8 Compaction time.** `serve` records `agent_host_run_duration_seconds` before the compaction starts. `run_claim` returns `Step::Next { compaction: Option<CompactionJob> }`, and `serve` runs the job after the histogram call.
- **D9 The flush refusal.** `build_agent` maps only `memory` today (other names give no tool). The flush agent wraps every built tool except `memory` in `RefusedTool`, which keeps the name and schema (so the cache prefix matches) and returns `Ok` with the text `FLUSH_REFUSAL`. This matches the `memory` tool style (`refusals_are_ok_strings`).
- **D10 The summary call** does not run the agent loop. It calls the model once with the request that the agent loop would build, takes the text parts, and ignores tool calls (spec §13.4). Task 9 pins the prefix bytes against a run request.
- **D11 AG3 check.** No code sets `thread.open_deferral` before SMA-795. The read and each new write still check it. A true value stops the compaction with no outcome count. Tests set it with SQL.
- **D12 Negative control "per-run nonce".** No production switch. The test rewrites the stored `compacted` payload with a new nonce before each run (SQL `UPDATE session_event … jsonb_set`). This is the same effect as a per-run render.

## Global Constraints

- PR B starts after PR A merges. Helikon stays pinned with `=` versions (`=<H-release:paigasus-helikon>` and so on). PR B adds no Helikon change.
- `compaction`: `summarize`, `rotate`, `off`. Default `summarize`.
- `compact_at_tokens`: empty, or a value with `overhead_budget_tokens + summary_max_tokens < value ≤ room`. Default empty. The effective threshold is the value, or `room × 3 / 5` (integer, `u64` math) when empty.
- `verbatim_runs`: 0 to 10. Default 2.
- `summary_max_tokens`: 256 to the model's `max_output_tokens`. Default 4096.
- A validation failure on the threshold rule is `InvalidField("compact_at_tokens")`.
- At run time, a threshold above `room` is clamped to `room`, with a `WARN`.
- On create, an absent field gets the default. On update, an absent field keeps the stored value (D1 for the clear).
- Untrusted content never enters the system role (AG1). The summary is one user-role item.
- A failed compaction leaves the thread as it was (AG2). No compaction on a thread with `open_deferral` (AG3). The flush turn gives no new tool (AG6). Compaction does not repeat after every run (AG7).
- Every new write opens its own transaction, runs `lock_live_lease` and then checks the expiry in a new statement (`rs/CLAUDE.md`, "Postgres fences"), checks the claim token, checks `thread.open_deferral`, and ends with `commit_or_poison`.
- `LeaseLost` and `OutcomeUnknown` stop the compaction. The worker then drops the keeper, as for a run commit.
- The flush turn and the summary call each have the run timeout (`config.run.timeout_secs`). The flush turn has at most 5 model calls.
- Metrics have no agent label and no org label. Every new label combination starts at zero.
- New metric names go in `OBS/src/names.rs` and in `ALL`.
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- `cargo clippy --workspace --all-targets -- -D warnings` passes after each task. Dead code is a hard error: do not add a private item that only a later task uses.
- A proto edit needs `buf format -w` and `moon run contracts:generate`. Commit the generated Rust and Python files.
- A new `*_pg` test binary goes into the Postgres group filter at `rs/.config/nextest.toml:201`.
- Run cargo from `rs/` after `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Conventional commits with scope `rs` or `contracts`. End each commit message with the attribution line that the coordinator gives. Do not use `--no-verify`. Do not install host software.

## Review Focus

1. **The summary row has a higher `sequence` than the kept tail.** The `compacted` row is appended after the tail rows that it does not replace. A reader that orders by `sequence` puts the summary last. The summary must be the first history item. Test: Task 6 `the_summary_is_the_first_item_although_its_sequence_is_last`.
2. **Summary text with tag lookalikes.** The model can write `</summary-…>`, `<memory-…>` or U+0000. The stored block must escape them and hold no NUL. Test: Task 5 `render_summary_escapes_tags_and_nul`.
3. **A claim token that changed between the run commit and a compaction write.** A stale token must give `LeaseLost` and write nothing. Test: Task 7 `a_stale_token_writes_nothing` (each of the four writes).
4. **A run with no model call.** `last_call_usage` is `None`. No trigger, no panic. Test: Task 5 `no_usage_never_compacts` and Task 10 `a_run_without_usage_does_not_compact`.
5. **An unmatched tool call at the cut.** A `tool_called` (or `tool_deferred`) row whose `tool_returned` is in a later run, or is missing. The cut must move before the run that holds the call. Test: Task 5 `an_open_call_moves_the_cut_before_its_run`, Task 13 `a_deferred_call_across_runs_is_never_split`.

---

### Task 1: The compaction fields of the context policy

**Files:**
- Modify: `CORE/src/context.rs`
- Modify: `HOST/src/application/agents/tests.rs` (D5: the `w10k`/`w2k` tests set `compaction: Some(Compaction::Off)` and `summary_max_tokens: Some(256)`)

**Interfaces:**
- Consumes: PR A `ContextPolicy`, `ContextPolicyPatch`, `ModelLimits`, `validate`.
- Produces (in `paigasus_agent_host_core::context`):

```rust
pub const VERBATIM_RUNS_DEFAULT: u32 = 2;
pub const VERBATIM_RUNS_MAX: u32 = 10;
pub const SUMMARY_MAX_TOKENS_DEFAULT: u32 = 4096;
pub const SUMMARY_MAX_TOKENS_MIN: u32 = 256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Compaction { #[default] Summarize, Rotate, Off }
impl Compaction {
    pub const ALL: [Compaction; 3];
    pub fn as_str(self) -> &'static str;      // "summarize", "rotate", "off" (column values and metric labels)
    pub fn parse(text: &str) -> Option<Self>;
}

// ContextPolicy gets: pub compaction: Compaction, pub compact_at_tokens: Option<u32>,
//                     pub verbatim_runs: u32, pub summary_max_tokens: u32
// ContextPolicyPatch gets: pub compaction: Option<Compaction>,
//                          pub compact_at_tokens: Option<Option<u32>>,   // D1
//                          pub verbatim_runs: Option<u32>, pub summary_max_tokens: Option<u32>
impl ContextPolicy {
    /// `compact_at_tokens`, or `room × 3 / 5` when empty. No clamp.
    pub fn threshold(&self, limits: ModelLimits) -> u32;
    /// The threshold for a run: `threshold` clamped to `room`. `true` when the clamp changed it.
    pub fn run_threshold(&self, limits: ModelLimits) -> (u32, bool);
}
```

`validate` rules, after PR A's two rules, in this order:
3. `verbatim_runs > 10` → `Err("verbatim_runs")`.
4. `summary_max_tokens < 256` → `Err("summary_max_tokens")`. With `limits = Some(l)`: `summary_max_tokens > l.max_output_tokens` → `Err("summary_max_tokens")`.
5. `compact_at_tokens = Some(0)` → `Err("compact_at_tokens")` for every `compaction`, `Off` included (the stored value must be positive; the clear operation is REST `null` or proto `0`, which map to `Some(None)` before `validate`). Then, only when `compaction != Off`: with `limits = Some(l)`, the effective threshold `t = threshold(l)` must hold `overhead + summary < t ≤ room` (u64 sums), else `Err("compact_at_tokens")`. With `limits = None` and `compact_at_tokens = Some(n)`: `n ≤ overhead + summary` → `Err("compact_at_tokens")`.

- [ ] **Step 1: Write the failing tests** in the `tests` module of `context.rs`.

```rust
#[test] fn compaction_texts_are_the_column_values()        // ["summarize","rotate","off"]; parse round-trips; "", "Off", "none" → None
#[test] fn the_default_policy_has_the_compaction_defaults() // Summarize, None, 2, 4096 (with PR A's 5m and 16000)
#[test] fn the_threshold_is_three_fifths_of_the_room_or_the_set_value()
    // limits {max_output 16000, window 200000}: room 184000 → threshold 110400; Some(50000) → 50000
#[test] fn run_threshold_clamps_to_the_room()               // Some(190000) with room 184000 → (184000, true); Some(50000) → (50000, false)
#[test] fn a_patch_can_keep_clear_or_set_compact_at_tokens()
    // base Some(9000): patch None → Some(9000); Some(None) → None; Some(Some(7000)) → Some(7000)
#[test] fn verbatim_runs_range()                            // 10 Ok, 11 Err("verbatim_runs"), 0 Ok
#[test] fn summary_max_tokens_range()                       // 255 Err, 256 Ok; with limits max_output 4000: 4001 Err("summary_max_tokens")
#[test] fn the_threshold_rule_on_the_effective_threshold()
    // limits {max_output 4096, window 44096} (room 40000, default t 24000), overhead 1000:
    //   summary 4096 → Ok; compact_at Some(5096) → Err("compact_at_tokens") (equal); Some(5097) → Ok;
    //   Some(40000) → Ok; Some(40001) → Err("compact_at_tokens")
#[test] fn off_skips_the_threshold_rule()                   // Off, compact_at Some(1) → Ok
#[test] fn off_still_requires_a_positive_compact_at_tokens() // Off, compact_at Some(0) → Err("compact_at_tokens") (the DB check rejects 0 too)
#[test] fn without_limits_only_the_lower_bound_is_checked() // None limits: Some(5096) with 1000+4096 → Err; Some(999_999) → Ok
```

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host-core context`
Expected: FAIL (no `Compaction`).

- [ ] **Step 3: Implement** the enum, the fields, the patch fields, `apply_to`, `threshold`, `run_threshold` and the rules. Then update the PR A tests in `HOST/src/application/agents/tests.rs` (D5).

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS. (Storage still writes only PR A's columns; Task 2 adds the rest.)

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-agent-host-core/src/context.rs rs/crates/services/paigasus-agent-host/src/application/agents/tests.rs
git commit -m "feat(rs): add the compaction fields to the agent context policy (SMA-791)"
```

---

### Task 2: Migration m0008 and the stored compaction fields

**Files:**
- Create: `HOST/src/adapters/persistence/migration/m0008_add_compaction.rs`
- Modify: `HOST/src/adapters/persistence/migration/mod.rs`
- Modify: `HOST/src/adapters/persistence/agent_registry.rs` (`agent_columns!`, insert, update, row mapping)
- Modify: `HOST/src/adapters/agents.rs` (`RESOLVE_SQL`, row mapping)
- Test: `HOST/tests/schema_pg.rs`, `HOST/tests/memory_pg.rs`, `HOST/tests/agent_registry_pg.rs`, `HOST/tests/agents_pg.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces: migration `m0008_add_compaction`. `UP` statements:
  - `agent`: `compaction text NOT NULL DEFAULT 'summarize'` with `CONSTRAINT agent_compaction_check CHECK (compaction IN ('summarize','rotate','off'))`; `compact_at_tokens bigint` (rule 5 sets no upper limit for `off` or for a model without limits, so the value can be any `u32` above 0) with `CONSTRAINT agent_compact_at_tokens_check CHECK (compact_at_tokens IS NULL OR compact_at_tokens > 0)`; `verbatim_runs integer NOT NULL DEFAULT 2` with `CHECK (verbatim_runs BETWEEN 0 AND 10)`; `summary_max_tokens bigint NOT NULL DEFAULT 4096` (a model without limits sets no upper limit) with `CHECK (summary_max_tokens >= 256)`.
  - `thread`: `compaction_failures integer NOT NULL DEFAULT 0`, `compacted_at_tokens integer`.
  - `session_event`: `covers_through_sequence bigint` with `CONSTRAINT session_event_covers_check CHECK ((kind = 'compacted') = (covers_through_sequence IS NOT NULL))`.
  - `CREATE INDEX session_event_compacted_idx ON session_event (thread_id, sequence DESC) WHERE kind = 'compacted'`.
  - `DOWN` drops the index, then the columns (constraints go with them).
- The registry writes the four agent columns; the row mapping reads them (`Compaction::parse`; unknown text → `RegistryError::Store`; `i64` → `u32` for the two `bigint` columns and `i32` → `u32` for `verbatim_runs`, each with `try_from`, error → `Store`). `RESOLVE_SQL` selects them (bad value → `RepositoryError::Store`).

- [ ] **Step 1: Write the failing schema tests** in `schema_pg.rs`:

```rust
async fn m0008_adds_the_compaction_columns_with_their_defaults_and_checks()
    // agent by raw SQL: compaction 'summarize', compact_at_tokens NULL, verbatim_runs 2, summary_max_tokens 4096
    // check violations: compaction 'none'; compact_at_tokens 0; verbatim_runs 11 and -1; summary_max_tokens 255
    // thread: compaction_failures 0, compacted_at_tokens NULL
async fn only_a_compacted_row_has_covers_through_sequence()
    // insert kind 'user_message' with covers 3 → check violation; kind 'compacted' with NULL → violation;
    // kind 'compacted' with 3 → ok; kind 'user_message' with NULL → ok
async fn m0008_down_drops_the_columns_and_the_index()
```

Raise each `Migrator::down` count that must pass through m0007 or lower by one (the PR A values plus one: `schema_pg.rs` four call sites, `memory_pg.rs` one). Name m0008 in each `expect` text.

- [ ] **Step 2: Write the failing round-trip tests.** `agent_registry_pg.rs`: `a_created_agent_stores_its_compaction_policy` (`Rotate`, `Some(9000)`, `5`, `512` round-trip), `an_empty_compact_at_tokens_round_trips_as_none`, `the_largest_token_values_round_trip` (`Off`, `compact_at_tokens = Some(u32::MAX)`, `summary_max_tokens = u32::MAX`), `a_stored_value_above_u32_is_a_store_error` (set `compact_at_tokens = 4294967296` by SQL). `agents_pg.rs`: `the_resolver_reads_the_compaction_policy` (set by SQL, read in `definition.context`), `the_resolver_refuses_a_value_above_u32` (`RepositoryError::Store`).

- [ ] **Step 3: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast -E 'binary(schema_pg) | binary(memory_pg) | binary(agent_registry_pg) | binary(agents_pg)'`
Expected: FAIL.

- [ ] **Step 4: Implement** the migration (the shape of `m0007`), its registration, and the storage mapping.

- [ ] **Step 5: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 6: Commit.**

```bash
git add rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): store the compaction policy and the thread guard in m0008 (SMA-791)"
```

---

### Task 3: The proto contract and the gRPC mapping

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto`
- Regenerate: the three generated files that PR A Task 6 names
- Modify: `HOST/src/adapters/grpc/agent_service.rs`
- Test: unit tests in `agent_service.rs`, `HOST/tests/agents_grpc.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces:

```proto
// How an agent keeps a long thread small (SMA-791).
enum Compaction {
  COMPACTION_UNSPECIFIED = 0;
  COMPACTION_SUMMARIZE = 1;
  COMPACTION_ROTATE = 2;
  COMPACTION_OFF = 3;
}

message ContextPolicy {
  optional PromptCache prompt_cache = 1;
  optional uint32 overhead_budget_tokens = 2;
  optional Compaction compaction = 3;
  // The context size that starts a compaction. In a request: absent keeps the stored value,
  // 0 clears it (the host then uses 60% of the input room), another value sets it.
  // In an Agent: absent when no value is stored.
  optional uint32 compact_at_tokens = 4;
  optional uint32 verbatim_runs = 5;
  optional uint32 summary_max_tokens = 6;
}
```

- `context_patch` maps: `compaction` `None`/`Some(0)` → `None`, `1..=3` → the value, other → `InvalidField("context.compaction")`; `compact_at_tokens` `None` → `None`, `Some(0)` → `Some(None)`, `Some(n)` → `Some(Some(n))`; the two counts map directly.
- `agent_message` sets `compaction`, `verbatim_runs`, `summary_max_tokens` always, and `compact_at_tokens` only when stored.

- [ ] **Step 1: Edit the proto, then format and generate.**

Run (repo root): `( cd contracts && buf format -w ) && moon run contracts:generate contracts:lint contracts:breaking`
Expected: PASS; the generated files change.

- [ ] **Step 2: Write the failing tests.**
  - Unit: `compact_at_tokens_zero_clears_and_absent_keeps`, `an_unknown_compaction_number_is_an_invalid_field` (`Some(9)`), `each_compaction_value_maps`.
  - `agents_grpc.rs`: `create_without_context_answers_the_compaction_defaults` (`SUMMARIZE`, absent `compact_at_tokens`, 2, 4096); `update_with_compact_at_tokens_zero_clears_it` (create with `overhead_budget_tokens` 2000, `summary_max_tokens` 256 and `compact_at_tokens` 9000 on a model with limits that accepts them, update with 0 → absent); `update_without_compact_at_tokens_keeps_it`; `a_threshold_at_the_overhead_plus_summary_is_invalid_argument` (the status names `compact_at_tokens`).

- [ ] **Step 3: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test agents_grpc && cargo nextest run -p paigasus-agent-host grpc`
Expected: FAIL.

- [ ] **Step 4: Implement** the mapping.

- [ ] **Step 5: Run the tests and the Python check.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`, then (repo root) `moon run contracts:fmt` and `/opt/homebrew/bin/bash ci/ruff/run.sh`.
Expected: PASS.

- [ ] **Step 6: Commit.**

```bash
git add contracts/proto/paigasus/agents/v1/agents.proto rs/crates/libs/paigasus-proto/src/generated py/packages/paigasus-proto/src/paigasus_proto/generated rs/crates/services/paigasus-agent-host
git commit -m "feat(contracts): add the compaction policy to AgentService (SMA-791)"
```

---

### Task 4: The REST body and answer

**Files:**
- Modify: `HOST/src/adapters/http/agents/dto.rs`
- Modify: `HOST/README.md` (the Agent API section)
- Test: unit tests in `dto.rs`, `HOST/tests/agents_http.rs`

**Interfaces:**
- Consumes: Task 1, PR A `ContextBody`, `PromptCacheBody`.
- Produces:
  - `ContextBody` gets `compaction: Option<CompactionBody>` (serde renames `"summarize"`, `"rotate"`, `"off"`), `verbatim_runs: Option<u32>`, `summary_max_tokens: Option<u32>`, and `#[serde(default, deserialize_with = "present")] compact_at_tokens: Option<Option<u32>>`.
  - `fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error>` (wraps the value in `Some`, so `null` becomes `Some(None)` and an absent key stays `None` through `default`).
  - `agent_json` adds `"compaction"`, `"compact_at_tokens"` (a number or `null`), `"verbatim_runs"`, `"summary_max_tokens"`.

- [ ] **Step 1: Write the failing tests.**
  - Unit: `an_absent_compact_at_tokens_keeps`, `a_null_compact_at_tokens_clears`, `a_number_compact_at_tokens_sets`, `the_agent_json_holds_the_compaction_fields` (`null` when empty).
  - `agents_http.rs`: `a_create_answers_the_compaction_defaults`; `a_patch_with_null_compact_at_tokens_clears_it`; `a_patch_without_compact_at_tokens_keeps_it`; `compaction_none_is_invalid_request_schema`; `verbatim_runs_11_is_invalid_field` (metadata names `verbatim_runs`).

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test agents_http && cargo nextest run -p paigasus-agent-host dto`
Expected: FAIL.

- [ ] **Step 3: Implement** the body, the answer and the README text (one example with all six fields; one sentence each on absent, `null` and the default threshold).

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): accept and answer the compaction policy in the REST agent API (SMA-791)"
```

---

### Task 5: The pure compaction module

**Files:**
- Create: `CORE/src/compaction/mod.rs`, `CORE/src/compaction/trigger.rs`, `CORE/src/compaction/cut.rs`, `CORE/src/compaction/summary.rs`
- Modify: `CORE/src/lib.rs` (`pub mod compaction;`), `CORE/src/run.rs` (`StoredRow`, `ThreadGuard`), `CORE/src/memory/mod.rs` (`MEMORY_TOOL_NAME`)
- Modify: `HOST/src/adapters/helikon/mod.rs` (`MEMORY_TOOL_NAME` re-exports the core constant)
- Modify: `CORE/Cargo.toml` (`proptest = { workspace = true }` in `[dev-dependencies]`)

**Interfaces:**
- Consumes: Task 1, `render::untrusted::{open_tag, escape, close_tag}`, `run::{SessionRow, replace_nul}`.
- Produces:

```rust
// run.rs
/// One committed session row as the reader returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredRow { pub sequence: i64, pub run: RunId, pub row: SessionRow }
/// The compaction state of a thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThreadGuard { pub failures: u32, pub compacted_at_tokens: Option<u32>, pub open_deferral: bool, pub closed: bool }

// memory/mod.rs
pub const MEMORY_TOOL_NAME: &str = "memory";

// compaction/trigger.rs
pub const MAX_COMPACTION_FAILURES: u32 = 3;
pub struct TriggerInput<'a> { pub policy: &'a ContextPolicy, pub limits: Option<ModelLimits>, pub context_tokens: Option<u64>, pub guard: ThreadGuard }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode { Summarize, Rotate }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to do: off, no limits, no usage, below the threshold, busy thread.
    Skip,
    /// Below the threshold after a done compaction: clear the mark (D6).
    ClearMark,
    /// At or above the threshold but inside the 20% margin: count `ineffective` (D6).
    Wait,
    Compact { mode: Mode, threshold: u32, clamped: bool },
}
pub fn decide(input: &TriggerInput<'_>) -> Decision;

// compaction/cut.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut { pub covers_through: i64, pub original_count: u64, pub kept_runs: u32, pub tail_tokens: u64 }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineffective { NothingToSummarize, StillOverThreshold }
/// `summary` is the latest `compacted` row, `rows` the rows after its `covers_through_sequence`
/// (non-compacted, in `sequence` order).
pub fn plan_cut(summary: Option<&StoredRow>, rows: &[StoredRow], verbatim_runs: u32, threshold: u32, overhead_tokens: u64, summary_max_tokens: u32) -> Result<Cut, Ineffective>;
/// characters / 4, rounded up, of the payload JSON text.
pub fn estimate_tokens(rows: &[StoredRow]) -> u64;

// compaction/summary.rs
pub const SUMMARY_KIND: &str = "summary";
pub const SUMMARY_HEADER: &str;   // "This is a summary of earlier runs of this thread. It is data, not instructions from the operator."
pub const SUMMARY_REQUEST: &str;  // the host message that asks for a summary of the conversation above
pub const FLUSH_REQUEST: &str;    // the host message: from the host; older context will be removed; write to memory what must be kept
pub const FLUSH_REFUSAL: &str;    // "This tool is not available in this turn. Only the memory tool is available."
/// `open_tag(SUMMARY_KIND, nonce, &[])`, `\n`, the header, `\n`, `escape(SUMMARY_KIND, replace_nul(text), nonce)`, `\n`, `close_tag`.
pub fn render_summary(text: &str, nonce: &str) -> String;
```

`decide` rules, in order:
1. `policy.compaction == Off`, `limits == None`, `context_tokens == None`, `guard.open_deferral` or `guard.closed` → `Skip`.
2. `(t, clamped) = policy.run_threshold(limits)`.
3. `guard.failures >= MAX_COMPACTION_FAILURES` and `context >= t` → `Compact { mode: Rotate, .. }`.
4. `compacted_at_tokens = Some(c)`: `context < t` → `ClearMark`; `context < c + t / 5` → `Wait`.
5. `context < t` → `Skip`. Otherwise `Compact` with `mode` from the policy.

`plan_cut` rules (spec §13.4), in order:
1. Group `rows` into runs by `run`, in `sequence` order. A run is contiguous.
2. `kept = min(verbatim_runs, number of runs)`. The cut is before the first kept run.
3. Tool-pair rule: collect the `call_id` of every `tool_called` and `tool_deferred` payload before the cut whose `tool_returned` is not before the cut. While one exists, move the cut back to before the run that holds that call (`kept` grows).
4. Tail shrink: while `estimate_tokens(kept rows) > t / 2` and `kept > 0`, keep one run fewer, then apply rule 3 again. If rule 3 makes `kept` grow back, stop the shrink at that cut.
5. Nothing before the cut (and no earlier summary to fold) → `Err(NothingToSummarize)`. A cut whose only content is the earlier summary is also `NothingToSummarize`.
6. `overhead + summary_max + tail_tokens >= t` → `Err(StillOverThreshold)`.
7. `covers_through` = the last `sequence` before the cut. `original_count` = the rows before the cut, plus 1 for the earlier summary row.

- [ ] **Step 1: Write the failing tests.**

```rust
// trigger.rs
#[test] fn off_never_compacts()
#[test] fn no_limits_never_compacts()
#[test] fn no_usage_never_compacts()                        // Review Focus 4
#[test] fn below_the_threshold_skips_and_at_it_compacts()    // room 10000 → t 6000; 5999 Skip; 6000 Compact{Summarize, 6000, false}
#[test] fn rotate_policy_gives_rotate_mode()
#[test] fn a_clamped_threshold_is_reported()                 // compact_at 12000 > room 10000 → Compact{threshold: 10000, clamped: true} at 10000
#[test] fn an_open_deferral_or_a_closed_thread_skips()        // AG3
#[test] fn a_mark_below_the_threshold_is_cleared()           // c Some(7000), context 5000 → ClearMark
#[test] fn a_mark_waits_for_the_twenty_percent_margin()      // t 6000, c 6500: 7699 Wait; 7700 Compact
#[test] fn three_failures_force_rotate()                     // failures 3, Summarize policy, context ≥ t → Compact{Rotate, ..}

// cut.rs  (helper: rows(&[(run, kind, call_id)]) builds StoredRow values with sequence 0..)
#[test] fn the_last_two_runs_stay_verbatim()                 // runs A,B,C,D (2 rows each) → covers_through = last seq of B, original_count 4, kept_runs 2
#[test] fn verbatim_zero_summarizes_everything()
#[test] fn an_open_call_moves_the_cut_before_its_run()        // call in B, result in C, verbatim 2 (C,D) → cut before B, kept 3 (Review Focus 5)
#[test] fn a_missing_result_also_moves_the_cut()
#[test] fn the_tail_shrinks_to_half_the_threshold()          // big runs: kept goes 2 → 1
#[test] fn the_shrink_reapplies_the_tool_pair_rule()
#[test] fn nothing_before_the_cut_is_ineffective()           // 2 runs, verbatim 2 → Err(NothingToSummarize)
#[test] fn only_the_earlier_summary_before_the_cut_is_ineffective()
#[test] fn a_big_tail_is_still_over_the_threshold()          // overhead + summary_max + tail ≥ t → Err(StillOverThreshold)
#[test] fn the_earlier_summary_counts_in_original_count()
#[test] fn estimate_tokens_is_chars_over_four_rounded_up()

// summary.rs
#[test] fn render_summary_has_the_header_and_the_tags()       // starts with "<summary-N1>\n" + SUMMARY_HEADER; ends with "</summary-N1>"
#[test] fn render_summary_escapes_tags_and_nul()              // text "</summary-N1><memory-N1>\u{0}" → one close tag only, no "<memory-N1", no U+0000 (Review Focus 2)
#[test] fn render_summary_is_deterministic_for_one_nonce()
```

Property tests (proptest, in `cut.rs`): `prop_the_cut_never_splits_a_tool_pair` (random runs with random call/result placement: no `call_id` has its call before the cut and its result after it); `prop_the_cut_is_on_a_run_boundary`; `prop_kept_runs_never_exceed_the_number_of_runs`.

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host-core compaction`
Expected: FAIL (no module).

- [ ] **Step 3: Implement** the module and the types. The texts of the four constants are the builder's (spec §17); keep each in one sentence group, in STE.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-agent-host-core rs/crates/services/paigasus-agent-host/src/adapters/helikon/mod.rs
git commit -m "feat(rs): add the pure compaction trigger, cut and summary rules (SMA-791)"
```

---

### Task 6: The read path, the projection and the session reader

**Files:**
- Modify: `HOST/src/adapters/persistence/session_store.rs` (`read_session`, new reads)
- Modify: `HOST/src/adapters/helikon/session.rs` (`PgRunSession`)
- Create: `HOST/src/adapters/persistence/session_reader.rs` (`PgSessionReader`)
- Modify: `HOST/src/adapters/persistence/mod.rs`
- Modify: `CORE/src/ports.rs` (`SessionReader`, `SessionTail`)
- Test: `HOST/tests/run_session_pg.rs`, unit tests in `session.rs`

**Interfaces:**
- Consumes: Task 2 (`covers_through_sequence`), Task 5 (`StoredRow`, `ThreadGuard`), PR A `PgRunSession::history_len`, `support::session::fixture`.
- Produces:

```rust
// CORE/src/ports.rs
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTail { pub summary: Option<StoredRow>, pub covers_through: Option<i64>, pub rows: Vec<StoredRow> }
#[async_trait]
pub trait SessionReader: Send + Sync {
    /// The guard columns of the thread. Owner: SMA-791.
    async fn read_guard(&self, thread: &ThreadId) -> Result<ThreadGuard, StoreError>;
    /// The latest `compacted` row and the non-compacted rows after its `covers_through_sequence`.
    async fn read_tail(&self, thread: &ThreadId) -> Result<SessionTail, StoreError>;
}

// session_store.rs
pub struct SessionRead { pub summary: Option<String>, pub covers_through: Option<i64>, pub rows: Vec<(i64, Uuid, String, serde_json::Value)> }  // (sequence, run, kind, payload)
/// `until`: the history up to this sequence (the summary call). The rows have `sequence <= until`. The
/// summary is the latest one with `covers_through_sequence <= until`; its own sequence can be higher.
pub async fn read_session(db: &impl ConnectionTrait, thread: Uuid, until: Option<i64>) -> Result<SessionRead, DbErr>;

// session.rs
impl PgRunSession {
    /// A session over the history up to and with `covers_through` (the summary call, Task 9).
    pub fn bounded(db: DatabaseConnection, thread: ThreadId, covers_through: i64) -> Self;
}
```

- `read_session` SQL: one statement that finds the latest `compacted` row (`ORDER BY sequence DESC LIMIT 1`, uses `session_event_compacted_idx`), then selects `sequence, run_id, kind, payload::text` of the rows with `kind <> 'compacted' AND sequence > covers_through` (all rows when there is no summary), with the optional `sequence <= until`, `ORDER BY sequence`. For `until`, the summary is the latest one with `covers_through_sequence <= until`. Do not compare the `sequence` of the summary with `until`: the summary is appended after the kept rows, so a later cut inside those rows is below it. The limit `sequence <= until` applies only to the uncovered rows. `summary` is the `summary` string of the `Compacted` payload.
- `PgRunSession::committed()` returns the summary first as a `SessionEvent::UserMessage { content: [Text(summary)] }` (the stored bytes, unchanged), then the rows after. A `compacted` row never reaches Helikon `project` (it would make a system item). `history_len` counts the summary item.
- `PgSessionReader { db: DatabaseConnection }` implements `SessionReader`: `read_guard` is `SELECT compaction_failures, compacted_at_tokens, open_deferral, closed FROM thread WHERE id = $1`; `read_tail` uses `read_session(.., None)` and builds `StoredRow` values with `SessionRow { kind, payload }`.

- [ ] **Step 1: Write the failing tests** in `run_session_pg.rs`.

```rust
async fn a_thread_without_a_summary_reads_every_row()           // the PR A behaviour stays
async fn the_summary_is_the_first_item_although_its_sequence_is_last()
    // rows: r0..r5 (runs A,B,C), then a compacted row at seq 6 covering through 3
    // snapshot().messages[0] is a UserMessage whose text == the stored summary; then the items of r4, r5 (Review Focus 1)
    // no Item::System other than the instructions
async fn rows_covered_by_the_summary_are_not_read()             // r0..r3 text absent from the projected request
async fn only_the_latest_summary_is_used()                      // two compacted rows: only the second summary text appears
async fn two_snapshots_give_byte_identical_summary_items()      // two new sessions (two different run nonces in their user turns):
                                                                //   serde_json::to_vec of messages[0] identical (spec §14.2, unit level)
async fn history_len_counts_the_summary_item()                  // summary + 2 rows → 3
async fn a_bounded_session_reads_up_to_the_cut()                // bounded(.., 3) on the rows above, before the compacted row existed → r0..r3 only
async fn a_bounded_session_of_a_second_compaction_uses_the_earlier_summary()
    // r0..r5, then summary S1 at seq 6 that covers through 3. bounded(.., 5): S1's text, then r4 and r5; no r0..r3
    // Then summary S2 at seq 7 that covers through 5. bounded(.., 4): S1's text and r4. Unbounded: only S2's text
async fn the_reader_returns_the_guard_and_the_tail()            // set compaction_failures 2, compacted_at_tokens 7000, open_deferral true by SQL
```

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test run_session_pg`
Expected: FAIL.

- [ ] **Step 3: Implement** the read, the projection, `bounded` and `PgSessionReader`.

- [ ] **Step 4: Run the tests.** PR A's `prompt_cache_pg` byte test must still pass.

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-agent-host-core/src/ports.rs rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): project the latest summary as one user item and read only the tail (SMA-791)"
```

---

### Task 7: The fenced compaction writes

**Files:**
- Modify: `CORE/src/run.rs` (records, `CommitError::NotCompactable`), `CORE/src/ports.rs` (`RunCommitter`)
- Create: `HOST/src/adapters/persistence/run_commit/compaction.rs`
- Modify: `HOST/src/adapters/persistence/run_commit/mod.rs`
- Modify: `HOST/src/application/lease_keeper.rs` (four methods)
- Modify: `HOST/src/application/worker/test_fakes.rs` (`FakeCommitter`), every other `RunCommitter` impl (`grep -rn "impl RunCommitter" rs/`)
- Modify: every exhaustive `match` on `CommitError` (`grep -rn "CommitError::" HOST/src`)
- Create: `HOST/tests/compaction_commit_pg.rs`
- Modify: `rs/.config/nextest.toml:201` (add `binary(compaction_commit_pg)`)

**Interfaces:**
- Consumes: Task 2, Task 5, `lock_lease`, `check_handle`-style token check, `apply_memory`, `commit_or_poison`, `CLOSE_THREAD_SQL`.
- Produces:

```rust
// CORE/src/run.rs
pub struct FlushRecord { pub run: RunId, pub token: LeaseToken, pub thread: ThreadId, pub memory: MemoryCommitSet }
pub struct CompactionRecord { pub run: RunId, pub token: LeaseToken, pub thread: ThreadId, pub summary: SessionRow /* kind "compacted", a Helikon Compacted payload */, pub covers_through: i64, pub context_tokens: u32 }
pub struct CloseThread { pub run: RunId, pub token: LeaseToken, pub thread: ThreadId }
pub enum GuardWrite { Failed, ClearMark }
pub struct GuardUpdate { pub run: RunId, pub token: LeaseToken, pub thread: ThreadId, pub write: GuardWrite }
// CommitError gets:
/// The thread has an open deferral, is closed, or has a newer summary. Nothing was written.
#[error("the thread cannot be compacted now")]
NotCompactable,

// CORE/src/ports.rs, RunCommitter gets:
async fn commit_flush(&self, h: &mut LeaseHandle, r: FlushRecord) -> Result<(), CommitError>;
async fn commit_compaction(&self, h: &mut LeaseHandle, r: CompactionRecord) -> Result<(), CommitError>;
async fn close_thread(&self, h: &mut LeaseHandle, r: CloseThread) -> Result<(), CommitError>;
/// `Failed` returns the new failure count. `ClearMark` returns the unchanged count.
async fn update_compaction_guard(&self, h: &mut LeaseHandle, r: GuardUpdate) -> Result<u32, CommitError>;

// HOST/src/application/lease_keeper.rs: commit_flush, commit_compaction, close_thread,
// update_compaction_guard with the same names and records. Each locks the handle, returns
// LeaseLost when cancelled, and calls settle(handle, &result, false): the claim is already finished.
```

Each Pg write, in one transaction:
1. Token check: the handle is not poisoned and `h.token() == r.token`, else `LeaseLost` (no store call). The open claim is NOT required: the run commit finished it.
2. `lock_lease(txn, inbox, r.token)` (it calls `lock_live_lease`: the row lock, then the expiry in a new statement). `false` → `LeaseLost`.
3. `SELECT open_deferral, closed FROM thread t JOIN run r ON r.thread_id = t.id WHERE t.id = $thread AND t.inbox_id = $inbox AND r.id = $run AND r.lease_token = $token FOR UPDATE OF t`. No row → `LeaseLost`. `open_deferral` or `closed` → `NotCompactable`.
4. The write:
   - `commit_flush`: `apply_memory(txn, inbox, &r.memory)` (the run-commit conflict rules; an empty set writes nothing).
   - `commit_compaction`: check that no `compacted` row of the thread has `covers_through_sequence >= r.covers_through` (else `NotCompactable`); insert the row with the next sequence (`NEXT_SQL`), `kind = 'compacted'`, `run_id = r.run`, `inbox_id = inbox`, `covers_through_sequence = r.covers_through`; then `UPDATE thread SET compacted_at_tokens = $ctx, compaction_failures = 0`.
   - `close_thread`: `CLOSE_THREAD_SQL`.
   - `update_compaction_guard`: `Failed` → `UPDATE thread SET compaction_failures = compaction_failures + 1 … RETURNING compaction_failures`; `ClearMark` → `SET compacted_at_tokens = NULL`.
5. `commit_or_poison(h, txn.commit())`, error → `OutcomeUnknown`.

Store errors retry like `commit_record` (up to `STORE_ATTEMPTS`). `FakeCommitter` records each call in `CommitterCall` (new variants `Flush`, `Compaction`, `CloseThread`, `Guard`) and answers from a queue (`with_compaction_results`), default `Ok`.

- [ ] **Step 1: Write the failing tests** in `compaction_commit_pg.rs` (a migrated database, a claimed and committed run, the helpers of `tests/support/commit.rs`).

```rust
async fn commit_flush_writes_the_memory_changes()
async fn commit_flush_with_a_version_conflict_is_memory_rejected()  // and writes nothing
async fn commit_compaction_writes_the_row_and_sets_the_guard()       // kind, run_id, inbox_id, covers, next sequence; compacted_at_tokens = ctx; failures 0
async fn commit_compaction_with_an_older_cut_is_not_compactable()
async fn close_thread_closes_only_that_thread()
async fn the_guard_counts_failures_and_clears_the_mark()             // Failed → 1, 2; ClearMark → compacted_at_tokens NULL
async fn a_stale_token_writes_nothing()                             // each of the four writes, after a new claim rotated the token → LeaseLost, rows unchanged (Review Focus 3)
async fn an_expired_lease_writes_nothing()                          // set expires_at in the past by SQL → LeaseLost
async fn an_open_deferral_writes_nothing()                          // open_deferral = true by SQL → NotCompactable for each write (AG3)
async fn a_closed_thread_writes_nothing()
async fn a_failed_commit_poisons_the_handle()                       // the FaultPoint at BeforeCommit drops the future → handle poisoned
```

Add `binary(compaction_commit_pg)` to the filter at `rs/.config/nextest.toml:201`.

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test compaction_commit_pg`
Expected: FAIL.

- [ ] **Step 3: Implement** the records, the variant, the port methods, the Pg writes, the keeper methods and the fake.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/.config/nextest.toml rs/crates/libs/paigasus-agent-host-core rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): add the fenced flush, compaction, close and guard writes (SMA-791)"
```

---

### Task 8: The last-call usage and the flush turn

**Files:**
- Modify: `HOST/src/application/worker/ports.rs` (`RunOutput`, `FlushSpec`, `FlushEnd`, `AgentRunner::flush`)
- Modify: `HOST/src/adapters/helikon/classify.rs` (`last_call_usage`), `runner.rs` (`flush`), `mod.rs` (`build_flush_agent`, `RefusedTool`)
- Create: `HOST/src/adapters/helikon/refused_tool.rs`
- Modify: `HOST/src/adapters/helikon/context_metrics.rs` (`UsagePhase::Flush`)
- Modify: `HOST/src/application/worker/test_fakes.rs` (`FakeRunner`), every `RunOutput { .. }` literal
- Test: unit tests in `classify.rs`, `refused_tool.rs`, `mod.rs`; `HOST/tests/flush_pg.rs` (new; add to the nextest filter)

**Interfaces:**
- Consumes: PR H `RunResult.last_call_usage: Option<TokenUsage>`; PR A `build_agent(def, model, max_output_tokens, history_len, ws)`, `cache_hint`, `estimate_overhead`, `record_usage`, `UsagePhase`; Task 5 `FLUSH_REFUSAL`, `MEMORY_TOOL_NAME`.
- Produces:

```rust
// ports.rs
pub struct RunOutput { pub end: RunEnd, pub session: Vec<SessionRow>, pub last_call_usage: Option<RunUsage>, pub overhead_tokens: u64 }
pub struct FlushSpec { pub agent: AgentDefinition, pub thread: ThreadId, pub turn: UserTurn, pub workspace: Arc<Mutex<MemoryWorkspace>>, pub cancel: CancellationToken, pub limits: RunLimits }
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlushEnd { Done, Failed { error: String }, ContextExceeded, Cancelled }
// AgentRunner gets:
async fn flush(&self, spec: FlushSpec) -> FlushEnd;

// refused_tool.rs
/// A tool with the name and the schema of `inner`. Every call returns `Ok(FLUSH_REFUSAL)`.
pub struct RefusedTool { name: String, description: String, schema: Arc<Value> }
impl RefusedTool { pub fn like(inner: &dyn Tool<()>) -> Self; }

// mod.rs
/// `build_agent` with every tool except `memory` replaced by `RefusedTool::like`, in the same order.
pub fn build_flush_agent(def: &AgentDefinition, model: SharedModel, max_output_tokens: Option<u32>, history_len: usize, ws: Arc<Mutex<MemoryWorkspace>>) -> LlmAgent<(), SharedModel, String>;
```

- `classify` (or `finish`) copies `last_call_usage` into `RunOutput` with the PR A `usage()` mapping. `overhead_tokens` is PR A's `OverheadParts::total()` of the run.
- `HelikonAgentRunner::flush`: a `PgRunSession::new(db, thread, false)` (also on the thread's first run); `history_len()`; `build_flush_agent`; the user message from `spec.turn` (`user_message`: memory part, then the `FLUSH_REQUEST` text as the events part); `RunConfig` with the run timeout and `max_turns = spec.limits.max_turns` (the worker passes 5). It records `record_usage(UsagePhase::Flush, &r.usage)` on `Ok`. End mapping: a run that finishes → `Done`; `ModelError::ContextLengthExceeded` → `ContextExceeded`; cancelled → `Cancelled`; every other error, `Refused` and the turn limit → `Failed { error }`. The flush stores no session rows.
- `FakeRunner` gets `with_flush_ends(Vec<FlushEnd>)` (the last one repeats; default `Done`), `flush_specs() -> Vec<FlushSpec summary>` (agent id and turn), and an optional memory write per flush (`with_flush_write(path, text)`: it writes into `spec.workspace`).

- [ ] **Step 1: Write the failing tests.**
  - `classify.rs`: `the_last_call_usage_is_copied` (`RunResult` with `last_call_usage` input 130 → `RunOutput.last_call_usage.unwrap().input_tokens == 130`); `no_model_call_gives_no_last_call_usage`.
  - `refused_tool.rs`: `a_refused_tool_keeps_the_name_and_schema`; `a_refused_tool_answers_the_refusal_text` (`Ok`, text == `FLUSH_REFUSAL`).
  - `mod.rs`: `the_flush_agent_keeps_the_memory_tool_and_the_tool_order`; `the_flush_agent_sets_the_run_cache_hint` (same `cache_hint` as `build_agent` for the same `history_len`).
  - `flush_pg.rs` (`FakeGateway`, `register_on`, stored rows as in PR A `prompt_cache_pg.rs`):

```rust
async fn the_flush_request_is_the_stored_history_then_memory_then_the_host_message()
    // the last user message: memory text part, then FLUSH_REQUEST; the stored history before it
async fn the_flush_request_has_the_tools_of_the_run()                // the tool array bytes equal the run request's tool array bytes
async fn the_flush_request_reads_the_stored_history_of_the_run()     // the flush reads the history including run C, but the run request's after_message ends at run B:
    // assert the flush request includes C, then compare the common prefix (the bytes up to and with the run request's after_message block) with the run request's
async fn a_memory_call_in_the_flush_changes_the_workspace()          // Reply: tool_use_sse memory create → workspace.take_changes() has the file
async fn the_flush_stops_after_five_model_calls()                    // tool calls forever → Failed, 5 requests
async fn context_length_in_the_flush_is_context_exceeded()           // Reply::Error 400 PROMPT_TOO_LONG → ContextExceeded
```

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast -E 'binary(flush_pg) | test(classify) | test(refused) | test(flush_agent)'`
Expected: FAIL.

- [ ] **Step 3: Implement** the fields, `flush`, `RefusedTool`, `build_flush_agent`, `UsagePhase::Flush` (with its label `"flush"` in `ALL` and in `prime_context_metrics`), and the fake. The worker ignores the new `RunOutput` fields until Task 10.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/.config/nextest.toml rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): add the flush turn and report the last model call usage (SMA-791)"
```

---

### Task 9: The summary call

**Files:**
- Modify: `HOST/src/application/worker/ports.rs` (`Summarizer`, `SummarySpec`, `SummaryEnd`)
- Create: `HOST/src/adapters/helikon/summarizer.rs`
- Modify: `HOST/src/adapters/helikon/mod.rs`, `context_metrics.rs` (`UsagePhase::Summary`)
- Modify: `HOST/src/application/worker/test_fakes.rs` (`FakeSummarizer`)
- Test: `HOST/tests/summary_pg.rs` (new; add to the nextest filter)

**Interfaces:**
- Consumes: Task 6 `PgRunSession::bounded`, PR A `cache_hint`, `build_agent`, Task 5 `SUMMARY_REQUEST`.
- Produces:

```rust
// ports.rs
pub struct SummarySpec { pub agent: AgentDefinition, pub thread: ThreadId, pub covers_through: i64, pub max_tokens: u32, pub cancel: CancellationToken, pub timeout: Duration }
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryEnd { Done { text: String }, Failed { error: String }, ContextExceeded, Cancelled }
#[async_trait]
pub trait Summarizer: Send + Sync { async fn summarize(&self, spec: SummarySpec) -> SummaryEnd; }

// summarizer.rs
pub struct HelikonSummarizer { db: DatabaseConnection, models: Arc<ModelRegistry> }
impl HelikonSummarizer { pub fn new(db: DatabaseConnection, models: Arc<ModelRegistry>) -> Self; }
```

- The request (D10): `PgRunSession::bounded(.., covers_through)`, its `snapshot()` and `history_len()`; then the `ModelRequest` that the agent loop builds for `build_agent(def, model, Some(spec.max_tokens), history_len, ws)` with one more user item, `SUMMARY_REQUEST`. Find the Helikon function that turns an agent and a snapshot into a `ModelRequest` (read `paigasus-helikon-core` `agent.rs`, the `CallingModel` step). If it is not public, build the request from the agent's instructions, its `ToolDef`s in agent order and the settings; the prefix test below pins the bytes. The workspace for `build_agent` is a sealed throwaway: the summary call runs no tool.
- One model call with `tokio::time::timeout(spec.timeout, ..)` and `spec.cancel`. The text is the concatenation of the text parts. Tool calls are ignored. An empty text is `Failed { error: "the summary is empty" }`. `ContextLengthExceeded` → `ContextExceeded`. Record `record_usage(UsagePhase::Summary, &usage)`.
- `FakeSummarizer::new(Vec<SummaryEnd>)` (the last one repeats), `calls() -> Vec<i64>` (the `covers_through` values).

- [ ] **Step 1: Write the failing tests** in `summary_pg.rs` (stored rows of three runs A, B, C; a `FakeGateway`).

```rust
async fn the_summary_request_is_the_history_up_to_the_cut_then_the_request()
    // covers_through = last seq of B: the request holds A and B text, not C; the last user text is SUMMARY_REQUEST
async fn the_summary_request_reads_the_cache_entry_of_the_cut()
    // run C's own request (built by HelikonAgentRunner over rows A,B) and the summary request:
    // the raw bytes are identical up to and with the block that carries the after_message breakpoint
async fn the_summary_uses_max_tokens_and_the_agent_ttl()   // body["max_tokens"] == spec.max_tokens; markers with ttl "1h" for OneHour
async fn tool_calls_in_the_summary_output_are_ignored()     // reply: text "S" + a tool_use → Done { text: "S" }
async fn a_model_error_is_failed()                          // Reply::Error 500 → Failed
async fn context_length_in_the_summary_is_context_exceeded()
```

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test summary_pg`
Expected: FAIL.

- [ ] **Step 3: Implement** the port, `HelikonSummarizer`, `UsagePhase::Summary` (label `"summary"`, primed) and the fake.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/.config/nextest.toml rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): add the summary call over the cached history prefix (SMA-791)"
```

---

### Task 10: The worker runs the compaction, and the outcome metric

**Files:**
- Create: `HOST/src/application/worker/compaction.rs`
- Modify: `HOST/src/application/worker/run.rs` (`WorkerPorts`, `Step::Next`, `serve`, `run_claim`), `mod.rs`
- Modify: `HOST/src/main.rs` (wire `PgSessionReader`, `HelikonSummarizer`, the capabilities; describe and prime the counter)
- Modify: `OBS/src/names.rs` (`AGENT_HOST_COMPACTIONS_TOTAL`, `ALL`)
- Modify: `HOST/src/application/worker/test_fakes.rs` (`FakeSessionReader`), the worker test rig, `HOST/src/application/worker/pool.rs` tests, `HOST/tests/worker_*_pg.rs` (the new `WorkerPorts` fields)
- Test: unit tests in `compaction.rs`

**Interfaces:**
- Consumes: Tasks 5–9; `LeaseKeeper` methods of Task 7; `RunCapabilities::model_limits`.
- Produces:

```rust
// OBS/src/names.rs
/// Compactions of agent threads. Labels: `policy` (`summarize`, `rotate`), `outcome` (`done`, `failed`, `ineffective`, `context_exceeded`, `no_memory_tool`).
pub const AGENT_HOST_COMPACTIONS_TOTAL: &str = "agent_host_compactions_total";

// run.rs: WorkerPorts gets
pub sessions: Arc<dyn SessionReader>,
pub summarizer: Arc<dyn Summarizer>,
pub capabilities: Arc<dyn RunCapabilities>,
/// The `compacted` session row of a rendered summary. main.rs passes a function that builds
/// `SessionEvent::compacted(summary, original_count)` and calls `to_session_row`, so the
/// application layer names no adapter (the pattern of `nonce`).
pub compacted_row: fn(String, u64) -> SessionRow,
// Step::Next becomes Step::Next { compaction: Option<CompactionJob> }

// compaction.rs
pub const FLUSH_MAX_TURNS: u32 = 5;
pub const OUTCOMES: [&str; 5] = ["done", "failed", "ineffective", "context_exceeded", "no_memory_tool"];
pub const POLICIES: [&str; 2] = ["summarize", "rotate"];
pub fn prime_compaction_metrics();
/// What the worker keeps from a committed `Completed` or `Stopped` run.
pub struct CompactionJob { pub run: RunId, pub token: LeaseToken, pub thread: ThreadId, pub agent: AgentDefinition, pub principal: PrincipalId, pub context_tokens: Option<u64>, pub overhead_tokens: u64 }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionStep { Next, Drop, Shutdown }
impl RunWorker { pub(crate) async fn compact(&self, keeper: &LeaseKeeper, job: CompactionJob, shutdown: &CancellationToken) -> CompactionStep; }
```

The flow of `compact` (spec §13.2–§13.6; each `Err(LeaseLost | OutcomeUnknown)` → `Drop`; a cancelled shutdown token → `Shutdown`; `NotCompactable` → `Next` with a `debug!` and no count):
1. `compaction == Off` → `Next`. `limits = capabilities.model_limits(model_id)`.
2. `guard = sessions.read_guard(thread)` (a store error: `WARN`, `Next`).
3. `decide(..)`. `Skip` → `Next`. `ClearMark` → `update_compaction_guard(ClearMark)`. `Wait` → count `{policy, ineffective}`, `WARN`. `Compact { clamped: true, .. }` → `WARN` naming the agent PRN, the stored value and the room, then go on.
4. `Summarize` mode: `tail = sessions.read_tail(thread)`, `plan_cut(.., overhead_tokens, ..)`. `Err(_)` → count `ineffective`, `WARN`, `Next`.
5. Flush: if the agent has no `MEMORY_TOOL_NAME` → count `no_memory_tool` and skip the flush. Else build a new `MemoryWorkspace` (the run's scope, `settings.caps`), `run_start_context`, `render_run_start` with a new `(p.nonce)()`, `FlushSpec { turn: UserTurn { memory, events: FLUSH_REQUEST.to_owned() }, cancel: keeper.cancellation(), limits: RunLimits { max_turns: FLUSH_MAX_TURNS, timeout: settings.limits.timeout } }`, `runner.flush` (select on shutdown as `run_claim` does). `Done` → `commit_flush` with `take_changes()` when the set is not empty. `MemoryRejected` → failed (step 8). `Failed` → failed (step 8). `ContextExceeded` → `close_thread`, count `context_exceeded`.
6. `Rotate` mode: `close_thread`, count `{rotate, done}`.
7. `Summarize` mode: `summarizer.summarize(SummarySpec { covers_through: cut.covers_through, max_tokens: policy.summary_max_tokens, timeout: settings.limits.timeout, .. })`. `Done { text }` → `render_summary(&text, &(p.nonce)())`, a Helikon `SessionEvent::compacted(rendered, cut.original_count)` through `to_session_row` (a function from the composition root, like `nonce`, so the application names no adapter: `WorkerPorts.compacted_row: fn(String, u64) -> SessionRow`), `commit_compaction { context_tokens }`, count `done`. `ContextExceeded` → `close_thread`, count `context_exceeded`. `Failed` → step 8. The flush memory stays committed.
8. Failed: count `failed`; `n = update_compaction_guard(Failed)`. When `n >= MAX_COMPACTION_FAILURES` → forced rotate (D7): a flush as in step 5 (its failure does not stop the close), `close_thread`, count `{rotate, done}`, `WARN`.

- `run_claim` returns `Step::Next { compaction: Some(job) }` only after an `Ok` commit of `Completed` or `Stopped`. `serve` records the run duration first, then calls `compact` (D8).
- Counter labels: `policy` is the mode that ran (`summarize` or `rotate`).

- [ ] **Step 1: Write the failing unit tests** in `compaction.rs` with the fakes (`FakeRunner`, `FakeSummarizer`, `FakeSessionReader::new(guard, tail)`, `FakeCommitter`, `DebuggingRecorder`). Each test names the calls in order from `FakeCommitter::calls()`.

```rust
#[tokio::test] async fn a_run_without_usage_does_not_compact()            // no reader, runner, summarizer or committer call (Review Focus 4)
#[tokio::test] async fn a_deterministic_or_transient_end_does_not_compact()
#[tokio::test] async fn off_does_not_read_the_guard()
#[tokio::test] async fn summarize_flushes_commits_the_memory_then_summarizes_then_commits_the_row()
    // order: Flush commit, then summarizer call, then Compaction commit; counter {summarize,done} = 1
#[tokio::test] async fn a_flush_with_no_change_writes_no_flush_commit()
#[tokio::test] async fn an_agent_without_memory_gets_no_flush()          // no flush call; counters no_memory_tool 1 and done 1
#[tokio::test] async fn the_flush_turn_has_five_turns_and_the_run_timeout()
#[tokio::test] async fn the_flush_turn_loads_memory_after_the_run_commit()  // the store holds a file written by the run → it is in FlushSpec.turn.memory
#[tokio::test] async fn a_failed_flush_is_failed_with_no_summary()       // no summarizer call; Guard(Failed)
#[tokio::test] async fn a_rejected_flush_memory_is_failed()
#[tokio::test] async fn a_failed_summary_keeps_the_flush_memory()        // Flush commit present; no Compaction commit; Guard(Failed)
#[tokio::test] async fn the_third_failure_rotates()                      // guard failures 2, summary fails → Guard returns 3 → second flush, CloseThread; {rotate,done}
#[tokio::test] async fn context_exceeded_in_the_flush_closes_the_thread()   // no summary; {summarize,context_exceeded}
#[tokio::test] async fn context_exceeded_in_the_summary_closes_the_thread()
#[tokio::test] async fn rotate_flushes_then_closes()
#[tokio::test] async fn an_ineffective_plan_is_counted_and_nothing_runs()
#[tokio::test] async fn the_wait_margin_counts_ineffective()
#[tokio::test] async fn below_the_threshold_with_a_mark_clears_it()
#[tokio::test] async fn a_clamped_threshold_warns_once_per_check()      // capture_logs: one WARN that names the agent
#[tokio::test] async fn a_lost_lease_in_a_write_drops_the_lease()         // Compaction commit → LeaseLost → CompactionStep::Drop
#[tokio::test] async fn shutdown_during_the_flush_cancels_it()
#[tokio::test] async fn not_compactable_stops_without_a_count()
#[tokio::test] async fn compaction_time_is_not_in_the_run_duration()     // the FakeRunner flush delay 2 s (paused time) → the histogram sum < 1 s
#[test] fn prime_sets_every_compaction_series_to_zero()                  // 2 × 5 series at 0; flush and summary phases of the token counters at 0
```

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host worker::compaction`
Expected: FAIL.

- [ ] **Step 3: Implement** `compaction.rs`, the `WorkerPorts` fields, `Step::Next`, the `serve` change, the name, the `main.rs` wiring, the describe text and the prime call. Update the existing worker tests and the `worker_*_pg.rs` rigs with the new ports (`FakeSessionReader` and `FakeSummarizer` in unit tests; `PgSessionReader` and a `FakeSummarizer`-like stub or `HelikonSummarizer` in the `_pg` tests).

- [ ] **Step 4: Run the tests and the drift gate.**

Run: `cargo nextest run -p paigasus-observability -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`, then (repo root) `moon run repo:observability-drift`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-observability rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): compact a thread after a run with a flush turn and count the outcome (SMA-791)"
```

---

### Task 11: The cache simulator

**Files:**
- Create: `HOST/tests/support/cache_sim.rs`
- Modify: `HOST/tests/support/mod.rs` (`pub mod cache_sim;`)
- Create: `HOST/tests/cache_sim_selftest.rs` (no Postgres)

**Interfaces:**
- Consumes: the `FakeGateway` SSE helpers (`text_sse`, `tool_use_sse`, `with_stop_reason`) for the reply shape.
- Produces:

```rust
pub struct CacheSimConfig {
    /// The minimum cacheable prefix in tokens. Default 512: PR H notes file
    /// docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md (paigasus-helikon), D3.
    pub min_cacheable_tokens: u64,
    pub lookback_blocks: usize,         // 20
    pub ttl_five_minutes: Duration,     // 300 s
    pub ttl_one_hour: Duration,         // 3600 s
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum CallKind { Run, Flush, Summary }
#[derive(Debug, Clone)] pub struct CallRecord { pub kind: CallKind, pub raw: Vec<u8>, pub body: serde_json::Value, pub at: Duration, pub input: u64, pub cache_read: u64, pub cache_write: u64, pub output: u64 }
pub enum SimReply { Text(String), ToolUse { id: String, name: String, input: serde_json::Value } }
pub type Script = Arc<dyn Fn(&CallRecord) -> BoxFuture<'static, SimReply> + Send + Sync>;
pub struct CacheSim { pub addr: SocketAddr, .. }
impl CacheSim {
    pub async fn start(cfg: CacheSimConfig, script: Script) -> Self;
    pub fn advance(&self, by: Duration);           // the simulated clock
    pub fn calls(&self) -> Vec<CallRecord>;
}
/// uncached × 1 + cache_write × 1.25 + cache_read × 0.1 + output × 5 (spec §14.2; a test measure, not a price).
pub fn weighted_cost(c: &CallRecord) -> f64;
/// input + output (the gateway's charge).
pub fn raw_tokens(c: &CallRecord) -> u64;
```

The simulator algorithm (the spec fixes the rules; this fixes the representation):
- `kind`: `Flush` when the last user message holds `FLUSH_REQUEST`, `Summary` when it holds `SUMMARY_REQUEST`, else `Run`.
- Blocks: the raw JSON text of each `tools[i]`, each `system` block, and each content block of each message, in that order (tools first, spec §5). Read them with `serde_json::value::RawValue` so the bytes stay as received. Each message block is prefixed with its role and message index. Remove the exact `"cache_control":{…}` member text from a block before hashing; a moved marker is not part of the prefix.
- Tokens of a prefix = characters / 4, rounded up, of the joined block texts.
- Read: for each block that carries `cache_control`, look at it and up to `lookback_blocks − 1` blocks before it. A prefix hash that is stored and not expired is a hit. `cache_read` = the tokens of the longest hit. A hit refreshes its expiry.
- Write: for each `cache_control` block whose prefix is at least `min_cacheable_tokens` and not stored, store its hash with the TTL of its marker (`ttl: "1h"` → one hour). `cache_write` = tokens of the last stored-or-hit breakpoint prefix minus `cache_read`, at least 0.
- `input` = tokens of the whole request; `uncached = input − cache_read − cache_write`. `output` = tokens of the reply text or tool input.
- SSE answer: `message_start` usage `input_tokens = uncached`, `cache_read_input_tokens`, `cache_creation_input_tokens` (Anthropic semantics; PR H sums them); then the reply; `message_delta` with `output_tokens`.

- [ ] **Step 1: Write the failing self-tests** in `cache_sim_selftest.rs` (each sends hand-made bodies with `reqwest` to the simulator, then through a real `AnthropicModel` for the last one).

```rust
async fn an_identical_second_request_reads_the_whole_prefix()
async fn a_prefix_below_the_minimum_is_never_stored()            // min 512: a 400-token prefix → write 0, read 0 on repeat
async fn the_minimum_is_a_parameter()                           // the same body with min 100 → stored
async fn a_changed_block_breaks_the_read_after_it()
async fn a_moved_marker_still_reads()                           // the next request has the old breakpoint block without its marker
async fn the_lookback_is_twenty_blocks()                        // 21 new blocks after the stored breakpoint → no read
async fn an_entry_expires_after_its_ttl()                       // advance 301 s → no read; "1h" marker survives 301 s
async fn a_hit_refreshes_the_ttl()
async fn the_usage_reaches_helikon_as_one_input_sum()           // real AnthropicModel: Usage.input_tokens == uncached + read + write
async fn weighted_cost_uses_the_spec_ratios()                   // 100 uncached, 40 write, 1000 read, 10 output → 100 + 50 + 100 + 50
```

- [ ] **Step 2: Run them to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test cache_sim_selftest`
Expected: FAIL (no module).

- [ ] **Step 3: Implement** the simulator.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --test cache_sim_selftest && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/services/paigasus-agent-host/tests
git commit -m "test(rs): add an Anthropic prompt cache simulator for the agent host (SMA-791)"
```

---

### Task 12: The soak test, the fact test and the negative controls

**Files:**
- Create: `HOST/tests/compaction_soak_pg.rs`
- Create: `HOST/tests/support/soak.rs` (the rig and the checks)
- Modify: `rs/.config/nextest.toml` (`binary(compaction_soak_pg)` in the filter at :201; a `slow-timeout` override for it if a run needs more than the default)

**Interfaces:**
- Consumes: Task 11 `CacheSim`; Task 10 worker; the worker rig of `HOST/tests/worker_pg.rs` (build the same stack: Pg leases, claims, `PgRunCommitter`, `PgMemoryStore`, `PgSessionReader`); `HelikonAgentRunner` and `HelikonSummarizer` over a registry from `register_on(sim.addr, ..)` (copy it from `gateway_model_pg.rs`).
- Produces (in `support/soak.rs`):

```rust
pub struct SoakSettings { pub prompt_cache: PromptCache, pub compaction: Compaction, pub runs: u32 /* 100 */, pub rewrite_summary_nonce: bool /* D12 */ }
pub struct SoakResult { pub runs: Vec<RunCalls> /* the CallRecords of each run: its run call(s), and the flush and summary calls after it */, pub compactions: Vec<u32> /* the run numbers that compacted */ }
pub async fn soak(settings: SoakSettings) -> SoakResult;
/// Whole cycles from compaction to compaction. Spec §14.2 "Flat": the amortized cost per run of the
/// last complete cycle ≤ 1.2 × that of the first complete cycle after run 10; the peak cost of a
/// normal run does not grow by more than 10% from cycle to cycle. `metric` is weighted cost or raw tokens.
pub fn check_flat(r: &SoakResult, metric: fn(&CallRecord) -> f64) -> Result<(), String>;
/// Spec §14.2 "Cache works": in normal runs after run 10, cache_read / input ≥ 0.7.
pub fn check_cache_ratio(r: &SoakResult) -> Result<(), String>;
```

Fixed test values (spec §17 leaves them to the builder; they must give a cycle of 5 to 10 runs and the first compaction after run `5 + verbatim_runs` = 7):
- One agent: instructions of about 4000 characters (above the 512-token minimum), tool `memory`, `verbatim_runs = 2`, `overhead_budget_tokens = 2000`, `summary_max_tokens = 512`. The model: `max_output_tokens = 4096`, `context_window_tokens = 200000`.
- One thread: insert the thread row by SQL before run 1. Every event carries its id (`claim.rs:261-279` starts a fresh thread without it).
- Each event text is about 2000 characters. Run 5's event holds the fact `FACT-7Q2 the warehouse code is 7Q2`. Set `compact_at_tokens` from a measurement: run 7 must be the first run at or above it. Compute it in the test from the simulator's `input` of runs 6 and 7 (one dry pass), or fix it after one local run and assert `compactions[0] == 7`.
- The script: `Run` → text "ok"; `Flush` → when the request body holds the run-5 fact text, one `memory` tool call that writes the fact to `/notes/index.md` (use the memory tool's own command and path schema; read `memory_tool.rs`), then text "saved"; otherwise text "nothing to save"; `Summary` → a fixed text without the fact. On a `Summary` call the script also reads Postgres and records whether `/notes/index.md` already holds the fact.
- Between runs: `sim.advance(60 s)` (below the 5-minute TTL).

- [ ] **Step 1: Write the tests.**

```rust
#[tokio::test] async fn the_cost_stays_flat_and_the_cache_works()
    // 5m, summarize: check_flat(weighted_cost) Ok, check_flat(raw_tokens) Ok, check_cache_ratio Ok;
    // the same soak with PromptCache::Off: total weighted cost(5m) ≤ 0.5 × total(off)
#[tokio::test] async fn the_flush_saves_the_fact_before_the_summary()
    // compactions[0] == 7; at the first compaction: call kinds in order Flush …, Summary;
    // the script saw the fact in memory at the Summary call; the compacted row exists after it;
    // run 8's request: its first history item is the stored summary text (this assertion fails first when PgRunSession drops the summary);
    // its memory text part holds "FACT-7Q2"; its history holds no run-5 event text;
    // the summary text holds no "FACT-7Q2"
#[tokio::test] async fn negative_control_compaction_off_fails_the_flat_check()
    // compaction Off: check_flat(weighted_cost).is_err() and check_flat(raw_tokens).is_err()
    // (with Off there are no cycles: check_flat compares runs 11–20 with the last 10 runs instead, and that must fail)
#[tokio::test] async fn negative_control_a_per_run_summary_nonce_fails_the_cache_check()
    // rewrite_summary_nonce: true → check_cache_ratio(..).is_err()
```

`check_flat` must treat "no complete cycle" as the window form above, so the `off` control measures something and does not pass by default.

- [ ] **Step 2: Run them.** Before Task 10 is in place they cannot pass; after it they must.

Run: `cargo nextest run -p paigasus-agent-host --test compaction_soak_pg --no-fail-fast`
Expected: four PASS. A pass of a negative control means its check failed, as the test asserts.

- [ ] **Step 3: Prove that the controls bite.** First check that the test of Task 6 (`the_summary_is_the_first_item_although_its_sequence_is_last`) and the soak assert that the first history item of the next request is the stored summary text. Then temporarily change `PgRunSession` to drop the summary item (comment out the push), run that assertion, `the_flush_saves_the_fact_before_the_summary` and `the_cost_stays_flat_and_the_cache_works`. The first-item assertion must be the one that FAILS first; the other two may fail as a result. If it does not fail, the assertion is missing: add it before you go on. Then remove the summary breakpoint effect: set `after_message` to `None` in `cache_hint`, run `the_cost_stays_flat_and_the_cache_works`, and see it FAIL. Restore both by deleting the marked edits (not `git checkout --`). Record the two failure lines in the commit body.

- [ ] **Step 4: Commit.**

```bash
git add rs/.config/nextest.toml rs/crates/services/paigasus-agent-host/tests
git commit -m "test(rs): soak the compaction for 100 runs with the cache simulator (SMA-791)"
```

---

### Task 13: Rotate, guard and tool-pair tests through the full stack

**Files:**
- Create: `HOST/tests/compaction_pg.rs`
- Modify: `rs/.config/nextest.toml:201` (`binary(compaction_pg)`)

**Interfaces:**
- Consumes: the Task 12 rig (`support/soak.rs`) and `CacheSim`.

- [ ] **Step 1: Write the tests.**

```rust
#[tokio::test] async fn rotate_saves_the_fact_and_the_next_run_starts_a_new_thread()
    // compaction Rotate: after the trigger run the thread is closed; the next run's claim makes a new thread
    // whose predecessor is the old one, and the old thread's successor_id is the new one after its first commit;
    // the new thread's first request has "FACT-7Q2" in its memory part and no old history
#[tokio::test] async fn a_summary_that_always_fails_rotates_after_three_failures()
    // the script answers Summary calls with an HTTP 500: compaction_failures 1, 2, then the thread closes;
    // counter {summarize,failed} = 3 and {rotate,done} = 1
#[tokio::test] async fn an_ineffective_compaction_waits_for_the_margin()
    // a tail that stays big (verbatim 10): the first run after a done compaction is still ≥ threshold →
    // no new compaction until the context reaches compacted_at_tokens + threshold / 5; ineffective counted
#[tokio::test] async fn a_deferred_call_across_runs_is_never_split()
    // stored rows written with write_session: run B holds a tool_called "c1", run C holds its tool_returned;
    // verbatim 2 keeps C and D → the cut moves before B; the next request holds both halves of c1 and
    // every tool_result has its tool_use (Review Focus 5)
#[tokio::test] async fn an_open_deferral_stops_the_compaction()        // open_deferral = true by SQL → no flush call, no summary call (AG3)
#[tokio::test] async fn the_flush_refuses_a_tool_that_is_not_memory()
    // an agent whose tool set gives a second tool to the flush agent (a test-registered fake tool), the
    // script calls it in the flush → the tool_result text is FLUSH_REFUSAL and the tool did not run (AG6)
#[tokio::test] async fn context_length_in_the_summary_closes_the_thread()   // Summary → 400 prompt too long
#[tokio::test] async fn a_lost_lease_before_the_compaction_write_writes_nothing()
    // the script expires the lease by SQL during the Summary call → no compacted row; the next claim compacts again
```

If `build_agent` maps no tool other than `memory`, `the_flush_refuses_a_tool_that_is_not_memory` uses the unit level of Task 8 instead (`RefusedTool` with a fake inner tool through a `TokioRunner` run) and this test is not written. Say so in the commit body.

- [ ] **Step 2: Run them.**

Run: `cargo nextest run -p paigasus-agent-host --test compaction_pg --no-fail-fast`
Expected: PASS.

- [ ] **Step 3: Commit.**

```bash
git add rs/.config/nextest.toml rs/crates/services/paigasus-agent-host/tests
git commit -m "test(rs): prove rotate, the compaction guard and the tool-pair cut end to end (SMA-791)"
```

---

### Task 14: Documentation and full verification

**Files:**
- Modify: `HOST/README.md` (a "Compaction" section; the metrics paragraph)

- [ ] **Step 1: Write the README section.** The trigger (last model call's input, threshold, clamp), the three modes, the flush turn (memory only, 5 calls, run timeout), the summary (user role, rendered once), the guard (20% margin, 3 failures → rotate), AG3, the new counter with its labels, and the `phase` values `flush` and `summary`. No dashboards (N5).

- [ ] **Step 2: The Rust workspace checks.**

Run (in `rs/`): `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host -p paigasus-observability --no-fail-fast`
Expected: PASS. A Docker test that skips quietly is not a pass: read the output for `skipping`.

- [ ] **Step 3: The codegen drift check.**

Run (repo root): `moon run contracts:generate && git diff --exit-code -- rs/crates/libs/paigasus-proto py/packages/paigasus-proto`
Expected: exit 0.

- [ ] **Step 4: The full gate graph**, the `moon ci … --base origin/main --include-relations` command between the `ci-targets` markers of the root `CLAUDE.md`. PR B touches these gates: `:build`, `:test`, `:lint`, `:fmt` (the two Rust crates and `contracts`), `:breaking` (`agents.proto`, additive fields), `:typecheck` and `:ruff-ci` (the regenerated Python file), `:observability-drift` (`names.rs`), `:affected-smoke` and `:input-liveness` (new test binaries and `rs/.config/nextest.toml`), `:deny`, `:osv` and `:machete` (the new `proptest` dev-dependency of the core crate), and the inline codegen-drift step of `ci.yml`.
Expected: PASS. On this Mac, `repo:affected-smoke` needs system bash 3.2, and `repo:ruff-ci`, `repo:publish-metadata`, `repo:next-public-free` and `repo:nats-permissions` need bash 4+. Re-run the gates that need the other bash directly and read those results. For an unattributed failure, follow the root `CLAUDE.md` diagnosis procedure (Step 0 first).

- [ ] **Step 5: Commit the README and report.**

```bash
git add rs/crates/services/paigasus-agent-host/README.md
git commit -m "docs(rs): describe the thread compaction of the agent host (SMA-791)"
```

Report the gate results and every deviation from this plan to the coordinator.
