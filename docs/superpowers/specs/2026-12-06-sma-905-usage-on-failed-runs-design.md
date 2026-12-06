# SMA-905: a failed run counts the tokens of its model calls

Linear: SMA-905. Related: SMA-791 (context window management), pull request 579 (M8).

## 1. Intent

A run of the agent host can fail after it made model calls. Today such a run counts no tokens.
The token counters do not grow, and the token columns of its `run` row stay null. The model
calls used tokens, and the gateway bills them. So the counters and the rows report less than
the real use.

The issue names one case: a tool-call turn that stops at the context window (M8). Helikon then
ends the run with a `RunError`, and the usage of the run is lost. Sven chose to fix every failed
run, not only this case (decision D1).

## 2. How it works today

- `HelikonAgentRunner::run` and `::flush` (`adapters/helikon/runner.rs`) call
  `TokioRunner.run`. On `Ok`, they call `record_usage(phase, &r.usage)`. `RunResult.usage` is
  the sum over all model calls of the run. On `Err`, they record nothing.
- `classify` (`adapters/helikon/classify.rs`) maps the result to a `RunEnd`. Only
  `RunEnd::Completed` and `RunEnd::Stopped` carry a `RunUsage`.
- The worker (`application/worker/run.rs`) turns the `RunEnd` into a `RunClass` (core,
  `paigasus-agent-host-core/src/run.rs`) or into a `BackOff`:
  - `Completed`, `Stopped` → `RUN_DONE_SQL` writes the five token columns.
  - `Deterministic` → `RUN_FAILED_SQL`, also on the unencodable fallback after a failed full
    commit. The token columns stay null.
  - `Transient` and `Cancelled` → `RUN_TRANSIENT_SQL` (`run_commit/back_off.rs`). Null columns.
  - `HostFault` → `RUN_HOST_FAULT_SQL` (`run_commit/host_fault.rs`). Null columns.
- The model stack of a run is `CallRecorder` → `RetryingModel` → provider. `CallRecorder`
  (`adapters/helikon/call_recorder.rs`, M8) sees each logical model call one time, after the
  retries. It keeps the finish reason and the last usage snapshot of the LAST call only. It
  clears that record when the next call starts.
- **Helikon assumption, checked in `paigasus-helikon-runtime-tokio-0.4.0/src/retry.rs:210-253`.**
  `RetryingModel` retries only when the FIRST item of the stream is an `Err`. After any `Ok`
  item, a `Usage` event included, it passes every later item through and never retries. So a
  retry never hides a billed usage snapshot from the recorder. A Helikon bump must check this
  again: a retry in the middle of a stream would make the recorder under-count (last snapshot
  wins). It would not double count.
- On `Ok`, `RunResult.usage` is the sum of the last snapshot of each call
  (`paigasus-helikon-core-0.9.0/src/loop_state.rs:747`, `runner.rs:457-469`). The Anthropic
  provider sends complete snapshots (`providers-anthropic-0.5.0/src/stream.rs:97-111`). So
  `RunResult.usage` and the recorder total of D5 have the same shape: `input_tokens` holds the
  uncached, the cache-read and the cache-write tokens in both.
- On a timeout or a cancel, `TokioRunner` (`runtime-tokio lib.rs:42-87`) drops the stream in
  progress and returns `Err`. The recorder keeps what it saw up to then.
- Each claim inserts a new `run` row (`lease_store/claim.rs:82`). A retried event gets a new
  row, so a later commit never overwrites the usage of an earlier attempt.
- A flush turn has no `run` row of its own. It updates only the counters, with `phase=flush`.
  Today no test covers the `phase=flush` counters.
- The summary call of a compaction (`summarizer.rs`) records its usage on its own path, with
  `phase=summary`. It is not in scope.

## 3. Goals

- G1. A run that ends with a `RunError` records the usage of its model calls in the token
  counters (`phase=run`), one time.
- G2. A flush turn that ends with a `RunError` records the usage of its model calls in the
  token counters (`phase=flush`), one time. This includes a flush that ends `ContextExceeded`
  on the tool-call window stop.
- G3. The `run` row of a failed run (error class `deterministic`, `transient` or `host_fault`)
  gets the five token columns when at least one model call of the run reported usage.
- G4. A run that `Helikon` ends with `Ok` keeps its numbers exactly as today: the counters and
  the row use `RunResult.usage`.

## 4. Non-goals

