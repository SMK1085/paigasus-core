<!-- moon-diagnosis:ok -->
# SMA-910 Agent Host Metrics, Alerts, Dashboard and Runbook Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the agent host a complete Prometheus metric set, five alerts with promtool tests, a
Rust fault-injection test, a local-stack dashboard and a runbook (phase 1 of the spec).

**Architecture:** The metric names stay in `paigasus-observability/src/names.rs`. The agent host
sets each new series at the point where the event commits. A new inbox sampler task replaces the
lag read in `acquire_next`. A new lease column pair detects takeovers. The alert rules live in one
file, `ops/observability/prometheus/rules/agent-host.rules.yml`. promtool tests the rules, and a
Docker-backed Rust test proves that the host renders every series and label value that the rules
read.

**Tech Stack:** Rust 2024 (sea-orm, Postgres 16, `metrics` 0.24 facade,
`metrics-exporter-prometheus`, `metrics-util` `DebuggingRecorder`), promtool, Grafana JSON, Moon.

**Spec:** `docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md`, sections
5, 6, the phase-1 rows of 8, and the phase-1 items of 11. Sections 6A (Helm, SMA-911) and 7
(traces, phase 2) are out of scope.

## Global Constraints

- Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-798-observability`,
  branch `feature/sma-910-agent-host-metrics-alerts`. Do not `cd` into another checkout.
- Put the proto shims first on `PATH` in every shell:
  `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Every new source file starts with an SPDX header: `// SPDX-License-Identifier: Apache-2.0`
  (`#` for YAML, TOML and shell). A Markdown file and a JSON file get no header.
- Rust crates use edition 2024 and rust-version 1.95.
- `cargo clippy --locked --all-targets -- -D warnings` must pass (the Moon `lint` command). Dead
  code is a hard error. Do not add code in one task that only a later task uses. Wire each item in
  the task that adds it. A test binary that loses its last use of an import fails too.
- `cargo fmt --check` must pass. A longer identifier can reflow a line past `max_width`.
- Commits: Conventional Commits. The allowed scopes are `rs`, `py`, `ts`, `contracts`, `ci`,
  `docs`, `deps`, `release`, `repo`, `claude`, `workspace` (`ts/packages/commitlint-config/index.cjs`).
  There is no `ops` scope: use `repo` for `ops/` and `docs/ops/` changes. The header is 100
  characters or less. Each body line is 100 characters or less.
- Every commit subject ends with `(SMA-910)`. No commit subject or body contains the text
  `SMA-798`. No body line starts with `#` followed by a number.
- Every commit ends with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
  Do not use `--no-verify`. Do not use `git commit --amend` and then `git reset`.
- A counter that an alert reads with `increase()` is primed at 0 at boot. A new series that starts
  at 1 hides the first event from `increase()`.
- A test on metrics reads sample VALUES (`DebuggingRecorder` values, or parsed lines of the
  rendered text). A test never passes on a `# TYPE` or `# HELP` line alone.
- Each new test must be proven to bite. Each task has a step that removes the hook or the wiring,
  runs the test, sees it fail, and then puts the change back by applying the edit again. Do not
  restore with `git checkout --`: that also discards the change under test. A mutation must
  compile, so it must not leave an unused import or variable under `-D warnings`.
- No metric label holds an agent, an org, a principal, a tool name, a thread or a run id (A1).
- Postgres tests run on Postgres 16. Do not use `RETURNING OLD`.
- A fence locks the lease row first, then checks the expiry in a new statement
  (`lock_live_lease`, `rs/CLAUDE.md`). Do not put `expires_at > clock_timestamp()` in a statement
  that waits for the row lock, except where `TAKE_SQL` and `RELEASE_SQL` already do so on purpose.
- A new Docker-backed test binary of the agent host goes into the one agent-host `filter` line of
  `rs/.config/nextest.toml` (line 240, the `(binary(docker_preflight) or binary(boot_pg) or …)`
  list). `tests/docker_inventory.rs` fails if it is missing.
- A filtered Docker test run needs `PAIGASUS_REQUIRE_DOCKER=1`. Without it a missing Docker gives a
  silent pass. The agent-host tests build with `--features test-model`.
- Per-test command form:
  `( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test <binary> -E 'test(<name>)' )`.
  Unit tests in `src/`: `( cd rs && cargo nextest run --locked -p paigasus-agent-host --features test-model --lib -E 'test(<name>)' )`.
- promtool: `promtool check config` reads zero rule files. The rules are checked only by
  `promtool check rules …` and `promtool test rules …`. The gate runs:
  `promtool check config ops/observability/prometheus/prometheus.yml`,
  `promtool check rules ops/observability/prometheus/rules/*.rules.yml`,
  `promtool test rules ops/observability/prometheus/rules/tests/*.test.yml` (`moon.yml:689-703`,
  task `repo:promtool`). In a promtool alert test, list every annotation in `exp_annotations`:
  promtool compares the full set.
- `repo:observability-drift` runs
  `( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift )`
  (`moon.yml:354-369`). Every `agent_host_*` token in a rule `expr` or a dashboard `targets[].expr`
  must be in `names::ALL`.
- A `repo:*` task input must match at least one tracked file (`repo:input-liveness`). Add a new
  input in the same commit as the file it names.
- Do not install host software. Use Docker for any tool that the host does not have.
- The thresholds live only in the rules file. The Rust fault test does not copy them.

## Review Focus

1. **A rolling deploy.** Old binaries do not write `inbox_lease.released`. A take of a lease that
   an old binary released counts as a takeover once (spec 5.4). The runbook must say so. Task 4
   pins that the migration default (`released = true`) makes a pre-existing lease count 0.
2. **A pending event that a long run holds.** It stays `pending` until the commit. The sampler
   counts it in `agent_host_inbox_pending_events` and in the lag. Task 5 pins this with an event
   in a leased inbox, and the `names.rs` doc and the runbook say it.
3. **A retried event with a future `not_before`.** It must not raise the lag at once. Task 5 pins
   that an event received 600 s ago with `not_before` 30 s ago reads a lag near 30 s, not 600 s.
4. **A sampler or lag read that fails or times out.** The success timestamp must keep its old
   value, so the staleness alert can fire. Tasks 5 and 6 pin this with a pure record function and
   a fixed `now` value.
5. **A screened event.** It must not fire `AgentHostDeadLetterGrowth`. Task 2 pins the label
   `reason="screened"` with no last-dead timestamp. Task 9 pins the alert as quiet on a screened
   increase alone.

---

## File map

| File | Change | Task |
|---|---|---|
| `rs/crates/libs/paigasus-observability/src/names.rs` | final names, new names, `InboxDeadReason` | 1, 2, 4, 5, 6, 7, 8 |
| `rs/crates/libs/paigasus-observability/src/lib.rs` | `pub fn configured_builder`, bucket overrides | 1, 6, 7, 8 |
| `rs/crates/libs/paigasus-observability/src/promql.rs` (new) | `metric_idents`, `label_matchers` | 12 |
| `rs/crates/libs/paigasus-observability/tests/drift.rs` | use `promql`, runbook anchor check | 10, 12 |
| `rs/crates/services/paigasus-agent-host/src/main.rs` | describe, primes, sampler spawn | 1, 2, 4, 5, 6, 7, 8 |
| `…/adapters/persistence/lease_store/claim.rs` | dead `reason`, last-dead timestamp | 2 |
| `…/adapters/persistence/run_commit/screen.rs` | dead `reason="screened"` | 2 |
| `…/adapters/persistence/migration/m0010_add_lease_release_flags.rs` (new) | lease columns | 3 |
| `…/adapters/persistence/lease_store/take.rs`, `lease_store/mod.rs` | takeover flags and counter; lag removal | 4, 5 |
| `…/adapters/persistence/lease_store/sampler.rs` (new) | `PgInboxSampler` | 5 |
| `…/application/inbox_sampler.rs` (new) | `run_inbox_sampler`, `record_sample` | 5 |
| `…/config.rs`, `agent-host.toml.example` | `[inbox_sampler]` | 5 |
| `…/application/scheduler_loop.rs` | success timestamp | 6 |
| `…/adapters/persistence/scheduler.rs` | fire lag | 6 |
| `…/adapters/persistence/delivery_queue.rs` | delivery latency | 7 |
| `…/application/outbox_loop.rs` | outbox last-dead timestamp, `prime_outbox_metrics` | 7 |
| `…/adapters/helikon/context_metrics.rs` | per-run token histograms | 8 |
| `ops/observability/prometheus/rules/agent-host.rules.yml` (new) | 5 alerts | 9 |
| `ops/observability/prometheus/rules/tests/agent-host.test.yml` (new) | promtool tests | 9 |
| `docs/ops/RUNBOOK-agent-host.md` (new), `docs/ops/RUNBOOK-observability.md` | runbook | 10 |
| `moon.yml` | `repo:observability-drift` input | 10 |
| `ops/observability/prometheus/prometheus.yml`, `grafana/dashboards/agent-host.json` (new), `README.md` | scrape and dashboard | 11 |
| `rs/crates/services/paigasus-agent-host/tests/alert_signals_pg.rs` (new) | fault test | 12 |
| `rs/.config/nextest.toml`, `rs/crates/services/paigasus-agent-host/moon.yml`, `Cargo.toml` | registration | 5, 12 |

