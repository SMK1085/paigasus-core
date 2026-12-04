# SMA-791 PR H (Helikon): cache hint, cache-write usage and last-call usage — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give Helikon a per-request Anthropic cache hint, one meaning for `input_tokens` with a cache-write count, and the usage of the last model call of a run, then release it for PR A of `paigasus-core`.

**Architecture:** Three core additions (`ModelSettings.cache`, `cache_creation_input_tokens` on `ModelEvent::Usage` and `TokenUsage`, `RunResult.last_call_usage` fed by a new `AgentEvent::ModelUsage`). The Anthropic provider turns the hint into `cache_control` blocks and maps the Anthropic usage fields to the core contract. The `ModelEvent::Usage` change is a breaking change of core, so the PR is a `!` PR with the breaking cascade of `docs/runbooks/release-ascend.md`. Spec H4 needs no Helikon change and has no task: the host sets `ModelSettings` per run already.

**Tech Stack:** Rust 2021, MSRV 1.94 (Helikon workspace), serde, wiremock, insta, release-plz.

**Spec:** `docs/superpowers/specs/2026-11-30-sma-791-context-window-design.md` in `paigasus-core` (§5, §8 H0–H5, §15–§19). This plan covers PR H only.

## Global Constraints

- **Repository.** All code tasks (1–9) work in `/Users/smaschek/dev/paigasus/paigasus-helikon`, not in `paigasus-core`. Only Task 10 writes to `paigasus-core`. A session that is isolated in the `paigasus-core` worktree cannot run git in the Helikon repository. Start the executing session in the Helikon repository, or make a Helikon worktree for it.
- **Linear key.** Linear closes an issue when a linked PR merges. PR H is the first of three PRs. **Do not put `SMA-791` in the Helikon branch name, PR title, PR body or commit messages.** Task 1 makes a sub-issue of SMA-791. This plan writes `SMA-H` for its key. Replace `SMA-H` with the real key everywhere.
- **Branch.** `feature/sma-h-<slug>` from an up-to-date Helikon `main` (the local `main` was 1 commit behind `origin/main` when this plan was written). The ruleset accepts only `feature/**` or `hotfix/**`.
- **Commits.** `<type>(<scope>): SMA-H <lowercase message>`. Allowed scopes come from `.versionrc` (`core`, `providers`, `providers-anthropic`, `evals`, `docs`, `spec`, …). The squashed PR title must carry `!`: `feat(core)!: SMA-H add a cache hint, cache-write usage and last-call usage`.
- **No SPDX header.** Helikon source files have no SPDX line (checked: zero `.rs` files hold one). Do not add one. Licence is `Apache-2.0 OR MIT`.
- **Edition and MSRV.** Keep the Helikon workspace values: `edition = "2021"`, `rust-version = "1.94"`. The paigasus-core rule "edition 2024 + 1.95" does not apply here.
- **Gates before the PR** (from the Helikon `CLAUDE.md`): `cargo fmt --all -- --check`; `cargo clippy --workspace --all-features --all-targets -- -D warnings`; `cargo test --workspace --all-features`; `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps`; `npx markdownlint-cli2`; `mdbook build docs/book`; `bash scripts/check-breaking-cascade.sh`.
- **Docs in the same PR.** A change to public API updates the affected `docs/book/src/*.md` page and `crates/<crate>/README.md` in the same task.
- **Wire fixtures.** A new SSE fixture carries a `:` provenance header (CONTRIBUTING.md "Wire-format fixtures"): HAND-AUTHORED, with the source of each shape.
- **Do not install host software.** No `brew install`, no `cargo install` of new tools. Use the tools that exist.
- **Live calls cost money.** Task 7 runs against the real Anthropic API only after the user says yes.

## Version plan (semver)

- `ModelEvent::Usage` is a struct variant of a `#[non_exhaustive]` enum, but the variant itself is not `#[non_exhaustive]`. A new field breaks every external constructor and every pattern without `..`. So core has a breaking bump: **core 0.8.9 → 0.9.0**.
- The new fields on `ModelSettings`, `TokenUsage` and `RunResult`, and the new `AgentEvent` variant, are additive (all `#[non_exhaustive]`).
- Anthropic `input_tokens` changes its meaning. That is a breaking behaviour change: **providers-anthropic 0.4.4 → 0.5.0**.
- The cascade rule gives each crate with a normal dependency on core a breaking bump. Expected result of the release PR, if no other release lands first:

| Crate | Now | After |
|---|---|---|
| `paigasus-helikon` (facade) | 0.10.7 | 0.11.0 |
| `paigasus-helikon-core` | 0.8.9 | 0.9.0 |
| `paigasus-helikon-providers-anthropic` | 0.4.4 | 0.5.0 |
| `paigasus-helikon-runtime-tokio` | 0.3.7 | 0.4.0 |
| `paigasus-helikon-sessions-testkit` | 0.3.7 | 0.4.0 |
| `providers-openai` / `-bedrock` / `-gemini` / `-litellm` | 0.4.9 / 0.3.13 / 0.3.10 / 0.3.9 | 0.5.0 / 0.4.0 / 0.4.0 / 0.4.0 |
| `mcp` / `tools` / `evals` | 0.3.7 / 0.4.8 / 0.3.7 | 0.4.0 / 0.5.0 / 0.4.0 |
| `runtime-axum` / `-actix` / `-temporal` / `-agentcore` | 0.4.7 / 0.4.7 / 0.7.8 / 0.5.4 | 0.5.0 / 0.5.0 / 0.8.0 / 0.6.0 |
| `sessions-sqlite` / `-postgres` / `-redis` | 0.3.7 each | 0.4.0 each |
| `macros` (dev-dependency on core only) | 0.2.6 | 0.2.6 |
| `cli` (binary, exempt) | 0.1.60 | 0.1.61 |

