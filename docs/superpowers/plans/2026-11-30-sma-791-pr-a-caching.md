# SMA-791 PR A — Prompt caching, overhead budget and cache metrics: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The agent host sets three Anthropic cache breakpoints on every model request, measures and limits the fixed overhead of a run, and records cache and token metrics. The gateway records the cached tokens of its routes.

**Architecture:** A new core module `context.rs` holds the per-agent `ContextPolicy` and its partial-update type. Migration `m0007` stores the policy on `agent` and the cache-write count on `run`. The Helikon adapter turns the policy into a Helikon `CacheHint` per run. The history length for the third breakpoint comes from one memoized read of the session. Metrics live in a new adapter module. The gateway readers return cache counts, and the charge guard records them once.

**Tech Stack:** Rust 2024 (rust-version 1.95), Helikon (`paigasus-helikon`, `paigasus-helikon-providers-anthropic`), sea-orm on Postgres, tonic/prost, axum, `metrics` + `metrics-exporter-prometheus`, buf.

**Spec:** `docs/superpowers/specs/2026-11-30-sma-791-context-window-design.md` (§7 row A, §9 PR A half, §10, §11, §12). Read §5 and §16 too.

**Path aliases:** `HOST` = `rs/crates/services/paigasus-agent-host`, `CORE` = `rs/crates/libs/paigasus-agent-host-core`, `GW` = `rs/crates/services/paigasus-gateway`, `OBS` = `rs/crates/libs/paigasus-observability`. Every path is relative to the worktree root `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-791-context-window`.

## Global Constraints

- Helikon crates stay pinned with `=` versions. PR A consumes the PR H release only.
- `prompt_cache` values: `off`, `5m`, `1h`. Default `5m`.
- `overhead_budget_tokens`: 1 to 200000. Default 16000.
- On create, an absent policy field gets the default. On update, an absent policy field keeps its stored value.
- Proto: each policy field is `optional`. The enum has an `UNSPECIFIED` zero value. `UNSPECIFIED` means "absent".
- Request order stays: tools, instructions (system), stored history, one new user message (memory block, then events). The memory block never goes into the stored history: `prepare_rows` in `HOST/src/adapters/persistence/session_store.rs` does not change.
- `off` sets no cache hint. `5m` and `1h` set three breakpoints: `system`, `after_message` = the last stored-history message, `last_message`.
- The overhead estimate uses Helikon `HeuristicTokenCounter` (characters / 4). No count call.
- The overhead WARN is at most once per agent per 10 minutes. The breach counter counts every breach. The run continues.
- `uncached = input − cache_read − cache_write`, saturating at 0. `input_tokens` includes cached tokens (PR H, H2).
- Metrics have no agent label and no org label. Every counter label combination starts at zero.
- The gateway does not add `cache_control`, and the charge and the budgets do not change (AG4, N2).
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- `cargo clippy --workspace --all-targets -- -D warnings` must pass after each task. Dead code is a hard error: do not add a private item in one task that only a later task uses.
- A proto edit needs `buf format -w` and `moon run contracts:generate`. Commit the generated Rust and Python files.
- A new `*_pg` test binary goes into the Postgres group filter in `rs/.config/nextest.toml`.
- Conventional commits with scope `rs` or `contracts`. End each commit message with the attribution line that the coordinator gives.
- Do not install host software. Do not use `--no-verify`.
- Run cargo commands from `rs/` with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` first.

## Review Focus

1. **The `after_message` index counts the system item.** `ModelRequest.messages` starts with the `Item::System` of the instructions, then the stored history. An off-by-one puts the breakpoint on the new user message, which holds the memory block, so the next run reads nothing. Task 8 pins the index in a unit test and on the wire.
2. **A stored history that ends in a tool result.** Anthropic merges that tool result and the new user message into one user message. The breakpoint must sit on the tool-result block, not on the last block of the merged message. Task 8 has a wire test for it. If it fails, the defect is in PR H; report it to the coordinator.
3. **An update without policy fields after a model change.** The stored `overhead_budget_tokens` must be checked against the room of the NEW model. Task 5 has the test.
4. **Usage where cache tokens are larger than `input_tokens`.** A provider that does not follow H2 can send this. `uncached` must be 0, with no panic and no wrap. Task 9 has the test.
5. **gRPC `PROMPT_CACHE_UNSPECIFIED` sent explicitly, and an unknown enum number.** The first is "absent" and keeps the stored value. The second is `InvalidField("context.prompt_cache")`. Task 6 has both tests.

---

### Task 1: Bump the Helikon pins to the PR H release

**Files:**
- Modify: `HOST/Cargo.toml:48`, `HOST/Cargo.toml:52`, `HOST/Cargo.toml:115`
- Modify: `rs/Cargo.lock`
- Modify: `HOST/src/adapters/helikon/classify.rs` (only the module doc and new enum arms, if the new core adds variants)

**Interfaces:**
- Consumes: the PR H release. The names below are fixed for this plan:
  - `paigasus_helikon::core::{CacheHint, CacheBreakpoints, CacheTtl}`
  - `CacheHint::new(breakpoints: CacheBreakpoints, ttl: CacheTtl) -> CacheHint`
  - `#[non_exhaustive] CacheBreakpoints { pub system: bool, pub last_message: bool, pub after_message: Option<usize> }`, built with `CacheBreakpoints::none()` and the `const` builders `.with_system()`, `.with_last_message()`, `.with_after_message(index)` (PR H plan, Task 2). There is no `CacheBreakpoints::new`.
  - `CacheTtl::FiveMinutes`, `CacheTtl::OneHour`
  - `ModelSettings.cache: Option<CacheHint>`
  - `TokenUsage.cache_creation_input_tokens: u64` (the same type as its sibling fields; `TokenUsage` is `#[non_exhaustive]`)
  - `ModelEvent::Usage { cache_creation_input_tokens: Option<u32>, .. }`
  - `RunResult.last_call_usage: Option<TokenUsage>` (PR B uses it; PR A does not read it)
- Produces: a workspace that builds on the PR H release. No new host API.

| Crate | Old pin | New pin |
|---|---|---|
| `paigasus-helikon` | `=0.10.0` | `=<H-release:paigasus-helikon>` |
| `paigasus-helikon-providers-anthropic` | `=0.4.0` | `=<H-release:paigasus-helikon-providers-anthropic>` |
| `paigasus-helikon-sessions-testkit` (dev) | `=0.3.3` | `=<H-release:paigasus-helikon-sessions-testkit>`, only if PR H released it |

- [ ] **Step 1: Confirm the PR H names.** Read the PR H release notes and the new `paigasus-helikon-core` source in `~/.cargo/registry/src/*/paigasus-helikon-core-<version>/src/model.rs`. Check each name in the Interfaces block. If a name or a constructor differs, STOP and report the real names to the coordinator. The coordinator then edits Tasks 8 and 9 of this plan before they start.

- [ ] **Step 2: Change the three pins.** Use the table above. Run `cargo update -p paigasus-helikon -p paigasus-helikon-providers-anthropic` (add `-p paigasus-helikon-sessions-testkit` when you changed it).

- [ ] **Step 3: Build and fix the compile errors.**

Run: `cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS. If the new core adds a variant to `ModelError`, `AgentError`, `RunError` or `StopReason`, name it in `classify.rs` with the class that its meaning gives, and update the "Every variant that Helikon core X has is named" line to the new core version.

- [ ] **Step 4: Run the host tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast`
Expected: PASS. The fixtures `text_stream.sse` and `parallel_tool_use.sse` have zero cache tokens, so `input_tokens = 19` and `764` do not change. The test `the_request_has_the_key_the_version_the_model_and_the_limit` (`HOST/tests/gateway_model_pg.rs:288`) still passes: no host code sets `cache` yet.