`…` is `rs/crates/services/paigasus-agent-host/src`.

---

### Task 1: Final names, the public builder, and the run-duration buckets

**Files:**
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs:193` (remove the "provisional"
  sentence), add `AGENT_HOST_MEMORY_REFUSALS_TOTAL` near line 225 and in `ALL`.
- Modify: `rs/crates/libs/paigasus-observability/src/lib.rs:21-39`
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs:853` and `:939-943`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/memory_tool.rs:132`

**Interfaces:**
- Produces: `pub fn paigasus_observability::configured_builder() -> metrics_exporter_prometheus::PrometheusBuilder`
  (was private). Tasks 6, 7, 8 add one `set_buckets_for_metric` line each to it. Task 12 builds a
  recorder from it.
- Produces: `names::AGENT_HOST_MEMORY_REFUSALS_TOTAL = "agent_host_memory_refusals_total"`.

- [ ] **Step 1: Write the failing tests** in `lib.rs` `mod tests`:

```rust
#[test]
fn the_run_duration_histogram_has_run_buckets() {
    // record 1200.0 into AGENT_HOST_RUN_DURATION_SECONDS with a recorder from configured_builder()
    assert!(text.contains("agent_host_run_duration_seconds_bucket{le=\"1800\"} 1"), "{text}");
    assert!(text.contains("agent_host_run_duration_seconds_bucket{le=\"600\"} 0"), "{text}");
    assert!(!text.contains("agent_host_run_duration_seconds_bucket{le=\"0.005\"}"), "{text}");
}

#[test]
fn a_gauge_that_is_not_set_again_stays_in_the_render() {
    // set a gauge once to 42, call handle.run_upkeep(), render: the line "<name> 42" is present.
}
```

In `names.rs` `mod tests`, extend `the_agent_host_memory_s3_families_are_registered` with
`AGENT_HOST_MEMORY_REFUSALS_TOTAL`.

- [ ] **Step 2: Run the tests and see them fail**

Run: `( cd rs && cargo nextest run --locked -p paigasus-observability --lib )`
Expected: FAIL. The run-duration test sees `le="0.005"`. The names test does not compile.

- [ ] **Step 3: Implement**

- `lib.rs`: make `configured_builder` `pub`. Add `const RUN_DURATION_BUCKETS: &[f64] = &[0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0];`
  and one `set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_RUN_DURATION_SECONDS.to_owned()), RUN_DURATION_BUCKETS)`.
  Add a doc line on `configured_builder`: it sets no idle timeout, and the staleness alerts of
  `agent-host.rules.yml` depend on that: a frozen gauge must stay in the render.
- `names.rs:193`: the comment becomes `// Agent host worker run loop (SMA-790 spec §6.14).`. Add the
  refusal constant with a doc line: `Memory tool commands that the agent host refused. Label: kind
  (conflict, cap, path, sealed, store).` Add it to `ALL`.
- `main.rs:853`: drop the "provisional" sentence. `main.rs:939-943`: use
  `names::AGENT_HOST_MEMORY_REFUSALS_TOTAL` and drop the "provisional" comment.
- `memory_tool.rs:132`: use `names::AGENT_HOST_MEMORY_REFUSALS_TOTAL`.
- After this step, `grep -rn "SMA-798" rs/crates` must return nothing.

- [ ] **Step 4: Run the tests and see them pass**

Run: `( cd rs && cargo nextest run --locked -p paigasus-observability --lib && cargo clippy --locked --all-targets -p paigasus-observability -p paigasus-agent-host --features paigasus-agent-host/test-model -- -D warnings )`
Expected: PASS, no warning.

- [ ] **Step 5: Prove the bucket test bites.** Delete the new `set_buckets_for_metric` line, run
  Step 4's test command, see `the_run_duration_histogram_has_run_buckets` FAIL, then add the line
  again and see PASS.

- [ ] **Step 6: Commit**

```bash
git add rs/crates/libs/paigasus-observability/src rs/crates/services/paigasus-agent-host/src/main.rs rs/crates/services/paigasus-agent-host/src/adapters/helikon/memory_tool.rs
git commit -m "feat(rs): make the agent host metric names final and size the run buckets (SMA-910)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: The `reason` label of dead inbox events and the inbox last-dead timestamp

**Files:**
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs:167-168` (doc), add the gauge name
  and the `InboxDeadReason` type next to `LeaseLostOperation` (`names.rs:507-570`).
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/lease_store/claim.rs:129-131`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/run_commit/screen.rs:40-44`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/lease_store/mod.rs` (new `prime_inbox_metrics`)
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs:166-172` (call the prime), `describe_agent_host_metrics`
- Test: `rs/crates/services/paigasus-agent-host/tests/claim_pg.rs:332-342`, `tests/run_commit_pg.rs:560-590`

**Interfaces:**
- Produces in `names.rs`:
  - `AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS = "agent_host_inbox_last_dead_timestamp_seconds"` (gauge, no label).
  - `pub enum InboxDeadReason { MaxAttempts, Screened }` with `pub const ALL: [Self; 2]`,
    `pub const fn as_str(self) -> &'static str` (`"max_attempts"`, `"screened"`),
    `pub fn count(self, n: u64)`, `pub fn prime_all()`. `count(MaxAttempts, n)` also sets the
    last-dead gauge to the Unix time in seconds. `count(Screened, n)` does not.
- Produces in `lease_store/mod.rs`: `pub fn prime_inbox_metrics()`. It calls
  `InboxDeadReason::prime_all()`. Task 4 adds the takeover prime to it.

- [ ] **Step 1: Write the failing tests**

- `names.rs`: `fn inbox_dead_reason_prime_sets_both_series_to_zero()` with a `DebuggingRecorder`
  (add `metrics-util` with the `debugging` feature to the observability `[dev-dependencies]`, as
  the agent host has it): two counter series, `reason=max_attempts` 0 and `reason=screened` 0.
- `names.rs`: `fn a_max_attempts_count_sets_the_last_dead_gauge()`: after `count(MaxAttempts, 2)`
  the counter is 2 and the gauge is above `1_700_000_000.0`.
- `names.rs`: `fn a_screened_count_sets_no_last_dead_gauge()`: after `count(Screened, 1)` the
  gauge has no series.
- `claim_pg.rs` `exhausted_events_move_to_dead`: change the assertion to
  `counter(&recorder, names::AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL, Some(("reason", "max_attempts"))) == 1`.
- `run_commit_pg.rs` (the test that asserts `total(DEAD_TOTAL) == 2`, line 577): also assert that
  both samples carry `reason="screened"` and that no `AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS`
  gauge exists in the snapshot.

- [ ] **Step 2: Run the tests and see them fail**

Run: `( cd rs && cargo nextest run --locked -p paigasus-observability --lib )` and
`( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test claim_pg --test run_commit_pg )`
Expected: FAIL (the type does not exist; the label is missing).

- [ ] **Step 3: Implement**

- `claim.rs:129-131` and `screen.rs:40-44`: replace the raw `counter!` with
  `InboxDeadReason::MaxAttempts.count(n)` and `InboxDeadReason::Screened.count(n)`. Keep the
  screened counter `AGENT_HOST_EVENTS_SCREENED_TOTAL` as it is.
- `names.rs:167` doc: `Inbox events moved to dead. Label: reason (max_attempts: a claim moved the
  event after the last attempt, claim.rs; screened: the screen moved it, run_commit/screen.rs).`
- The last-dead gauge doc: `The Unix time in seconds of the last inbox event that a claim moved to
  dead after the maximum attempts. A screened event does not set it. No label.` Add it to `ALL`
  and to the registration test.
- `main.rs`: call `prime_inbox_metrics()` in the `metrics_handle.is_some()` block. Describe the
  new gauge, and change the dead-counter help to name the `reason` label.

