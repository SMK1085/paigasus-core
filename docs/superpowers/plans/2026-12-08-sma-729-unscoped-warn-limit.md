# SMA-729 Unscoped Warn Limit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Limit the unscoped-request `warn` line of `Limits::admit_for` to one line per endpoint per 10 s, with a `suppressed` count, and keep the counter exact.

**Architecture:** Move the generic `WarnLimiter<K>` to `application/warn_limit.rs`. Hold one `WarnLimiter<&'static str>` (key: the endpoint) as a field of `Limits`. A private method `report_unscoped` counts, asks the limiter, and writes the line.

**Tech Stack:** Rust (edition 2024), `tokio` (`test-util` for the paused clock), `tracing`, `metrics`, `metrics_util::DebuggingRecorder`, `paigasus_logging::test_support::capture_logs_at`, `cargo nextest`.

**Spec:** `docs/superpowers/specs/2026-12-08-sma-729-unscoped-warn-limit-design.md`

## Global Constraints

- Every source file keeps its SPDX header `// SPDX-License-Identifier: Apache-2.0`.
- Conventional commits with scope `rs`: `refactor(rs): …`, `feat(rs): …`. End each message with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`, never `--amend`.
- The log message stays `chat request scope names no organization`, at `warn`, with the fields `principal`, `scope`, `endpoint`, plus the new `suppressed`.
- `gateway_limit_unscoped_requests_total` increments once per unscoped request, before the limiter.
- Run tests with `cargo nextest` (log capture needs one process per test). Commands run in `rs/` with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` first.
- Workspace lints are `-D warnings`: no dead code at any commit.

## Review Focus

- A request whose line is held back must still be counted (T2 in Task 2).
- The line must still go through `admit_for` with the production 10 s window (T4 in Task 2).
- Endpoint names are substrings of each other (`messages`, `messages_count_tokens`): log assertions match `endpoint="<name>"` with quotes (T3 in Task 2).
- A clock that steps back must hold the line, not panic: `saturating_duration_since` already gives this; Task 1 keeps it.
- A very long incident must not overflow the suppressed count: `saturating_add` (Task 1).

---

### Task 1: Move `WarnLimiter` to `application::warn_limit`

**Files:**
- Move: `rs/crates/services/paigasus-gateway/src/application/detectors/warn_limit.rs` → `rs/crates/services/paigasus-gateway/src/application/warn_limit.rs` (use `git mv`)
- Modify: `rs/crates/services/paigasus-gateway/src/application/mod.rs` (add `pub(crate) mod warn_limit;` in alphabetical order)
- Modify: `rs/crates/services/paigasus-gateway/src/application/detectors/mod.rs:9` (remove `pub(crate) mod warn_limit;`)
- Modify: `rs/crates/services/paigasus-gateway/src/application/detectors/judge.rs:25` (`use crate::application::warn_limit::WarnLimiter;`)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/detectors/webhook.rs:29` (`use crate::application::warn_limit::WarnLimiter;`)

**Interfaces:**
- Produces: `crate::application::warn_limit::WarnLimiter<K>` with `pub(crate) fn new(window: Duration) -> Self` and `pub(crate) fn admit(&self, key: K, now: tokio::time::Instant) -> Option<u64>`. Signatures do not change.

- [ ] **Step 1: Add the overflow test** to the module's `tests`:

```rust
#[test]
fn the_suppressed_count_saturates() {
    let limiter = WarnLimiter::new(Duration::from_secs(10));
    let t0 = Instant::now();
    assert_eq!(limiter.admit("k", t0), Some(0));
    limiter.state.lock().expect("not poisoned").get_mut(&"k").expect("present").1 = u64::MAX;
    assert_eq!(limiter.admit("k", t0), None, "held back, and no overflow panic");
    assert_eq!(limiter.admit("k", t0 + Duration::from_secs(10)), Some(u64::MAX));
}
```

- [ ] **Step 2: Run it and see it fail** (debug build panics with `attempt to add with overflow`):
`cargo nextest run -p paigasus-gateway warn_limit` → FAIL.
- [ ] **Step 3: Move the file and fix the imports** as listed above. Change `*suppressed += 1` to `*suppressed = suppressed.saturating_add(1)`. Rewrite the module doc: it names three users — the webhook adapter (provider and reason, 10 s), the judge (failure, 60 s), and the limits service (endpoint, 10 s, SMA-729).
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-gateway warn_limit judge webhook` → PASS. Then `cargo clippy -p paigasus-gateway --all-targets -- -D warnings` → no warnings.
- [ ] **Step 5: Commit** `refactor(rs): move WarnLimiter to the application module (SMA-729)`.