release-plz makes the final numbers. Task 10 records what crates.io shows, not this table.

## Review Focus

1. **A stored payload from before the upgrade.** `TokenUsage` and `ModelSettings` derive serde, and `runtime-temporal` stores them in workflow history. JSON without the new keys must deserialize, and a request without a hint must serialize byte-identical to today. Tests: Task 2 Step 1 (`model_settings_without_cache_serializes_as_before`), Task 3 Step 1 (`token_usage_without_cache_creation_key_deserializes`).
2. **`after_message` index out of range, or on an item that sends no wire block.** The host computes the index. An index `>= messages.len()` must set no `after_message` breakpoint and must not panic. An item that sends no block (blank text) puts the breakpoint on the last block of the items before it. Tests: Task 6 Step 1 (`after_message_out_of_range_sets_no_breakpoint`, `after_message_on_dropped_item_marks_previous_block`).
3. **Items that merge into one wire message.** A trailing `ToolResult` item and the next user item share one wire `user` message. The breakpoint must go on the last `tool_result` block, not on the new user text. Test: Task 6 Step 1 (`after_message_on_tool_result_marks_tool_result_not_next_user_text`).
4. **`system: true` with no system text.** The tools must still be cached. The plan decides: mark the last tool. Test: Task 6 Step 1 (`system_breakpoint_without_system_marks_last_tool`).
5. **The two usage events of one Anthropic response.** `message_start` and `message_delta` both emit `Usage`, and the consumer keeps the last one. The `message_delta` event must carry the same cache counts and the same summed `input_tokens`. Test: Task 4 Step 1 (`message_delta_usage_keeps_cache_counts_and_sum`).

---

### Task 1: H0 — confirm the Anthropic cache rules and set up the branch

**Files:**
- Create: `docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md` (Helikon repository)

**Interfaces:**
- Produces: the notes file with five numbered findings, N1–N5. Tasks 4, 6 and 7 cite them by number.

- [ ] **Step 1: Make the Linear sub-issue.** Create a sub-issue of SMA-791 in project "Paigasus Helikon", titled "Helikon: cache hint, cache-write usage and last-call usage". Set project, milestone, priority and labels (memory: linear-issue-required-fields). Its key replaces `SMA-H` in this plan.

- [ ] **Step 2: Make the branch.** In the Helikon repository: `git fetch origin && git switch -c feature/sma-h-cache-hint origin/main`. Expected: the new branch is at `origin/main`.

- [ ] **Step 3: Read the sources.** Use the `claude-api` skill (`shared/prompt-caching.md`, `shared/live-sources.md`) and fetch the live Anthropic pages for prompt caching, context windows and streaming. Record for each finding the source URL or skill file and the date.

- [ ] **Step 4: Write the notes file.** One section per finding. Each section has: the rule, the source, and "confirmed" or "differs from the spec" with the difference. The skill reference already says the following. Confirm or correct each one against the live docs:
  - **N1 Prefix order.** `tools` → `system` → `messages`. A breakpoint on the last `system` block caches the tools too. A moved `cache_control` marker is not part of the prefix: "previously-marked blocks are still cache hits".
  - **N2 TTL.** `{"type":"ephemeral","ttl":"1h"}`. No `anthropic-beta` header (the old `extended-cache-ttl-2025-04-11` beta is not needed). One request with mixed TTLs must put the longer TTL first. One request in this design uses one TTL, so this rule does not apply.
  - **N3 Context window.** On newer models, a request whose input plus `max_tokens` is above the context window is rejected. Record the exact wording and which models.
  - **N4 Usage fields.** `input_tokens` is the uncached remainder. Total input = `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`. Record whether a streaming `message_delta.usage` can carry `input_tokens`, `cache_read_input_tokens` and `cache_creation_input_tokens` (cumulative), and not only `output_tokens`.
  - **N5 Thinking and the lookback.** On Opus 4.5 and later, Sonnet 4.6 and later, and Haiku 5.5, earlier thinking blocks stay in context, so a plain user message after a tool loop does not break the messages cache. A breakpoint looks back at most 20 positions. A run of `tool_use` blocks counts as one position, and a run of `tool_result` blocks too. Write "live check pending, Task 7" for the two-run sequence with tool calls and thinking blocks.
  - Also record the per-model minimum cacheable prefix. The skill lists 512 tokens on Opus 5.5 and Sonnet 5.5. Spec §5 says "about 1024 for Sonnet, 2048 for Opus". Mark this as "differs from the spec" for the PR B simulator.

- [ ] **Step 5: Decide the beta-header branch.** If N2 finds that `ttl: "1h"` needs a beta header, add this to Task 6 Step 3: `build_headers` gets the header from the request when `model_settings.cache` holds `CacheTtl::OneHour`, and a test checks the header. If N2 confirms "no header", Task 6 sends no header. Write the decision at the end of the notes file.

- [ ] **Step 6: Lint and commit.**

Run: `npx markdownlint-cli2 docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md`
Expected: `0 error(s)`.

```bash
git add docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md
git commit -m "docs(spec): SMA-H record the anthropic prompt cache rules"
```

---

### Task 2: H1 — the core cache-hint types