- [ ] **Step 4: Run the tests and see them pass** (same commands as Step 2). Expected: PASS.

- [ ] **Step 5: Prove the tests bite.** (a) In `claim.rs`, call `InboxDeadReason::Screened.count`
  in place of `MaxAttempts`; run `claim_pg`; see FAIL; apply the correct call again. (b) Remove
  the gauge write from `InboxDeadReason::count`; run the observability unit tests; see
  `a_max_attempts_count_sets_the_last_dead_gauge` FAIL; add the write again.

- [ ] **Step 6: Commit** — `feat(rs): label dead inbox events by reason and stamp the last dead event (SMA-910)`
  with the trailer.

---

### Task 3: Migration m0010, the lease release flags

> Note (2026-12-08, merge of `main`): this migration is now `m0011_add_lease_release_flags`.
> `main` shipped `m0010_add_outbox_sending_index` (SMA-792) first. The test names use `m0011`.

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/m0010_add_lease_release_flags.rs`
- Modify: `…/migration/mod.rs:5-35` (declare and register it last)
- Test: `rs/crates/services/paigasus-agent-host/tests/schema_pg.rs`, `tests/memory_pg.rs:405`,
  `tests/outbox_schema_pg.rs:151`

**Interfaces:**
- Produces: columns `inbox_lease.released boolean NOT NULL DEFAULT true` and
  `inbox_lease.taken_over boolean NOT NULL DEFAULT false`. Task 4 writes them.

- [ ] **Step 1: Write the failing tests** in `schema_pg.rs`:

```rust
#[tokio::test]
async fn m0010_adds_the_lease_flags_with_their_defaults() {
    // a lease row inserted before the migration (Migrator::up(&db, Some(9)), then insert, then up)
    // reads released = true and taken_over = false.
}

#[tokio::test]
async fn m0010_down_drops_only_the_two_columns() {
    // Migrator::down(&db, Some(1)): both columns are gone, inbox_lease stays.
}
```

- [ ] **Step 2: Run and see them fail.**
Run: `( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test schema_pg )`
Expected: FAIL (no column).

- [ ] **Step 3: Implement** in the shape of `m0008_add_compaction.rs`: `UP` is one
  `ALTER TABLE inbox_lease ADD COLUMN released boolean NOT NULL DEFAULT true, ADD COLUMN taken_over boolean NOT NULL DEFAULT false`.
  `DOWN` drops both. The module doc says why the default is `true`: a lease released before the
  deploy must not count as a takeover.

- [ ] **Step 4: Move the down counts.** Every `Migrator::down(&db, Some(n))` that must reach an
  older migration now needs `n + 1`, and its `expect` text names `m0010` first:
  `schema_pg.rs:167` (7→8), `:320` (6→7), `:356` (5→6), `:436` (4→5), `:515` (3→4), `:598` (2→3);
  `memory_pg.rs:405` (8→9); `outbox_schema_pg.rs:151` (1→2). `schema_pg.rs:448`
  (`Migrator::up(&db, Some(5))`) does not change.

- [ ] **Step 5: Run and see all pass.**
Run: `( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test schema_pg --test memory_pg --test outbox_schema_pg )`
Expected: PASS.

- [ ] **Step 6: Prove the test bites.** Change the default of `released` to `false` in `UP`, run
  `schema_pg`, see `m0010_adds_the_lease_flags_with_their_defaults` FAIL, then set it to `true`
  again.

- [ ] **Step 7: Commit** — `feat(rs): add the release flags to the inbox lease (SMA-910)`.

---

### Task 4: Lease takeover detection

**Files:**
- Modify: `…/adapters/persistence/lease_store/take.rs:22-43`
- Modify: `…/adapters/persistence/lease_store/mod.rs:113-114` (`RELEASE_SQL`), `:209-257`
  (`acquire_next`, `acquire`), `prime_inbox_metrics`
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (new counter, `ALL`, test)
- Modify: `…/main.rs` (describe)
- Test: `rs/crates/services/paigasus-agent-host/tests/lease_pg.rs`

**Interfaces:**
- Consumes: the m0010 columns (Task 3), `prime_inbox_metrics` (Task 2).
- Produces: `names::AGENT_HOST_LEASE_TAKEOVERS_TOTAL = "agent_host_lease_takeovers_total"` (counter, no label).
- Produces: `pub(super) struct Taken { pub token: LeaseToken, pub taken_over: bool }` and
  `pub(super) async fn take(conn: &impl ConnectionTrait, inbox: Uuid, holder: &str, ttl: Duration) -> Result<Option<Taken>, StoreError>`.

- [ ] **Step 1: Write the failing tests** in `lease_pg.rs`. Each reads the counter with
  `support::lease::counter(&recorder, names::AGENT_HOST_LEASE_TAKEOVERS_TOTAL, None)`:

```rust
async fn a_first_take_is_not_a_takeover()                       // acquire_next on a new inbox → 0
async fn a_take_after_a_release_is_not_a_takeover()             // acquire_next, release, acquire_next again → 0
async fn a_take_of_an_expired_unreleased_lease_is_a_takeover()  // acquire_next, support::lease::expire, acquire_next → 1
async fn a_retake_by_the_same_holder_after_expiry_is_a_takeover() // same holder string → 1
async fn a_release_that_commits_while_a_take_waits_is_not_a_takeover()
    // conn R: BEGIN; RELEASE_SQL for the live token (row lock held). Spawn store.acquire(&inbox) on another
    // connection; support::lease::wait_until_blocked_by(R's pid); move the expiry into the past inside R is
    // not needed: RELEASE_SQL already does it. COMMIT R. The take returns a handle → counter 0.
async fn a_rolled_back_take_changes_no_flag()
    // expire a lease with released = false; BEGIN; run the take statement; ROLLBACK;
    // the row still reads released = false, taken_over = false; the next acquire_next counts exactly 1.
async fn a_lease_from_before_the_migration_is_not_a_takeover()
    // insert an inbox_lease row with no flag values (defaults), expired; acquire_next → 0.
