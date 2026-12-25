# Agent timers, PR 1 (backend) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An agent definition can enable the four timer tools. A run commits its timer changes.
An operator can list, pause, resume and cancel the agent timers of an inbox through `OperatorService`.

**Architecture:** The core crate gets the `paused` status and the pure function `plan_resume`. The
migration m0015 allows `paused` in the database. The Postgres adapters get the live (active or
paused) rules and a new operator timer store. The application layer gets the four operator
methods behind the existing access rule. The run gets a `TimerWorkspace` through new worker
ports, and the commit writes the sealed changes in a new step 5c. The contracts get four RPCs,
the reason `timer-not-active` (936) and the capability `agents.timers` (14).

**Tech Stack:** Rust 2024 (tokio, tonic, prost, sea-orm raw SQL, jiff, metrics), protobuf with
buf, Moon, testcontainers Postgres, the scripted Helikon model (`test-model` feature), TypeScript
registry tests (vitest).

**Spec:** `docs/superpowers/specs/2026-12-21-sma-963-agent-timers-design.md` (§4, §5, §7, §8.1).
The console (§6, §8.2) is PR 2 and is out of scope.

**Model commit:** `7fe8ed3c` (the Memory API, PR 671). When a step says "as the memory RPCs do",
read that commit with `git show 7fe8ed3c -- <path>`.

## Global Constraints

- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` for Python).
- `rs/Cargo.toml` sets `warnings = "deny"`. Dead code is a compile error, and it breaks every
  integration test binary. Each task must compile with its new code used. Do not stage code for a
  later task. Do not add `#[allow(dead_code)]` in `src/`. A `pub` item of the `paigasus-agent-host`
  library is not dead code, so a `pub` item that only a test uses is allowed. A `pub(crate)` or
  private item must have a caller in `src/` in the same task.
- Rust crates use edition 2024 and the conventions that the crate already uses. Follow the
  hexagonal layers: `application/` never names a type from `adapters/`.
- Commits: conventional, with a workspace scope (`feat(rs): …`, `feat(contracts): …`,
  `docs(rs): …`). The subject starts with a lowercase letter. The header has at most 100
  characters. Each body line has at most 100 characters. No body line starts with `word:`. No
  `#NNN` in the body. One trailer block at the end:
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- **No commit subject or body contains the issue key of this feature.** Write "the agent timers
  issue". Only PR 2 closes the issue.
- Never use `git commit --no-verify`. Never use `git commit --amend` followed by `git reset`.
  Commit only at the commit step of a task.
- Prefix every shell with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run Rust
  commands in `rs/`.
- The agent-host test command (from its `moon.yml`):
  `cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model <filter>`.
  Other crates: `cargo nextest run -p <crate> <filter>`.
- Before each commit: `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`
  in `rs/`. Both must exit 0.
- Postgres tests need Docker. Without Docker they print `skipping …: Docker unavailable` and pass.
  Every verification step of a `*_pg.rs` or `*_grpc.rs` test runs with `PAIGASUS_REQUIRE_DOCKER=1`,
  so that a skip is a failure.
- A new Docker test binary must go into the agent-host filter of `rs/.config/nextest.toml`
  (line 251) in the same task. The test `docker_inventory` fails otherwise.
- A `.proto` change needs `buf format -w` in `contracts/`, then
  `moon run contracts:generate --force`, and the generated Rust, Python and TypeScript files go
  into the same commit. Else the codegen-drift step and `contracts:fmt` fail.
- The timer status words are exactly `active`, `paused`, `done`, `cancelled`, `failed`. "Live"
  means `active` or `paused`.
- Every new SQL statement on `timer` for the agent or the operator binds `origin = 'agent'`.
- No log line, answer of an admin, or error text holds a note, a failure text, a cron text or a
  zone text.
- Write plan text, doc text and code comments in ASD-STE100 Simplified Technical English.
  Identifiers stay as they are.

## Review Focus

1. **A paused row that does not decode.** An operator list must still show a row whose zone or
   cron is not valid. Pinned by `the_list_shows_a_row_with_an_unknown_zone` (Task 6).
2. **A second m0015 `up` after `down` or after the README block.** The CHECK must come back with
   the name `timer_status_check`. Pinned by `m0015_down_then_up_again_works` and
   `the_manual_rollback_of_m0015_in_the_readme_works` (Tasks 3 and 15).
3. **A cursor of one filter or inbox used with another.** The token must be refused as
   `InvalidPageToken`. Pinned by `a_cursor_of_another_filter_is_refused` (Task 8).
4. **A timer id with upper-case letters or braces.** The id parse must accept what `Uuid::parse_str`
   accepts and refuse other text as `invalid-argument`, with no echo of the text. Pinned by the
   `a_malformed_timer_id_is_refused_by_itself` test (Task 9).
5. **A run that defines timer tools but has no timer ports** (a test rig, or a host built without
   them). The tools must refuse each call, and the run must not panic. Pinned by
   `a_run_without_timer_ports_gets_refusing_tools` (Task 13).

---

### Task 1: The paused status and the live list in the core crate

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/mod.rs` (`TimerStatus`, lines 77-110)
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/ports.rs:121` (`TimerRepository`)
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/workspace.rs` (`cancel`, `list`, `check_room_for_insert`)
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/text.rs` (`list_text`, `list_line`, the CountCap text)
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/fake.rs` (`InMemoryTimerRepository`)
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/value_object_tests.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/timer_store.rs` (rename only, the SQL changes in Task 4)
- Modify: `rs/crates/services/paigasus-agent-host/tests/timer_store_pg.rs`, `tests/approvals_commit_pg.rs` (rename only)

**Interfaces:**
- Produces: `TimerStatus::Paused` (`as_str() == "paused"`, `parse("paused") == Some(Paused)`).
- Produces: `TimerRepository::list_live(&self, inbox: &InboxId, origin: TimerOrigin) -> Result<Vec<TimerView>, RepositoryError>`
  and `TimerRepository::live_agent_ids(&self, inbox: &InboxId) -> Result<Vec<TimerId>, RepositoryError>`
  (renamed from `list_active` and `active_agent_ids`, same parameters).
- Produces: `TimerStatus::is_live(self) -> bool` (true for `Active` and `Paused`).

- [ ] **Step 1: Write the failing tests**

In `timer/mod.rs` tests: `paused_round_trips` asserts `TimerStatus::parse("paused") == Some(TimerStatus::Paused)`,
`TimerStatus::Paused.as_str() == "paused"`, `TimerStatus::Paused.is_live()`, and
`!TimerStatus::Done.is_live()`.

In `timer/workspace.rs` tests, with the fake repository:
- `the_agent_can_cancel_a_paused_timer`: store a `Paused` agent timer, `ws.cancel(id)` is `Ok(id)`,
  and `ws.seal().cancels == vec![(id, TimerOrigin::Agent)]`.
- `a_paused_timer_counts_against_the_cap`: caps `max_active: 1`, store one `Paused` agent timer,
  `create_schedule(...)` gives the CountCap refusal.
- `the_list_shows_a_paused_timer_as_paused`: store one `Paused` follow-up; the list text contains
  ` (paused by an operator: it does not fire. Do not cancel it to make it again.)`.

In `timer/text.rs` tests:
- `list_text(&[])` is exactly `"There are no timers."`.
- The CountCap text for `after: 51, limit: 50` is exactly
  `"Error: This inbox would have 51 active or paused timers. The maximum is 50. Cancel a timer first."`
  (the text says that paused timers count, spec §4.4).

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `cargo nextest run -p paigasus-agent-host-core timer`
Expected: FAIL (compile error: no variant `Paused`).

- [ ] **Step 3: Implement**