- [ ] **Step 5: Run the supply-chain gates on the new lockfile.**

Run (repo root): `moon run repo:deny repo:osv repo:machete`
Expected: PASS. A new advisory on a transitive crate: use `cargo update -p <crate> --precise <fixed>`, not a waiver.

- [ ] **Step 6: Commit.**

```bash
git add rs/crates/services/paigasus-agent-host/Cargo.toml rs/Cargo.lock rs/crates/services/paigasus-agent-host/src/adapters/helikon/classify.rs
git commit -m "build(rs): bump the Helikon pins to the cache-hint release (SMA-791)"
```

---

### Task 2: The core context policy types

**Files:**
- Create: `CORE/src/context.rs`
- Modify: `CORE/src/lib.rs` (add `pub mod context;`)
- Modify: `CORE/src/ports.rs:266-273` (`RunCapabilities`)

**Interfaces:**
- Consumes: nothing.
- Produces (all `pub` in `paigasus_agent_host_core::context`):

```rust
pub const OVERHEAD_BUDGET_TOKENS_DEFAULT: u32 = 16_000;
pub const OVERHEAD_BUDGET_TOKENS_MIN: u32 = 1;
pub const OVERHEAD_BUDGET_TOKENS_MAX: u32 = 200_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PromptCache { Off, #[default] FiveMinutes, OneHour }
impl PromptCache {
    pub const ALL: [PromptCache; 3];
    pub fn as_str(self) -> &'static str;          // "off", "5m", "1h" (the column values)
    pub fn parse(text: &str) -> Option<Self>;     // the inverse of as_str, exact match
}

/// PR B adds `compaction`, `compact_at_tokens: Option<u32>`, `verbatim_runs`, `summary_max_tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextPolicy { pub prompt_cache: PromptCache, pub overhead_budget_tokens: u32 }
impl Default for ContextPolicy { /* FiveMinutes, 16000 */ }
impl ContextPolicy {
    /// The field rules. `Err` holds the field name for `InvalidField`.
    /// PR B adds its threshold rule here.
    pub fn validate(&self, limits: Option<ModelLimits>) -> Result<(), &'static str>;
}