```

In `names.rs`, add the name to a registration test. In `lease_store/mod.rs` `mod tests` (or a
`DebuggingRecorder` unit test next to it): `fn prime_inbox_metrics_sets_every_series_to_zero()`:
two dead-reason series and the takeover counter, all 0, and exactly three series.

- [ ] **Step 2: Run and see them fail.** `--test lease_pg` and the `--lib` test. Expected: FAIL.

- [ ] **Step 3: Implement**

- `TAKE_SQL`: the `VALUES` list adds `released = false, taken_over = false` (columns
  `released, taken_over`, values `false, false`). The conflict `SET` adds
  `taken_over = NOT inbox_lease.released, released = false`. `RETURNING token, taken_over`. The
  doc says: the conflict branch reads the locked and re-checked row, so a release that committed
  during the wait sets `released = true` first and the take reads it.
- `RELEASE_SQL`: `SET expires_at = clock_timestamp() - interval '1 microsecond', released = true`.
  `run_commit/shutdown.rs:56` uses the same constant, so `release_after_shutdown` sets it too.
- `acquire_next`: on `Some(taken)`, commit, then `if taken.taken_over { counter!(AGENT_HOST_LEASE_TAKEOVERS_TOTAL).increment(1) }`.
  The increment comes after `txn.commit()` returns `Ok`.
- `acquire`: the statement commits on its own. Count after it returns `Ok(Some(taken))` with
  `taken_over`. (The spec names `acquire_next` only. `acquire` runs the same take, and the wait
  test above needs it.)
- `prime_inbox_metrics`: add `counter!(AGENT_HOST_LEASE_TAKEOVERS_TOTAL).increment(0)`.
- `names.rs` doc: `Lease takes that found an expired lease that no release ended: a crash, a kill,
  a lost lease, a dropped lease or a re-take by the same holder. During a rolling deploy, each
  lease that an older binary released counts once. No label.`
- `main.rs`: describe the counter.

- [ ] **Step 4: Run and see them pass.** Expected: PASS. Also run `--test lease_property_pg
  --test lease_crash_pg --test keeper_pg --test worker_pool_pg` (they use the take). Expected: PASS.

- [ ] **Step 5: Prove the tests bite.** (a) Set `taken_over = false` in the conflict branch; see
  the two takeover tests FAIL; apply the correct expression again. (b) Remove `released = true`
  from `RELEASE_SQL`; see `a_take_after_a_release_is_not_a_takeover` FAIL; add it again.

- [ ] **Step 6: Commit** — `feat(rs): count inbox lease takeovers (SMA-910)`.

---

### Task 5: The inbox sampler

**Files:**
- Create: `…/adapters/persistence/lease_store/sampler.rs` (`PgInboxSampler`). Declare `mod sampler;`
  in `lease_store/mod.rs` AFTER the `active_agent_join!` and `archived_pending_select!` macros, so
  the child module sees them (`macro_rules!` scope is textual).
- Create: `…/application/inbox_sampler.rs` (port, loop, record function); declare it in
  `application/mod.rs`.
- Modify: `…/adapters/persistence/lease_store/mod.rs:45-99, 209-251` (remove `lag_select!`'s use in
  `CANDIDATES_SQL`, remove `LAG_SQL` and both gauge writes in `acquire_next`; the empty-model branch
  returns `Ok(None)` at once).
- Modify: `…/config.rs` (new `InboxSamplerConfig`, `Defaults`, `validate`), `agent-host.toml.example`.
- Modify: `…/main.rs` (`BootTasks.sampler`, spawn, describe), `names.rs` (new names; docs at
  `names.rs:209-217`).
- Create: `rs/crates/services/paigasus-agent-host/tests/inbox_sampler_pg.rs`
- Modify: `rs/crates/services/paigasus-agent-host/tests/worker_pool_pg.rs:350-446` (delete the three
  lag and archived-pending tests: their checks move to `inbox_sampler_pg.rs`; remove imports they
  alone used).
- Modify: `rs/.config/nextest.toml:240` (add `or binary(inbox_sampler_pg)`).

**Interfaces:**
- Produces in `names.rs`: `AGENT_HOST_INBOX_PENDING_EVENTS = "agent_host_inbox_pending_events"` (gauge),
  `AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS = "agent_host_inbox_sampler_last_success_timestamp_seconds"` (gauge).
- Produces in `application/inbox_sampler.rs`:

```rust
pub struct InboxSample { pub lag_secs: f64, pub pending: u64, pub archived_pending: u64 }
#[async_trait] pub trait InboxSampler: Send + Sync { async fn sample(&self) -> Result<InboxSample, RepositoryError>; }
pub struct SamplerSettings { pub interval: Duration, pub timeout: Duration }
pub const PENDING_CAP: u64 = 100_001;
pub fn record_sample(result: &Result<InboxSample, RepositoryError>, now_unix_secs: f64);
pub async fn run_inbox_sampler(sampler: Arc<dyn InboxSampler>, settings: SamplerSettings, shutdown: watch::Receiver<()>) -> anyhow::Result<()>;
```

- Produces in `lease_store/sampler.rs`: `pub struct PgInboxSampler` with
  `pub fn new(db: DatabaseConnection, models: Vec<String>, timeout: Duration) -> Self`.
- Produces in `config.rs`: `pub struct InboxSamplerConfig { pub interval_secs: u64, pub timeout_secs: u64 }`,
  defaults `15` and `5`, ranges 1..=300 and 1..=60, and `timeout_secs < interval_secs`.
  `fn settings(&self) -> SamplerSettings`.

- [ ] **Step 1: Write the failing unit tests** in `application/inbox_sampler.rs` (`DebuggingRecorder`,
  as `scheduler_loop.rs:223-249` does):

```rust
#[test] fn a_good_sample_sets_the_three_gauges_and_the_timestamp()
    // record_sample(&Ok(InboxSample{lag_secs: 42.0, pending: 3, archived_pending: 1}), 1000.0)
    // → lag 42.0, pending 3.0, archived 1.0, timestamp 1000.0
#[test] fn a_failed_sample_keeps_the_old_values()
    // record_sample(Ok(...), 1000.0) then record_sample(&Err(..), 2000.0) → timestamp still 1000.0, lag still 42.0
#[tokio::test(start_paused = true)] async fn the_loop_primes_the_timestamp_at_start_and_ends_on_shutdown()
    // a fake sampler that always fails: the timestamp gauge exists (primed) and the task returns Ok on shutdown
#[tokio::test(start_paused = true)] async fn a_hanging_sample_ends_at_its_timeout()
    // a fake sample() that never returns; after interval + timeout the loop takes the next tick
```

In `config.rs` tests: `fn the_sampler_defaults_are_15_and_5()` and
`fn a_sampler_timeout_not_below_the_interval_is_refused()`.

- [ ] **Step 2: Write the failing Postgres tests** in `inbox_sampler_pg.rs` (use
  `support::inbox::migrated_postgres`, `insert_agent`, `insert_inbox`, `support::lease::insert_pending_event`):

```rust
async fn the_lag_reads_the_oldest_due_event_of_a_served_model()        // 30 s old event; another 300 s old event on an unserved model → lag in 29..120
async fn the_lag_counts_from_not_before_when_it_is_later()             // received 600 s ago, not_before 30 s ago → lag in 29..120
async fn an_event_in_a_leased_inbox_counts()                            // acquire_next takes the inbox; sample still reads the lag and pending 1
async fn archived_and_unbound_inboxes_are_left_out_of_the_lag()        // the checks of the deleted worker_pool_pg tests, both cases
async fn the_archived_pending_count_reads_the_archived_agents_only()   // 3 pending + 1 done on an archived agent → 3
async fn the_pending_count_stops_at_the_cap()                           // insert 100_005 pending rows with generate_series → pending == 100_001
async fn an_empty_model_list_reads_lag_0_and_the_archived_count()
```

- [ ] **Step 3: Run and see them fail.**
Run the `--lib` tests with `-E 'test(inbox_sampler) | test(sampler)'` and
`( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test inbox_sampler_pg --test docker_inventory )`.
Expected: FAIL (no module). `docker_inventory` FAILs until the nextest line has the binary.

- [ ] **Step 4: Implement**

- `PgInboxSampler::sample` runs one statement in a short transaction, with
  `SET LOCAL statement_timeout` and a client deadline on every step, and an explicit rollback on a
  timeout. Copy the shape of `PgScheduler::due_lag` (`scheduler.rs:410-449`). The statement:

```sql
SELECT
  (SELECT COALESCE(EXTRACT(EPOCH FROM now() - min(GREATEST(e.received_at, e.not_before)))::float8, 0)
     FROM inbox_event e JOIN inbox j ON j.id = e.inbox_id <active_agent_join!("j", "$1")>
    WHERE e.status = 'pending' AND e.not_before <= now()) AS lag,
  (SELECT count(*) FROM (SELECT 1 FROM inbox_event e JOIN inbox j ON j.id = e.inbox_id
     <active_agent_join!("j", "$1")> WHERE e.status = 'pending' LIMIT 100001) p)::bigint AS pending,
  <archived_pending_select!()> AS archived_pending
```

  `$1` is the model id array. "Pending" is every `pending` event of a served inbox, due or not, and
  also an event that a run holds.
- `record_sample`: on `Ok`, set `AGENT_HOST_INBOX_LAG_SECONDS`, `AGENT_HOST_INBOX_PENDING_EVENTS`,
  `AGENT_HOST_ARCHIVED_PENDING_EVENTS`, then the success timestamp to `now_unix_secs`. On `Err`,
  set nothing (the loop logs a warning).
- `run_inbox_sampler`: set the success timestamp to now at start. Then `tokio::time::interval`
  (`MissedTickBehavior::Delay`), `select!` on the tick and `shutdown.changed()`. Each tick calls
  `tokio::time::timeout(settings.timeout, sampler.sample())` and `record_sample`. It returns
  `Ok(())` only on shutdown, like `run_scheduler_loop`.
- `lease_store/mod.rs`: `CANDIDATES_SQL` keeps the candidate filter, `ORDER BY d.oldest` and the
  lock, and loses the `lag` and `archived_pending` columns. Delete `LAG_SQL`. `lag_select!` moves
  into the sampler statement with the new base time; remove the old macro if nothing else uses it.
- `config.rs`: `inbox_sampler: InboxSamplerConfig` on `Config` and `Defaults`, the range checks in
  `validate`, and a `ConfigError` variant for `timeout_secs >= interval_secs`. Add the
  `[inbox_sampler]` block to `agent-host.toml.example` with the two defaults.
- `main.rs`: `worker_pool_task` also builds
  `PgInboxSampler::new(db.clone(), HelikonCapabilities::new(Arc::clone(&models)).model_ids(), …)`.
  Put it in a new `BootTasks.sampler: Option<(Arc<dyn InboxSampler>, SamplerSettings)>` and spawn
  `run_inbox_sampler` next to the worker pool (spec 5.3). Describe the two new gauges and change
  the lag help: the age since the event became due (`GREATEST(received_at, not_before)`), read by
  the inbox sampler.
- `names.rs:209-217` docs: the lag is read by the inbox sampler every `inbox_sampler.interval_secs`;
  its base time is `GREATEST(received_at, not_before)`. The pending doc: `pending` events of the
  served inboxes, capped at 100001; an event that a run holds stays pending until the commit.
- `nextest.toml:240`: add `or binary(inbox_sampler_pg)` inside the list.

- [ ] **Step 5: Run and see them pass.** Steps 1–3 commands, plus `--test worker_pool_pg --test
  lease_pg --test lease_property_pg`. Expected: PASS.

- [ ] **Step 6: Prove the tests bite.** (a) Use `e.received_at` in place of the `GREATEST(…)`; see
  `the_lag_counts_from_not_before_when_it_is_later` FAIL; apply the `GREATEST` again. (b) Move the
  timestamp write in `record_sample` out of the `Ok` arm; see `a_failed_sample_keeps_the_old_values`
  FAIL; move it back. (c) Comment out the spawn line in `main.rs` and see a compile error or a dead
  code error; that proves the task is wired; put it back.

- [ ] **Step 7: Commit** — `feat(rs): sample the inbox in its own task (SMA-910)`.

---

### Task 6: The scheduler success timestamp and the timer fire lag

**Files:**
- Modify: `…/application/scheduler_loop.rs:55-87`
- Modify: `…/adapters/persistence/scheduler.rs:157-163` (`Fired`), `:201-246` (`fire_one`), `:248-310` (`attempt`)
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs`, `lib.rs` (buckets), `main.rs` (describe)
- Test: `scheduler_loop.rs` `mod tests`, `rs/crates/services/paigasus-agent-host/tests/scheduler_pg.rs`

