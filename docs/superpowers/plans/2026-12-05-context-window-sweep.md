# Context-window follow-up sweep: plan

> **For agentic workers:** use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax.

**Goal:** fix the residuals of the SMA-791 context-window work (PRs 568 and 574, merged) in one core sweep PR, plus one Helikon PR.

**Spec:** `docs/superpowers/specs/2026-11-30-sma-791-context-window-design.md` (the parent design). The decisions below come from Sven (2026-12-05).

**Branch:** `feature/context-window-sweep` (no SMA key: SMA-791 is Done and a keyed branch could move it back).

## Global Constraints

- Paths are relative to the repo root. HOST = `rs/crates/services/paigasus-agent-host`. CORE = `rs/crates/libs/paigasus-agent-host-core`.
- Rust edition 2024, rust-version 1.95. Every source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` must pass. Workspace warnings are deny: no dead code staged for later.
- Tests: `cd rs && cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --features paigasus-agent-host/test-model` (Docker needed). Soak figures must not change: compactions after runs 9, 16, …, 100; cache ratios 0.827 / 0.563.
- A mutation must compile to prove a test bites. Restore a mutation by deleting the mutated line, never with `git checkout --`.
- Commits: conventional commits with scope `rs`, `docs` or `repo` (e.g. `fix(rs): …`), no SMA key needed, last line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `#NNN` in a commit body. Never `--no-verify`, never a bare `git stash`, never amend+reset. Signing uses 1Password: on "failed to fill whole buffer", stop and report.
- User-facing text (README, CHANGELOG, commit bodies) in ASD-STE100 Simplified Technical English.
- Core pins (HOST/Cargo.toml:48,52,117): `paigasus-helikon =0.12.0`, `providers-anthropic =0.5.0`, `sessions-testkit =0.4.0`. The lock has runtime-tokio 0.4.0. No pin bump in this sweep.

## Decisions

- O1: option A (detect the overflow in core from the usage of the last call). No Helikon change for O1.
- A19: option B (REST parses `prompt_cache` and `compaction` like gRPC and answers `invalid-agent-field` with `field`).
- Item 8 (cache-write tokens): a separate Helikon PR, made by Claude. Core needs no pin bump.
- Out of scope: the M8 thread close (its own small PR), A31 (thinking setting, blocked), the gateway-console / affected-smoke parallel-run failures in a local full `moon ci`.

---

### Task 1: small fixes (items 4, 6, 5)

**Item 4, A32 (spec text).** In `docs/superpowers/specs/2026-11-30-sma-791-context-window-design.md` (about line 190), replace "(greater than `max_output_tokens`)" so the sentence reads: "`[[models]]` config gets a required `context_window_tokens` (at least `max_output_tokens` + 2 and at most 2000000, so the input room is at least 2 and admits the smallest overhead budget, which is at least 1 and less than the room) in PR A, not in PR B." Add one line to the spec changelog section: "A32: the window bound now matches config.rs." The bound is already pinned by the config test `context_window_tokens_is_required_and_leaves_room_for_a_budget`.

**Item 6, priming every `agent_host_lease_lost_total{operation}` value.**
- Today only `LOST_OPERATIONS = ["flush","compaction","close_thread","compaction_guard"]` is primed (HOST/src/adapters/persistence/run_commit/compaction.rs:53-61, called at main.rs:121).
- Not primed, but emitted: `heartbeat` (lease_store/mod.rs:273,284), `claim` (lease_store/claim.rs:120), `commit` (run_commit/commit.rs:102), `screen_out` (run_commit/screen.rs:19), `back_off` (run_commit/back_off.rs:18), `host_fault` (run_commit/host_fault.rs:19), `release_after_shutdown` (run_commit/shutdown.rs:18), `deadline` (application/lease_keeper.rs:398).
- Change: one list of all 12 values in a place both the application layer (`deadline`) and the adapters can use without the application naming an adapter (for example `paigasus_observability::names` beside the metric name, or an enum `LostOp` with `ALL` in the style of `UsagePhase::ALL`). Every `lost(...)` call site uses it, so a new value cannot skip the list. Prime all 12 at boot.
- Fix the stale doc in `paigasus-observability/src/names.rs:159` (it names `complete`; list the real values).
- The main.rs help text (about :566-569) must name every value: add a test that asserts it.
- Test: the prime test at run_commit/mod.rs:175-192 asserts 12 series. Prove it bites.