### Task 2: Limit the unscoped warn line

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/application/limits.rs` (`Limits` struct and `new`, `admit_for:79-90`, tests)
- Modify: `docs/ops/RUNBOOK-observability.md:142` (the `gateway_limit_unscoped_requests_total` row)

**Interfaces:**
- Consumes: `WarnLimiter<&'static str>` from Task 1.
- Produces: `pub const UNSCOPED_LOG_INTERVAL: Duration = Duration::from_secs(10);` and the private `fn report_unscoped(&self, caller: &CallerContext, endpoint: &'static str, now: tokio::time::Instant)`. `Limits::new` keeps its signature.

- [ ] **Step 1: Write the four failing tests** in the `tests` module of `limits.rs`. Shared setup: `fn principal_only() -> Arc<Limits>` = `limits(LimitRules { principal_requests_per_minute: Some(nz(5)), ..LimitRules::default() }, ScriptedStore::new(admit_without_ticket))`, and an unscoped caller `caller("not-a-prn")`. Use `type TokioInstant = tokio::time::Instant;` (the file already imports `std::time::Instant`). Count lines with a helper that filters `logs.text().lines()` on `l.contains("names no organization") && l.contains(r#"endpoint="<name>""#)`.

  - `the_unscoped_line_is_written_once_per_window` (T1): calls at `t0`, `t0 + 1 s`, `t0 + 10 s - 1 ns`, `t0 + 10 s` (literal `Duration`s, not the constant) for `"chat_completions"`. Assert exactly 2 lines; line 1 contains `suppressed=0`, line 2 contains `suppressed=2`; each line contains `WARN`, `chat request scope names no organization`, `principal=`, `scope=`, `endpoint="chat_completions"`.
  - `a_held_back_line_is_still_counted` (T2): local `DebuggingRecorder`, the same four calls, `counter(&snapshotter, names::GATEWAY_LIMIT_UNSCOPED_REQUESTS_TOTAL, &[]) == Some(4)`.
  - `each_endpoint_has_its_own_window` (T3): `"messages"` at `t0`, then `"messages_count_tokens"` at `t0 + 1 s`. Each endpoint has exactly one line, with `suppressed=0`.
  - `admit_limits_the_line_with_the_production_window` (T4): `#[tokio::test(start_paused = true)]`, logs at `WARN`, `limits(budget_rules(), …)`. Two `admit(&caller("not-a-prn"))` calls (each `expect_err` = `Unscoped`) → 1 line. `tokio::time::advance(Duration::from_secs(10) - Duration::from_nanos(1))`, one call → still 1 line. `advance(Duration::from_nanos(1))`, one call → 2 lines, the second with `suppressed=2`.

- [ ] **Step 2: Run and see them fail:** `cargo nextest run -p paigasus-gateway application::limits` → T1-T3 fail to compile (`report_unscoped` missing). Temporarily comment T1-T3 out, re-run, and confirm T4 fails on the line count (the old code writes 4 lines). Uncomment.
- [ ] **Step 3: Implement.** Add the constant (doc: the D10 interval, a separate constant so a change of `STORE_LOG_INTERVAL` does not move it). Add the field `unscoped_log: WarnLimiter<&'static str>`, set in `new`. Add `report_unscoped`: counter increment, then `let Some(suppressed) = self.unscoped_log.admit(endpoint, now) else { return };`, then the existing `tracing::warn!` with `suppressed` added. In `admit_for`, replace the counter and `warn!` lines with `self.report_unscoped(caller, endpoint, TokioInstant::now());`; keep the D2 comment.
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-gateway application::limits` → PASS (new and existing tests, `an_unscoped_request_*` included). Then `cargo clippy -p paigasus-gateway --all-targets -- -D warnings` and `cargo fmt --check` → clean.
- [ ] **Step 5: Mutation check.** Revert only the `admit_for` call site to the old two lines (keep the method, mark it `#[allow(dead_code)]` for the probe), run T4 → FAIL. Restore by deleting the probe edit (not `git checkout`), re-run → PASS.
- [ ] **Step 6: Runbook.** Append to the row text: "The `warn` line `chat request scope names no organization` is rate-limited to one per endpoint per 10 s per replica and carries a `suppressed` count (which can include an earlier incident). It shows the principal and scope of the first request in each window only; use this counter, not the log, for the rate (SMA-729)."
- [ ] **Step 7: Commit** `feat(rs): rate-limit the unscoped-request warn line (SMA-729)`.