**Interfaces:**
- Produces in `names.rs`: `AGENT_HOST_SCHEDULER_LAST_SUCCESS_TIMESTAMP_SECONDS = "agent_host_scheduler_last_success_timestamp_seconds"` (gauge),
  `AGENT_HOST_TIMER_FIRE_LAG_SECONDS = "agent_host_timer_fire_lag_seconds"` (histogram, label `kind`).
- Produces in `scheduler_loop.rs`: `pub fn record_lag(result: &Result<Duration, RepositoryError>, now_unix_secs: f64)`.
  On `Ok` it sets `AGENT_HOST_SCHEDULER_LAG_SECONDS` and the success timestamp. On `Err` it sets
  neither. `AGENT_HOST_SCHEDULER_LAST_PASS_TIMESTAMP_SECONDS` stays as it is (set after each pass).

- [ ] **Step 1: Write the failing tests**

- `scheduler_loop.rs`: `fn a_failed_lag_read_keeps_the_success_timestamp()`: `record_lag(&Ok(7s), 100.0)`,
  then `record_lag(&Err(..), 200.0)` → success timestamp 100.0, lag 7.0.
- `scheduler_loop.rs`: extend `the_gauges_are_set_after_a_pass` with the success timestamp above
  `1_700_000_000.0`; add `fn the_loop_primes_the_success_timestamp_at_start()` (a fake with
  `due_lag` → `Err`: the gauge exists after one second of paused time).
- `lib.rs`: `fn the_fire_lag_histogram_has_fire_buckets()`: record 200.0 →
  `le="300"} 1`, `le="120"} 0`, no `le="0.005"`.
- `scheduler_pg.rs`: `async fn an_inserted_fire_records_its_lag_from_scheduled_at()`: a follow-up
  due 90 s ago (`due_follow_up(&env, &ib, 90)`), one `fire_due(1)` with a `DebuggingRecorder` →
  one histogram sample for `kind=follow_up`, value in 89..200.
- `scheduler_pg.rs`: `async fn a_duplicate_fire_records_no_lag()`: reuse the double-fire setup of
  `a_double_fire_is_a_matching_duplicate` (`scheduler_pg.rs:359`); the duplicate fire adds no sample.

- [ ] **Step 2: Run and see them fail.** `--lib -E 'test(scheduler_loop)'`, the observability
  lib tests, `--test scheduler_pg`. Expected: FAIL.

- [ ] **Step 3: Implement**

- `run_scheduler_loop`: set the success timestamp to now before the first tick. Replace the
  `match scheduler.due_lag()` block (`:71-74`) with `let lag = scheduler.due_lag().await;`, a
  warning on `Err`, and `record_lag(&lag, now)`.
- `scheduler.rs`: add `fire_lag_secs: f64` to `Fired`. In `attempt`, compute it from the `now`
  that `db_now_in` returned and `timer.scheduled_at()` (`jiff::Timestamp`), in seconds, not below
  0.0. Use `scheduled_at`, not `next_fire_at`: a back-off moves `next_fire_at`. In `fire_one`,
  after `txn.commit()` returns `Ok`, and only when `fired.outcome == "inserted"`, record
  `histogram!(AGENT_HOST_TIMER_FIRE_LAG_SECONDS, "kind" => fired.kind).record(fired.fire_lag_secs)`.
- `lib.rs`: `FIRE_LAG_BUCKETS = [0.1, 0.5, 1.0, 5.0, 15.0, 30.0, 60.0, 120.0, 300.0, 900.0, 1800.0, 3600.0]`
  and its `set_buckets_for_metric` line.
- `names.rs` and `main.rs`: the two names, docs, `ALL`, registration test, describe. The scheduler
  doc says: the series exist only when `timers.enabled` is true.

- [ ] **Step 4: Run and see them pass.** Same commands. Expected: PASS.

- [ ] **Step 5: Prove the tests bite.** (a) In `record_lag`, set the timestamp on `Err` too; see
  `a_failed_lag_read_keeps_the_success_timestamp` FAIL; fix it again. (b) Remove the `outcome ==
  "inserted"` condition; see `a_duplicate_fire_records_no_lag` FAIL; add it again. (c) Delete the
  fire-lag bucket line; see the bucket test FAIL; add it again.

- [ ] **Step 6: Commit** — `feat(rs): stamp good scheduler passes and measure the timer fire lag (SMA-910)`.

---

### Task 7: Outbox hooks: delivery latency, the dead prime and the outbox last-dead timestamp

**Files:**
- Modify: `…/adapters/persistence/delivery_queue.rs:124-125` (`SENT_SQL`), `:346-379` (`record`)
- Modify: `…/application/outbox_loop.rs:430-436` (`Dispatcher::finish`), `:549-558` (`record_housekeeping`), new `prime_outbox_metrics`
- Modify: `names.rs`, `lib.rs` (buckets), `main.rs` (prime call and describe)
- Test: `outbox_loop.rs` `mod tests`, `rs/crates/services/paigasus-agent-host/tests/delivery_queue_pg.rs`

**Interfaces:**
- Produces in `names.rs`: `AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS = "agent_host_outbox_delivery_latency_seconds"`
  (histogram, label `kind`), `AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS = "agent_host_outbox_last_dead_timestamp_seconds"` (gauge).
- Produces in `outbox_loop.rs`: `pub fn prime_outbox_metrics()`. For each of `ChannelKind::Webhook`
  and `ChannelKind::Email` it sets `AGENT_HOST_OUTBOX_DELIVERIES_TOTAL{kind, result="dead"}` to 0.
- Produces in `outbox_loop.rs`: `fn count_dead(kind: ChannelKind, n: u64)`. It increments the dead
  series and sets the outbox last-dead gauge. Both dead sites call it.

**Note (the code differs from spec 5.7):** `outbox_delivery` has no `created_at` column
(`migration/m0009_create_outbox.rs:70-90`). The latency base time is therefore
`coalesce(d.redriven_at, m.created_at)` from the message row, the same base time as `OLDEST_SQL`
(`delivery_queue.rs:178`). Keep the expression in one constant `LATENCY_BASE_SQL` that `SENT_SQL`
uses, so SMA-792 PR 2 can move it in one place. The dead counter is not in `record`: it is in
`Dispatcher::finish` (`outbox_loop.rs:434`) and `record_housekeeping` (`outbox_loop.rs:556`).

- [ ] **Step 1: Write the failing tests**

- `outbox_loop.rs`: `fn prime_outbox_metrics_sets_both_dead_series_to_zero()` (two series, both 0).
- `outbox_loop.rs`: extend `housekeeping_expiry_counts_as_dead` (`:1023`) with the outbox last-dead
  gauge above `1_700_000_000.0`; add `async fn a_permanent_result_stamps_the_last_dead_gauge()`
  (fake queue and a channel with a `Permanent` answer; one `run_pass`) and
  `async fn a_sent_result_sets_no_last_dead_gauge()`.