**Item 5, A33 (the overhead-breach WARN rate-limit map).**
- HOST/src/adapters/helikon/context_metrics.rs:122-141: `should_warn` runs `retain` over the whole map under the mutex on every due insert while `len > 1024`. With more than 1024 agents in breach inside 10 minutes, every new agent scans the full map.
- Change: keep a `sweep_at` threshold next to the map (start `OVERHEAD_WARN_MAX_AGENTS`). Sweep only when `len > sweep_at`; after a sweep set `sweep_at = max(OVERHEAD_WARN_MAX_AGENTS, 2 * len)`. Amortized O(1). The memory bound is relative to the previous peak, not to the agents that are live now: the map holds at most `max(OVERHEAD_WARN_MAX_AGENTS, 2 * k) + 1` entries, where `k` is the number of entries that stayed at the last sweep. For example, after 4096 agents breach in one window, `sweep_at` is 4102. When those entries are old, the map can still hold about 4100 entries until the next sweep.
- Tests: keep `the_warning_map_drops_old_entries_and_keeps_recent_ones`. New: 4 × 1024 recent agents give only a few sweeps (count them with a `#[cfg(test)]` counter), not about 3000. New: after a sweep, old entries are still dropped when `len` passes the new `sweep_at`.

### Task 2: A19, the REST error for `prompt_cache` and `compaction` (item 3)

- Today `JsonBody` maps every serde failure to `AdminError::InvalidRequestSchema` (HOST/src/adapters/http/agents/dto.rs:214-215), and that answer has no metadata, so it does not name the field (http/agents/error.rs:42, http/error.rs:61). `PromptCacheBody` and `CompactionBody` are serde enums (dto.rs:85-123). gRPC answers `InvalidField("context.prompt_cache")` / `"context.compaction"` (grpc/agent_service.rs:108,136).
- Change (option B): parse both fields as strings (or `serde_json::Value`), and let `write()` return `Result<AgentWrite, AdminError>` using `PromptCache::parse` and `Compaction::parse` (CORE/src/context.rs:47,78). A bad value gives `InvalidField("context.prompt_cache")` or `"context.compaction"`, so REST answers `invalid-agent-field` with `metadata.field`, like gRPC. Call sites: http/agents/mod.rs:64,82.
- CHANGELOG line: an unknown `prompt_cache` or `compaction` value is now `invalid-agent-field` with `field`.
- Tests: update agents_http.rs:460 (`prompt_cache_10m_is_invalid_request_schema`) and :523 (`compaction_none_is_invalid_request_schema`) to assert 400, `invalid-agent-field` and the field; rename them. Update the dto unit test near :380. Add a non-string case (`"prompt_cache": 5`).

### Task 3: A13, the nextest group and the Docker inventory (item 2)

- rs/.config/nextest.toml, the agent-host override block (the last `[[profile.default.overrides]]` before `[profile.iam]`): four Docker binaries are missing: `agent_registry_pg`, `agents_gateway_pg`, `gateway_e2e_pg`, `gateway_model_pg`. Add them. `agent_registry_pg` has race tests: give it `retries = 0` (its own block before the general one, as for `lease_stress_pg`), the other three the general retries.
- HOST/tests/docker_preflight.rs (lines 3, 18-22) hard-codes "29" and a list. It misses `compaction_commit_pg`, `flush_pg`, `summary_pg`, `compaction_soak_pg`, `compaction_pg`, `agents_gateway_pg`, `gateway_e2e_pg`, `gateway_model_pg`.
- Change: add a pure (non-Docker) inventory test that lists `CARGO_MANIFEST_DIR/tests/*.rs`, drops an explicit `NON_DOCKER` list (`agents_grpc`, `agents_http`, `ingress_http`, `cache_sim_selftest`, `support_retry`, plus the inventory test and the canary themselves), reads the agent-host block of `rs/.config/nextest.toml` (it is already a Moon input of the test task, .moon/tasks/rust.yml:65), and asserts set equality. Remove the count and the hard-coded names from the canary message and module doc; refer to the nextest block instead. Check the Moon `inputs` of the agent-host test task cover what the new test reads.
- Test: the inventory test. Negative control: remove one name from the filter and it fails.

### Task 4: test flakes (item 9)