**Files:**
- Modify: `crates/paigasus-helikon-core/src/model.rs` (new types after `ModelSettings`, new field on `ModelSettings` at :221-241)
- Modify: `crates/paigasus-helikon-core/src/model.rs:410-413` (doc of `ModelCapabilities.prompt_caching`: name the hint)
- Test: `crates/paigasus-helikon-core/tests/wire_serde.rs`
- Modify: `docs/book/src/concepts/model-providers.md` (the caching paragraph near :128)

**Interfaces:**
- Produces (all in `paigasus_helikon_core`, exported by the existing `pub use model::*`):
  - `#[non_exhaustive] #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)] pub struct CacheHint { pub breakpoints: CacheBreakpoints, pub ttl: CacheTtl }` with `pub const fn new(breakpoints: CacheBreakpoints, ttl: CacheTtl) -> Self`.
  - `#[non_exhaustive]` same derives `pub struct CacheBreakpoints { pub system: bool, pub last_message: bool, pub after_message: Option<usize> }` with `pub const fn none() -> Self`, `pub const fn with_system(self) -> Self`, `pub const fn with_last_message(self) -> Self`, `pub const fn with_after_message(self, index: usize) -> Self`.
  - `#[non_exhaustive] #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum CacheTtl { #[default] FiveMinutes, OneHour }`.
  - `ModelSettings.cache: Option<CacheHint>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
- Doc contract on `ModelSettings.cache` (copy into the doc comment): "A per-request cache hint. A provider that supports it uses it in place of its own cache setting for this request. `after_message = Some(i)` marks the end of `ModelRequest.messages[0..=i]`. Providers without prompt-cache markers ignore it."

- [ ] **Step 1: Write the failing tests** in `wire_serde.rs`:

```rust
#[test]
fn model_settings_without_cache_serializes_as_before() {
    let json = serde_json::to_value(ModelSettings::new()).unwrap();
    assert!(json.get("cache").is_none());
    let back: ModelSettings = serde_json::from_value(serde_json::json!({
        "temperature": null, "top_p": null, "max_output_tokens": null,
        "tool_choice": null, "response_format": null, "previous_response_id": null
    })).unwrap();
    assert!(back.cache.is_none());
}

#[test]
fn cache_hint_round_trips() {
    let mut s = ModelSettings::new();
    s.cache = Some(CacheHint::new(
        CacheBreakpoints::none().with_system().with_last_message().with_after_message(3),
        CacheTtl::OneHour,
    ));
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["cache"]["ttl"], "one_hour");
    assert_eq!(json["cache"]["breakpoints"]["after_message"], 3);
    let back: ModelSettings = serde_json::from_value(json).unwrap();
    assert_eq!(back.cache, s.cache);
}