/// A caller's write: `None` = absent. PR B adds one field per new policy field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextPolicyPatch { pub prompt_cache: Option<PromptCache>, pub overhead_budget_tokens: Option<u32> }
impl ContextPolicyPatch {
    pub fn apply_to(&self, base: &ContextPolicy) -> ContextPolicy;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits { pub max_output_tokens: u32, pub context_window_tokens: u32 }
impl ModelLimits {
    /// `context_window_tokens − max_output_tokens`, saturating: the largest input the model accepts.
    pub fn input_room(&self) -> u32;
}
```

- `RunCapabilities` gets a provided method: `fn model_limits(&self, model: &str) -> Option<ModelLimits> { None }`. A model with no limits (a test model) returns `None`.

`validate` rules, in this order:
1. `overhead_budget_tokens` not in `1..=200000` → `Err("overhead_budget_tokens")`.
2. `limits` is `Some(l)` and `overhead_budget_tokens >= l.input_room()` → `Err("overhead_budget_tokens")`. This is the PR A part of the §9 rule `overhead + summary < threshold ≤ room`.

- [ ] **Step 1: Write the failing tests** in `CORE/src/context.rs` (`#[cfg(test)] mod tests`).

```rust
#[test]
fn prompt_cache_texts_are_the_column_values() {
    let texts: Vec<_> = PromptCache::ALL.iter().map(|p| p.as_str()).collect();
    assert_eq!(texts, ["off", "5m", "1h"]);
    for p in PromptCache::ALL { assert_eq!(PromptCache::parse(p.as_str()), Some(p)); }
    for bad in ["", "5M", "10m", " 5m", "on"] { assert_eq!(PromptCache::parse(bad), None, "{bad:?}"); }
}

#[test]
fn the_default_policy_is_5m_and_16000() {
    assert_eq!(ContextPolicy::default(), ContextPolicy { prompt_cache: PromptCache::FiveMinutes, overhead_budget_tokens: 16_000 });
}

#[test]
fn an_empty_patch_keeps_the_base_and_a_set_field_replaces_it() {
    let base = ContextPolicy { prompt_cache: PromptCache::OneHour, overhead_budget_tokens: 900 };
    assert_eq!(ContextPolicyPatch::default().apply_to(&base), base);
    let p = ContextPolicyPatch { prompt_cache: Some(PromptCache::Off), overhead_budget_tokens: None };
    assert_eq!(p.apply_to(&base), ContextPolicy { prompt_cache: PromptCache::Off, overhead_budget_tokens: 900 });
    let p = ContextPolicyPatch { prompt_cache: None, overhead_budget_tokens: Some(5) };
    assert_eq!(p.apply_to(&base), ContextPolicy { prompt_cache: PromptCache::OneHour, overhead_budget_tokens: 5 });
}

#[test]
fn the_budget_range_and_the_room_rule_hold() {
    let with = |n| ContextPolicy { overhead_budget_tokens: n, ..ContextPolicy::default() };
    assert_eq!(with(0).validate(None), Err("overhead_budget_tokens"));
    assert_eq!(with(200_001).validate(None), Err("overhead_budget_tokens"));
    assert_eq!(with(1).validate(None), Ok(()));
    assert_eq!(with(200_000).validate(None), Ok(()));
    let limits = ModelLimits { max_output_tokens: 16_000, context_window_tokens: 200_000 };
    assert_eq!(limits.input_room(), 184_000);
    assert_eq!(with(183_999).validate(Some(limits)), Ok(()));
    assert_eq!(with(184_000).validate(Some(limits)), Err("overhead_budget_tokens"));
    let tiny = ModelLimits { max_output_tokens: 10, context_window_tokens: 5 };
    assert_eq!(tiny.input_room(), 0, "saturates");
}
```

- [ ] **Step 2: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host-core context`
Expected: FAIL (the module does not exist).

- [ ] **Step 3: Implement `context.rs` and the `RunCapabilities::model_limits` provided method.** Tests and other code construct `ContextPolicy` and `ContextPolicyPatch` with `..Default::default()` when they set only some fields, so that PR B can add fields with no churn.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host-core && cargo clippy -p paigasus-agent-host-core --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-agent-host-core/src/context.rs rs/crates/libs/paigasus-agent-host-core/src/lib.rs rs/crates/libs/paigasus-agent-host-core/src/ports.rs
git commit -m "feat(rs): add the per-agent context policy types (SMA-791)"
```

---

### Task 3: Migration m0007 and the stored policy and cache-write column

**Files:**
- Create: `HOST/src/adapters/persistence/migration/m0007_add_context_policy.rs`
- Modify: `HOST/src/adapters/persistence/migration/mod.rs`
- Modify: `CORE/src/agent.rs` (`AgentDefinition.context`), `CORE/src/registry.rs` (`AgentFields.context`), `CORE/src/run.rs` (`RunUsage.cache_creation_input_tokens`)
- Modify: `HOST/src/adapters/agents.rs` (`RESOLVE_SQL`, row mapping)
- Modify: `HOST/src/adapters/persistence/agent_registry.rs` (`agent_columns!`, insert, update, row mapping)
- Modify: `HOST/src/adapters/persistence/run_commit/commit.rs` (`RUN_DONE_SQL`, `run_done`)
- Modify: `HOST/src/adapters/helikon/classify.rs` (`usage()`)
- Modify: `HOST/src/application/agents/mod.rs` (`update` keeps the stored policy, see Step 5)
- Modify: `HOST/src/adapters/grpc/agent_service.rs`, `HOST/src/adapters/http/agents/dto.rs` (build `AgentFields` with `context: ContextPolicy::default()`)
- Modify every `AgentDefinition { .. }` and `AgentFields { .. }` literal: `HOST/src/adapters/helikon/mod.rs` tests, `HOST/src/application/agents/tests.rs`, `HOST/src/application/worker/test_fakes.rs`, `HOST/tests/agents_pg.rs`, `HOST/tests/run_session_pg.rs`, `HOST/tests/support/memory_registry.rs`, `HOST/tests/agent_registry_pg.rs`, `HOST/tests/worker_pool_pg.rs`
- Test: `HOST/tests/schema_pg.rs`, `HOST/tests/agent_registry_pg.rs`, `HOST/tests/agents_pg.rs`, `HOST/tests/run_commit_pg.rs`, `HOST/tests/memory_pg.rs`, `HOST/src/adapters/helikon/classify.rs`

**Interfaces:**
- Consumes: Task 2 (`ContextPolicy`, `PromptCache::{as_str, parse}`); Task 1 (`TokenUsage.cache_creation_input_tokens`).
- Produces:
  - `AgentDefinition { .., pub context: ContextPolicy }`
  - `AgentFields { .., pub context: ContextPolicy }` — what the registry stores (full policy, replace semantics).
  - `RunUsage { .., pub cache_creation_input_tokens: u64 }`
  - Migration `m0007_add_context_policy`. Columns: `agent.prompt_cache text NOT NULL DEFAULT '5m'` with `CONSTRAINT agent_prompt_cache_check CHECK (prompt_cache IN ('off','5m','1h'))`; `agent.overhead_budget_tokens integer NOT NULL DEFAULT 16000` with `CONSTRAINT agent_overhead_budget_tokens_check CHECK (overhead_budget_tokens BETWEEN 1 AND 200000)`; `run.cache_creation_input_tokens bigint` (nullable, as the other token columns). PR B adds `m0008`.
  - `RUN_DONE_SQL` writes `cache_creation_input_tokens = $10`.

- [ ] **Step 1: Write the failing schema tests** in `HOST/tests/schema_pg.rs`.

```rust
#[tokio::test]
async fn m0007_adds_the_policy_columns_with_their_defaults_and_checks() {
    // migrated db; insert an agent with raw_agent_sql (no policy columns)
    // assert: SELECT prompt_cache = '5m' AND overhead_budget_tokens = 16000 → true
    // assert_check_violation on UPDATE agent SET prompt_cache = '10m'
    // assert_check_violation on UPDATE agent SET overhead_budget_tokens = 0, and = 200001
    // assert: the run table has a nullable bigint column cache_creation_input_tokens
}

#[tokio::test]
async fn m0007_down_drops_the_three_columns() {
    // Migrator::down(&db, Some(1)); the three columns are gone; agent and run rows stay
}
```

Also raise each `Migrator::down` count that must pass through m0006 or lower by one: `schema_pg.rs:166` `Some(4)`→`Some(5)`, `:319` `Some(3)`→`Some(4)`, `:355` `Some(2)`→`Some(3)`, `:435` `Some(1)`→`Some(2)`, `memory_pg.rs:405` `Some(5)`→`Some(6)`. Update each `expect` text to name m0007 too. `schema_pg.rs:451` (count 5 after a failed m0006) does not change.

- [ ] **Step 2: Write the failing round-trip tests.**
  - `agent_registry_pg.rs`: `a_created_agent_stores_and_returns_its_policy` — create with `ContextPolicy { prompt_cache: PromptCache::OneHour, overhead_budget_tokens: 900 }`; `get` returns the same policy. `an_update_replaces_the_policy` — update with `PromptCache::Off`; `get` returns `Off` and `version` 2.
  - `agents_pg.rs` (the resolver): `the_resolver_reads_the_policy` — set `prompt_cache = '1h', overhead_budget_tokens = 7` by SQL; `resolve` returns them in `definition.context`.
  - `run_commit_pg.rs:162-175`: set `cache_creation_input_tokens: 4` in the `RunUsage` and add `AND cache_creation_input_tokens = 4` to the check. Add `AND cache_creation_input_tokens IS NULL` to the failed-run check at `:245`.
  - `classify.rs` unit test `the_usage_maps_the_cache_write_tokens`: a `TokenUsage` (built with `Default` then field sets) with `input_tokens 100, cached_input_tokens 60, cache_creation_input_tokens 30` maps to `RunUsage { input_tokens: 100, cached_input_tokens: 60, cache_creation_input_tokens: 30, .. }`.

- [ ] **Step 3: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast -E 'binary(schema_pg) | binary(agent_registry_pg) | binary(agents_pg) | binary(run_commit_pg) | binary(memory_pg) | test(classify)'`
Expected: FAIL (no field, no column).

- [ ] **Step 4: Implement the migration and the storage.**
  - `m0007_add_context_policy.rs`: the shape of `m0006` (`UP` and `DOWN` statement arrays). `DOWN` drops the three columns. Register it in `migration/mod.rs`.
  - `agent_columns!` adds `prompt_cache, overhead_budget_tokens`. `INSERT_AGENT_SQL` and `UPDATE_AGENT_SQL` write them as `$7, $8` and `$8, $9`. The row mapping reads `prompt_cache` with `PromptCache::parse`; an unknown text is `RegistryError::Store`. `overhead_budget_tokens` crosses as `i32` and converts with `u32::try_from` (error → `Store`).
  - `RESOLVE_SQL` selects `a.prompt_cache, a.overhead_budget_tokens`; a bad value is `RepositoryError::Store`.
  - `RunUsage.cache_creation_input_tokens`; `classify::usage` maps it; `run_done` binds it as `$10` with the same `big` clamp.

- [ ] **Step 5: Keep the stored policy on update until Task 5.** The transports do not send a policy yet, so they build `AgentFields` with `context: ContextPolicy::default()`. In `AgentAdmin::update`, replace `fields.context` with `row.definition.context` before the registry call, so an update does not reset a stored policy. Task 5 replaces this with the patch.

- [ ] **Step 6: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 7: Commit.**

```bash
git add rs/crates/libs/paigasus-agent-host-core rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): store the agent context policy and the cache-write tokens in m0007 (SMA-791)"
```

---

### Task 4: `[[models]].context_window_tokens` and the model limits

**Files:**
- Modify: `HOST/src/config.rs:566-576` (`ModelConfig`), `:1204-1236` (`validate_models`), tests at `:2430` and `:2612`
- Modify: `HOST/src/adapters/helikon/model_registry.rs`
- Modify: `HOST/src/adapters/helikon/gateway_model.rs:166-190` (`register`) and its tests
- Modify: `HOST/src/adapters/helikon/capabilities.rs` (`model_limits`)
- Modify: `HOST/src/adapters/helikon/runner.rs:58` (reads `limits(..).map(|l| l.max_output_tokens)`)
- Modify: `HOST/tests/gateway_model_pg.rs:76-81`, `HOST/tests/gateway_e2e_pg.rs:28`, and every other `[[models]]` TOML in tests (`grep -rn "max_output_tokens" HOST/tests HOST/src`)
- Modify: `HOST/README.md:32-33`, `:131-136`; `HOST/agent-host.toml.example:50-55`

**Interfaces:**
- Consumes: Task 2 `ModelLimits`, `RunCapabilities::model_limits`.
- Produces:
  - `ModelConfig { .., pub context_window_tokens: u32 }` — required.
  - `ModelRegistry::register_with_limits(&mut self, id: impl Into<String>, model: SharedModel, limits: ModelLimits)` replaces `register_with_limit`.
  - `ModelRegistry::limits(&self, id: &str) -> Option<ModelLimits>` replaces `max_output_tokens(id)`. `register` (no limits) removes the limits of a replaced id, as today.
  - `HelikonCapabilities::model_limits` returns `self.models.limits(model)`.

Validation rule: `context_window_tokens` is required, and `max_output_tokens + 2 ≤ context_window_tokens ≤ 2_000_000` (the room is at least 2, so a budget of 1 fits). A value out of range is `ConfigError::ValueOutOfRange { key: "models.context_window_tokens", value, min: u64::from(max_output_tokens) + 2, max: 2_000_000 }`. Check it after the `max_output_tokens` range check.

- [ ] **Step 1: Write the failing tests.**
  - `config.rs`: `context_window_tokens_is_required_and_leaves_room_for_a_budget` — without the key the load fails and the error names `context_window_tokens`; with `max_output_tokens = 16000`: `16000` → `Err(ValueOutOfRange { min: 16002, max: 2_000_000, value: 16000, .. })`, `16001` → `Err` (same `min`), `16002` → `Ok`, `2_000_000` → `Ok`, `2_000_001` → `Err`. Add `context_window_tokens = 200000` to the `MODEL` constant.
  - `model_registry.rs`: rename `a_limit_is_stored_per_model` to `limits_are_stored_per_model`, assert `registry.limits("m") == Some(ModelLimits { max_output_tokens: 512, context_window_tokens: 8192 })` and `limits("n") == None`. Update `register_removes_the_limit_of_a_replaced_model` to `limits`.
  - `capabilities.rs`: `model_limits_come_from_the_registry` — a registry with `register_with_limits("m", .., limits)` gives `Some(limits)`; an id from `register` gives `None`; an unknown id gives `None`.
  - `gateway_model.rs` `register_registers_each_entry_with_its_limit`: the `entry` helper adds `"context_window_tokens": 200000`; assert `limits("a")` holds both values.

- [ ] **Step 2: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host config model_registry capabilities gateway_model`
Expected: FAIL.

