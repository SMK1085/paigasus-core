# SMA-905: a failed run counts its tokens — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A run or a flush that Helikon ends with `Err` records the usage of its model calls in the token counters, and a failed `run` row stores its five token columns when the usage is known.

**Architecture:** `CallRecorder` keeps a run total. One pure helper picks the run usage: `RunResult.usage` on `Ok`, the recorder total on `Err`. The runner records it in the counters one time and returns it in `RunOutput.usage`. The worker passes it into `RunClass::Deterministic` and `BackOff`, and the three failed-run SQL statements write it.

**Tech Stack:** Rust 2024 (1.95), Helikon core 0.9.0 / facade 0.12.0, sea-orm raw SQL on Postgres, `metrics` + `metrics_util::DebuggingRecorder` in tests, cargo nextest, testcontainers.

**Spec:** `docs/superpowers/specs/2026-12-06-sma-905-usage-on-failed-runs-design.md` (approved). Read it before each task.

## Global Constraints

- Crate: `rs/crates/services/paigasus-agent-host` (paths below are relative to it, unless they start with `rs/`). Core types: `rs/crates/libs/paigasus-agent-host-core/src/run.rs`.
- Every source file keeps its `// SPDX-License-Identifier: Apache-2.0` header.
- Comments and doc text use the crate's style: short, simple STE sentences.
- An `Ok` run keeps today's numbers exactly (G4): counters and row use `RunResult.usage`.
- No double count (A1): `record_usage` runs at most one time per run and per flush.
- Null columns when the `Err` total is `None` (A2). An `Ok` end never gates on the value.
- No migration, no new metric, no Helikon change. The m0007 migration file is not edited.
- Workspace warnings are errors: no dead code between tasks.
- Commit per task: `feat(rs): …` / `test(rs): …` / `docs(rs): …`, body ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `#NNN` line in a commit body.
- Run commands from `rs/` with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Docker tests need `PAIGASUS_REQUIRE_DOCKER=1` when filtered.

## Review Focus

1. A `Completed` run whose memory commit fails (`MemoryRejected`, `Store` x3) ends as a `transient` row: it must keep its tokens (Task 4 test).
2. A run cut by its timeout in the middle of a stream counts the last snapshot it saw (Task 2 Docker test).
3. A run that fails before any model call (model not registered, session read error) writes null columns and records no counter (Task 2 and Task 4 tests).
4. `reasoning_tokens` and `cache_creation_input_tokens` are in a different order in SQL and in `RunUsage`: a swap must fail a test (Task 3).
5. A flush that ends `ContextExceeded` on the tool-call window stop counts its calls with `phase=flush` (Task 2 Docker test, covered by the flush `Err` case).

---

### Task 1: `CallRecorder` keeps a run total

**Files:**
- Modify: `src/adapters/helikon/call_recorder.rs`

**Interfaces:**
- Produces: `impl CallRecorder { pub fn total(&self) -> Option<TokenUsage> }` — the sum over all calls of this recorder of the LAST `Usage` snapshot of each call (spec D5). `None` when no call sent a `Usage` event. All six `TokenUsage` fields are summed (saturating), `total_tokens` included.