#[test]
fn cache_ttl_default_is_five_minutes() {
    assert_eq!(CacheTtl::default(), CacheTtl::FiveMinutes);
    assert_eq!(CacheBreakpoints::none(), CacheBreakpoints::default());
}
```

- [ ] **Step 2: Run to verify they fail.**

Run: `cargo test -p paigasus-helikon-core --test wire_serde cache`
Expected: FAIL to compile (`CacheHint` not found).

- [ ] **Step 3: Add the types and the field** as in the Interfaces block. Update the `prompt_caching` capability doc and the book page: the instance `CacheStrategy` is the default; `ModelSettings.cache` overrides it per request.

- [ ] **Step 4: Run to verify they pass.**

Run: `cargo test -p paigasus-helikon-core --test wire_serde` and `cargo test -p paigasus-helikon-core --test serde_roundtrip`
Expected: PASS. An `insta` snapshot of a `ModelSettings` or `ModelRequest` must not change. If one changes, the `skip_serializing_if` is missing.

- [ ] **Step 5: Commit.**

```bash
git add crates/paigasus-helikon-core docs/book/src/concepts/model-providers.md
git commit -m "feat(core): SMA-H add a per-request cache hint to model settings"
```

---

### Task 3: H2 — cache-write tokens in core usage (the breaking change)

**Files:**
- Modify: `crates/paigasus-helikon-core/src/model.rs:311-324` (`ModelEvent::Usage`), `:765-778` (`ModelTurnAccumulator`)
- Modify: `crates/paigasus-helikon-core/src/runner.rs:590-624` (`TokenUsage`, `add`)
- Modify every other constructor and pattern of `ModelEvent::Usage` in the workspace. The list at plan time: `crates/paigasus-helikon-providers-{anthropic,bedrock,gemini,litellm,openai}/src/**`, `crates/paigasus-helikon-evals/src/script.rs`, `crates/paigasus-helikon-runtime-temporal/src/{activities,driver,error}.rs`, `crates/paigasus-helikon/examples/langfuse_tracing.rs`, `tests/provider-stream-conformance/src/{check,fakes,lib}.rs`, and the test files that `grep -rln "ModelEvent::Usage\|Usage {" crates tests` lists.
- Test: `crates/paigasus-helikon-core/src/model.rs` (unit tests near :1330), `crates/paigasus-helikon-core/tests/wire_serde.rs`
- Modify: `docs/book/src/concepts/model-providers.md:58`, `docs/book/src/concepts/core-primitives.md` (`TokenUsage` text)

**Interfaces:**
- Produces:
  - `ModelEvent::Usage { input_tokens: u32, output_tokens: u32, cached_input_tokens: Option<u32>, cache_creation_input_tokens: Option<u32>, reasoning_tokens: Option<u32> }`.
  - `TokenUsage.cache_creation_input_tokens: u64` with `#[serde(default)]`. The spec says `u32`. The other `TokenUsage` fields are `u64`, so this field is `u64` too.
  - `TokenUsage::add` sums the new field.
- Doc contract (write into both doc comments): "`input_tokens` counts every prompt token, cached tokens included. `cached_input_tokens` (cache reads) and `cache_creation_input_tokens` (cache writes) are parts of `input_tokens`. The uncached part is `input_tokens − cached_input_tokens − cache_creation_input_tokens`. `cache_creation_input_tokens` is `None` when the provider does not report cache writes."
- `ScriptEvent::Usage` (evals) gets `#[serde(default)] cache_creation_input_tokens: Option<u32>` and maps it through.
- Every provider other than Anthropic sets `cache_creation_input_tokens: None`.

- [ ] **Step 1: Write the failing tests.**

```rust
// model.rs unit tests
#[test]
fn accumulator_keeps_cache_creation_tokens() {
    let mut acc = ModelTurnAccumulator::new();
    acc.push(&ModelEvent::Usage {
        input_tokens: 100, output_tokens: 5,
        cached_input_tokens: Some(60), cache_creation_input_tokens: Some(30),
        reasoning_tokens: None,
    });
    acc.push(&ModelEvent::Finish { reason: FinishReason::Stop });
    let turn = acc.finish().unwrap();
    assert_eq!(turn.usage.cache_creation_input_tokens, 30);
    assert_eq!(turn.usage.cached_input_tokens, 60);
    assert_eq!(turn.usage.input_tokens, 100);
}

// wire_serde.rs
#[test]
fn token_usage_add_sums_cache_creation() {
    let mut a = TokenUsage::default();
    a.cache_creation_input_tokens = 7;
    let mut b = TokenUsage::default();
    b.cache_creation_input_tokens = 5;
    a.add(b);
    assert_eq!(a.cache_creation_input_tokens, 12);
}

#[test]
fn token_usage_without_cache_creation_key_deserializes() {
    let u: TokenUsage = serde_json::from_value(serde_json::json!({
        "input_tokens": 1, "output_tokens": 2, "cached_input_tokens": 0,
        "reasoning_tokens": 0, "total_tokens": 3
    })).unwrap();
    assert_eq!(u.cache_creation_input_tokens, 0);
}
```

Use the accumulator's real method names (read `ModelTurnAccumulator` at model.rs:700-800 first).

- [ ] **Step 2: Run to verify they fail.**

Run: `cargo test -p paigasus-helikon-core cache_creation`
Expected: FAIL to compile (no field `cache_creation_input_tokens`).

- [ ] **Step 3: Add the field to the variant and to `TokenUsage`, map it in the accumulator, sum it in `add`.** Then fix every compile error in the workspace. Do not change the Anthropic usage values in this task: the Anthropic stream sets `cache_creation_input_tokens: None` for now. Task 4 changes it.

- [ ] **Step 4: Run the workspace.**

Run: `cargo build --workspace --all-features --all-targets` then `cargo test --workspace --all-features`
Expected: build clean; all tests PASS. `grep -rn "ModelEvent::Usage {" crates tests | wc -l` equals the count before the change.

- [ ] **Step 5: Commit.**

```bash
git add -A crates tests docs/book
git commit -m "feat(core)!: SMA-H add cache-write tokens to model and run usage"
```

---

### Task 4: H2 — Anthropic usage follows the core contract

**Files:**
- Modify: `crates/paigasus-helikon-providers-anthropic/src/sse.rs:44-52` (remove `#[allow(dead_code)]`), `:97-100` (`MessageDeltaUsage`)
- Modify: `crates/paigasus-helikon-providers-anthropic/src/stream.rs:60-85` (translator state), `:110-124` (`message_start`), `:240-252` (`message_delta`), and the unit tests at :500-700
- Create: `crates/paigasus-helikon-providers-anthropic/tests/fixtures/cache_read_write.txt`
- Modify: `crates/paigasus-helikon-providers-anthropic/tests/messages_streaming.rs` (new test), `tests/prompt_caching.rs` (assertions now use the summed value)
- Modify: `crates/paigasus-helikon-providers-anthropic/README.md`

**Interfaces:**
- Consumes: Task 3 `ModelEvent::Usage` shape. Notes N4.
- Produces: each Anthropic `Usage` has `input_tokens = input + cache_read + cache_creation` (with `saturating_add`), `cached_input_tokens = cache_read_input_tokens`, `cache_creation_input_tokens = cache_creation_input_tokens`.
- `MessageDeltaUsage` gets `#[serde(default)] input_tokens: Option<u32>`, `cache_read_input_tokens: Option<u32>`, `cache_creation_input_tokens: Option<u32>`. A value that is present replaces the stored `message_start` value (cumulative, last wins). A value that is absent keeps the stored value. This is correct whether or not N4 finds the cumulative fields.

- [ ] **Step 1: Write the failing tests.**

Unit tests in `stream.rs` (change the `message_start` helper to take `creation: Option<u32>`):

```rust
#[test]
fn message_start_input_tokens_include_cache_read_and_write() {
    let mut t = MessageTranslator::new(false);
    let out = t.consume(message_start(10, Some(80), Some(30))).unwrap();
    match out.into_iter().next().unwrap().unwrap() {
        ModelEvent::Usage { input_tokens, cached_input_tokens, cache_creation_input_tokens, .. } => {
            assert_eq!(input_tokens, 120);
            assert_eq!(cached_input_tokens, Some(80));
            assert_eq!(cache_creation_input_tokens, Some(30));
        }
        other => panic!("expected Usage, got {other:?}"),
    }
}

#[test]
fn message_delta_usage_keeps_cache_counts_and_sum() {
    // message_start (10, Some(80), Some(30)), then a message_delta with
    // usage {output_tokens: 5} only: the Usage is (120, 5, Some(80), Some(30)).
}

#[test]
fn message_delta_cumulative_cache_counts_replace_the_start_values() {
    // message_start (10, Some(0), Some(0)), then message_delta usage
    // {output_tokens: 5, input_tokens: 10, cache_read_input_tokens: 80,
    //  cache_creation_input_tokens: 30}: the Usage is (120, 5, Some(80), Some(30)).
}

#[test]
fn input_token_sum_saturates() {
    // message_start (u32::MAX, Some(1), Some(1)) gives input_tokens == u32::MAX.
}
```

Integration test in `messages_streaming.rs`: `sse_fixture_with_cache_read_and_write_maps_usage` loads `fixtures/cache_read_write.txt` and asserts that the last `Usage` is `input_tokens == 2 + 1800 + 600`, `cached_input_tokens == Some(1800)`, `cache_creation_input_tokens == Some(600)`, `output_tokens == 12`.

The fixture is HAND-AUTHORED. Its `:` header names the shape source: the event order and framing of the CAPTURED `fixtures/thinking_text_tool_use.txt` (its `message_start` holds both cache keys at line 39), with one text block. Usage values: `input_tokens` 2, `cache_read_input_tokens` 1800, `cache_creation_input_tokens` 600, `output_tokens` 12. The `.gitattributes` rule for `tests/fixtures/*.txt` already applies.

- [ ] **Step 2: Run to verify they fail.**

Run: `cargo test -p paigasus-helikon-providers-anthropic usage`
Expected: FAIL (`input_tokens` is 10, not 120).

- [ ] **Step 3: Implement the mapping** in `stream.rs`: store all three counts from `message_start`, update them from `message_delta`, and emit the sum. Update `prompt_caching.rs` to assert the summed values. Update the crate README: "`input_tokens` includes cache reads and cache writes".

- [ ] **Step 4: Run to verify they pass.**

Run: `cargo test -p paigasus-helikon-providers-anthropic` and `cargo test -p paigasus-helikon-provider-stream-conformance`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add crates/paigasus-helikon-providers-anthropic
git commit -m "feat(providers-anthropic)!: SMA-H count cached tokens in input tokens and report cache writes"
```

---

### Task 5: H3 — the usage of the last model call

**Files:**
- Modify: `crates/paigasus-helikon-core/src/agent.rs:384-395` (`AgentEvent`: new variant; doc "Twenty variants" → "Twenty-one variants")
- Modify: `crates/paigasus-helikon-core/src/loop_state.rs:233` (`transition`)
- Modify: `crates/paigasus-helikon-core/src/runner.rs:253-305` (`RunResult`, `parse_final`), `:400-483` (`collect`), `:501-587` (`collect_typed`)
- Test: `crates/paigasus-helikon-core/tests/transition_unit.rs`, `tests/loop_happy_path.rs`, `tests/collect_typed.rs`, `tests/serde_roundtrip.rs`
- Modify: tests that assert exact event sequences and now see one more event (expected: `transition_unit.rs`, `deferred_resume.rs`, `turn_checkpoint.rs`, `loop_happy_path.rs`, `runtime-temporal/src/{runner,driver}.rs`, `runtime-agentcore/src/agui/map.rs` tests). Fix only the expected lists. Do not change the behaviour under test.
- Modify: `docs/book/src/concepts/core-primitives.md` (`RunResult` sentence)

**Interfaces:**
- Produces:
  - `AgentEvent::ModelUsage { usage: TokenUsage }` (serde tag `"model_usage"`). Doc: "The usage of one model call. The loop emits it once for each model response, before the other events of that response."
  - `pub fn transition(state, input, ctx) -> TransitionOutcome` keeps its signature. Move the current body to a private `transition_inner`. When `input` is `TransitionInput::ModelResponse { usage, .. }`, `transition` inserts `AgentEvent::ModelUsage { usage }` at index 0 of `outcome.events`. All drivers (core `agent.rs:1646`, `runtime-temporal/src/driver.rs:297`) then get the event with no change.
  - `RunResult.last_call_usage: Option<TokenUsage>`. `collect` and `collect_typed` keep the last `ModelUsage` seen; `parse_final` copies it. `None` when the run made no model call.
- The axum/actix DTOs and the AG-UI mapper already have wildcard arms. They ignore the new event. Do not add a mapping.

- [ ] **Step 1: Write the failing tests.**

```rust
// transition_unit.rs
#[test]
fn model_response_emits_model_usage_first() {
    // CallingModel { turn: 0 } + ModelResponse with usage.input_tokens = 42
    // and one assistant message: events[0] is ModelUsage { usage } with
    // usage.input_tokens == 42; events[1] is MessageOutput.
}

// loop_happy_path.rs
#[tokio::test]
async fn last_call_usage_is_the_usage_of_the_last_model_call() {
    // A scripted model: turn 1 returns a tool call with Usage input 100,
    // turn 2 returns text with Usage input 130, cache_creation Some(30).
    // RunResult.usage.input_tokens == 230.
    // RunResult.last_call_usage == Some(u) with u.input_tokens == 130
    // and u.cache_creation_input_tokens == 30.
}

// collect_typed.rs
#[tokio::test]
async fn collect_typed_and_parse_final_keep_last_call_usage() { /* same check through both paths */ }