- **(a) `mapped_port` panic.** rs/crates/libs/paigasus-test-docker/src/lib.rs:29 (`PORT_READY_BUDGET` 90 s) and :59-70 (retry every 100 ms, then panic). HOST/tests/support/mod.rs:54 calls it inside `try_start_raw_postgres`, so the panic skips `retry_start`'s fresh-container retry (`PG_START_ATTEMPTS = 3`, :24-45), which only handles `Err`. Add `try_mapped_port(...) -> Result<u16, String>` that checks `is_running()` / `exit_code()` on each error and returns `Err` at once when the container is not running; the error names the container id, state, exit code and last error. Use it in `try_start_raw_postgres` with a budget of about 30 s, so the retry starts a new container. Keep `mapped_port` (panicking) for other callers, with the richer message. Tests: the fake `PortSource` in `tests/support_docker_retry.rs` gets a "not running" case (fast `Err` with the state); the agent-host `support_retry.rs` asserts a port error leads to a second start attempt. Check that `repo:iam-docker-policy-single-site` still passes (rs/CLAUDE.md).
- **(e) boot_pg `metrics_count_requests_with_the_agent_host_prefix`.** boot_pg.rs:188-199 compares all `agent_host_*` lines (except scheduler) between two `/metrics` snapshots, but the worker pool starts after boot and sets `agent_host_inbox_lag_seconds` and `agent_host_archived_pending_events` on its first poll. Compare only `agent_host_http_*` lines.
- **(d) memory_s3 `rustfs_file_and_directory_of_one_name` 404.** memory_s3.rs:108-122: readiness is `rc bucket list`, then `rc bucket create`, with no check that the new bucket answers signed object calls. After the create, poll `build_store(...).list(None)` (or a HEAD bucket) until it succeeds within `READY_BUDGET`, as `start_versitygw` does (:150-158). Make the first `expect`s name the step.
- **(c) slow tests (diagnostics only).** Time each phase of `start_raw_postgres` and `migrated_postgres` (container start, port, ready, migrate) and print it with `eprintln!`. No template-database change in this sweep.
- **(b) timer_store_pg `cancel_after_a_fire_is_not_active` (diagnostics only).** Assertion messages print the full `ApplyReport`, the row status and the counter snapshot. Add a `[profile.agent-host]` JUnit report like `[profile.iam]` only if the Moon task can select it without breaking the parallel-run rule in rs/CLAUDE.md; otherwise skip it and say so. No retries.

### Task 5: F6, worker reads raced against shutdown and lease loss (item 1)