- [ ] **Step 3: Implement** the field, the rule, the registry change, `register` (pass `ModelLimits { max_output_tokens: entry.max_output_tokens, context_window_tokens: entry.context_window_tokens }`), `model_limits`, and the runner read.

- [ ] **Step 4: Update the docs.** README configuration table: add a `models.context_window_tokens` row ("none (required)", "The context window of the model, in tokens. It must be at least `models.max_output_tokens` + 2 and at most 2000000."). Add the key to the `[[models]]` list at `:131-136` and to `agent-host.toml.example`.

- [ ] **Step 5: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 6: Commit.**

```bash
git add rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): require context_window_tokens for each gateway model (SMA-791)"
```

---

### Task 5: Partial updates and policy validation in `AgentAdmin`

**Files:**
- Modify: `CORE/src/registry.rs` (add `AgentWrite`)
- Modify: `HOST/src/application/agents/mod.rs` (`create`, `update`, `check_fields`)
- Modify: `HOST/src/adapters/grpc/agent_service.rs`, `HOST/src/adapters/http/agents/dto.rs` (build `AgentWrite` with `context: ContextPolicyPatch::default()`)
- Test: `HOST/src/application/agents/tests.rs`

**Interfaces:**
- Consumes: Task 2 (`ContextPolicyPatch::apply_to`, `ContextPolicy::validate`, `RunCapabilities::model_limits`), Task 3 (`AgentFields.context`).
- Produces:

```rust
/// The fields that a caller sends. `context` holds only the fields that the caller set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWrite { pub name: String, pub model_id: String, pub instructions: String, pub tool_names: Vec<String>, pub context: ContextPolicyPatch }
impl AgentWrite {
    /// The stored fields: `context` applied to `base`.
    pub fn resolve(self, base: &ContextPolicy) -> AgentFields;
}
```

- `AgentAdmin::create(&self, caller, org, write: AgentWrite)` resolves on `ContextPolicy::default()`.
- `AgentAdmin::update(&self, caller, agent, version, write: AgentWrite)` resolves on `row.definition.context`. Remove the Task 3 Step 5 override.
- `check_fields(&self, fields: &AgentFields)` runs its current rules, then `fields.context.validate(self.capabilities.model_limits(&fields.model_id))`, mapped to `AdminError::InvalidField(field)`. The policy rule runs last, after the tool rule.
- No extra version check is needed: the row that `update` reads has a version at or above the caller's version, and the registry writes only when the current version equals the caller's version. So the merge base is always the version that the caller read.

- [ ] **Step 1: Write the failing tests** in `tests.rs`. `fields()` becomes a helper that returns `AgentWrite`. Add the models `w10k` and `w2k` to `FakeCapabilities::has_model`. `FakeCapabilities::model_limits` returns `Some(ModelLimits { max_output_tokens: 1_000, context_window_tokens: 11_000 })` for `w10k` (room 10000), `Some(ModelLimits { max_output_tokens: 1_000, context_window_tokens: 3_000 })` for `w2k` (room 2000), and `None` for every other model. So the existing tests on `m1`, `g1` and `g2` keep their results.

```rust
#[tokio::test] async fn a_create_without_context_stores_the_defaults()        // model m1 (no limits), empty patch → stored context == ContextPolicy::default()
#[tokio::test] async fn the_default_budget_above_the_room_is_invalid()        // model w10k, empty patch (16000 ≥ 10000) → InvalidField("overhead_budget_tokens")
#[tokio::test] async fn a_create_with_context_stores_it()                      // patch {OneHour, 900} → stored {OneHour, 900}
#[tokio::test] async fn an_update_without_context_keeps_the_stored_policy()   // create {Off, 900}; update name only → stored {Off, 900}
#[tokio::test] async fn an_update_with_one_field_changes_only_that_field()    // create {Off, 900}; update {prompt_cache: Some(OneHour)} → {OneHour, 900}
#[tokio::test] async fn an_out_of_range_budget_is_invalid()                   // 0 and 200001 → InvalidField("overhead_budget_tokens"); registry not called
#[tokio::test] async fn a_budget_at_the_room_of_the_model_is_invalid()        // w10k: 10000 → InvalidField, 9999 → Ok
#[tokio::test] async fn a_model_change_checks_the_stored_budget_against_the_new_room() // create on w10k with 5000; update model to w2k with no context → InvalidField("overhead_budget_tokens"); row unchanged (Review Focus 3)
#[tokio::test] async fn a_caller_without_the_right_gets_forbidden_for_a_bad_budget()   // the §6.5 order: Forbidden before InvalidField
```

The default budget 16000 is above the room of a model with a window of 16000 + `max_output_tokens` or less. Such an agent needs an explicit smaller budget. This is intended.

- [ ] **Step 2: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host application::agents`
Expected: FAIL.

- [ ] **Step 3: Implement** `AgentWrite`, `resolve`, the admin changes, and the transport changes. Adapt the existing tests in `tests.rs` from `AgentFields` to `AgentWrite`. Registry-side literals keep `AgentFields`.

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-agent-host-core/src/registry.rs rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): validate the context policy and keep absent fields on update (SMA-791)"
```

---