// serde_roundtrip.rs
#[test]
fn model_usage_event_round_trips() {
    let ev = AgentEvent::ModelUsage { usage: TokenUsage::default() };
    let json = serde_json::to_value(&ev).unwrap();
    assert_eq!(json["type"], "model_usage");
    let _: AgentEvent = serde_json::from_value(json).unwrap();
}
```

- [ ] **Step 2: Run to verify they fail.**

Run: `cargo test -p paigasus-helikon-core last_call_usage`, then `cargo test -p paigasus-helikon-core model_usage` (cargo takes one filter per call)
Expected: FAIL to compile (`ModelUsage` not found).

- [ ] **Step 3: Implement** the variant, the `transition` wrapper and the `RunResult` field as in the Interfaces block.

- [ ] **Step 4: Run the workspace.**

Run: `cargo test --workspace --all-features`
Expected: PASS after the expected-sequence fixes. A failure outside the sequence lists is a real defect: stop and diagnose it.

- [ ] **Step 5: Commit.**

```bash
git add -A crates docs/book
git commit -m "feat(core): SMA-H report the usage of the last model call of a run"
```

---

### Task 6: H1 — the Anthropic provider applies the cache hint

**Files:**
- Modify: `crates/paigasus-helikon-providers-anthropic/src/translate/request.rs` (`WireBlock` :85-117, pending tool results, `TranslatedMessages` :27-34, `into_output`)
- Modify: `crates/paigasus-helikon-providers-anthropic/src/translate/cache.rs` (new `apply_cache_hint`, shared `marker`)
- Modify: `crates/paigasus-helikon-providers-anthropic/src/translate/mod.rs:89-95` (choose hint or strategy)
- Modify: `crates/paigasus-helikon-providers-anthropic/src/settings.rs:3-23` (doc: the hint overrides the strategy per request)
- Test: `crates/paigasus-helikon-providers-anthropic/src/translate/cache.rs` (unit), `src/translate/mod.rs` (body tests), `tests/prompt_caching.rs` (wiremock body check)
- Modify: `crates/paigasus-helikon-providers-anthropic/README.md`, `docs/book/src/concepts/model-providers.md`

**Interfaces:**
- Consumes: Task 2 `CacheHint`, `CacheBreakpoints`, `CacheTtl`. Notes N1, N2, and the Task 1 Step 5 decision.
- Produces:
  - `pub(crate) struct BlockRef { pub(crate) message: usize, pub(crate) block: usize }` in `request.rs`.
  - `TranslatedMessages.prefix_ends: Vec<Option<BlockRef>>`, one entry per input item. Entry `i` is the position, after the final sort of each wire message, of the last non-thinking wire block in wire order whose source item index is `<= i`. `None` when no such block exists. Each `WireBlock` and each pending tool result carries its source item index for this. This rule handles merged messages: a `ToolResult` item at `i` and a user item at `i + 1` share one wire message, and entry `i` points at the `tool_result` block.
  - `pub(crate) fn apply_cache_hint(hint: &CacheHint, system: Option<Value>, tools: &mut Value, messages: &mut Value, prefix_ends: &[Option<BlockRef>]) -> Option<Value>`.
- Rules of `apply_cache_hint`:
  - Marker: `{"type":"ephemeral"}` for `FiveMinutes`, `{"type":"ephemeral","ttl":"1h"}` for `OneHour`. One TTL for every marker of the request.
  - `system`: mark the last system block (string → block array, as `apply_cache_strategy` does). With no system text, mark the last tool. With neither, set nothing.
  - `after_message = Some(i)`: mark `prefix_ends[i]`. `i >= prefix_ends.len()` or `None` → no marker, and a `tracing::debug!` line.
  - `last_message`: mark the last non-thinking block of the last wire message (the current `LastTurn` rule).
  - Two rules that hit the same block give one marker. At most 3 markers, so the limit of 4 holds. A `debug_assert!` checks `<= 4`.
  - `hint` present: `cfg.cache_strategy` is not applied. `hint` absent: `apply_cache_strategy` runs as today.

- [ ] **Step 1: Write the failing tests** (unit tests in `cache.rs` and body tests in `mod.rs` through `build_body`):

| Test name | Input | Assertion |
|---|---|---|
| `hint_system_only_five_minutes` | system "S", 2 tools, 2 messages; `none().with_system()`, `FiveMinutes` | only `system[0].cache_control == {"type":"ephemeral"}` |
| `hint_one_hour_writes_ttl_on_every_marker` | all three breakpoints, `OneHour` | every marker equals `{"type":"ephemeral","ttl":"1h"}`; count 3 |
| `hint_last_message_only` | `with_last_message()` | only the last block of the last message is marked |
| `hint_after_message_marks_end_of_stored_history` | items: user, assistant text, user (new); `with_after_message(1)` | the assistant text block is marked; the last user block is not |
| `hint_overrides_instance_strategy` | `cfg.cache_strategy = Tools`, hint `none().with_last_message()` | no tool carries `cache_control` |
| `hint_with_no_breakpoints_sets_no_marker` | `cfg.cache_strategy = SystemAndTools`, hint `none()` | zero `cache_control` keys in the body |
| `no_hint_keeps_instance_strategy` | `cfg.cache_strategy = LastTurn`, no hint | body equals the body before this task (compare to the current `insta` snapshot) |
| `never_more_than_four_markers` | every combination of the three flags × both TTLs × `after_message` on the last item | count of `cache_control` keys `<= 4`, and `== 1` when all three hit one block |
| `after_message_skips_trailing_thinking_block` | `ExtendedThinking::Adaptive`; item 1 is an assistant message whose blocks end with a `thinking` block, item 2 is a user message | the marker is on the last non-thinking block of item 1; no thinking block is marked |
| `after_message_on_tool_result_marks_tool_result_not_next_user_text` | items: user, assistant + tool call, tool result, user text; `with_after_message(2)` | the `tool_result` block is marked; the new user text is not |
| `after_message_out_of_range_sets_no_breakpoint` | 2 items, `with_after_message(5)` | zero markers; no panic |
| `after_message_on_dropped_item_marks_previous_block` | item 1 is a blank assistant text, `with_after_message(1)` | the last block of item 0 is marked |
| `system_breakpoint_without_system_marks_last_tool` | no system item, 2 tools, `with_system()` | `tools[1].cache_control` is set |
| `prefix_ends_matches_items_for_plain_history` | 4 alternating items | `prefix_ends[i]` equals `Some(BlockRef { message: i, block: 0 })` |

Integration test in `tests/prompt_caching.rs`: `cache_hint_reaches_the_wire` sends one request with the full hint and `OneHour` through `AnthropicModel` to wiremock, and asserts the received body has three `"ttl":"1h"` markers in the expected places.

- [ ] **Step 2: Run to verify they fail.**

Run: `cargo test -p paigasus-helikon-providers-anthropic` (the whole package: cargo takes one filter per call)
Expected: FAIL to compile (`apply_cache_hint` not found).

- [ ] **Step 3: Implement** `prefix_ends` in the translator, `apply_cache_hint` in `cache.rs`, and the choice in `build_body`. If the Task 1 Step 5 decision says a beta header is needed for `OneHour`, add it here with a header test. Update the README and the book page: the three breakpoints, the TTL, and "the hint replaces `CacheStrategy` for that request".

- [ ] **Step 4: Run to verify they pass.**

Run: `cargo test -p paigasus-helikon-providers-anthropic`
Expected: PASS, and no existing `insta` snapshot changes.

- [ ] **Step 5: Commit.**

```bash
git add crates/paigasus-helikon-providers-anthropic docs/book
git commit -m "feat(providers-anthropic): SMA-H place cache breakpoints from the per-request cache hint"
```

---

### Task 7: H0 live check — three runs with tool calls and thinking read the cache

**Files:**
- Modify: `crates/paigasus-helikon-providers-anthropic/tests/live.rs` (new `#[ignore]` test)
- Modify: `docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md` (N5 result)