- [ ] **Step 1: Write the failing tests** in the existing `mod tests` (reuse `Scripted` and `Step`):
  - `the_total_sums_the_last_snapshot_of_each_call`: call 1 sends `Usage{input 100, output 10, cached 60, cache_creation 30, reasoning 1}` then `Usage{input 100, output 20, cached 60, cache_creation 30, reasoning 2}` then `Finish ToolCalls`; call 2 sends `Usage{input 200, output 5, cached 0, cache_creation 0, reasoning 0}` then `Finish Stop`. Drain both streams. Assert `total()` has input 300, output 25, cached 60, cache_creation 30, reasoning 2, total_tokens 325.
  - `a_call_without_usage_adds_nothing`: call 1 as above (first snapshot only), call 2 sends only `Finish Stop`. Total equals call 1's snapshot.
  - `a_snapshot_before_a_stream_error_counts`: one call sends `Usage{input 50, output 1, ..}` then `Step::Error`. Total is `Some` with input 50, output 1.
  - `the_total_is_none_before_any_usage`: a fresh recorder → `None`; after a call with only `Finish Stop` → still `None`.
  - `the_total_does_not_need_a_drained_stream`: one call sends `Usage` then the test drops the stream after the first item (`stream.next().await` once, then drop). Total is `Some` (the timeout case, L2).
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-agent-host --lib call_recorder` → the new tests FAIL to compile (`total` not found).
- [ ] **Step 3: Implement `total`.** Add a `done: Option<TokenUsage>` (the folded total of finished calls) next to `last` in the shared state. In `invoke`, fold the previous `last.usage` into `done` before the record is cleared. `total()` returns `done` plus the current `last.usage`, `None` only when both are `None`. Keep `last_call()` behaviour unchanged. Update the module doc: the recorder now also keeps the run total, and the runner uses it when the run ends with `Err` (SMA-905).
- [ ] **Step 4: Run** the same command → all `call_recorder` tests PASS. Run `cargo clippy -p paigasus-agent-host --all-targets --locked -- -D warnings` → clean. (`total` has no caller yet; if clippy reports dead code, add the Task 2 call in this task instead of an `allow`.)
- [ ] **Step 5: Commit** `feat(rs): keep the run total in the call recorder (SMA-905)`.

---

### Task 2: The runner records the usage of a failed run

**Files:**
- Modify: `src/adapters/helikon/classify.rs` (helper), `src/adapters/helikon/runner.rs`, `src/application/worker/ports.rs`, `src/adapters/helikon/context_metrics.rs` (only if a conversion is needed), `README.md` (lines ~227 and ~240)
- Modify (callers that build `RunOutput` with a struct literal): `src/application/worker/run.rs` tests, `src/application/worker/test_fakes.rs`, and any other `RunOutput {` literal (`grep -rn "RunOutput {" src tests`)
- Test: `tests/run_session_pg.rs`

**Interfaces:**
- Consumes: `CallRecorder::total(&self) -> Option<TokenUsage>` (Task 1).
- Produces:
  - `classify.rs`: `pub fn run_usage(result: &Result<RunResult, RunError>, recorder_total: Option<TokenUsage>) -> Option<TokenUsage>` — `Ok(r)` → `Some(r.usage.clone())` (whatever `classify` makes of it), `Err(_)` → `recorder_total`. Also make the existing private `fn usage(&TokenUsage) -> RunUsage` `pub fn to_run_usage`.
  - `ports.rs`: `RunOutput` gets `pub usage: Option<RunUsage>` — "the usage of all model calls of the run (spec D4), `None` when no call reported usage". `RunOutput::of_end` sets `None`.
  - `runner.rs`: `finish(end, last_call_usage, usage: Option<RunUsage>, overhead_tokens, events, to_row)` puts `usage` into every output, like `last_call_usage`.

- [ ] **Step 1: Write the failing unit tests** in `classify.rs` `mod tests`:
  - `run_usage_takes_the_run_result_on_ok`: an `Ok` result with `usage` input 10 and a recorder total of input 99 → `Some(input 10)`. Also for an `Ok` with all-zero usage → `Some(zero)` (no gate on the value, A2).
  - `run_usage_takes_the_recorder_total_on_err`: `Err(RunError::Timeout)` with total input 99 → `Some(input 99)`; with `None` → `None`.
  And in `runner.rs` `mod tests`: extend `the_last_call_usage_and_the_overhead_reach_every_output` so `finish` gets `Some(usage)` and every output has `out.usage == Some(usage)`.
- [ ] **Step 2: Write the failing Docker tests** in `tests/run_session_pg.rs`. Put them here, not in `flush_pg.rs`: the local metrics recorder needs the default current-thread runtime, and the `flush_pg.rs` tests use `multi_thread`. Add one script model `TwoCallModel { second: Second }` (enum `Second { TransportError, Hang }`), and a helper that builds a `FlushSpec` from `run_spec` (as `a_cancel_during_a_locked_session_read_ends_the_flush` does).
  - Call 1: `Usage A {input 1000, output 40, cached 600, cache_creation 300, reasoning none}`, a `memory` tool call (`command: view`, `path: /memories`) as `ToolCallDelta` events, `Finish ToolCalls`.
  - Call 2 `TransportError`: `Usage B {input 2000, output 7, cached 1500, cache_creation 0}`, then `Err(ModelError::Transport("cut"))`.
  - Call 2 `Hang`: `Usage B`, then `futures::stream::pending()`.
  Tests (each asserts the four counters by exact number via `token_counters`, A+B = uncached 600 (A 100 + B 500), cache_read 2100, cache_write 300, output 47):
  - `a_failed_run_records_the_usage_of_its_calls`: `TransportError` → `out.end` is `RunEnd::HostFault`; counters `phase=run` = A+B; `out.usage == Some(RunUsage{input 3000, output 47, cached 2100, cache_creation 300, reasoning 0})`.
  - `a_timed_out_run_records_the_snapshot_it_saw`: `Hang`, `spec.limits.timeout = 300 ms` → end is `Deterministic`; counters = A+B; `out.usage` is `Some`.
  - `a_failed_flush_records_the_usage_of_its_calls`: flush with `TransportError` → `FlushEnd::Failed`; counters `phase=flush` = A+B; no `phase=run` series.
  - `a_finished_flush_records_its_usage`: flush with `UsageModel { fail: false }` → `FlushEnd::Done`; `phase=flush` counters = uncached 100, cache_read 600, cache_write 300, output 50.
  - Extend `a_completed_run_records_its_token_usage`: `out.usage == Some(RunUsage{input 1000, output 50, cached 600, cache_creation 300, reasoning 0})`, equal to the `usage` of the `Completed` end.
  - Rename `a_failed_run_records_no_token_usage` to `a_run_whose_calls_report_no_usage_records_none`; its doc: "A run that fails before any call reports usage records no usage: the counters stay empty and `out.usage` is `None`." Add the `out.usage == None` assertion.
- [ ] **Step 3: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test run_session_pg usage` and `cargo nextest run -p paigasus-agent-host --lib classify runner` → FAIL (missing items / wrong counters).
- [ ] **Step 4: Implement.** In `HelikonAgentRunner::run` and `::flush`: replace the `if let Ok(r) = &result { record_usage(..) }` block with `let usage = run_usage(&result, recorder.total());` then `if let Some(u) = &usage { record_usage(phase, u) }`. In `run`, pass `usage.as_ref().map(to_run_usage)` to `finish`. Remove the comment "A failed run reports no usage." Add `usage: None` to every `RunOutput` struct literal outside the runner.
- [ ] **Step 5: Run** both commands of Step 3 → PASS.
- [ ] **Step 6: Prove the wiring bites.** Temporarily change `run_usage`'s `Err` arm to `None`; run the Docker filter of Step 3 → at least `a_failed_run_records_the_usage_of_its_calls` AND `a_failed_flush_records_the_usage_of_its_calls` FAIL. Then temporarily delete the `record_usage` call in `flush` only → `a_finished_flush_records_its_usage` FAILS. Restore both (delete the edits; do not `git checkout` the file). Record the failing test names in the task report.
- [ ] **Step 7: README.** Line ~227: the host adds the usage of each run to the counters, also of a failed run (the usage of the calls that reported it). Line ~240: replace "A failed run reports no usage. The ratio counts only runs that ended with usage." with: a failed run reports the usage of its model calls; a call cut before its first usage report counts nothing (spec L1). Add one line: since SMA-905 the ratio includes failed runs, so `agent_host_input_tokens_total{phase="run"}` rose in one step at that deploy.
- [ ] **Step 8: Run** `cargo clippy -p paigasus-agent-host --all-targets --locked -- -D warnings` and `cargo fmt --check` → clean.
- [ ] **Step 9: Commit** `feat(rs): count the tokens of a failed agent-host run and flush (SMA-905)`.

---

### Task 3: The failed-run rows store the usage

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/run.rs`, `src/adapters/persistence/run_commit/{commit.rs,back_off.rs,host_fault.rs,mod.rs}`
- Modify (constructors, pass `usage: None` for now): `src/application/worker/run.rs` (non-test and test code), `src/application/lease_keeper.rs` (`a_back_off`), `tests/run_commit_pg.rs` (`back_off_of`, `host_fault_of`, the line-216 `RunClass::Deterministic`)
- Test: `tests/run_commit_pg.rs`

**Interfaces:**
- Produces:
  - `RunClass::Deterministic { error: String, retry: Vec<EventDelay>, usage: Option<RunUsage> }`
  - `BackOff { run, token, error, retry, usage: Option<RunUsage> }` (doc: "the usage of the model calls of the run; `None` writes null token columns")
  - In `run_commit/mod.rs`: `pub(super) fn usage_values(usage: Option<&RunUsage>) -> [sea_orm::Value; 5]` in the column order input, output, cached, reasoning, cache_creation (the `RUN_DONE_SQL` order). `None` gives five SQL `NULL` `Option<i64>` values. `Some` uses the `big` conversion (`i64::try_from(n).unwrap_or(i64::MAX)`). `run_done` uses it too.
  - Deviation from spec D8, on purpose: one shared SET fragment is not possible, because `RUN_DONE_SQL` binds the usage at `$6..$10` and the three failed statements at `$4..$8`. So each of the four SQL strings lists the five columns in the `usage_values` order, with a comment that points at `usage_values`. Step 5 and the five different test values catch a swap.
  - `RUN_FAILED_SQL`, `RUN_TRANSIENT_SQL`, `RUN_HOST_FAULT_SQL`: params `$1` run, `$2` token, `$3` error, `$4..$8` the usage.

- [ ] **Step 1: Write the failing Docker tests** in `tests/run_commit_pg.rs`, next to the existing completed-usage test. One helper `fn usage_7_3_1_2_4() -> RunUsage` with input 7, output 3, cached 1, cache_creation 2, reasoning 4 (copy the values of the existing completed test), and one helper that reads the five columns of a run by name as `Option<i64>`. For each of `deterministic`, `transient` (`back_off_run`) and `host_fault` (`host_fault_run`):
  - `a_<class>_run_stores_its_usage`: `usage: Some(usage_7_3_1_2_4())` → input 7, output 3, cached_input 1, cache_creation_input 2, reasoning 4, each asserted by column name.
  - `a_<class>_run_without_usage_stores_nulls`: `usage: None` → all five columns `None`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test run_commit_pg usage` → FAIL to compile.
- [ ] **Step 3: Implement** the types, `usage_values`, the three statements and their binds. `without_nul` keeps `usage` unchanged. Pass `usage: None` at every constructor outside this task's files (Task 4 wires the real values). Rewrite the doc comment of `RUN_FAILED_SQL` (`commit.rs` ~49) and add the same to the other two: "The token columns hold the usage of the model calls of the run, or null when no call reported usage (SMA-905)."
- [ ] **Step 4: Run** Step 2's command → PASS. Also `cargo nextest run -p paigasus-agent-host --lib` and `cargo nextest run -p paigasus-agent-host-core` → PASS.
- [ ] **Step 5: Prove the order bites.** Temporarily swap the `reasoning` and `cache_creation` values in `usage_values` → the three new `Some` tests and the existing completed-usage test FAIL. The three `None` tests stay green: a null has no column order. Restore.
- [ ] **Step 6: Run** clippy and fmt (as Task 2 Step 8) → clean.
- [ ] **Step 7: Commit** `feat(rs): store the token usage of a failed agent-host run (SMA-905)`.

---

### Task 4: The worker passes the usage to every failed end

**Files:**
- Modify: `src/application/worker/run.rs`
- Test: `src/application/worker/run.rs` `mod tests` (with `test_fakes.rs` as needed)

**Interfaces:**
- Consumes: `RunOutput.usage` (Task 2), `RunClass::Deterministic.usage` and `BackOff.usage` (Task 3).
- Produces: `RunWorker::transient(&self, keeper, claim, targets, error, retry_after, usage: Option<RunUsage>) -> Step` and `RunWorker::host_fault(&self, keeper, claim, targets, error, retry_after, run_started, usage: Option<RunUsage>) -> Step`.

- [ ] **Step 1: Write the failing tests** (use `FakeRunner::new(RunOutput { .., usage: Some(U) })` with `U = RunUsage { input_tokens: 11, output_tokens: 5, ..Default::default() }`, and the committer fakes' `commits()`, `back_offs()`, `host_faults()`):
  - `a_deterministic_end_commits_the_run_usage`: end `Deterministic` → `commits()[0].class` is `Deterministic { usage: Some(U), .. }`.
  - `a_transient_end_backs_off_with_the_run_usage`: end `Transient` → `back_offs()[0].usage == Some(U)`.
  - `a_cancelled_end_backs_off_with_the_run_usage`: end `Cancelled`, no shutdown, lease held → `back_offs()[0].usage == Some(U)`.
  - `a_host_fault_end_carries_the_run_usage`: end `HostFault` → `host_faults()[0].usage == Some(U)`.
  - `a_completed_run_with_a_rejected_memory_commit_keeps_its_usage`: end `Completed { usage: C }` with `out.usage: None` (the worker must read the `RunEnd` usage for `Completed`, spec D6), committer `with_commit_results(vec![Err(CommitError::MemoryRejected(..))])` (as the test near line 1199) → `back_offs()[0].usage == Some(C)`.
  - `a_failure_before_the_run_backs_off_without_usage`: a pre-run transient (for example the agent repository error path) → `back_offs()[0].usage == None`.
  - `the_unencodable_fallback_keeps_the_end_usage`: a `Completed { usage: C }` end whose first commit is unencodable (use the existing unencodable test as the model) → the fallback record's class is `Deterministic { usage: Some(C), .. }`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-agent-host --lib worker::run` → the new tests FAIL (usage is `None`).
- [ ] **Step 3: Implement.** Directly after `p.faults.reach(FaultStage::AfterRun).await` (and after the lease / shutdown checks, before `match out.end`), compute once: `let usage = match &out.end { RunEnd::Completed { usage, .. } | RunEnd::Stopped { usage, .. } => Some(*usage), _ => out.usage };`. Add the `usage` parameter to `transient` and `host_fault` and put it into the `BackOff`. Pass `usage` at every site after the run (the `Cancelled`, `Transient`, `HostFault` arms, the `Deterministic` class, the unencodable fallback class, and the three `self.transient` calls in the commit error arms) and `None` at every site before the run. Check with `grep -n "self.transient(\|self.host_fault(" src/application/worker/run.rs` (12 sites) that no site is left out.
- [ ] **Step 4: Run** Step 2's command → PASS; then the whole crate `cargo nextest run -p paigasus-agent-host --lib` → PASS.
- [ ] **Step 5: Run** clippy and fmt → clean.
- [ ] **Step 6: Commit** `feat(rs): pass the run usage to every failed run end (SMA-905)`.

---

### Final check (after Task 4)

- [ ] `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test run_session_pg --test run_commit_pg --test flush_pg --test worker_pg` → PASS.
- [ ] `moon run paigasus-agent-host-rs:test paigasus-agent-host-rs:lint paigasus-agent-host-core-rs:test` → PASS (check the exact project ids with `moon query projects`).
- [ ] `git grep -n "failed run reports no usage\|does not know its usage\|usage of a failed run is not known" -- rs` → only the m0007 migration comment remains.