### Task 6: The proto contract and the gRPC mapping

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto`
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/paigasus/agents/v1/paigasus.agents.v1.rs`, `…/paigasus.agents.v1.tonic.rs`, `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/agents/v1/__init__.py`
- Modify: `HOST/src/adapters/grpc/agent_service.rs`
- Test: `HOST/tests/agents_grpc.rs`, unit tests in `agent_service.rs`

**Interfaces:**
- Consumes: Task 5 (`AgentWrite`, `ContextPolicyPatch`).
- Produces (proto, package `paigasus.agents.v1`):

```proto
// The prompt cache setting of an agent (SMA-791).
enum PromptCache {
  PROMPT_CACHE_UNSPECIFIED = 0;
  PROMPT_CACHE_OFF = 1;
  PROMPT_CACHE_FIVE_MINUTES = 2;
  PROMPT_CACHE_ONE_HOUR = 3;
}

// The context policy of an agent. In a request, an absent field (or UNSPECIFIED) gets the
// default on create and keeps the stored value on update. In an `Agent`, every field is set.
message ContextPolicy {
  optional PromptCache prompt_cache = 1;
  optional uint32 overhead_budget_tokens = 2;
  // PR B adds fields 3 and up.
}
```

`Agent.context = 11`, `CreateAgentRequest.context = 6`, `UpdateAgentRequest.context = 7` (all `ContextPolicy`).

- gRPC helpers in `agent_service.rs`:
  - `fn context_patch(policy: Option<ContextPolicy>) -> Result<ContextPolicyPatch, AdminError>`: `None` or `Some(0)` → `None`; `1..=3` → the value; any other number → `InvalidField("context.prompt_cache")`.
  - `agent_message` fills `context` with both fields set.

- [ ] **Step 1: Edit the proto, then format and generate.**

Run (repo root): `( cd contracts && buf format -w ) && moon run contracts:generate contracts:lint contracts:breaking`
Expected: PASS, and `git status` shows the three generated files changed.

- [ ] **Step 2: Write the failing tests.**
  - Unit: `an_unspecified_or_absent_prompt_cache_is_absent`, `an_unknown_prompt_cache_number_is_an_invalid_field` (`Some(9)` → `InvalidField("context.prompt_cache")`), `each_enum_value_maps_to_its_prompt_cache`.
  - `agents_grpc.rs`: `create_without_context_answers_the_defaults` (the `Agent.context` has `prompt_cache = FIVE_MINUTES`, `overhead_budget_tokens = 16000`); `update_with_only_overhead_keeps_the_prompt_cache` (create with `ONE_HOUR`; update with `overhead_budget_tokens = 800` only → `ONE_HOUR`, 800); `an_explicit_unspecified_keeps_the_stored_value`; `a_budget_of_zero_is_invalid_argument`.

- [ ] **Step 3: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test agents_grpc && cargo nextest run -p paigasus-agent-host grpc`
Expected: FAIL.

- [ ] **Step 4: Implement** the mapping.

- [ ] **Step 5: Run the tests and the Python checks of the generated file.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`, then (repo root) `moon run contracts:fmt`
Expected: PASS. Run `/opt/homebrew/bin/bash ci/ruff/run.sh` (bash 4+) for the regenerated Python file; expect PASS.

- [ ] **Step 6: Commit.**

```bash
git add contracts/proto/paigasus/agents/v1/agents.proto rs/crates/libs/paigasus-proto/src/generated py/packages/paigasus-proto/src/paigasus_proto/generated rs/crates/services/paigasus-agent-host
git commit -m "feat(contracts): add the agent context policy to AgentService (SMA-791)"
```

---

### Task 7: The REST body and answer

**Files:**
- Modify: `HOST/src/adapters/http/agents/dto.rs`
- Modify: `HOST/README.md` (the Agent API section, `:276-325`)
- Test: `HOST/tests/agents_http.rs`, unit tests in `dto.rs`

**Interfaces:**
- Consumes: Task 5 (`AgentWrite`).
- Produces:
  - `CreateBody` and `UpdateBody` get `#[serde(default)] pub context: ContextBody`.
  - `#[derive(Debug, Default, Deserialize)] #[serde(deny_unknown_fields)] pub struct ContextBody { pub prompt_cache: Option<PromptCacheBody>, pub overhead_budget_tokens: Option<u32> }`
  - `PromptCacheBody` is a serde enum with the renames `"off"`, `"5m"`, `"1h"`. Another value fails the body parse, so the answer is `invalid-request-schema` (400), as other shape errors are.
  - `CreateBody::write(&self) -> AgentWrite` and `UpdateBody::write(&self) -> AgentWrite` replace `fields()`.
  - `agent_json` adds `"context": {"prompt_cache": "5m", "overhead_budget_tokens": 16000}` (the stored values, from `PromptCache::as_str`).

- [ ] **Step 1: Write the failing tests.**
  - Unit: `an_absent_context_is_an_empty_patch`, `a_context_with_one_field_sets_only_that_field`, `an_unknown_context_key_is_refused`, `the_agent_json_holds_the_context`.
  - `agents_http.rs`: `a_create_answers_the_default_context`; `a_patch_without_context_keeps_the_stored_policy`; `a_patch_with_prompt_cache_off_changes_only_it`; `prompt_cache_10m_is_invalid_request_schema`; `overhead_budget_tokens_0_is_invalid_field` (the error metadata names `overhead_budget_tokens`).

- [ ] **Step 2: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --test agents_http && cargo nextest run -p paigasus-agent-host dto`
Expected: FAIL.

- [ ] **Step 3: Implement** the body, the answer and the README example (one create body with `context`, and one sentence on the partial-update rule).

- [ ] **Step 4: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): accept and answer the context policy in the REST agent API (SMA-791)"
```

---

### Task 8: The cache hint on every model request

**Files:**
- Create: `HOST/src/adapters/helikon/cache.rs`
- Modify: `HOST/src/adapters/helikon/mod.rs` (`pub mod cache;`, `build_agent`)
- Modify: `HOST/src/adapters/helikon/session.rs` (memoized read, `history_len`)
- Modify: `HOST/src/adapters/helikon/runner.rs`
- Create: `HOST/tests/support/session.rs` (move `Fixture` and `fixture()` from `run_session_pg.rs`)
- Modify: `HOST/tests/support/fake_gateway.rs` (`Recorded.raw: Vec<u8>`)
- Create: `HOST/tests/prompt_cache_pg.rs`
- Modify: `HOST/tests/gateway_model_pg.rs:288`, `HOST/tests/run_session_pg.rs`
- Modify: `rs/.config/nextest.toml:201` (add `binary(prompt_cache_pg)`)
- Modify: `HOST/README.md:138` ("The agent host sends no `cache_control`" → the three breakpoints and the `prompt_cache` setting)

**Interfaces:**
- Consumes: Task 1 (`CacheHint`, `CacheBreakpoints`, `CacheTtl`, `ModelSettings.cache`), Task 3 (`AgentDefinition.context`), Task 4 (`ModelRegistry::limits`).
- Produces:

```rust
// adapters/helikon/cache.rs
/// The cache hint of one request. `None` for `PromptCache::Off`. `history_len` is the number of
/// projected items of the stored history. `has_system` is true when the instructions are not
/// empty: Helikon then puts one `Item::System` before the history in `ModelRequest.messages`.
/// `after_message` is `Some(history_len - 1 + usize::from(has_system))`, or `None` for an empty history.
pub fn cache_hint(policy: PromptCache, has_system: bool, history_len: usize) -> Option<CacheHint>;

// adapters/helikon/session.rs
impl PgRunSession {
    /// The number of items that `project` makes from the committed events. It reads the
    /// committed events once; `events` and `snapshot` reuse that read.
    pub async fn history_len(&self) -> Result<usize, SessionError>;
}

// adapters/helikon/mod.rs
pub fn build_agent(def: &AgentDefinition, model: SharedModel, max_output_tokens: Option<u32>, history_len: usize, ws: Arc<Mutex<MemoryWorkspace>>) -> LlmAgent<(), SharedModel, String>;
```