**Interfaces:**
- Consumes: Tasks 4 and 6.

- [ ] **Step 1: Ask the user for approval.** The test makes about 6 paid requests. A reviewer reads the test before the paid run. Without a yes, write "not run: no approval" in N5 and go to Step 5.

- [ ] **Step 2: Write the test** `live_cache_hint_reads_across_runs_with_tool_calls_and_thinking`. It no-ops without `ANTHROPIC_API_KEY`, as the other live tests do. Model `claude-sonnet-5-5`, `ExtendedThinking::Adaptive`, one tool, a system text of more than 2048 tokens (above every minimum in N1). Run A: user → tool call → tool result → final text, with the hint `system + last_message`, `FiveMinutes`. The new user message of every run has two text parts: first a memory part (`"MEMORY: run A"`, `"MEMORY: run B"`, `"MEMORY: run C"`), then the event text. Runs B and C send the stored form of the earlier runs, as the host does (§5 of the spec): each earlier user message without its memory part, then the model items of that run. Then they add their new user message. Runs B and C use the hint `system + after_message(last stored item) + last_message`.

  Run B's history starts with run A's user message without the memory part. So run B reads only the system and tools prefix, and it writes the stored history at its `after_message` marker. Run C's history starts with the same stored bytes, so run C reads the entry of run B's `after_message` marker. Run C cannot read an entry of run B's `last_message` markers: the memory part of run B is in that prefix, and it is not in run C's request.

  Assert on the first call of each run:
  - Run B: `cached_input_tokens > 0` (the system prefix) and `cache_creation_input_tokens > 0`.
  - Run C: `cached_input_tokens` is greater than the `cached_input_tokens` of run B (the stored history).

  The comparison with run B is necessary. A hit on the system prefix alone gives a value above 0, also when the history marker does not work.

  Print every `Usage` event.