- `lib.rs`: `fn the_delivery_latency_histogram_has_delivery_buckets()`: record 7200.0 →
  `le="14400"} 1`, `le="3600"} 0`.
- `delivery_queue_pg.rs`: `async fn a_sent_record_measures_the_latency_from_the_message()`:
  `support::outbox::age_message(&db, message, "120 seconds")`, claim, `record(Sent)` → one sample for
  `kind=webhook`, value in 119..300. `async fn a_permanent_record_measures_no_latency()`.

- [ ] **Step 2: Run and see them fail.** `--lib -E 'test(outbox_loop)'`, the observability lib
  tests, `--test delivery_queue_pg`. Expected: FAIL.

- [ ] **Step 3: Implement**

- `SENT_SQL` becomes an `UPDATE outbox_delivery d SET … FROM outbox_message m WHERE m.id = d.message_id AND d.id = $1 AND d.state = 'sending' AND d.claim_seq = $2 RETURNING EXTRACT(EPOCH FROM (d.sent_at - <LATENCY_BASE_SQL>))::float8 AS latency`.
  The `guard!()` macro names the bare columns, so `SENT_SQL` writes its own `WHERE` with the `d.`
  alias. Keep `sent_at = now()`.
- `record`: run `SENT_SQL` with `query_one_raw`. A `None` row means `Recorded::Superseded`, as
  `rows_affected() == 0` does today. Keep the other three results on `execute_raw`. After
  `tx.commit()` returns `Ok` for `SendResult::Sent`, record the histogram with
  `"kind" => claim.channel.kind.as_str()`.
- `outbox_loop.rs`: replace the `"dead"` increments at `:434` (only when `label == "dead"`) and
  `:556` with `count_dead`. Add `prime_outbox_metrics`.
- `lib.rs`: `DELIVERY_LATENCY_BUCKETS = [0.1, 0.5, 1.0, 5.0, 15.0, 60.0, 300.0, 900.0, 3600.0, 14400.0, 43200.0, 86400.0]`.
- `main.rs`: call `prime_outbox_metrics()` in the metrics block. Describe both names. The latency
  help says that the value includes any planned delay that pacing or a digest adds later.

- [ ] **Step 4: Run and see them pass.** Same commands, plus `--test outbox_dispatch_pg
  --test outbox_e2e_pg --test delivery_store_pg`. Expected: PASS.

- [ ] **Step 5: Prove the tests bite.** (a) Remove the gauge write from `count_dead`; see the two
  last-dead tests FAIL; add it again. (b) Delete the latency `record` call; see
  `a_sent_record_measures_the_latency_from_the_message` FAIL; add it again. (c) Remove the email
  line of the prime; see the prime test FAIL; add it again.

- [ ] **Step 6: Commit** — `feat(rs): measure outbox delivery latency and stamp the last dead delivery (SMA-910)`.

---

### Task 8: Per-run token histograms

**Files:**
- Modify: `…/adapters/helikon/context_metrics.rs:76-87` (`record_usage`)
- Modify: `names.rs`, `lib.rs` (buckets), `main.rs` (describe)
- Test: `context_metrics.rs` `mod tests`, `lib.rs` `mod tests`

**Interfaces:**
- Produces in `names.rs`: `AGENT_HOST_RUN_INPUT_TOKENS = "agent_host_run_input_tokens"` and
  `AGENT_HOST_RUN_OUTPUT_TOKENS = "agent_host_run_output_tokens"` (histograms, no label).

- [ ] **Step 1: Write the failing tests**

- `context_metrics.rs`: `fn a_run_usage_records_one_sample_per_token_histogram()`:
  `record_usage(UsagePhase::Run, &usage(1000, 600, 300, 50))` → one input sample of 1000.0 (the
  `input_tokens` total, cache reads and writes included) and one output sample of 50.0.
- `context_metrics.rs`: `fn flush_and_summary_usage_record_no_run_sample()`.
- `lib.rs`: `fn the_run_token_histograms_have_run_token_buckets()`: record 50_000.0 into each →
  `le="64000"} 1`, `le="16000"} 0`.

- [ ] **Step 2: Run and see them fail.** Expected: FAIL.

- [ ] **Step 3: Implement** — in `record_usage`, when `phase == UsagePhase::Run`, record the two
  histograms. The existing call at `runner.rs:151` then wires it, so a run that reached the model
  gets one sample whatever its class. `lib.rs`:
  `RUN_TOKEN_BUCKETS = [1_000.0, 4_000.0, 16_000.0, 64_000.0, 128_000.0, 256_000.0, 512_000.0, 1_000_000.0, 2_000_000.0, 4_000_000.0]`
  with one `set_buckets_for_metric` line per name. `names.rs` docs: the usage of the run phase of
  one run; flush and summary tokens stay in the aggregate counters.

- [ ] **Step 4: Run and see them pass.**

- [ ] **Step 5: Prove the tests bite.** Remove the `Run` condition (record for every phase); see
  `flush_and_summary_usage_record_no_run_sample` FAIL; add it again. Delete one bucket line; see the
  bucket test FAIL; add it again.

- [ ] **Step 6: Commit** — `feat(rs): add per-run token histograms (SMA-910)`.

---

### Task 9: The agent-host alert rules and their promtool tests

**Files:**
- Create: `ops/observability/prometheus/rules/agent-host.rules.yml`
- Create: `ops/observability/prometheus/rules/tests/agent-host.test.yml`

**Interfaces:**
- Consumes: the metric names of Tasks 2, 5, 6, 7.
- Produces: group `agent-host`, alerts `AgentHostInboxOldestPendingAge`,
  `AgentHostInboxSamplerStale`, `AgentHostDeadLetterGrowth`, `AgentHostSchedulerLag`,
  `AgentHostSchedulerStale`. Each has `labels: { severity: warning }` and the annotations
  `summary`, `description` (names its runbook section) and
  `runbook_url: docs/ops/RUNBOOK-agent-host.md#<anchor>`, where `<anchor>` is the alert name in
  lower case (for example `#agenthostinboxoldestpendingage`). Task 10 makes those headings.

- [ ] **Step 1: Write the promtool test file** (format of `rules/tests/gateway.test.yml`,
  `rule_files: [../agent-host.rules.yml]`, `evaluation_interval: 1m`). Every input series carries
  `job="agent-host"` and an `instance`. Every `exp_alerts` entry lists `severity`, `job`, (for the
  staleness alerts) `instance`, and all three annotations. Cases:

| Alert | Firing case | Quiet case |
|---|---|---|
| `AgentHostInboxOldestPendingAge` | lag `400x20`; fires at 6m | lag `100x20` at 6m; lag `400x20` at 4m (inside `for`) |
| `AgentHostInboxSamplerStale` | timestamp `0x20`; fires at 6m | timestamp `0+60x20` at 6m |
| same, two instances | `a` `0+60x20`, `b` `0x20`: only `instance="b"` fires at 6m | — |
| `AgentHostDeadLetterGrowth` (inbox) | `dead_total{reason="max_attempts"}` `0 0 1 1 1`; fires at 3m | `{reason="screened"}` `0 0 1 1 1` alone, at 3m |
| same, first sample above 0 | `dead_total{reason="max_attempts"}` `5x10` and inbox last-dead timestamp `60x10`; fires at 2m | last-dead timestamp `0x30` and a flat counter, at 20m |
| same (outbox) | `deliveries_total{kind="webhook",result="dead"}` `0 0 1 1`; fires at 3m | `{result="sent"}` growth alone |
| same, outbox timestamp | outbox last-dead timestamp `60x10`; fires at 2m | — |
| `AgentHostSchedulerLag` | lag `200x10`; fires at 6m | lag `60x10` at 6m |
| `AgentHostSchedulerStale` | lag `0x12` and timestamp `0x12`; fires at 9m | timestamp `0+60x12` at 9m; `0x12` at 4m |
| same, two instances | `a` fresh, `b` `0x12`: only `instance="b"` fires at 9m | — |

- [ ] **Step 2: Run and see it fail.**
Run: `promtool test rules ops/observability/prometheus/rules/tests/agent-host.test.yml`
Expected: FAIL (no rules file).

- [ ] **Step 3: Write the rules file** (format of `gateway.rules.yml`). Expressions, `for` and
  severity are exactly spec 5.6:

```yaml
- alert: AgentHostInboxOldestPendingAge
  expr: max by (job) (agent_host_inbox_lag_seconds) > 300
  for: 5m
- alert: AgentHostInboxSamplerStale
  expr: max by (job, instance) (time() - agent_host_inbox_sampler_last_success_timestamp_seconds) > 120
  for: 2m
- alert: AgentHostDeadLetterGrowth
  expr: >-
    sum by (job) (increase(agent_host_inbox_events_dead_total{reason="max_attempts"}[15m])) > 0
    or sum by (job) (increase(agent_host_outbox_deliveries_total{result="dead"}[15m])) > 0
    or max by (job) (agent_host_inbox_last_dead_timestamp_seconds) > time() - 900
    or max by (job) (agent_host_outbox_last_dead_timestamp_seconds) > time() - 900
  for: 0m
- alert: AgentHostSchedulerLag
  expr: max by (job) (agent_host_scheduler_lag_seconds) > 120
  for: 5m
- alert: AgentHostSchedulerStale
  expr: max by (job, instance) (time() - agent_host_scheduler_last_success_timestamp_seconds) > 300
  for: 2m
```

  A comment on each rule says why (for example: screened events do not fire the dead-letter alert;
  the counters are primed at 0, and the timestamp arms cover a first sample above 0; the scheduler
  series exist only when `timers.enabled` is true, so the scheduler alerts are quiet without
  them). Adjust the eval times in the test only if promtool shows that the `for` window starts one
  step later than the table says; do not change a threshold.

- [ ] **Step 4: Run the gate.**
Run: `promtool check rules ops/observability/prometheus/rules/*.rules.yml && promtool test rules ops/observability/prometheus/rules/tests/*.test.yml && ( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift )`
Expected: SUCCESS, and the drift test PASS (every name is in `ALL`).

- [ ] **Step 5: Prove the tests bite.** Change `> 300` to `> 500` in the first rule; see the
  firing case FAIL; set it back. Remove the `{reason="max_attempts"}` matcher; see the screened
  quiet case FAIL; add it back. Remove the two timestamp arms; see the first-sample case FAIL; add
  them back.

- [ ] **Step 6: Commit** — `feat(repo): add the agent host alert rules with promtool tests (SMA-910)`.

---

### Task 10: The runbook and the runbook anchor check

**Files:**
- Create: `docs/ops/RUNBOOK-agent-host.md`
- Modify: `docs/ops/RUNBOOK-observability.md` (a short pointer in section 1 and in section 4)
- Modify: `rs/crates/libs/paigasus-observability/tests/drift.rs` (new test)
- Modify: `moon.yml:363-369` (input `docs/ops/RUNBOOK-agent-host.md` of `repo:observability-drift`)

**Interfaces:**
- Consumes: the `runbook_url` annotations of Task 9.
- Produces in `drift.rs`: `fn heading_slug(line: &str) -> String` (GitHub rule: drop the leading
  `#` marks and spaces, lower-case, keep `[a-z0-9 _-]`, turn each space into `-`).

- [ ] **Step 1: Write the failing test** in `drift.rs`:

```rust
#[test]
fn every_runbook_url_anchor_is_a_heading_of_its_file() {
    // For each *.rules.yml (flat, as the other test), each rule's annotations.runbook_url:
    // split at '#'; read <root>/<path> (panic with the path if missing); collect heading_slug of
    // every line that starts with '#'; assert the anchor is among them.
    // Also assert that agent-host.rules.yml gives at least 5 runbook_url values (non-vacuous).
}

#[test]
fn heading_slug_follows_the_github_rule() {
    assert_eq!(heading_slug("### AgentHostSchedulerStale"), "agenthostschedulerstale");
    assert_eq!(heading_slug("## 4. Alerts → runbook entries"), "4-alerts--runbook-entries");
}
```

- [ ] **Step 2: Run and see it fail.** `( cd rs && cargo nextest run --locked -p paigasus-observability --test drift )`.
Expected: FAIL (the runbook file does not exist).

- [ ] **Step 3: Write the runbook** in the shape of `RUNBOOK-observability.md`:
  1. Overview: the life of an event (inbox → claim → run → commit → outbox) with the metric of
     each step.
  2. Metric catalog: every `agent_host_*` name of `names::ALL`, with labels and meaning. Say that
     pending includes events in a run (Review Focus 2), the lag base time (Review Focus 3), and the
     takeover rules of spec 5.4, the rolling-deploy count included (Review Focus 1).
  3. Run the local stack with the agent host: Postgres, the ingress auth, the scripted test model
     (`--features test-model`), port 8086, `/metrics` on `http_addr` when `metrics.addr` is unset,
     the `AGENT_HOST_METRICS__ADDR` override, and the dashboard tour (the five rows of Task 11, and
     how one event moves through them: pending → claim → run completed → outbox sent).
  4. Alerts → runbook entries: one `### <AlertName>` heading per alert (the heading is the bare
     alert name, so its slug is the anchor). Each has **Meaning.**, **Likely causes:**,
     **Confirm:** (PromQL, and SQL against `inbox_event`, `inbox_lease`, `timer`,
     `outbox_delivery`) and **Remediation:**. Each names its threshold and says how to tune it.
     The dead-letter entry says that a screened event does not fire it. The delivery-latency text
     says that the value includes a planned delay that a later pacing step adds.
  5. Traces: "Phase 2. Not yet available."
- [ ] **Step 4: Add the pointer** to `RUNBOOK-observability.md`, and the input
  `'docs/ops/RUNBOOK-agent-host.md'` to `repo:observability-drift` in `moon.yml`.

- [ ] **Step 5: Run and see it pass.** The drift test, then `moon run repo:observability-drift repo:input-liveness`.
Expected: PASS.

- [ ] **Step 6: Prove the test bites.** Rename one runbook heading (for example
  `### AgentHostSchedulerLag` to `### AgentHostSchedLag`); see the anchor test FAIL with that
  anchor; rename it back.

- [ ] **Step 7: Commit** — `docs(repo): add the agent host runbook and check its alert anchors (SMA-910)`.

---

### Task 11: Local stack scrape job and the agent-host dashboard

**Files:**
- Modify: `ops/observability/prometheus/prometheus.yml` (job `agent-host`, target `host.docker.internal:8086`)
- Create: `ops/observability/grafana/dashboards/agent-host.json`
- Modify: `ops/observability/README.md` (the agent host line and the port, the `AGENT_HOST_METRICS__ADDR` override)

**Interfaces:**
- Consumes: every metric name of Tasks 1–8.

- [ ] **Step 1: Write the dashboard** in the format of `gateway.json` (`title` "Paigasus Agent Host",
  `uid` `paigasus-agent-host`, same `schemaVersion`, the same Prometheus datasource reference).
  Five row panels with their panels nested, each with a `targets[].expr`:
  1. **Inbox:** `agent_host_inbox_pending_events` (a stat with the text "≥ 100000" at the value
     100001), `max by (job) (agent_host_inbox_lag_seconds)`,
     `sum by (channel) (rate(agent_host_inbox_events_inserted_total[$__rate_interval]))`, the same
     for `_duplicate_total`, `sum by (reason) (increase(agent_host_inbox_events_dead_total[1h]))`
     (screened shows here), `time() - agent_host_inbox_sampler_last_success_timestamp_seconds`.
  2. **Runs:** `sum by (class) (rate(agent_host_runs_total[$__rate_interval]))`, p50 and p95 of
     `agent_host_run_duration_seconds_bucket`, `rate(agent_host_claims_total[…])`,
     `rate(agent_host_lease_takeovers_total[…])`, `sum by (operation) (rate(agent_host_lease_lost_total[…]))`,
     `rate(agent_host_worker_restarts_total[…])`, `max(agent_host_worker_host_fault_paused)`.
  3. **Timers:** `max by (job) (agent_host_scheduler_lag_seconds)`, p95 of
     `agent_host_timer_fire_lag_seconds_bucket` by `kind`, `sum by (kind, outcome) (rate(agent_host_timer_fired_total[…]))`,
     `sum by (class) (rate(agent_host_timer_fire_errors_total[…]))`.
  4. **Outbox:** p50 and p95 of `agent_host_outbox_delivery_latency_seconds_bucket` by `kind`,
     `sum by (kind, result) (rate(agent_host_outbox_deliveries_total[…]))`,
     `max by (kind) (agent_host_outbox_oldest_pending_age_seconds)`, `max(agent_host_outbox_dead_deliveries)`.
  5. **Tokens:** p50 and p95 of `agent_host_run_input_tokens_bucket` and
     `agent_host_run_output_tokens_bucket`, `sum by (kind, phase) (rate(agent_host_input_tokens_total[…]))`,
     `sum by (phase) (rate(agent_host_output_tokens_total[…]))`.
  No panel uses a label that holds an agent, an org, a principal, a tool, a thread or a run.