Add `Paused` with `as_str`/`parse`/`is_live`. Rename the two port methods in the trait, the fake,
`PgTimerStore` and every caller (grep `list_active\|active_agent_ids` in `rs/`). The fake filters
on `is_live()`. `TimerWorkspace::cancel` refuses with `NotActive` only when `!status.is_live()`;
its fallback path uses `live_agent_ids`. `list_line` appends the paused text when the status is
`Paused`. In `PgTimerStore`, only rename the methods in this task; keep the SQL.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: `cargo nextest run -p paigasus-agent-host-core` and
`cargo build -p paigasus-agent-host --all-targets --features test-model`
Expected: PASS, and the build has no warning.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/libs/paigasus-agent-host-core rs/crates/services/paigasus-agent-host/src/adapters/persistence/timer_store.rs rs/crates/services/paigasus-agent-host/tests/timer_store_pg.rs rs/crates/services/paigasus-agent-host/tests/approvals_commit_pg.rs
git commit -m "feat(rs): add the paused timer status and the live timer list to the core crate"
```

---

### Task 2: `plan_resume`

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/plan.rs`
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/mod.rs` (re-export)

**Interfaces:**
- Consumes: `CronSchedule::next_after(&self, fired: Slot, now: Timestamp, bound: u32) -> Result<(Slot, Timestamp), WalkError>` (`timer/cron.rs`).
- Produces:

```rust
pub struct ResumePlan {
    pub scheduled_at: Timestamp,
    pub next_fire_at: Timestamp,
    /// `Some` for a schedule: the new stored slot.
    pub next_slot: Option<Slot>,
}
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResumeError {
    #[error("the walk to the next slot failed: {0}")]
    Walk(#[from] WalkError),
}
pub fn plan_resume(timer: &Timer, now: Timestamp, bound: u32) -> Result<ResumePlan, ResumeError>;
```

Re-export `ResumePlan`, `ResumeError` and `plan_resume` from `timer/mod.rs` next to `plan_fire`.

- [ ] **Step 1: Write the failing tests** (in `plan.rs`, fixed times, no clock)

- `a_follow_up_keeps_its_time`: a follow-up with `scheduled_at = 2026-12-20T10:00Z`, `now =
  2026-12-21T09:00Z`. The plan has `scheduled_at == next_fire_at == 2026-12-20T10:00Z` and
  `next_slot == None`.
- `a_schedule_skips_the_missed_slots`: cron `0 9 * * *`, zone `UTC`, stored slot
  `2026-12-18T09:00`, `now = 2026-12-21T12:00Z`. The plan has `next_slot.civil == 2026-12-22T09:00`
  and `next_fire_at == scheduled_at == 2026-12-22T09:00Z`.
- `a_schedule_paused_before_its_slot_keeps_that_slot`: stored slot `2026-12-22T09:00` (the
  slot that was next when the operator paused it, not fired yet), `now = 2026-12-21T12:00Z`. The
  plan keeps `2026-12-22T09:00`. The stored slot is the slot of the next firing and has not fired, so it is not
  missed. The spec (§5.2, corrected) keeps it when its instant is after `now`, and walks with
  `next_after` only when it is not.
- `a_schedule_over_a_dst_change`: cron `30 2 * * *`, zone `Europe/Berlin`, stored slot
  `2026-03-27T02:30`, `now = 2026-03-29T00:00Z`. The 29 March slot is in the spring gap. Assert the
  plan equals `schedule.next_after(stored, now, WALK_BOUND)` for the same inputs, and that
  `next_fire_at > now`.
- `a_walk_error_is_resume_error_walk`: `bound = 0` gives `Err(ResumeError::Walk(WalkError::BoundExceeded { bound: 0 }))`.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `cargo nextest run -p paigasus-agent-host-core plan`
Expected: FAIL (`plan_resume` not found).

- [ ] **Step 3: Implement `plan_resume` in `timer/plan.rs`**

A follow-up: `scheduled_at` and `next_fire_at` are `timer.scheduled_at()`. A schedule: if
`schedule.instant(*next_slot)? > now`, keep `next_slot` and that instant. Else one call to
`schedule.next_after(*next_slot, now, bound)`. No horizon check (spec §5.2).

- [ ] **Step 4: Run the tests to make sure they pass**

Run: `cargo nextest run -p paigasus-agent-host-core plan`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/libs/paigasus-agent-host-core/src/timer
git commit -m "feat(rs): plan the resume of a paused timer in the core crate"
```

---

### Task 3: Migration m0015 and the sidecar requirement

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/m0015_add_timer_paused.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/mod.rs` (the `Migrator` list)
- Modify: `rs/crates/libs/paigasus-egress-core/src/control.rs:25` and its test at line 357
- Modify: `rs/crates/services/paigasus-egress-proxy/README.md:11`
- Test: `rs/crates/services/paigasus-agent-host/tests/schema_pg.rs`, `tests/outbox_schema_pg.rs:151`, `tests/memory_pg.rs:405`

**Interfaces:**
- Produces: the migration name `m0015_add_timer_paused`; the CHECK `timer_status_words`; the
  indexes `timer_inbox_live` and `timer_inbox_agent_listed`. Later tasks rely on these names.
- Produces: `REQUIRED_MIGRATION = "m0015_add_timer_paused"`.

- [ ] **Step 1: Write the failing tests in `tests/schema_pg.rs`**

- `m0004_names_its_status_check_timer_status_check`: migrate to m0004 only
  (`Migrator::up(db, Some(4))` on a fresh database), then
  `SELECT conname FROM pg_constraint WHERE conrelid = 'timer'::regclass AND contype = 'c' AND pg_get_constraintdef(oid) LIKE '%status%'`
  returns exactly `timer_status_check`.
- `m0015_allows_paused_and_names_its_check`: after the full `up`, an insert of a `paused` agent
  row succeeds; the CHECK on status is named `timer_status_words`; `pg_indexes` has
  `timer_inbox_live`, `timer_inbox_agent_listed` and `timer_due`, and has no `timer_inbox_active`.
  `pg_get_indexdef` of `timer_inbox_agent_listed` contains `created_at DESC, id DESC` and
  `origin = 'agent'`.
- `m0015_down_moves_paused_to_cancelled`: seed one `paused` and one `active` agent row,
  `Migrator::down(db, Some(1))`. The paused row is `cancelled` with a new `updated_at`; the
  active row is `active`; an insert of `paused` fails with SQLSTATE `23514`; the CHECK name is
  `timer_status_check`; `timer_inbox_active` exists; the two new indexes do not.
- `m0015_down_then_up_again_works`: `down(Some(1))` then `Migrator::up(db, None)` succeeds and
  the schema equals the state of `m0015_allows_paused_and_names_its_check`.

Change the existing tests:
- Every `Migrator::down` count in `schema_pg.rs` (lines 168, 323, 361, 443, 522, 605, 769, 787),
  `outbox_schema_pg.rs:151` and `memory_pg.rs:405` gets `+1`, and each expected migration list
  gets `m0015_add_timer_paused`.
- `timer_checks_hold` (line 271): an insert of `paused` now succeeds. Use the word `paused_x`
  for the refused case.
- `m0015_unknown` (lines 627-641) becomes `m0016_unknown`.
- The object list at line 184 replaces `timer_inbox_active` by `timer_inbox_live`.

In `paigasus-egress-core/src/control.rs`, the existing test at line 357 asserts the new value.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test schema_pg`
Expected: FAIL on the m0015 tests and on the changed counts.

- [ ] **Step 3: Implement the migration**

Follow the form of `m0014_add_replay.rs`: `const UP: [&str; N]`, `const DOWN: [&str; M]`, and a
module doc that names the README block (`#### m0015: the paused timer status`, Task 15) and the
sidecar requirement.

UP, in order: `ALTER TABLE timer DROP CONSTRAINT timer_status_check`; `ALTER TABLE timer ADD
CONSTRAINT timer_status_words CHECK (status IN ('active','paused','done','cancelled','failed'))`;
`DROP INDEX timer_inbox_active`; `CREATE INDEX timer_inbox_live ON timer (inbox_id) WHERE status
IN ('active','paused')`; `CREATE INDEX timer_inbox_agent_listed ON timer (inbox_id, created_at
DESC, id DESC) WHERE origin = 'agent' AND status IN ('active','paused','failed')`.

DOWN, in order: `UPDATE timer SET status = 'cancelled', updated_at = now() WHERE status =
'paused'`; drop the two new indexes; `CREATE INDEX timer_inbox_active ON timer (inbox_id) WHERE
status = 'active'`; drop `timer_status_words`; `ADD CONSTRAINT timer_status_check CHECK (status
IN ('active','done','cancelled','failed'))`.

Add it to `Migrator`. Bump `REQUIRED_MIGRATION` and the egress-proxy README line. The agent-host
test `the_sidecar_waits_for_the_last_migration` then passes with no change.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command, plus `--test outbox_schema_pg --test memory_pg`, plus
`cargo nextest run -p paigasus-egress-core` and the agent-host filter `the_sidecar_waits`.
Expected: PASS, with no `skipping` line.

Then run `the_manual_rollback_of_m0014_in_the_readme_works` (`schema_pg.rs:1276`). It deletes the
m0014 row and runs `up` with m0015 already applied. If it fails, change the test so that it first
rolls back m0015 with `Migrator::down(db, Some(1))`. Do not change the m0014 README block.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration rs/crates/services/paigasus-agent-host/tests rs/crates/libs/paigasus-egress-core/src/control.rs rs/crates/services/paigasus-egress-proxy/README.md
git commit -m "feat(rs): add migration m0015 for the paused timer status"
```

---

### Task 4: The live rules in the timer store and the archive

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/timer_store.rs` (`list_live`, `live_agent_ids`, `active_agent_count`, the cancel loop of `apply_body`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/agent_registry.rs:55` (`CANCEL_TIMERS_SQL`)
- Test: `rs/crates/services/paigasus-agent-host/tests/timer_store_pg.rs`, `tests/agent_registry_pg.rs`

**Interfaces:**
- Consumes: `TimerStatus::Paused`, `list_live`, `live_agent_ids` (Task 1); m0015 (Task 3).
- Produces: `apply_in` cancels `active` or `paused` rows, in ascending timer id order.
  `CANCEL_TIMERS_SQL` cancels `active` or `paused` rows of every origin, locked in id order.

- [ ] **Step 1: Write the failing tests**

`timer_store_pg.rs`:
- `a_paused_timer_is_listed_and_counted`: insert one `active` and one `paused` agent row with
  `insert_follow_up_row` and an `UPDATE … SET status = 'paused'`. `list_live(Agent)` has 2 rows,
  the paused one with `TimerStatus::Paused`. `live_agent_ids` has 2 ids.
- `a_paused_timer_counts_against_the_cap_at_apply`: caps `max_active: 2`, one active and one
  paused row; `apply_in` with one insert gives `Err(ApplyError::CapExceeded { .. })` (use the
  variant fields that exist).
- `apply_in_cancels_a_paused_timer`: one paused row, `apply_in` with a cancel of it gives a
  report with the cancel applied; the row is `cancelled`.
- `cancels_are_applied_in_id_order`: two active rows `a < b`; pass the cancels as `[b, a]`.
  Capture the statements with `pg_stat_statements` is not available, so assert the result only
  (both rows `cancelled`) and keep the order rule in a unit test of the sort helper:
  `sorted_cancels(vec![(b, Agent), (a, Agent)]) == vec![(a, Agent), (b, Agent)]` in `timer_store.rs`.

`agent_registry_pg.rs`:
- `the_archive_cancels_a_paused_timer`: one paused agent row, archive the agent, the row is
  `cancelled`.
- `two_cancels_in_a_commit_and_an_archive_do_not_deadlock`: 20 rounds. Each round seeds two
  active agent rows, then runs at the same time (a) a transaction that holds the lease row and
  calls `apply_in` with the two cancels in descending id order, and (b) the archive of the agent.
  Each round finishes in 10 s (`tokio::time::timeout`), and no error has SQLSTATE `40P01`. Reset
  the agent with `UPDATE agent SET archived_at = NULL` between rounds.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test timer_store_pg --test agent_registry_pg`
Expected: FAIL on the new tests.

- [ ] **Step 3: Implement**

- The list, the id list and `active_agent_count` use `status IN ('active','paused')`.
- `apply_body` sorts the cancels with `fn sorted_cancels(Vec<(TimerId, TimerOrigin)>) -> Vec<(TimerId, TimerOrigin)>`
  (sort by the UUID) before the loop. The cancel statement uses `status IN ('active','paused')`.
- `CANCEL_TIMERS_SQL` becomes an update over a locked subquery:
  `UPDATE timer SET status = 'cancelled', updated_at = now() WHERE id IN (SELECT t.id FROM timer t
  JOIN inbox i ON i.id = t.inbox_id WHERE i.org_id = $1 AND i.agent_id = $2 AND t.status IN
  ('active','paused') ORDER BY t.id FOR UPDATE OF t)`.
  It keeps the old scope: every origin (see the contradictions list of the report).
- The scheduler due query stays `t.status = 'active'` (spec A2). Do not change it.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command, plus `--test scheduler_pg --test approvals_commit_pg`.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/src/adapters/persistence rs/crates/services/paigasus-agent-host/tests
git commit -m "feat(rs): count and cancel paused timers in the timer store and the archive"
```

---

### Task 5: The operator change counter

**Files:**
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (next to `MemoryEditAction`/`MemoryEditResult`, lines 795-865; the family list at about lines 887-912)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/lease_store/mod.rs:27` (`prime_inbox_metrics`) and its test at line 313
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs` (`describe_agent_host_metrics`, about line 1250)

**Interfaces:**
- Produces: `pub const AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL: &str = "agent_host_timer_operator_changes_total";`
- Produces: `pub enum TimerOperatorAction { Pause, Resume, Cancel }` with `ALL` and `as_str`
  (`pause`, `resume`, `cancel`).
- Produces: `pub enum TimerOperatorResult { Changed, NotActive, NotFound, Archived, Forbidden, Error }`
  with `ALL`, `as_str` (`changed`, `not_active`, `not_found`, `archived`, `forbidden`, `error`),
  `count(self, action: TimerOperatorAction)` and `prime_all()`.

- [ ] **Step 1: Write the failing tests** (model them on the memory edit tests at about line 1384)

- `timer_operator_prime_sets_eighteen_series_to_zero`: after `prime_all`, the snapshot has 18
  series of the family, each `0`.
- `a_timer_operator_count_adds_one_to_its_series`: `TimerOperatorResult::NotActive.count(TimerOperatorAction::Pause)`
  makes `{action="pause", result="not_active"}` equal 1.
- The family list test (the one that checks `ALL` against the constants) includes the new name.
- In `lease_store/mod.rs`, `prime_inbox_metrics_sets_every_series_to_zero` asserts 39 series.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `cargo nextest run -p paigasus-observability` and `cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model prime_inbox_metrics`
Expected: FAIL.

- [ ] **Step 3: Implement**

Add the constant, the two enums, the family list entry, the call in `prime_inbox_metrics`, and a
`describe_counter!` in `describe_agent_host_metrics` with the text "Operator changes of agent
timers, by action and result."

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 commands, plus `cargo nextest run -p paigasus-observability --test drift`.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/libs/paigasus-observability rs/crates/services/paigasus-agent-host/src
git commit -m "feat(rs): add the counter of operator changes to agent timers"
```

---

### Task 6: The operator timer store

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/application/operator/timers.rs` (the port and its row types)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/operator/mod.rs` (module and re-exports)
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/operator_timer_store.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/mod.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/scheduler.rs:497-508` (share the categories)
- Create: `rs/crates/services/paigasus-agent-host/tests/operator_timers_pg.rs`
- Modify: `rs/crates/services/paigasus-agent-host/tests/support/timer.rs` (a helper to set a status)
- Modify: `rs/.config/nextest.toml:251` (add `binary(operator_timers_pg)`)

**Interfaces:**
- Consumes: `plan_resume`, `ResumeError` (Task 2); `row_to_view`, `RowError` (`timer_rows.rs`);
  `db_now_in` (`scheduler.rs:523`); `Cursor` (`application/operator/cursor.rs`).
- Produces, in `application/operator/timers.rs`:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerFilter { Live, Failed }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerChange { Pause, Resume, Cancel }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorTimerKind { FollowUp, Schedule }
/// One agent timer as the operator sees it. Cron and zone are raw text: no parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorTimerRow {
    pub id: TimerId,
    pub kind: OperatorTimerKind,
    pub status: TimerStatus,
    pub created_at: Timestamp,
    pub scheduled_at: Timestamp,
    pub next_fire_at: Timestamp,
    pub last_fired_at: Option<Timestamp>,
    pub fire_count: u64,
    pub fire_attempts: u32,
    pub cron: Option<String>,
    pub tz: Option<String>,
    pub note: Option<String>,
    pub failure: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeOutcome {
    Changed(OperatorTimerRow),
    NotActive,
    NotFound,
    Archived,
}
#[async_trait]
pub trait OperatorTimerStore: Send + Sync {
    /// Newest first by (created_at, id). `after` is the last row of the previous page.
    async fn list_timers(&self, inbox: &InboxId, filter: TimerFilter, after: Option<Cursor>, limit: u32)
        -> Result<Vec<OperatorTimerRow>, RepositoryError>;
    async fn change_timer(&self, inbox: &InboxId, timer: TimerId, change: TimerChange)
        -> Result<ChangeOutcome, RepositoryError>;
}
```

- Produces: `PgOperatorTimerStore::new(db: DatabaseConnection, tz: Arc<dyn TzResolver>, walk_bound: u32) -> Self`,
  which implements `OperatorTimerStore`.
- Produces in `scheduler.rs`: `pub(crate) fn walk_category(e: &WalkError) -> &'static str` and
  `pub(crate) fn failure_text(category: &str) -> String`. `plan_category` calls `walk_category`.

- [ ] **Step 1: Write the failing tests in `tests/operator_timers_pg.rs`**

Seed with `support::timer` helpers. Each test makes a new inbox. All tests call the store, not
the RPCs.

The list:
- `the_live_filter_lists_active_and_paused_agent_timers`: one row of each status and one active
  `system` row. `Live` gives the active and the paused agent rows, newest first. `Failed` gives
  only the failed agent row. No filter gives `done`, `cancelled` or a system row.
- `the_list_pages_with_the_cursor`: five live rows with distinct `created_at`, and two rows with
  the same `created_at` (the id decides). Pages of 2, with `after` from the last row, give all
  seven rows once, in order, and the last page has fewer than `limit` rows.
- `the_list_shows_a_row_with_an_unknown_zone`: a `failed` schedule row with `tz = 'Mars/Base'`
  and `cron = 'not a cron'`. `Failed` lists it with `cron == Some("not a cron")`,
  `tz == Some("Mars/Base")` and its `failure` text.
- `the_list_reads_fire_count_and_last_fired_at`: a row with two `timer_fire` rows (or whatever
  `row_to_view` reads for `fire_count`/`last_fired_at`) gives `fire_count == 2` and the later time.

The changes (each asserts the outcome and the stored row):
- `pause_makes_an_active_timer_paused`: `Changed(row)` with `row.status == Paused`; `updated_at`
  moved.
- `pause_of_a_paused_or_done_timer_is_not_active`; `resume_of_an_active_timer_is_not_active`;
  `cancel_of_a_done_timer_is_not_active`; `cancel_of_a_paused_timer_cancels_it`.
- `a_timer_of_another_inbox_or_a_system_timer_is_not_found`: both give `NotFound`, and both rows
  are unchanged.
- `each_change_on_an_archived_agent_is_archived`: for pause, resume and cancel, `Archived`, and
  the row is unchanged.
- `resume_of_a_past_follow_up_keeps_its_time_and_resets_attempts`: a paused follow-up with
  `scheduled_at` one hour before the database time and `fire_attempts = 3`. `Changed(row)` with
  `status == Active`, `next_fire_at == scheduled_at`, `fire_attempts == 0`. A
  `PgScheduler::fire_due(10)` right after fires it once.
- `resume_after_missed_slots_takes_the_next_slot`: a paused daily schedule whose stored slot is
  three days before the database time. After the resume, `next_fire_at` is the first slot after
  `SELECT now()`, and `fire_due(10)` fires nothing.
- `resume_of_a_schedule_with_an_unknown_zone_fails_it`: a paused schedule with `tz = 'Mars/Base'`.
  `Changed(row)` with `status == Failed` and `failure == Some("unknown time zone")`. The captured
  logs (`paigasus_logging::test_support::capture_logs`) do not contain `Mars/Base`.
- `pause_against_a_fire`: (a) Transaction A locks a due follow-up row `FOR UPDATE` and sets it
  `done`. A spawned pause blocks. A commits. The pause gives `NotActive`. (b) The same with a
  schedule that A moves to its next slot and keeps `active`: the pause gives `Changed` with
  status `Paused`. (c) A pause transaction that holds the row: `fire_due(10)` returns 0 within
  5 s (`SKIP LOCKED`).
- `an_archive_and_a_resume_at_the_same_time`: transaction A runs `UPDATE agent SET archived_at =
  now()` and the archive cancel SQL and holds. A spawned resume blocks on the agent lock. A
  commits. The resume gives `Archived`, and the row is `cancelled`.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test operator_timers_pg`
Expected: FAIL (compile error: `PgOperatorTimerStore` not found).

- [ ] **Step 3: Implement**

The list SQL reads only plain columns (no `row_to_view`), binds `origin = 'agent'` and the
inbox, and orders by `created_at DESC, id DESC`, with `(created_at, id) < ($cursor_time,
$cursor_id)` when `after` is set. The `Live` filter is `status IN ('active','paused')`, the
`Failed` filter is `status = 'failed'`. A status word that `TimerStatus::parse` does not know is a
`RepositoryError::Store`.

`change_timer` is one transaction, in this order (spec §5.2):
1. `SELECT a.archived_at IS NOT NULL AS archived FROM inbox i JOIN agent a ON a.org_id = i.org_id
   AND a.id = i.agent_id WHERE i.id = $1 FOR SHARE OF a`. No row: `NotFound`. Archived: `Archived`.
2. `SELECT <the row columns> FROM timer WHERE id = $1 AND inbox_id = $2 AND origin = 'agent' FOR
   UPDATE`. No row: `NotFound`.
3. Status check: pause needs `active`, resume needs `paused`, cancel needs `active` or `paused`.
   Else `NotActive`.
4. Write, with `updated_at = now()`. Pause sets `paused`. Cancel sets `cancelled`. Resume: read
   `now` with `db_now_in(&txn)`. Decode the row with `row_to_view`. A `RowError` writes
   `status = 'failed', failure = failure_text(err.category)`. Else call `plan_resume(&view.timer,
   now, walk_bound)`. A `ResumeError::Walk(e)` writes `failed` with
   `failure_text(walk_category(&e))`. Else write `status = 'active', fire_attempts = 0,
   scheduled_at, next_fire_at`, and for a schedule `next_slot` (with `civil_param`) and
   `next_slot_second`. A `failed` result logs at `warn` with the category and the timer id only.
5. Read the row again with the list projection and answer `Changed(row)`.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command, plus `--test scheduler_pg` and the `docker_inventory` test.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/src rs/crates/services/paigasus-agent-host/tests rs/.config/nextest.toml
git commit -m "feat(rs): add the operator store for listing and changing agent timers"
```

---

### Task 7: The reason `timer-not-active` and the capability `agents.timers` in the contracts

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (`ERROR_REASON_TIMER_NOT_ACTIVE = 936;` after 935)
- Modify: `contracts/proto/paigasus/common/v1/service_info.proto` (`CAPABILITY_AGENTS_TIMERS = 14;` after 13)
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/**`, `ts/packages/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (wire reason `timer-not-active`, test at line 332: 144 → 145)
- Modify: `rs/crates/libs/paigasus-proto/src/capability.rs` (`ALL: [Capability; 14]` at line 69, wire key `agents.timers`, line 185 `try_from(15)`)
- Modify: `ts/packages/paigasus-proto/src/error.test.ts:61` (145), `ts/packages/paigasus-proto/src/capability.test.ts:40` (15)
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts` (`[ErrorReason.TIMER_NOT_ACTIVE]: 'from-transport'`), `ts/packages/paigasus-sdk/tests/presentation.test.ts:13` (145)
- Modify: `ts/packages/paigasus-discovery/src/types.ts:81` (`| 'agents.timers'`), `ts/packages/paigasus-discovery/tests/vocabulary.test.ts:59`
- Modify: `rs/crates/services/paigasus-agent-host/src/application/agents/error.rs` (`AdminError::TimerNotActive` after `MemoryLimit`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/http/agents/error.rs` (mapping and the tables at lines 162-183)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/grpc/status.rs` (`code_of`: FailedPrecondition; tests at about lines 110-131)

**Interfaces:**
- Produces: `ErrorReason::TimerNotActive` (wire `timer-not-active`), `Capability::AgentsTimers`
  (wire `agents.timers`), TS `ErrorReason.TIMER_NOT_ACTIVE`, TS `Capability.AGENTS_TIMERS`.
- Produces: `AdminError::TimerNotActive` → HTTP 409 `timer-not-active` with the text "the timer
  is not in a status that allows this change" and no metadata; gRPC `FAILED_PRECONDITION`.

- [ ] **Step 1: Write the failing tests**

- `paigasus-proto` `error.rs`: the registry count is 145 and the list has `"timer-not-active"`.
- `capability.rs`: `Capability::AgentsTimers.as_wire_key() == "agents.timers"`; `ALL` has 14
  entries; `Capability::try_from(15).is_err()`.
- TS: `error.test.ts` 145; `capability.test.ts` 15 and
  `capabilityWireKey(Capability.AGENTS_TIMERS) === 'agents.timers'`; `presentation.test.ts` 145;
  `vocabulary.test.ts` lists `'agents.timers'`.
- agent-host `http/agents/error.rs`: add `(AdminError::TimerNotActive, ErrorReason::TimerNotActive)`
  to `every_agent_api_code_is_in_the_registry`, and a test
  `the_timer_not_active_answer_is_409_with_no_metadata` that asserts
  `(StatusCode::CONFLICT, "timer-not-active")` and empty metadata.
- `grpc/status.rs`: `code_of(ErrorReason::TimerNotActive) == Code::FailedPrecondition`.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `cargo nextest run -p paigasus-proto` (fails: the reason does not exist).

- [ ] **Step 3: Implement**

Edit the two `.proto` files, then in `contracts/`: `buf format -w`, then
`moon run contracts:generate --force`. Then the registry, the TS tables and the agent-host
mappings. `service_info.rs` does not report the capability yet (Task 9).

- [ ] **Step 4: Run the tests to make sure they pass**

Run: `cargo nextest run -p paigasus-proto`,
`cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model error status`,
`moon run paigasus-proto-ts:test paigasus-sdk-ts:test paigasus-discovery-ts:test paigasus-proto-ts:typecheck paigasus-sdk-ts:typecheck paigasus-discovery-ts:typecheck`,
`moon run contracts:fmt contracts:lint ts:fmt`,
and `git status --porcelain` after a second `moon run contracts:generate --force` shows no change.
Expected: all PASS.

- [ ] **Step 5: Commit**

```bash
git add contracts rs/crates/libs/paigasus-proto rs/crates/services/paigasus-agent-host/src ts/packages py/packages/paigasus-proto
git commit -m "feat(contracts): add the timer-not-active reason and the agents.timers capability"
```

---

### Task 8: The operator timer methods in the application layer

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/application/operator/timers.rs` (the methods and views)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/operator/lists.rs` (`OperatorAdmin` field and builder; make `trim_page` and `to_micros` `pub(super)`)
- Test: `rs/crates/services/paigasus-agent-host/tests/operator_timers_pg.rs`

**Interfaces:**
- Consumes: `OperatorTimerStore`, `OperatorTimerRow`, `TimerFilter`, `TimerChange`,
  `ChangeOutcome` (Task 6); `TimerOperatorAction`, `TimerOperatorResult` (Task 5);
  `AdminError::TimerNotActive` (Task 7).
- Produces on `OperatorAdmin`:

```rust
#[must_use]
pub fn with_timers(self, timers: Arc<dyn OperatorTimerStore>) -> Self;
pub async fn list_timers(&self, caller: &Caller, inbox: &InboxId, filter: TimerFilter, page_size: u32, page_token: &str)
    -> Result<TimerPage, AdminError>;
pub async fn change_timer(&self, caller: &Caller, inbox: &InboxId, timer: TimerId, change: TimerChange)
    -> Result<TimerAnswer, AdminError>;
```

```rust
pub struct TimerPage { pub access: Access, pub timers: Vec<OperatorTimerRow>, pub next_page_token: String }
pub struct TimerAnswer { pub access: Access, pub timer: OperatorTimerRow }
```

  The field `timers: Option<Arc<dyn OperatorTimerStore>>`. Without it, both methods give
  `AdminError::Internal` after the access check, with an `error` log line.

- [ ] **Step 1: Write the failing tests** (append to `tests/operator_timers_pg.rs`; build the
  `OperatorAdmin` as `tests/operator_memory_pg.rs:104` does, plus `.with_timers(...)`)

- `an_admin_gets_no_note_and_no_failure`: the admin of a person's inbox lists a live and a
  failed timer and pauses one. Every `OperatorTimerRow` in the answers has `note == None` and
  `failure == None`. The owner gets `Some` for both.
- `an_api_key_is_refused_and_counts_forbidden`: an API-key caller gets `AdminError::Forbidden`
  for list and for each change. The counter `{action="pause", result="forbidden"}` is 1 (a
  local `DebuggingRecorder`).
- `each_change_counts_its_result`: one `changed`, one `not_active`, one `not_found`, one
  `archived` for `pause`. A resume that ends `failed` counts `changed`.
- `each_write_logs_one_info_line`: a pause by the owner gives exactly one `info` line with
  `action`, `principal`, `inbox` and `timer` fields, and the captured logs contain no note text.
- `a_cursor_of_another_filter_is_refused`: a `next_page_token` from `Live` used with `Failed`
  gives `AdminError::InvalidPageToken`; the same token used on another inbox gives
  `InvalidPageToken`.
- `a_page_size_out_of_range_is_invalid_pagination`: `page_size_of` rules, as `list_events`.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test operator_timers_pg`
Expected: FAIL (`with_timers` not found).

- [ ] **Step 3: Implement**

The order of each method: `refuse_api_key(caller)`, the inbox access through
`self.rule.inbox(caller, facts)` (as `list_memory` does; an unknown inbox gives the same answer
as a refused one), then the page token or the store call. The cursor scope is
`cursor::scope("timers", &[org, inbox, filter_word])` with `filter_word` `live` or `failed`.
Strip `note` and `failure` when `!access.sees_private()`. Map `NotActive` →
`AdminError::TimerNotActive`, `NotFound` → `AdminError::NotFound`, `Archived` →
`AdminError::Archived`. Count each change with exactly one result: `forbidden` for an access
refusal, `error` for a store error. The info line follows `replay.rs`:
`tracing::info!(action = "PauseTimer", principal = %…, inbox = %…, timer = %…, "…")`.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/src/application rs/crates/services/paigasus-agent-host/tests/operator_timers_pg.rs
git commit -m "feat(rs): add the operator methods that list and change agent timers"
```

---

### Task 9: The four RPCs, the gRPC wiring and the capability report

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto` (messages, enums, four RPCs on `OperatorService` at about line 959; the service comment on access)
- Regenerate: the three languages (as Task 7)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/grpc/operator_service.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/http/service_info.rs` (`Served::enabled`)
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs` (build `PgOperatorTimerStore` and call `with_timers`)
- Test: `tests/operator_grpc.rs`, `tests/boot_pg.rs:672,746`, `tests/ingress_http.rs:458-459`, the `service_info.rs` unit tests

**Interfaces:**
- Consumes: `OperatorAdmin::list_timers`, `change_timer`, `TimerPage`, `TimerAnswer` (Task 8).
- Produces in `agents.proto` (field numbers are fixed here):

```proto
enum TimerStatus { TIMER_STATUS_UNSPECIFIED = 0; TIMER_STATUS_ACTIVE = 1; TIMER_STATUS_PAUSED = 2;
  TIMER_STATUS_DONE = 3; TIMER_STATUS_CANCELLED = 4; TIMER_STATUS_FAILED = 5; }
enum TimerListFilter { TIMER_LIST_FILTER_UNSPECIFIED = 0; TIMER_LIST_FILTER_LIVE = 1; TIMER_LIST_FILTER_FAILED = 2; }
message OperatorTimer {
  string timer_id = 1; TimerKind kind = 2; TimerStatus status = 3;
  google.protobuf.Timestamp created_at = 4; google.protobuf.Timestamp scheduled_at = 5;
  google.protobuf.Timestamp next_fire_at = 6; google.protobuf.Timestamp last_fired_at = 7;
  uint64 fire_count = 8; uint32 fire_attempts = 9;
  optional string cron = 10; optional string tz = 11;
  optional string note = 12; optional string failure = 13; }
message ListTimersRequest { string inbox_prn = 1; TimerListFilter filter = 2; uint32 page_size = 3; string page_token = 4; }
message ListTimersResponse { repeated OperatorTimer timers = 1; string next_page_token = 2; InboxAccess access = 3; }
message PauseTimerRequest { string inbox_prn = 1; string timer_id = 2; }
message PauseTimerResponse { OperatorTimer timer = 1; InboxAccess access = 2; }
// ResumeTimer… and CancelTimer… have the same shape.
```

  `UNSPECIFIED` filter means `live`. Copy the timestamp type that the other operator messages use.

- [ ] **Step 1: Write the failing tests**

`tests/operator_grpc.rs` (extend the existing matrix; read lines 296-960 first):
- Add `Rpc::ListTimers`, `Rpc::PauseTimer`, `Rpc::ResumeTimer`, `Rpc::CancelTimer` to `Rpc`
  and `RPCS`. Add to `Target` the fields `active_timer` and `paused_timer`. Seed in each inbox one
  active and one paused agent follow-up, and one failed agent row, each with the note
  `secret("timer-note", seed)` and the failed row with the failure `secret("timer-failure", seed)`.
  Seed in `I1` one active `system` timer.
- New targets: `foreign_timer()` (I1 inbox, the timer ids of I2) and `system_timer()` (I1 inbox,
  the system timer id). `restore` resets the timer rows, so every write cell starts from the seed.
- `expected`: list → `Ok([access])` for `access_to(who, inbox)`, else `FORBIDDEN`; pause and
  cancel target `active_timer`, resume targets `paused_timer`, each `Ok(["changed"])` for Owner,
  WrongClient, Admin (I1 and I2); `foreign_timer` and `system_timer` → `NOT_FOUND` after the
  access check; an unknown inbox → `FORBIDDEN`; Marked and ApiKey → `FORBIDDEN`. `OrgAdmin`,
  `Member`, `Foreign` and `OtherOrgAdmin` follow `access_to` (they get `FORBIDDEN`).
- The secret scan: the admin answers and the admin log lines contain no `timer-note` or
  `timer-failure` secret of I1; the owner answers contain both (the positive control).
- `a_malformed_timer_id_is_refused_by_itself`: for the three writes, the owner with timer id
  `not-a-uuid` gets `InvalidArgument`, and the answer bytes do not contain `not-a-uuid`. The
  API key gets `FORBIDDEN` before the id is read. Upper-case UUID text is accepted.
- Add the four RPCs to `a_bad_id_does_not_answer_before_the_caller_is_checked`.
- `a_write_on_a_done_timer_is_timer_not_active`: the owner pauses a `done` row:
  `(Code::FailedPrecondition, "timer-not-active")`.

`service_info.rs` unit tests: with `grpc: true`, the list ends with `agents.timers`; with
`grpc: false`, it has no `agents.timers`.
`boot_pg.rs:672,746` and `ingress_http.rs:458-459`: append `"agents.timers"` to each list that has
`grpc` on.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test operator_grpc --test boot_pg --test ingress_http`
Expected: FAIL (compile error: no `Rpc::ListTimers` client method).

- [ ] **Step 3: Implement**

Proto: edit, `buf format -w`, `moon run contracts:generate --force`. tonic then requires the four
methods on `impl OperatorService for OperatorGrpcSlot`; add them in this commit with
`self.serve("ListTimers", request, |admin, caller, m| async move { … })`, as the memory methods
do. Parse the inbox with `inbox_of`. Parse the timer id with `Uuid::parse_str`; an error gives
`invalid("timer_id")`. Map the core row to `OperatorTimer` with `timestamp` and
`access_number`. Do not add `ListTimers` to `AGENT_EGRESS_ALLOWED_METHODS` (`slot.rs`), so the
marked request stays refused. `Served::enabled` pushes `Capability::AgentsTimers` last when
`grpc` is set. In `main.rs`, build `PgOperatorTimerStore::new(db, Arc::new(BundledTzResolver::new()), <the scheduler walk_bound from config, config.rs:531>)`
and pass it to `with_timers` where the `OperatorAdmin` is built.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command, plus the other operator tests
(`--test operator_lists_pg --test operator_replay_pg --test operator_memory_pg --test operator_can_approve_grpc --test operator_done_when_pg`),
plus `moon run contracts:fmt contracts:lint contracts:breaking` and the codegen check of Task 7.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add contracts rs ts/packages/paigasus-proto py/packages/paigasus-proto
git commit -m "feat(contracts): add the operator RPCs that list, pause, resume and cancel timers"
```

---

### Task 10: The timer tools as a known set in the registry

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/capabilities.rs` (`KNOWN_TOOLS`)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/agents/mod.rs:216` (`check_text_fields`)
- Test: `rs/crates/services/paigasus-agent-host/src/application/agents/tests.rs` (near line 810), `capabilities.rs` tests

**Interfaces:**
- Consumes: `TimerToolName::{ScheduleFollowUp, CreateSchedule, ListTimers, CancelTimer}` and
  `as_str` (core `timer/tool.rs`).
- Produces: a definition with `schedule_follow_up` or `create_schedule` and without both
  `list_timers` and `cancel_timer` gives `AdminError::InvalidField("tools")`.

- [ ] **Step 1: Write the failing tests**

- `capabilities.rs` `has_tool_knows_the_mapped_tools`: `has_tool` is true for each of the four
  names.
- `tests.rs`:
  - `the_four_timer_tools_pass_the_registry` (create succeeds).
  - `a_create_tool_without_list_timers_is_invalid_field_tools` and
    `a_create_tool_without_cancel_timer_is_invalid_field_tools`, for both create tools:
    `Err(AdminError::InvalidField("tools"))`.
  - `list_timers_alone_and_list_with_cancel_are_valid`.
  - The rule also holds on an update of a definition (same check path).

  The test capabilities at `tests.rs:365` list only `memory`. Add the four names to its
  `has_tool`.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model timer_tools_pass a_create_tool has_tool_knows`
Expected: FAIL.

- [ ] **Step 3: Implement**

Add the four `TimerToolName::*.as_str()` values to `KNOWN_TOOLS`. In `check_text_fields`, put the
set rule after the duplicate check and before `has_model`, so that the existing order of the
answers stays.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command, plus `--test agents_pg`.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/src
git commit -m "feat(rs): accept the timer tools in an agent definition as one set"
```

---

### Task 11: `build_agent` builds the timer tools; the summary and the flush keep the tool array

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/timer/workspace.rs` (`TimerWorkspace::closed`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/mod.rs` (`build_agent`, `build_flush_agent`, doc "timers are out of scope")
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/runner.rs:154,247`, `summarizer.rs:74`, `permissions.rs:450,547`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/timer_tools.rs` (top doc, `LIST_TIMERS_DESCRIPTION`)
- Test: `adapters/helikon/mod.rs` tests, `tests/summary_pg.rs:229`, `tests/flush_pg.rs:291`

**Interfaces:**
- Produces: `TimerWorkspace::closed() -> TimerWorkspace`: a sealed workspace over ports that do
  nothing. Every call gives `TimerRefusal::Sealed`. Model it on `OutboxWorkspace::closed()`.
- Produces: `build_agent(def, model, max_output_tokens, history_len, ws, outbox, timers: Arc<Mutex<TimerWorkspace>>, sandbox) -> Result<BuiltAgent, DuplicateTool>`
  (`tokio::sync::Mutex`, the type that `TimerTool::new` takes). Each timer name in the
  definition adds `TimerTool::new(name, timers.clone())`, in the order of the definition.
- `build_flush_agent` keeps its signature and builds the timer tools over
  `TimerWorkspace::closed()`. Its tier map stays memory only, so each timer call is refused.
- Until Task 13, `runner.rs` passes `Arc::new(Mutex::new(TimerWorkspace::closed()))`.

- [ ] **Step 1: Write the failing tests**

- core `workspace.rs`: `a_closed_workspace_refuses_every_call`: `schedule_follow_up`,
  `create_schedule`, `list` and `cancel` give `Err(TimerRefusal::Sealed)`.
- `helikon/mod.rs`: `build_agent_registers_the_listed_timer_tools_in_order` (definition order
  `cancel_timer, list_timers`: the tool names are in that order);
  `a_run_without_timer_tools_has_none` (no timer name in the tool list).
- `tests/summary_pg.rs`: the definition of
  `the_summary_request_reads_the_cache_entry_of_the_cut` lists the four timer tools, and
  `run.body["tools"] == summary.body["tools"]` still holds.
- `tests/flush_pg.rs`: `the_flush_request_has_the_tools_of_the_run` uses the four timer tools.
  New: `a_timer_call_in_the_flush_turn_gets_the_refusal`: the scripted flush turn calls
  `list_timers`; the tool result is the refusal stub text, and no timer row is written.
- `LIST_TIMERS_DESCRIPTION` does not contain the word `active` (a unit test in `timer_tools.rs`).

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `cargo nextest run -p paigasus-agent-host-core closed` and
`PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test summary_pg --test flush_pg build_agent`
Expected: FAIL.

- [ ] **Step 3: Implement**

Add the parameter and the four arms. Change every call site. Change the doc text: the top doc of
`timer_tools.rs` says that a definition enables a tool by its name and that the create tools need
`list_timers` and `cancel_timer`. `LIST_TIMERS_DESCRIPTION` says "List your timers…" and that a
paused timer does not fire.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 commands, plus `--test permissions_done_when_pg --test run_session_pg --test prompt_cache_pg`.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add rs/crates
git commit -m "feat(rs): build the timer tools of a definition for the run, the summary and the flush"
```

---

### Task 12: Commit step 5c

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/run.rs:137` (`RunRecord.timers`)
- Modify: every `RunRecord` literal: `src/application/lease_keeper.rs:688`, `src/application/worker/run.rs:1085` (and the failure record), `src/adapters/persistence/run_commit/commit.rs:443` (test), `tests/worker_crash_pg.rs:457`, `tests/support/commit.rs:42`, and the helpers in `tests/run_commit_pg.rs:214`, `approvals_commit_pg.rs`, `approvals_metrics_pg.rs`, `outbox_commit_pg.rs`, `approvals_close_pg.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/run_commit/mod.rs` (`with_timers`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/run_commit/commit.rs` (module doc lines 31-34, step 1a, step 5c)
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs:719` (`run_committer`)
- Create: `rs/crates/services/paigasus-agent-host/tests/timer_commit_pg.rs`
- Modify: `rs/.config/nextest.toml:251` (`binary(timer_commit_pg)`)

**Interfaces:**
- Produces: `RunRecord { …, pub timers: TimerChanges }`. Every existing literal sets
  `timers: TimerChanges::default()`.
- Produces: `PgRunCommitter::with_timers(self, store: PgTimerStore, caps: TimerCaps) -> Self`.
- `main.rs` passes `config.timers.to_caps()` (`config.rs:493`) here and, in Task 13, to
  `WorkerSettings`. Read it once into one local value and pass that value to both (spec §4.2).

- [ ] **Step 1: Write the failing tests in `tests/timer_commit_pg.rs`**

Use `support::commit::committer(db).with_timers(...)` style helpers and `completed_record` with
`timers` set. Build the inserts with core `Timer::new(TimerParts { … })` for the claim's inbox and
thread.
- `a_completed_run_writes_its_inserts_and_cancels`: one insert and one cancel of a seeded active
  row. After the commit: the new row is `active`, the old one `cancelled`.
- `a_stopped_and_a_deferred_run_write_their_changes` (two cases).
- `a_failed_run_writes_no_timer`: a failure record with one insert: no new row.
- `empty_changes_do_not_lock_the_agent`: a completed record with empty timers commits while
  another transaction holds `SELECT … FROM agent … FOR UPDATE` (finishes within 5 s).
- `a_cap_filled_by_a_concurrent_change_is_store`: caps `max_active: 1`; after the record is
  built, insert one active row by SQL. The commit gives `CommitError::Store(_)` after the
  retries, and no row of the record exists.
- `a_completed_run_after_an_archive_writes_no_timer`: archive the agent, then commit a completed
  record with one insert: the commit succeeds and no timer row is written.
- `a_deferred_run_of_an_archived_agent_writes_no_timer`.
- `an_insert_for_another_inbox_is_refused`: `CommitError::Refused`, and an `error` log line.
- `a_record_with_timers_and_no_timer_store_is_refused`: a committer without `with_timers` and a
  record with one insert gives `CommitError::Refused`.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test timer_commit_pg`
Expected: FAIL (compile error: no field `timers`).

- [ ] **Step 3: Implement**

- Step 1a reads `agent_archived` when the class is `Deferred`, or when the class is
  `Completed`/`Stopped`/`Deferred` and `!r.timers.is_empty()`.
- Step 5c runs after 5b and before 6, only for `Completed`, `Stopped` or `Deferred`, only when
  `!r.timers.is_empty()` and the agent is not archived. It calls
  `store.apply_in(txn, &inbox, &caps, r.timers.clone())`.
- Mapping (spec §4.3): `CapExceeded`, `BudgetExceeded`, `LeaseMissing`, `Store` → `CommitError::Store`;
  `InboxMismatch`, `InvalidInsert` → `CommitError::Refused`, with a `tracing::error!` that names
  the variant only. `Ok(report)` goes on.
- The module doc names step 5c after 5b (it now says "after the outbox step (5a)").

- [ ] **Step 4: Run the tests to make sure they pass**

Run: the Step 2 command, plus `--test run_commit_pg --test approvals_commit_pg --test approvals_defer_pg --test outbox_commit_pg --test worker_crash_pg`.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add rs/crates rs/.config/nextest.toml
git commit -m "feat(rs): write the timer changes of a run in commit step 5c"
```

---

### Task 13: The timer workspace of a run

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/application/worker/ports.rs` (`RunClockSource`, `TimerPorts`, `RunSpec.timers`)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/worker/run.rs` (`WorkerSettings`, `WorkerPorts`, the workspace per run, the seal, `record`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/timer_store.rs` (`impl RunClockSource for PgTimerStore`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/runner.rs` (pass `spec.timers`)
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs` (lines 593, 947)
- Modify: every `WorkerPorts`, `WorkerSettings` and `RunSpec` literal: `run.rs:1319`, `compaction/tests.rs:233`, `pool.rs:281`, `ports.rs`, and tests `approvals_resume_pg`, `approvals_defer_pg`, `worker_pool_pg`, `operator_replay_pg`, `approvals_done_when_pg`, `worker_pg`, `gateway_model_pg`, `worker_crash_pg`, `operator_done_when_pg`, `support/soak.rs`, `permissions_done_when_pg`, `flush_pg`, `run_session_pg`, `prompt_cache_pg`, `summary_pg`
- Test: `tests/worker_pg.rs`

**Interfaces:**
- Produces in `application/worker/ports.rs`:

```rust
#[async_trait]
pub trait RunClockSource: Send + Sync {
    /// A clock that starts at the database time of the run start.
    async fn start(&self) -> Result<Arc<dyn RunClock>, RepositoryError>;
}
#[derive(Clone)]
pub struct TimerPorts {
    pub store: Arc<dyn TimerRepository>,
    pub tz: Arc<dyn TzResolver>,
    pub clocks: Arc<dyn RunClockSource>,
}
```

- `WorkerPorts.timers: Option<TimerPorts>`; the id source is the existing `WorkerPorts.ids`.
- `WorkerSettings.timer_caps: TimerCaps`.
- `RunSpec.timers: Arc<Mutex<TimerWorkspace>>`.
- `PgTimerStore` implements `RunClockSource` with `RunStartClock::new(self.db_now().await?)`
  (`adapters/clock.rs`).

- [ ] **Step 1: Write the failing tests in `tests/worker_pg.rs`**

- `a_run_with_timer_tools_commits_a_follow_up`: a definition with the four tools; the scripted
  model calls `schedule_follow_up` with a due in 600 s and a note. After the lease ends, one
  `active` agent row exists for the inbox and the run's thread, and its `scheduled_at` is about
  600 s after the run start (± 5 s, read with `SELECT now()`).
- `a_failed_run_writes_no_timer`: the same, and the model then fails for each attempt: no row.
- `a_run_without_timer_ports_gets_refusing_tools`: `WorkerPorts.timers = None`; the scripted
  model calls `list_timers`; the run completes, the tool result is the `Sealed` refusal text, and
  no row is written.
- `a_run_without_timer_tools_reads_no_clock`: a `RunClockSource` fake that counts calls; a
  definition with no timer tool: the count is 0.
- `a_clock_read_error_is_transient`: the fake returns `Err`; the run ends transient, the events
  are not dead, and the attempt count grows by 1.

- [ ] **Step 2: Run the tests to make sure they fail**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test worker_pg`
Expected: FAIL (compile error: no field `timers`).

- [ ] **Step 3: Implement**

In `run.rs`, before the sandbox open (about line 483): when the definition lists a timer tool and
`ports.timers` is `Some`, call `clocks.start()`. An error releases the markers and ends the run
through `self.transient(…)` as the other pre-run errors do (line 837). Build
`TimerWorkspace::new(inbox, thread, settings.timer_caps, settings.claim.thread_ttl, TimerDeps { store, tz, ids: ports.ids.clone(), clock })`.
Else use `TimerWorkspace::closed()`. Put it in `RunSpec`. After the run (lines 602-680), call
`timers.lock().await.seal()` and pass the changes to `record(…)` as the new `timers` argument.
The failure record gets `TimerChanges::default()`. `runner.rs` passes `spec.timers.clone()` to
`build_agent`. In `main.rs`, set `timers: Some(TimerPorts { store: timer_store.clone(), tz: Arc::new(BundledTzResolver::new()), clocks: timer_store.clone() })`,
`timer_caps` from the one caps value of Task 12, and remove the comment "the timer store has no
caller in this binary yet". Every test literal gets `timers: None` and
`timer_caps: TimerCaps::default()`, except `worker_pg`.

- [ ] **Step 4: Run the tests to make sure they pass**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model`
(the full crate, because many literals changed).
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): give each run a timer workspace and commit its sealed changes"
```

---

### Task 14: The backend done-when test

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/tests/timers_done_when_pg.rs` (`#![cfg(feature = "test-model")]`)
- Modify: `rs/.config/nextest.toml:251` (`binary(timers_done_when_pg)`)

**Interfaces:**
- Consumes: the rig of `tests/operator_done_when_pg.rs` (copy its `Rig`, `serve`, `as_user`
  shape), `ScriptedModel`, the gRPC `OperatorServiceClient`, `PgScheduler::fire_due`.

- [ ] **Step 1: Write the test `an_agent_schedule_is_paused_and_resumed_by_the_owner`**

1. Insert an agent whose tools are the four timer tools. The scripted model calls
   `create_schedule` with cron `0 9 * * *`, zone `UTC` and a note. Serve one lease. The run is
   `completed`.
2. `ListTimers` as the owner: one timer, `TIMER_STATUS_ACTIVE`, kind schedule, cron `0 9 * * *`,
   note present.
3. `PauseTimer`: the answer is `TIMER_STATUS_PAUSED`. Move the row due with SQL
   (`next_fire_at = now() - interval '1 minute'`). `fire_due(10)` returns 0, and no event with
   the timer's event id prefix exists.
4. `ResumeTimer`: the answer is `TIMER_STATUS_ACTIVE`, `fire_attempts == 0`, and `next_fire_at`
   is after `SELECT now()` and is a 09:00 UTC instant.
5. Move the row due with SQL. `fire_due(10)` returns 1. One timer event exists. A second
   `fire_due(10)` returns 0.

- [ ] **Step 2: Run it**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test timers_done_when_pg --test docker_inventory`
Expected: PASS, with no `skipping` line. If it fails, the defect is in an earlier task: fix it
there in this commit and say so in the commit body.

- [ ] **Step 3: Delete-the-feature check**

Remove the `with_timers(...)` call in the test rig's committer for one run: the test must fail at
step 2 (no timer). Put the call back. This proves that the test reaches step 5c.

- [ ] **Step 4: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/tests/timers_done_when_pg.rs rs/.config/nextest.toml
git commit -m "test(rs): add the backend done-when test for agent timers"
```

---

### Task 15: The README, the rollback block, the changelog and the runbook

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/README.md` (config row at line 69; rollback `#### m0015` above `#### m0014` at line 769; Operator API RPC table at about line 1147; error table at about line 1280; capabilities paragraph at line 1295; timer status table at line 1516; "The agent tools" at line 1545; the refusal list at line 1558; the commit contract at line 1572; the m0014 mention at line 1988)
- Modify: `rs/crates/services/paigasus-agent-host/CHANGELOG.md` (`## [Unreleased]`)
- Modify: `docs/ops/RUNBOOK-agent-host.md` (§2.3 metric table at line 118; the upgrade notes near line 1032; the capability table at about line 1226; a new task section next to "Correct a memory file" at line 1339)
- Test: `rs/crates/services/paigasus-agent-host/tests/schema_pg.rs`

- [ ] **Step 1: Write the failing test `the_manual_rollback_of_m0015_in_the_readme_works`**

Read the README section by its heading `#### m0015: the paused timer status`, in the same way as
the m0014 test at line 1276. Seed one `paused` and one `active` agent row. Run the first ```sql
block. Assert: the paused row is `cancelled`; an insert of `paused` fails with `23514`; the CHECK
is named `timer_status_check`; `timer_inbox_active` exists; no `m0015_add_timer_paused` row is in
`agent_host_migrations`. Run the second ```sql block (the optional statement). Assert the active
row is `cancelled`. Run `Migrator::up(db, None)`: it succeeds and `paused` is accepted again.

- [ ] **Step 2: Run it to make sure it fails**

Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model --test schema_pg manual_rollback`
Expected: FAIL (the section does not exist).

- [ ] **Step 3: Write the docs**

- README rollback block: `BEGIN;`, `LOCK TABLE timer IN ACCESS EXCLUSIVE MODE;`, the four DOWN
  statements of Task 3, `DELETE FROM agent_host_migrations WHERE version =
  'm0015_add_timer_paused';`, `COMMIT;`. Then a text that says when to run the optional statement
  (the old binary still fires agent timers and has no control for them), then its own ```sql
  block: `UPDATE timer SET status = 'cancelled', updated_at = now() WHERE origin = 'agent' AND
  status = 'active';`.
- README: the four RPCs and their access; `timer-not-active` (936, 409, `FAILED_PRECONDITION`);
  `agents.timers` (14) when `grpc_addr` is set; `paused` in the status table; "paused counts with
  active" in the config row, the refusal list and the cap text; "The agent tools" says how a
  definition enables the tools and the set rule (remove "Nothing registers them … SMA-790"); the
  commit contract names step 5c; the m0014 mention at line 1988 names m0015 as the last migration.
- CHANGELOG `Added`: the four RPCs, the reason, the capability, the counter, the tools in a
  definition, m0015. `Changed`: paused timers count against `max_active_per_inbox`; the empty
  list text. A note: do not list timer tools in a definition before the console with the Timers
  tab is deployed.
- Runbook: the counter row in §2.3, and a note that a resumed past follow-up records the pause
  length in `agent_host_timer_fire_lag_seconds`; an upgrade note for m0015 (run m0015 before a
  definition lists a timer tool; replace all replicas before an operator pauses a timer, because
  an old replica ignores paused rows and its archive does not cancel them; the rollback block);
  the A1 check:
  `SELECT org_id, id, name FROM agent WHERE archived_at IS NULL AND tools && ARRAY['schedule_follow_up','create_schedule','list_timers','cancel_timer'];`
  (run it before and after the upgrade; before the console is deployed it must return no row);
  the `agents.timers` row in the capability table; a task "Pause, resume or cancel an agent
  timer" with the RPCs and the `timer-not-active` answer.

- [ ] **Step 4: Run the test to make sure it passes**

Run: the Step 2 command, plus the m0014 rollback test.
Expected: PASS, with no `skipping` line.

- [ ] **Step 5: Run the full gate graph once**

Run from the repository root:
`moon ci :build :test :lint :fmt :deny :osv :machete :typecheck :breaking :affected-smoke --base origin/main --include-relations`
Expected: no failed task. Read a failure with the procedure in the root `CLAUDE.md`
("Diagnosing an unattributed `moon ci` failure"), and recall the bash split of this machine
before you call a gate failure real.

- [ ] **Step 6: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/README.md rs/crates/services/paigasus-agent-host/CHANGELOG.md rs/crates/services/paigasus-agent-host/tests/schema_pg.rs docs/ops/RUNBOOK-agent-host.md
git commit -m "docs(rs): document agent timers, the operator RPCs and the m0015 rollback"
```