- [ ] **Step 3: Run it.**

Run: `cargo test -p paigasus-helikon-providers-anthropic --test live live_cache_hint -- --ignored --nocapture`
Expected: PASS. Copy the printed usage numbers into N5.

- [ ] **Step 4: If it fails,** record the numbers in N5, mark N5 "differs from the spec", and stop. Report to the coordinator before Task 8, because §10 of the spec depends on this result.

- [ ] **Step 5: Commit.**

```bash
git add crates/paigasus-helikon-providers-anthropic/tests/live.rs docs/superpowers/specs/2026-11-30-sma-791-anthropic-cache-notes.md
git commit -m "test(providers-anthropic): SMA-H probe the cache across three runs with thinking"
```

---

### Task 8: The breaking cascade, the full gates and the PR

**Files:**
- Modify: `crates/<crate>/CHANGELOG.md` under `## [Unreleased]` for core and for every crate with a normal dependency on core: `evals`, `mcp`, `providers-anthropic`, `providers-bedrock`, `providers-gemini`, `providers-litellm`, `providers-openai`, `runtime-actix`, `runtime-agentcore`, `runtime-axum`, `runtime-temporal`, `runtime-tokio`, `sessions-postgres`, `sessions-redis`, `sessions-sqlite`, `sessions-testkit`, `tools`, and the facade `paigasus-helikon`. Not `macros` (dev-dependency only) and not `cli` (exempt).