- [ ] **Step 2: Add the scrape job and the README lines.**
- [ ] **Step 3: Run the gates.**
Run: `python3 -m json.tool ops/observability/grafana/dashboards/agent-host.json >/dev/null && moon run repo:promtool repo:observability-drift`
Expected: SUCCESS. The drift test reads the new dashboard (its glob is recursive).
- [ ] **Step 4: Prove the drift check covers the dashboard.** Change one expr to
  `agent_host_inbox_pending_eventz`; see the drift test FAIL with that name; fix it.
- [ ] **Step 5: Commit** — `feat(repo): scrape the agent host and add its dashboard (SMA-910)`.

---

### Task 12: The fault-injection test `alert_signals_pg.rs`

**Files:**
- Create: `rs/crates/libs/paigasus-observability/src/promql.rs`; `pub mod promql;` in `lib.rs`
- Modify: `rs/crates/libs/paigasus-observability/tests/drift.rs` (use `promql::metric_idents`; delete its private copy)
- Create: `rs/crates/services/paigasus-agent-host/tests/alert_signals_pg.rs`
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml` `[dev-dependencies]` (`serde_norway = "0.9.42"`, the same pin as the observability crate)
- Modify: `rs/.config/nextest.toml:240` (`or binary(alert_signals_pg)`)
- Modify: `rs/crates/services/paigasus-agent-host/moon.yml` `test.inputs` (`'/ops/observability/prometheus/rules/agent-host.rules.yml'`)

**Interfaces:**
- Produces in `promql.rs`:
  `pub fn metric_idents(expr: &str) -> Vec<String>` (moved from `drift.rs`, same behaviour) and
  `pub fn label_matchers(expr: &str) -> Vec<(String, String)>` (every `name="value"` equality
  matcher inside `{…}`; `!=`, `=~` and `!~` are not returned).
- Consumes: `configured_builder()` (Task 1), `prime_inbox_metrics` (Tasks 2, 4),
  `PgInboxSampler` and `record_sample` (Task 5), `run_scheduler_loop` and `PgScheduler` with
  `AfterInsertHook` (Task 6), `Dispatcher`, `PgDeliveryQueue` and `prime_outbox_metrics` (Task 7).

- [ ] **Step 1: Write the `promql` unit tests** in `promql.rs`:
  `label_matchers("sum(increase(a_total{reason=\"max_attempts\", kind!=\"x\"}[5m]))") == [("reason", "max_attempts")]`,
  and the existing `metric_idents_sees_the_agent_host_prefix` case moves here.

- [ ] **Step 2: Write the fault test.** One `#[tokio::test]` (current-thread) named
  `the_four_faults_render_every_series_that_the_alerts_read`, so the four faults share one
  recorder. It builds `configured_builder().build_recorder()`, keeps `recorder.handle()`, and sets
  `metrics::set_default_local_recorder(&recorder)`. A helper
  `fn sample(text: &str, name: &str, labels: &[(&str, &str)]) -> Option<f64>` parses the
  rendered lines (name, then a `{…}` label set that holds every wanted pair, then the value). The
  test calls `prime_inbox_metrics()` and `prime_outbox_metrics()` first. Then:

  1. **Stuck inbox.** One agent and inbox; one pending event received and due 600 s ago; no
     worker. One `PgInboxSampler::sample` with `record_sample(&result, now)`. Assert
     `sample("agent_host_inbox_lag_seconds") > 300.0`, `agent_host_inbox_pending_events == 1.0`, and
     the sampler timestamp within 60 s of now.
  2. **Dead event.** Assert the `reason="max_attempts"` series reads `0.0` first. Insert an event
     with `attempts = 5` (the `claim.max_attempts` default); `acquire_next`, then `claim_events`.
     Assert the series reads `1.0` and the inbox last-dead timestamp is within 60 s of now.
  3. **Late scheduler.** A follow-up timer due 600 s ago. Scheduler B, built with an
     `AfterInsertHook` that waits on a `Notify` (as `HoldHook`, `scheduler_pg.rs:300-312`),
     starts `fire_due(1)` in a spawned task and holds the row lock. Run `run_scheduler_loop` on
     scheduler A (no hook) for one tick: its pass skips the locked row, and `due_lag` reads it.
     Assert `agent_host_scheduler_lag_seconds > 120.0` and the success timestamp within 60 s of
     now. Then release B and send the shutdown.
  4. **Dead outbox delivery.** A webhook channel and one claimed delivery
     (`support::outbox` helpers). A `Dispatcher` on `PgDeliveryQueue` with a fake webhook channel
     that answers `SendResult::Permanent` (shape of `outbox_dispatch_pg.rs:147-160`). Assert
     `agent_host_outbox_deliveries_total{kind="webhook",result="dead"}` reads `0.0` before and
     `1.0` after one `run_pass`, and the outbox last-dead timestamp is within 60 s of now.

  Last, read `../../../../ops/observability/prometheus/rules/agent-host.rules.yml` from
  `CARGO_MANIFEST_DIR` with `serde_norway`. For each alert `expr`: every `metric_idents` name
  (after the `_bucket`/`_sum`/`_count` strip) starts a rendered sample line, and every
  `label_matchers` pair occurs as `k="v"` on a rendered line of a metric of that expr. Assert that
  the rules file gave five alerts, so the check is not vacuous.

- [ ] **Step 3: Register the binary.** Add `or binary(alert_signals_pg)` to `nextest.toml:240`,
  the `serde_norway` dev-dependency, and the moon `test` input.

- [ ] **Step 4: Run and see it pass.**
Run: `( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test alert_signals_pg --test docker_inventory && cargo nextest run --locked -p paigasus-observability )`
Expected: PASS.

- [ ] **Step 5: Prove the test bites, one mutation at a time.** (a) Remove the
  `InboxDeadReason::MaxAttempts.count` call in `claim.rs`: FAIL at fault 2. (b) Remove the
  `record_sample` timestamp write: FAIL at fault 1. (c) Remove `count_dead`'s gauge write: FAIL at
  fault 4. (d) Change `reason="max_attempts"` in the rules file to `reason="max_attempt"`: FAIL in
  the rules check. Apply each change again before the next mutation. Run the whole battery once
  more after any fix.

- [ ] **Step 6: Commit** — `test(rs): prove the agent host renders every series its alerts read (SMA-910)`.

---

### Task 13: The full gate graph

**Files:** none new; fix what the gates report.

- [ ] **Step 1: Format and lint.**
Run: `( cd rs && cargo fmt --check && cargo clippy --locked --workspace --all-targets --features paigasus-agent-host/test-model -- -D warnings )`
Expected: no output, exit 0.
- [ ] **Step 2: Run the CI graph** (the command between the `ci-targets` markers of the root
  `CLAUDE.md`), with system bash for `repo:affected-smoke`. Gates that need bash 4+ or 5 run again
  directly with `/opt/homebrew/bin/bash ci/<gate>/run.sh` (root `CLAUDE.md`, "This development
  Mac only"). If `repo:actionlint` reports a pipe below 8192 bytes, run it in a Linux container.
  Expected: every target green, or a red that the root `CLAUDE.md` names as a host artifact.
- [ ] **Step 3: Diagnose any red with the procedure of the root `CLAUDE.md`** (Step 0: copy
  `.moon/cache/ciReport.json` and the task state directory before any re-run).
- [ ] **Step 4: Check the commit text.**
Run: `git log origin/main..HEAD --format=%B | grep -n "SMA-798"`
Expected: no output.
- [ ] **Step 5: Commit any gate fixes** — `fix(rs): <what> (SMA-910)` with the trailer.

---

## Self-review record

- Spec coverage: 5.1 (Task 1 and every task that keeps a name), 5.2 (Tasks 2, 4–8), 5.3 (Task 5),
  5.4 (Tasks 3, 4), 5.5 (Tasks 1, 6, 7, 8), 5.6 (Tasks 9, 10), 5.7 (Task 7), 5.8 (Task 11), 5.9
  (Task 10), 6 (Task 12), section 8 phase-1 rows (primes, buckets, takeover, sampler, scheduler
  timestamp, fire lag, latency, tokens, alerts), section 11 (buckets and sampler config, decided
  in Tasks 1, 5–8). The frozen-series dependency of 5.6 is in Task 1.
- Deviations from the spec text, forced by the code: the delivery latency base time (Task 7
  note); the dead-delivery counter site (Task 7 note, Task 12 fault 4 drives `Dispatcher::run_pass`);
  `configured_builder` was private (Task 1); `acquire` counts takeovers too (Task 4).