- `build_agent` always sets `ModelSettings`: `max_output_tokens` as today, and `cache = cache_hint(def.context.prompt_cache, !def.instructions.is_empty(), history_len)`. PR B calls it with the history length of the flush or summary request.
- `PgRunSession` keeps the committed events in a `tokio::sync::OnceCell<Vec<SessionEvent>>` (`get_or_try_init`). A fresh thread fills it with an empty list and reads nothing.
- `HelikonAgentRunner::run`: after the model lookup and before `build_agent`, call `session.history_len()`. An error gives `RunEnd::Transient { error: replace_nul(&format!("the session of the thread cannot be read: {e}")), retry_after: None }` with no rows. The test `a_session_read_error_is_transient` still finds `from_the_future` in the text.

- [ ] **Step 1: Write the failing unit tests.**

```rust
// cache.rs
#[test] fn off_gives_no_hint() { assert!(cache_hint(PromptCache::Off, true, 5).is_none()); }
#[test] fn five_minutes_sets_three_breakpoints_after_the_system_item() {
    let h = cache_hint(PromptCache::FiveMinutes, true, 4).expect("a hint");
    assert_eq!((h.breakpoints.system, h.breakpoints.last_message, h.breakpoints.after_message), (true, true, Some(4)));
    assert_eq!(h.ttl, CacheTtl::FiveMinutes);
}
#[test] fn one_hour_uses_the_one_hour_ttl() { assert_eq!(cache_hint(PromptCache::OneHour, true, 1).unwrap().ttl, CacheTtl::OneHour); }
#[test] fn an_empty_history_has_no_after_message() { assert_eq!(cache_hint(PromptCache::FiveMinutes, true, 0).unwrap().breakpoints.after_message, None); }
#[test] fn no_system_item_moves_the_index_back_by_one() { assert_eq!(cache_hint(PromptCache::FiveMinutes, false, 4).unwrap().breakpoints.after_message, Some(3)); }

// mod.rs
#[test] fn build_agent_sets_the_cache_hint_of_the_policy()   // def.context.prompt_cache = OneHour, history 2 → agent.model_settings.cache == cache_hint(OneHour, true, 2)
#[test] fn build_agent_sets_no_hint_for_off()                // Off → agent.model_settings.cache.is_none()
```

The PR H fields are `pub`, so read them directly. To compare whole values, use `CacheHint::new(CacheBreakpoints::none().with_system().with_last_message().with_after_message(4), CacheTtl::FiveMinutes)`.

- [ ] **Step 2: Write the failing session test** in `run_session_pg.rs`: `history_len_counts_the_projected_rows_and_reads_once` — write 2 rows, `history_len()` is 2; then write a third row in a new transaction; `history_len()` and `snapshot().messages.len()` on the SAME session stay 2 (one read); a NEW session gives 3.

- [ ] **Step 3: Write the failing wire tests** in `HOST/tests/prompt_cache_pg.rs`. Each test: a migrated Postgres, `support::session::fixture`, a `FakeGateway` with `Reply::Sse(TEXT_STREAM)`, a registry from `gateway_model::register` (copy `register_on` from `gateway_model_pg.rs`), and `HelikonAgentRunner::run` with a `RunSpec` whose `AgentDefinition` holds the policy. Stored rows come from Helikon `SessionEvent` values through `to_session_row` and `write_session`: a user message `"stored-0"`, an assistant tool call `memory` with args `json!({"zeta": 1, "alpha": {"y": 2, "b": 3}})`, its tool result, and an assistant text `"stored-tail"`.

```rust
async fn two_runs_over_the_same_rows_send_identical_bytes()
    // 5m policy; run the same spec twice (each run makes a new PgRunSession, so it reads jsonb again)
    // assert_eq!(fake.requests()[0].raw, fake.requests()[1].raw)
async fn the_request_has_three_breakpoints_with_the_agent_ttl()
    // for (policy, want) in [(FiveMinutes, json!({"type":"ephemeral"})), (OneHour, json!({"type":"ephemeral","ttl":"1h"}))]:
    //   body = the parsed raw body; count of "cache_control" in raw == 3
    //   the last block of body["system"] has cache_control == want
    //   the last block of the message that holds "stored-tail" has cache_control == want
    //   the last block of the last message (it holds the events text) has cache_control == want
    //   no block of the user message that holds the memory text has cache_control, except the last block of that message
async fn a_fresh_thread_has_two_breakpoints()
    // fresh_thread = true → count == 2 (system, last message)
async fn prompt_cache_off_sends_no_cache_control()
    // Off → raw holds no "cache_control"
async fn a_history_that_ends_in_a_tool_result_marks_that_block()
    // stored rows end with the tool result (no "stored-tail"); the tool_result block has cache_control,
    // and the last block of the same user message (the events text) has it too; count == 3
```

Add `raw: Vec<u8>` to `Recorded` in `fake_gateway.rs` (the request bytes as received). Add `binary(prompt_cache_pg)` to the filter at `rs/.config/nextest.toml:201`.

- [ ] **Step 4: Change the old wire assertion.** `gateway_model_pg.rs:288`: the agent of that test has the default policy and a fresh thread, so assert `first.body.to_string().matches("cache_control").count() == 2`.

- [ ] **Step 5: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast -E 'binary(prompt_cache_pg) | binary(run_session_pg) | binary(gateway_model_pg) | test(cache) | test(build_agent)'`
Expected: FAIL.

- [ ] **Step 6: Implement** `cache.rs`, the memoized session read, `build_agent`, and the runner change. Update the README line.

- [ ] **Step 7: Run the tests.**

Run: `cargo nextest run -p paigasus-agent-host --no-fail-fast && cargo clippy -p paigasus-agent-host --all-targets -- -D warnings`
Expected: PASS. If only `a_history_that_ends_in_a_tool_result_marks_that_block` fails, and the breakpoint is on the events block only, report it to the coordinator as a PR H translator defect. Do not work around it in the host.

- [ ] **Step 8: Commit.**

```bash
git add rs/.config/nextest.toml rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): set three Anthropic cache breakpoints on every agent run (SMA-791)"
```

---

### Task 9: Agent host token metrics and the overhead budget

**Files:**
- Modify: `OBS/src/names.rs` (four names, `ALL`, a registration test)
- Modify: `OBS/src/lib.rs` (token buckets for the overhead histogram)
- Create: `HOST/src/adapters/helikon/context_metrics.rs`
- Modify: `HOST/src/adapters/helikon/mod.rs` (`pub mod context_metrics;`), `HOST/src/adapters/helikon/runner.rs`
- Modify: `HOST/src/main.rs:528+` (describe the four families; call `prime_context_metrics()` after `describe_agent_host_metrics()`)
- Modify: `HOST/README.md` (a metrics paragraph with the cache-hit ratio expression)

**Interfaces:**
- Consumes: Task 1 (`TokenUsage` fields), Task 3 (`AgentDefinition.context`), Task 8 (the runner flow).
- Produces:

```rust
// OBS/src/names.rs
/// Input tokens of agent model calls. Labels: `kind` (`uncached`, `cache_read`, `cache_write`), `phase` (`run`; PR B adds `flush`, `summary`).
pub const AGENT_HOST_INPUT_TOKENS_TOTAL: &str = "agent_host_input_tokens_total";
/// Output tokens of agent model calls. Label: `phase`.
pub const AGENT_HOST_OUTPUT_TOKENS_TOTAL: &str = "agent_host_output_tokens_total";
/// The estimated fixed overhead of one run, in tokens (instructions, tools, run-start memory). No label.
pub const AGENT_HOST_RUN_OVERHEAD_TOKENS: &str = "agent_host_run_overhead_tokens";
/// Runs whose fixed overhead is above the budget of the agent. No label.
pub const AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL: &str = "agent_host_overhead_budget_breaches_total";