**Interfaces:**
- Consumes: Tasks 2–6.

- [ ] **Step 1: Write the upgrade notes.** Core: the three new fields, the new event, and the `ModelEvent::Usage` field ("add `cache_creation_input_tokens: None` to each construction; add `..` to each pattern"). Anthropic: "`input_tokens` now includes cache reads and cache writes". Each other crate: "Requires paigasus-helikon-core 0.9. No change to this crate's API."

- [ ] **Step 2: Run every gate.**

Run, in order: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-features --all-targets -- -D warnings`; `cargo test --workspace --all-features`; `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps`; `npx markdownlint-cli2`; `mdbook build docs/book`; `bash scripts/check-breaking-cascade-selftest.sh`.
Expected: each exits 0. `check-breaking-cascade.sh` passes on the PR, not locally before a version bump; run it locally only to read its notice.

- [ ] **Step 3: Commit.**

```bash
git add crates/*/CHANGELOG.md
git commit -m "docs(core): SMA-H add upgrade notes for the breaking core release"
```

- [ ] **Step 4: Push and open the PR.** Title: `feat(core)!: SMA-H add a cache hint, cache-write usage and last-call usage`. Body: a summary of N1–N5 (spec H0 "record the results in the PR"), the version table of this plan, and the residuals of the coordinator's report. No `SMA-791` in the title or body. End the body with the attribution line from the system reminder.

Expected: all required checks green (`fmt`, `clippy`, `test` ×3, `docs`, `doc-coverage`, `book-build`, `commits`, `pr-title`, `audit`, `deny`, `sessions-it`, `build-no-default-features`, `markdown-lint`).

---

### Task 9: H5 — release

**Files:** none (release-plz writes the versions and CHANGELOGs).

- [ ] **Step 1: Merge PR H** after review (squash; the title carries `!`).

- [ ] **Step 2: Read the release PR.** release-plz opens or updates `chore: release`. Check that each crate in the version table has a minor bump (core 0.9.0, facade 0.11.0, anthropic 0.5.0, testkit 0.4.0, runtime-tokio 0.4.0).

Run: `gh pr view <release-pr> --json files --jq '.files[].path' | grep Cargo.toml` and read each version diff.
Expected: no dependent of core has only a patch bump.

- [ ] **Step 3: Read the cascade guard on the release PR.** If `fmt` fails with "a crate has a breaking bump, but a dependent crate has none", follow `docs/runbooks/release-ascend.md` → "A breaking change in a crate with dependents": a new `!` PR that adds upgrade notes to the listed crates. Do not hand-edit the bot PR. Do not admin-merge a red guard.

- [ ] **Step 4: Merge the release PR** when all its checks are green (`audit` and `deny` can red on a new advisory: fix with a `chore(deps)` pin, per the Helikon `CLAUDE.md`).

- [ ] **Step 5: Verify the publish.**

Run: `for c in paigasus-helikon paigasus-helikon-core paigasus-helikon-providers-anthropic paigasus-helikon-sessions-testkit paigasus-helikon-runtime-tokio; do curl -s -A "release-check" "https://crates.io/api/v1/crates/$c" | jq -r '.crate.max_version'; done`
Expected: the five versions of Step 2. Also check that the "report release gaps" step of the `release-plz` run is green.

---

### Task 10: Record the released versions for PR A

**Files:**
- Modify: `docs/superpowers/plans/2026-11-30-sma-791-pr-h-helikon.md` (this file, in `paigasus-core`): append a section `## Release record`.

- [ ] **Step 1: Write the release record.** A table with the crates.io version of: `paigasus-helikon`, `paigasus-helikon-core`, `paigasus-helikon-providers-anthropic`, `paigasus-helikon-sessions-testkit`, `paigasus-helikon-runtime-tokio`. Add the merge commit of PR H, the release PR number, and the date. Add the pins that PR A must write in `rs/crates/services/paigasus-agent-host/Cargo.toml` (today `=0.10.0` facade, `=0.4.0` anthropic) and for `sessions-testkit` (today `=0.3.3`). Add the two contract changes that PR A must handle: `RunUsage` input now includes cached tokens; `TokenUsage.cache_creation_input_tokens` and `RunResult.last_call_usage` exist.

- [ ] **Step 2: Commit in `paigasus-core`.**

```bash
git add docs/superpowers/plans/2026-11-30-sma-791-pr-h-helikon.md
git commit -m "docs(rs): record the Helikon release that PR A pins"
```

---

## Release record

Date: 2026-11-30. PR 424 merged as squash commit `cc657531`. Release PR 426 merged as `3eccd481`.

| Crate | crates.io version |
|---|---|
| `paigasus-helikon` | 0.12.0 |
| `paigasus-helikon-core` | 0.9.0 |
| `paigasus-helikon-providers-anthropic` | 0.5.0 |
| `paigasus-helikon-sessions-testkit` | 0.4.0 |
| `paigasus-helikon-runtime-tokio` | 0.4.0 |

Pins for `rs/crates/services/paigasus-agent-host/Cargo.toml`:

| Crate | Old pin | New pin |
|---|---|---|
| `paigasus-helikon` | `=0.10.0` | `=0.12.0` |
| `paigasus-helikon-providers-anthropic` | `=0.4.0` | `=0.5.0` |
| `paigasus-helikon-sessions-testkit` (dev) | `=0.3.3` | `=0.4.0` |

Contract changes that PR A must handle:

- The `RunUsage` input now includes the cached tokens.
- `TokenUsage.cache_creation_input_tokens` and `RunResult.last_call_usage` exist.