- Run path, HOST/src/application/worker/run.rs: `p.resolver.resolve(inbox)` (:168, one DB query) and `run_start_context(...)` (:219, memory read; Postgres reads have no timeout) are not raced. Shutdown and lease loss are checked only after them (:212, :228, :234). `p.screen.screen(event)` (:178) is CPU-only and stays unwrapped; document why.
- Compaction, HOST/src/application/worker/compaction.rs: `read_guard` (:208), `read_tail` (:284, no check at all) and the flush memory preload (:319) are not raced. The doc of `before_write` (:153-161) states the gap.
- Session read: `HelikonAgentRunner::run` calls `session.history_len()` (HOST/src/adapters/helikon/runner.rs:65), `flush` does too (:103). That fills the `OnceCell` in `PgRunSession::committed` (adapters/helikon/session.rs:66-89). `run_claim` races the runner with shutdown (run.rs:255-262), but on shutdown it cancels the run token and awaits the run, and the pre-read ignores `spec.cancel`. Same in the flush (compaction.rs:343-351).
- Impact: `DRAIN_TIMEOUT` is 10 s (main.rs:64). A longer read makes `drain` abort the pool; `release_after_shutdown` never runs; the attempt is not refunded and the lease waits for expiry.
- Change: one helper (e.g. `application/worker/guard.rs`, `guarded(keeper, shutdown, read) -> Result<T, Interrupted { LeaseLost, Shutdown }>`, a biased `select!` on the keeper's loss token, the shutdown token and the read). Run path: wrap `resolve` and `run_start_context`; `LeaseLost` → `count_run("discarded")` + `Step::Drop`; `Shutdown` → `count_run("shutdown")` + `Step::Shutdown` (refund via `release_after_shutdown`). Compaction: wrap `read_guard`, `read_tail`, the flush memory preload; `LeaseLost` → `CompactionStep::Drop` with the existing WARN; `Shutdown` → `CompactionStep::Shutdown`. Rewrite the `before_write` doc; keep `before_write` for writes. Adapter: in `run` and `flush`, race `session.history_len()` with `spec.cancel.cancelled()`; on cancel return `RunEnd::Cancelled` / `FlushEnd::Cancelled`. No new timeout: the keeper's lease deadline bounds a hung read through the loss branch when the heartbeats fail too; say so in the doc. Exception (recorded in guard.rs): when a lock holds the read and the database still answers the heartbeat, the lease stays live, so the deadline does not bound the read. The read then waits until the lock goes or a shutdown comes. This sweep adds no timeout for that case, because a timeout would make a slow read a back-off that uses an attempt of each claimed event. Use the existing keeper API for the loss token; if none exists, add the smallest one.
- Tests: a blocking mode in `test_fakes.rs` (`FakeResolver`, `FakeSessionReader`, `TestMemoryStore`). Unit tests under `bounded(...)`: `a_shutdown_during_a_hung_resolve_releases_and_refunds`, `a_lease_loss_during_a_hung_run_start_read_drops`, `a_shutdown_during_a_hung_read_guard_is_compaction_shutdown`, `a_lease_loss_during_read_tail_drops`; each asserts the lease end, `runs_total{class}` and that the runner was not called. A Docker adapter test in run_session_pg: hold `LOCK TABLE session_event IN ACCESS EXCLUSIVE MODE` on a second connection, start `run(spec)`, cancel `spec.cancel`, assert `RunEnd::Cancelled` within 2 s. Prove each family bites with a compiling mutation.

### Task 6: O1, a context-window stop in core (item 7, option A)

- Facts: Helikon providers-anthropic maps the stop `model_context_window_exceeded` to `FinishReason::Length` (stream.rs:517-521); a 400 "prompt is too long" maps to `ModelError::ContextLengthExceeded`. Core run path (HOST/src/adapters/helikon/classify.rs): `Length` without tools → `StopReason::Completed` → `RunEnd::Completed` (:66), committed as done with the cut output, thread open; with tools → `Deterministic` with no close (:107-108); `ContextLengthExceeded` → `Deterministic { close_thread: true }` (:142). Flush: `flush_end` (:35-41) maps `ContextLengthExceeded` to `FlushEnd::ContextExceeded`; a `Length` flush is `Done`. Summary: `end_of` (summarizer.rs:156-158) treats `Length` as `Done`; `model_error` (:178) maps `ContextLengthExceeded` to `SummaryEnd::ContextExceeded`.
- Change: detect a window stop from the usage of the last model call. If the run ends `Completed` or `Stopped` (or the tool-call `Length` path) and `last_call.input_tokens + output_tokens >= limits.context_window_tokens`, classify it like `ContextLengthExceeded` (`Deterministic { close_thread: true }`). The same rule for the flush (→ `FlushEnd::ContextExceeded`) and the summary (`end_of` takes the usage and the limits; such a `Length` → `SummaryEnd::ContextExceeded`). A normal max-tokens stop stops at `max_output_tokens`, so with `input < room` it stays below the window and keeps today's behaviour. With `input == room` and `output == max_output_tokens`, the sum is equal to the window, so the `>=` check meets the window rule and the stop is a window stop. Find where the last-call usage and the model limits are available; do not change Helikon.
- Supersession note (after implementation): the tool-call `Length` path stays out of scope. Its result has no usage of the last call, so the rule cannot apply to it. That path keeps today's behaviour (`Deterministic` with no close). Only `Completed` and `Stopped` runs, the flush and the summary use the window rule.
- README (HOST/README.md:337-339): replace the O1 known-limit text. Its sentence "The Bedrock provider maps it to a failure" is out of date (Bedrock 0.3.8 also maps the stop to `Length`; Bedrock signals an overflow with a ValidationException). Describe the new rule. CHANGELOG entry.
- Tests: classify and runner unit tests with synthetic usage (at the window → close; one below → today's behaviour), summarizer `end_of` cases, flush case, and a fake-gateway `gateway_model_pg` case that sends the `model_context_window_exceeded` stop if the fake supports it. Prove the run-path test bites.

### Task 7 (Helikon repo, separate PR): cache-write tokens (item 8)

- Repo `/Users/smaschek/dev/paigasus/paigasus-helikon`, its own worktree and branch, its own conventions (read its CLAUDE.md).
- `crates/paigasus-helikon-providers-litellm/src/stream.rs:385` sets `cache_creation_input_tokens: None`; the SSE usage struct (sse.rs:110-133) does not model the field. Add `cache_creation_input_tokens: Option<u32>` (serde default) and map it; also accept `prompt_tokens_details.cache_write_tokens` if present.
- `providers-openai/src/backend/chat.rs:405` does the same: map `prompt_tokens_details.cache_write_tokens` when present, as the responses backend does (responses.rs:771-775). Doc comment: Chat Completions documents no write field.
- CHANGELOG "Fixed" entries in both crates. Tests in the style of litellm stream.rs:980-992: present → `Some(n)`, absent → `None`; the same pair for chat.rs.
- Optional in the same PR: race `load_and_record` in runtime-tokio (lib.rs:113-127 and the streaming twin near :280-296) against `ctx.cancel()`. Core does not need it and needs no pin bump.