- No change to `paigasus-helikon` (approach C, rejected).
- No change to the summary phase.
- No new metric, label or column. No migration.
- No change to the classes of §6.7: an end keeps its class, its `close_thread` and its retry.
- No change to `RunOutput.last_call_usage` or the compaction trigger. The compaction runs only
  after a full commit, so it never reads a failed run.
- A discarded run (a lost lease, `Step::Drop`) and a run stopped by a shutdown
  (`DISCARD_RUN_SQL`) write no token columns. Their tokens go into the counters only (G1).

### Known limits (accepted)

- L1. A call that stops before its first `Usage` event (a timeout, a cancel or a transport error
  just after the request) adds nothing. The gateway still charges its own estimate for it. The
  host counters under-count such a call.
- L2. A call that a timeout or a cancel cuts in the middle of the stream counts only the last
  snapshot that the host saw. For Anthropic this is the `message_start` snapshot: all the input
  tokens and about 1 output token. The gateway charges a disconnect with its own estimate
  (`paigasus-gateway/src/application/charge_guard.rs:295`). The `run` row stores the value that
  the host saw.

## 5. Anti-goals

- A1. A run must not count its tokens two times (for example from `RunResult.usage` AND from the
  recorder total).
- A2. A run that ends with `Err` and whose calls reported no `Usage` event must not write zeros
  into the token columns. Null keeps its m0007 meaning: "the usage is not known". This rule
  applies to `Err` ends only. An `Ok` end keeps today's rule: `RunResult.usage`, zeros included.
  An `Err` end whose calls reported an all-zero snapshot writes zeros, because the provider
  reported them. No code gates on the usage value.
- A3. The usage of one run must not reach another run or a flush turn. Each run and each flush
  builds its own recorder today; this stays.

## 6. Approaches

- **A (chosen).** `CallRecorder` keeps a run total next to the last call. On `Ok`, the runner
  uses `RunResult.usage` as today. On `Err`, it uses the recorder total. Trade-off: two sources.
  They can differ only if Helikon counts a call that the recorder does not see.
- **B (rejected).** The recorder total for every end. One path, but it can change the numbers of
  every normal run, and no test would see a difference.
- **C (rejected).** Helikon's `RunError` carries the partial usage. Correct at the source, but it
  needs a new release of `paigasus-helikon` (pinned `=0.12.0`) and a bump in this repository.

## 7. Decisions

- D1 (Sven). Fix every failed run, not only the window stop.
- D2 (Sven). Approach A.
- D3 (Sven). Fill the token columns of all three failed classes when the total is known.
- D4 (my call). The run total is defined in one place in the runner:
  - `Ok(r)` → `Some(usage(&r.usage))`, also when `classify` turns the `Ok` into a
    `Deterministic` (the O1 window stop) or a `Transient` (an unknown stop reason).
  - `Err(_)` → the recorder total, `None` when no call reported usage.
- D5 (my call). The recorder total is the sum, over all calls of the run, of the LAST usage
  snapshot of each call. Each snapshot is complete (the provider sends a running total), so
  the last one is the call's usage. A call that ends with a stream error after a usage snapshot
  counts that snapshot: the provider billed those tokens. A call with no usage snapshot adds
  nothing. `total_tokens` is summed too, but no column stores it.
- D6 (my call). `RunOutput` gets a new field `usage: Option<RunUsage>`: the run total of D4.
  `RunOutput::of_end` sets it to `None`. The `RunEnd` variants do not change. One rule for the
  worker: for `Completed` and `Stopped`, the usage is the `usage` of the `RunEnd`; for every
  other end, it is `out.usage`. The worker computes this one value ONE time, directly after
  `faults.reach(AfterRun)` and before `match out.end` moves `out`, and passes it to every site
  below. A runner test asserts `out.usage == Some(end usage)` for a `Completed` end.
- D7 (my call). Core types and the worker sites:
  - `RunClass::Deterministic` gets `usage: Option<RunUsage>`.
  - `BackOff` gets `usage: Option<RunUsage>`.
  - `RunWorker::transient` and `RunWorker::host_fault` (`application/worker/run.rs`) get a
    `usage: Option<RunUsage>` parameter.
  - Sites BEFORE the run pass `None` (no model call happened): the `transient` calls near
    `run.rs` lines 185, 204, 223, 240, 254 and 265, and the screen path.
  - Sites AFTER the run pass the D6 value: `Cancelled` (339), `Transient` (340), `HostFault`
    (341), the `Deterministic` record, the unencodable fallback record (the known end usage of
    the `Completed` or `Stopped` end), the transient after the fallback record fails (370), the
    transient for an unencodable record with no fallback (373), and the transient after a
    `MemoryRejected` or a `Store` error (375). The last one applies to every class,
    `Completed` included: a `Completed` run whose memory commit is refused ends as a
    `transient` row with its tokens.
  - Line numbers are from `d663bf33`. The builder finds every site with
    `grep -n "self.transient(\|self.host_fault(" run.rs` (12 today).