// OBS/src/lib.rs
/// Buckets of the token histograms.
const TOKEN_BUCKETS: &[f64] = &[500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0, 32_000.0, 64_000.0, 128_000.0];
// init(): .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_RUN_OVERHEAD_TOKENS.to_owned()), TOKEN_BUCKETS)

// HOST/src/adapters/helikon/context_metrics.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsagePhase { Run }                      // PR B adds Flush, Summary
impl UsagePhase { pub const ALL: [UsagePhase; 1]; pub fn as_label(self) -> &'static str; }
pub const INPUT_KINDS: [&str; 3] = ["uncached", "cache_read", "cache_write"];
/// Every (kind, phase) of the input counter and every phase of the output counter at 0, and the breach counter at 0.
pub fn prime_context_metrics();
/// Adds one call's or one run's usage to the two counters. `uncached` saturates at 0.
pub fn record_usage(phase: UsagePhase, usage: &TokenUsage);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverheadParts { pub instructions: u64, pub tools: u64, pub memory: u64 }
impl OverheadParts { pub fn total(&self) -> u64; }
/// `HeuristicTokenCounter` over each part. `tools` is the sum over the JSON text of each `ToolDef`.
pub fn estimate_overhead(instructions: &str, tools: &[ToolDef], memory: Option<&str>) -> OverheadParts;

pub const OVERHEAD_WARN_INTERVAL: Duration = Duration::from_secs(600);
/// The last WARN time per agent uuid.
#[derive(Default)]
pub struct OverheadWarnings { /* Mutex<HashMap<Uuid, Instant>> */ }
impl OverheadWarnings {
    /// True at the first breach of `agent`, and then when `now` is at least 10 minutes after the last true answer.
    pub fn should_warn(&self, agent: Uuid, now: Instant) -> bool;
}
/// Records the histogram. When `parts.total() > budget`: the breach counter + 1, and one WARN when `should_warn`.
pub fn check_overhead(agent: &AgentDefinition, parts: OverheadParts, warnings: &OverheadWarnings, now: Instant);
```

- `HelikonAgentRunner` gets a field `overhead: OverheadWarnings` (made in `new`). In `run`: after `build_agent`, compute `estimate_overhead(&def.instructions, &tool_defs, spec.turn.memory.as_deref())` with `tool_defs` from `agent.tools.iter().map(|t| ToolDef::from_tool(t.as_ref()))`, then `check_overhead(.., Instant::now())`. Keep a clone of `turn.memory` before `user_message` takes the turn. After `TokioRunner.run`: when the result is `Ok(r)`, call `record_usage(UsagePhase::Run, &r.usage)` before `classify`. An `Err` records no usage.
- The WARN fields: `agent` (the canonical PRN), `instructions_tokens`, `tools_tokens`, `memory_tokens`, `total_tokens`, `budget_tokens`. The message: `"the fixed overhead of a run is over the budget of the agent"`.

- [ ] **Step 1: Write the failing tests.**

```rust
// names.rs
#[test] fn the_agent_host_context_families_are_registered()   // the four names are in ALL

// lib.rs (OBS)
#[test] fn the_overhead_histogram_has_token_buckets()          // record 3000.0 on the local recorder of a builder with the same buckets; render holds le="4000"

// context_metrics.rs (use metrics_util::debugging::DebuggingRecorder with metrics::with_local_recorder, as application/ingest.rs does)
#[test] fn prime_sets_every_series_to_zero()                   // (uncached|cache_read|cache_write, run) = 0; output{run} = 0; breaches = 0
#[test] fn record_usage_splits_the_input_kinds()               // input 1000, cached 600, cache_creation 300, output 50 → uncached 100, cache_read 600, cache_write 300, output 50
#[test] fn cache_tokens_above_input_give_zero_uncached()       // input 100, cached 90, cache_creation 30 → uncached 0, no panic (Review Focus 4)
#[test] fn estimate_overhead_is_characters_over_four()        // instructions "abcdefgh" → 2; memory None → 0; memory "abc" → 1; tools = ceil(json chars / 4) of each ToolDef
#[test] fn should_warn_once_per_ten_minutes_per_agent()       // t0 true; t0+599s false; t0+600s true; another agent at t0+1s true
#[tokio::test] async fn a_breach_counts_every_time_and_warns_once() // budget 10, total 20, three calls at t0, t0+1s, t0+2s → breaches 3, one WARN line (paigasus_logging::test_support::capture_logs) that names the agent PRN and the three parts
#[test] fn no_breach_at_the_budget()                           // total == budget → breaches 0, histogram recorded once
```

- [ ] **Step 2: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-observability -p paigasus-agent-host --no-fail-fast -E 'test(context) | test(overhead) | test(names)'`
Expected: FAIL.

- [ ] **Step 3: Implement** the names, the buckets, the module, the runner wiring, and the `main.rs` describe and prime calls.

- [ ] **Step 4: Document the metrics** in the README. Add the four names, their labels, and the ratio as a PromQL expression (spec §12; not a recording rule, so no rule file changes):

```promql
sum(rate(agent_host_input_tokens_total{kind="cache_read",phase="run"}[1h]))
/
sum(rate(agent_host_input_tokens_total{phase="run"}[1h]))
```

State that a failed run reports no usage, so the ratio counts only runs that ended with usage.

- [ ] **Step 5: Run the tests and the drift gate.**

Run: `cargo nextest run -p paigasus-observability -p paigasus-agent-host --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`, then (repo root) `moon run repo:observability-drift`
Expected: PASS.

- [ ] **Step 6: Commit.**

```bash
git add rs/crates/libs/paigasus-observability rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): record agent token and cache metrics and warn on the overhead budget (SMA-791)"
```

---

### Task 10: Gateway cache-token metrics

**Files:**
- Modify: `OBS/src/names.rs` (`GATEWAY_CACHE_TOKENS_TOTAL`, `ALL`, the gateway limit registration test)
- Modify: `GW/src/application/charge_guard.rs` (`CacheTokens`, `set_cache_tokens`, record in `Drop`)
- Modify: `GW/src/adapters/http/usage.rs` (chat readers, `StreamUsage::cache_tokens`, `CACHE_SERIES`, `prime_cache_metrics`)
- Modify: `GW/src/adapters/http/responses_usage.rs`, `GW/src/adapters/http/anthropic_usage.rs`
- Modify: `GW/src/adapters/http/pipeline.rs:70-98` (`Endpoint.non_stream_cache`), `:238-245`
- Modify: `GW/src/adapters/http/chat.rs`, `responses.rs`, `messages.rs` (the new `Endpoint` field)
- Modify: `GW/src/adapters/http/relay.rs` (`feed_scan`, `finish_scan`)
- Modify: `GW/src/adapters/limits/mod.rs:49` (call `prime_cache_metrics()` next to `prime_metrics`)
- Modify: `GW/src/main.rs:~302` (describe the family)
- Test: the unit tests of each file, `GW/tests/limits_metrics_prime.rs`

**Interfaces:**
- Consumes: nothing from earlier tasks.
- Produces:

```rust
// OBS/src/names.rs
/// Cached input tokens that an upstream reported. Labels: `route` (`chat_completions`, `responses`, `messages`), `kind` (`read`, `write`; the OpenAI routes report only `read`). Recorded by the charge guard, so only with `[limits]`.
pub const GATEWAY_CACHE_TOKENS_TOTAL: &str = "gateway_cache_tokens_total";

// GW/src/application/charge_guard.rs
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheTokens { pub read: Option<u64>, pub write: Option<u64> }
impl ChargeGuard { pub fn set_cache_tokens(&mut self, cache: CacheTokens); }
// Drop: when the phase is Sent, add `read` and `write` (when Some) to the counter with route = self.endpoint. Once per guard.

// GW/src/adapters/http/usage.rs
pub const CACHE_SERIES: [(&str, &str); 4] = [("chat_completions", "read"), ("responses", "read"), ("messages", "read"), ("messages", "write")];
pub fn prime_cache_metrics();                       // each pair at 0
pub fn non_stream_cache(body: &[u8]) -> CacheTokens; // chat: /usage/prompt_tokens_details/cached_tokens
impl UsageScanner { pub fn cache_tokens(&self) -> CacheTokens; } // the last usage record wins
impl StreamUsage { pub fn cache_tokens(&self) -> CacheTokens; }

// responses_usage.rs
pub fn non_stream_cache(body: &[u8]) -> CacheTokens;          // /usage/input_tokens_details/cached_tokens
impl ResponsesUsageScanner { pub fn cache_tokens(&self) -> CacheTokens; } // /response/usage/input_tokens_details/cached_tokens of a terminal record

// anthropic_usage.rs
pub fn non_stream_cache(body: &[u8]) -> CacheTokens;          // usage.cache_read_input_tokens → read, usage.cache_creation_input_tokens → write
impl AnthropicUsageScanner { pub fn cache_tokens(&self) -> CacheTokens; } // the Counts fields; default when no message_start

// pipeline.rs Endpoint
pub non_stream_cache: fn(&[u8]) -> CacheTokens,
```

- The non-stream arm calls `guard.set_cache_tokens((endpoint.non_stream_cache)(&upstream_body))` only for a 2xx, next to the usage read. `feed_scan` and `finish_scan` call `guard.set_cache_tokens(scan.cache_tokens())` after `set_stream_progress`.
- The Responses scanner keeps its fixed-size state: the type stays `Copy` and under 1024 bytes (the two compile-time checks stay). The longest key on the new path is `input_tokens_details` (20 bytes), so `MAX_KEY_BYTES` becomes 20. It parses the second leaf with the same digit limit as `total_tokens`.
- The non-stream reader parses the body a second time. This happens only with `[limits]`, on a body under the SMA-759 cap. Keep the existing `non_stream_usage` functions and their tests unchanged.

- [ ] **Step 1: Write the failing tests.**

```rust
// usage.rs
#[test] fn the_chat_body_reports_cached_tokens()        // {"usage":{"total_tokens":10,"prompt_tokens_details":{"cached_tokens":4}}} → read Some(4), write None; no details → default
#[test] fn the_chat_stream_reports_the_last_cached_tokens() // two usage chunks, cached 3 then 5 → Some(5)
#[test] fn each_stream_reader_names_its_endpoint_route() // CHAT.name, RESPONSES.name, MESSAGES.name are in CACHE_SERIES with kind "read"
#[test] fn prime_cache_metrics_sets_every_series_to_zero()

// responses_usage.rs
#[test] fn the_responses_body_reports_cached_tokens()   // /usage/input_tokens_details/cached_tokens 7 → Some(7)
#[test] fn the_responses_stream_reports_cached_tokens_of_the_terminal_record() // also split byte by byte, also inside a large record
#[test] fn cached_tokens_outside_the_usage_path_do_not_count() // the same key under /response/output → None

// anthropic_usage.rs
#[test] fn the_anthropic_body_reports_read_and_write()  // cache_read 3, cache_creation 2 → read Some(3), write Some(2)
#[test] fn the_anthropic_stream_reports_read_and_write() // start(10, 2, 3, 1) → read Some(3), write Some(2); no message_start → default

// charge_guard.rs
#[test] fn a_sent_guard_records_its_cache_tokens_once() // endpoint "messages", read 3, write 2 → counter{messages,read}=3, {messages,write}=2
#[test] fn a_no_charge_guard_records_no_cache_tokens()  // mark_no_charge → no increment

// GW/tests/limits_metrics_prime.rs: every CACHE_SERIES pair reads 0 after boot
```

- [ ] **Step 2: Run the tests to see them fail.**

Run: `cargo nextest run -p paigasus-gateway --no-fail-fast -E 'test(cache) | binary(limits_metrics_prime)'`
Expected: FAIL.

- [ ] **Step 3: Implement** the readers, the guard field, the wiring, the prime call, the name and the describe text.

- [ ] **Step 4: Run the tests and the drift gate.**

Run: `cargo nextest run -p paigasus-gateway -p paigasus-observability --no-fail-fast && cargo clippy --workspace --all-targets -- -D warnings`, then (repo root) `moon run repo:observability-drift`
Expected: PASS. The existing `non_stream_usage` and scanner tests do not change.

- [ ] **Step 5: Commit.**

```bash
git add rs/crates/libs/paigasus-observability rs/crates/services/paigasus-gateway
git commit -m "feat(rs): count the cached tokens of each gateway route (SMA-791)"
```

---

### Task 11: Full verification

**Files:** none, unless a gate finds a defect. Fix the defect in the task that owns the file, then come back here.

- [ ] **Step 1: The Rust workspace checks.**

Run (in `rs/`): `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host -p paigasus-gateway -p paigasus-observability --no-fail-fast`
Expected: PASS. A Docker test that skips quietly is not a pass: read the nextest output for `skipping`.

- [ ] **Step 2: The codegen drift check.**

Run (repo root): `moon run contracts:generate && git diff --exit-code -- rs/crates/libs/paigasus-proto py/packages/paigasus-proto`
Expected: exit 0.

- [ ] **Step 3: The full gate graph**, as CI runs it (the command between the `ci-targets` markers in the root `CLAUDE.md`). PR A touches these gates: `:build`, `:test`, `:lint`, `:fmt` (Rust crates, `contracts`), `:breaking` (`agents.proto`), `:deny`, `:osv`, `:machete` (the Helikon bump in `Cargo.lock`), `:observability-drift` (`names.rs`, `OBS/src/lib.rs`), `:affected-smoke`, `:ruff-ci` and `:typecheck` (the regenerated Python file), `:publish-metadata` and `:version-lockstep` (Cargo manifests), `:input-liveness`, and the inline codegen-drift step of `ci.yml`.

Run: the `moon ci … --base origin/main --include-relations` command from the root `CLAUDE.md`.
Expected: PASS. On this Mac, `repo:affected-smoke` needs system bash 3.2, and `repo:ruff-ci`, `repo:publish-metadata`, `repo:next-public-free` and `repo:nats-permissions` need bash 4+. Re-run the gates that need the other bash directly (`<bash> ci/<gate>/run.sh`) and read those results. A `mapfile` or `declare -A` error is a bash-version artifact, not a finding. For an unattributed failure, follow the "Diagnosing an unattributed `moon ci` failure" procedure in the root `CLAUDE.md` (Step 0 first).

- [ ] **Step 4: Report** the gate results and any deviation from this plan to the coordinator. Do not commit in this task unless a fix was needed.