- D8 (my call). SQL: `RUN_FAILED_SQL`, `RUN_TRANSIENT_SQL` and `RUN_HOST_FAULT_SQL` each set the
  five token columns from bound parameters. A `None` binds SQL `NULL` for all five. One helper
  binds the five values for all four statements (the `big` conversion of `run_done`). Note that
  `RUN_DONE_SQL` lists the columns as input, output, cached, reasoning, cache_creation, which is
  NOT the field order of `RunUsage`. Define the SET fragment one time and use it in all four
  statements, so that the order is written one time.
- D9 (my call). The counters: the runner calls `record_usage` exactly one time per run and per
  flush, with the value of D4, when it is `Some`. `record_usage` takes a `TokenUsage` today and
  does not read `total_tokens`. The builder may convert or add a `RunUsage` variant, but the
  counted numbers must equal today's numbers for an `Ok` run.
- D10 (my call). These texts become false and change:
  - `README.md` line 227: "adds the usage of each finished run".
  - `README.md` line 240: "A failed run reports no usage. The ratio counts only runs that ended
    with usage." Add one line: after this change, the cache-hit ratio includes failed runs, so
    `agent_host_input_tokens_total{phase="run"}` rises in one step at the deploy.
  - The comment of `RUN_FAILED_SQL` (`run_commit/commit.rs:49-50`), and the doc comments of
    `RUN_TRANSIENT_SQL` and `RUN_HOST_FAULT_SQL`.
  - The test `a_failed_run_records_no_token_usage` (`tests/run_session_pg.rs:632`). It still
    passes, because its `invoke` fails before the stream starts, but its comment "A run that ends
    in Err reports no usage" is false. Rename it and fix the comment: a run whose calls reported
    no usage records none.
  - The comment "A failed run reports no usage." in `runner.rs`.
  The m0007 migration file is not edited (a migration is immutable); its comment stays as history.

## 8. Tests

- `call_recorder.rs`: the total over two and three calls; a call with no usage adds nothing; a
  call that fails after a usage snapshot counts it; the total is `None` before any usage; the
  last-call record keeps its current behaviour.
- `runner.rs` (or a pure helper it calls): D4 for `Ok`, `Err` with a total, and `Err` without a
  total.
- **The wiring tests (Docker, required).** `HelikonAgentRunner::run` and `::flush` need Postgres,
  so only `tests/run_session_pg.rs` and `tests/flush_pg.rs` see the wiring. A pure helper test or
  a `context_metrics.rs` test cannot. In each file, use a model with two calls:
  - Call 1: a tool call, `Usage` A, then `Finish ToolCalls`.
  - Call 2: `Usage` B, then `Err(Transport)`. The run ends `HostFault` (the flush ends `Failed`).
  - Assert that each counter is exactly A+B, with the right `phase`. Parse the counter number; a
    `contains` on a `# TYPE` line proves nothing. For the run, also assert `out.usage == Some(A+B)`.
  - A timeout case: the model sends `Usage` and then waits forever, with a short `RunConfig`
    timeout. This proves that the snapshot of a dropped stream counts (L2).
  - One `Ok` flush case: the `phase=flush` counters equal `RunResult.usage`. Today no test
    covers them.
  - Delete the `Err` arm in the runner and confirm that at least one test in each file fails.
    Red-first is not enough (SMA-650).
- `run.rs` (worker): each failed class passes the D6 value into its `RunClass` or `BackOff`. One
  test: a `Completed` run whose memory commit fails with `MemoryRejected` gives a `BackOff` with
  `usage == Some(..)`. One test: a site before the run gives `usage == None`.
- `tests/run_commit_pg.rs` (Docker): each of the three failed statements writes the five columns
  for `Some`, and leaves them null for `None`. Give the five columns five different values (as the
  existing completed test does: 7, 3, 1, 2, 4) and assert each column by name, so that a swap of
  `reasoning_tokens` and `cache_creation_input_tokens` fails.

## 9. Left to the builder

- How the recorder stores the total (fold the last snapshot into the total when the next call
  starts, or keep a per-call list). The invariant of D5 is what matters.
- The exact name of the new `RunOutput` field and of the SQL helper.
- Whether the D4 helper lives in `classify.rs` next to `last_call_usage`, or in `runner.rs`.
