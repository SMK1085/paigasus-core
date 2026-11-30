# SMA-791 — Context window management: lean overhead, prompt caching, compaction with flush-to-memory

- Linear: SMA-791 (project Paigasus Agent Host). Blocked by SMA-790 and SMA-851, both Done.
- Related: SMA-750 (gateway `/v1/messages`), SMA-785 ADR (f) and (n), SMA-789 (memory store),
  SMA-852 (agent registry).
- Repositories: `paigasus-helikon` (one PR and a release) and `paigasus-core` (two PRs).

## 1. Intent

A long-lived agent runs many times on one thread. Each run sends the agent instructions, the tool
definitions, the loaded memory and the thread history to the model. Today nothing caches that
prefix, nothing measures it, and nothing limits the history. So the cost of each run grows with
the thread, and a thread that gets too long ends with `ContextLengthExceeded` and is closed.

The goal is that the per-run cost of a long-lived agent stays flat. The fixed overhead must stay
small and cached. The history must have an upper limit. A fact that the agent learned must
survive when the host removes old history.

## 2. Goals

- **G1 Prompt caching.** The host sets Anthropic cache breakpoints on every model request. Each
  agent selects the cache setting: off, 5 minutes or 1 hour.
- **G2 Overhead budget.** The host measures the fixed tokens of each run (instructions, tools,
  run-start memory). It warns when a run is over the agent's budget. The run continues.
- **G3 Metrics.** The host records uncached input, cache-read, cache-write and output tokens, and
  the fixed overhead per run. The cache-hit ratio follows from these. The gateway also reads the
  cached tokens of its OpenAI routes.
- **G4 Compaction.** When a thread is near its threshold after a run, the host compacts it. Each
  agent selects `summarize` or `rotate`. `summarize` keeps the last N runs word for word
  (default 2, configurable).
- **G5 Flush to memory.** Before it compacts or rotates, the host gives the agent one turn to
  write to memory what must persist.
- **G6 Proof.** A soak test of 100 runs shows a flat per-run cost. The same test shows that a
  fact the agent wrote in the flush turn is in the loaded memory after compaction.

## 3. Non-goals

- **N1** An OpenAI model provider in the agent host. SMA-851 added Anthropic only. OpenAI caching
  is automatic on the vendor side. This issue only adds the gateway's OpenAI cache metrics.
- **N2** Cost-weighted gateway budgets or cache-aware pricing (SMA-750 M4).
- **N3** Deletion or retention of old `session_event` rows. Compaction stops reading them. It
  does not delete them.
- **N4** Native Anthropic memory tool types (SMA-830) and native compaction features of a vendor.
- **N5** Dashboards beyond what the `repo:observability-drift` gate needs for the new names.

## 4. Anti-goals

- **AG1** Untrusted content must never enter the system role (ADR (n)). The summary, the memory
  block and the flush prompt's context stay user-role.
- **AG2** Compaction must not lose a committed memory write or a committed run. A failed
  compaction leaves the thread as it was.
- **AG3** Compaction must not run on a thread with an open deferred call (ADR (f)).
- **AG4** The gateway must still forward request bytes unchanged (SMA-750 R3). The gateway does
  not add `cache_control`.
- **AG5** No Helikon `CompactingSession` (ADR (f), rejected at ADR :508).

## 5. Constraints

- Helikon `ModelRequest`, `ModelSettings`, `CacheStrategy` and `ModelCapabilities` are
  `#[non_exhaustive]`. The host pins Helikon crates with `=` versions. Helikon is 0.x, so a
  breaking change is a minor version.
- Anthropic accepts at most 4 cache breakpoints. Below a per-model minimum (about 1024 tokens for
  Sonnet, 2048 for Opus) a breakpoint writes nothing. Anthropic puts `tools` before `system` in
  the cache prefix order.
- Anthropic's `input_tokens` excludes cached tokens. The total input of a call is
  `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`.
- Compaction runs after the run commit, under the same lease (ADR (f)). The lease can be lost at
  any time.
- New metric names go in `paigasus-observability/src/names.rs` and in `ALL`.
- The agent host is pre-release. No deployed environment holds agent-host data (SMA-852 §6.1).
- New `*_pg` test binaries must be in the nextest Postgres group filter (`rs/.config/nextest.toml`).

## 6. Approaches

The main choice is how the host controls the cache, given that each agent has its own setting and
agents share the model instances of the registry.

1. **A per-request cache hint in Helikon (chosen by Sven).** A new optional `ModelSettings.cache`
   field. The Anthropic provider turns it into `cache_control` blocks. Other providers ignore it.
   The host sets it per run. Trade-off: new public Helikon API, but the setting has the right
   owner, and other Helikon users can use it.
2. **More `CacheStrategy` values per model instance.** Smaller Helikon change, but the host must
   register one model instance per model and cache setting. A change to an agent's setting then
   selects a different model instance. Rejected.
3. **The gateway adds `cache_control`.** Rejected: it breaks AG4 and puts agent policy in the
   gateway.

A second, smaller choice: the user-role projection of the summary lives in the host's
`PgRunSession::snapshot()`, as the SMA-790 spec §6.6 says. A Helikon option on `project()` would
also work, but the ADR (n) rule belongs to the host.

## 7. Delivery

| PR | Repository | Contents |
|---|---|---|
| H | `paigasus-helikon` | §8: cache hint, cache TTL, cache-write tokens, last-call usage. Then a release-plz release. |
| A | `paigasus-core` | Helikon bump, §9 (policy fields for caching and budget), §10, §11, §12 |
| B | `paigasus-core` | §9 (compaction fields), §13, §14 |

PR A starts after the Helikon release is on crates.io. PR B starts after PR A merges, because the
compaction trigger reads the token counts that PR A adds.

## 8. PR H — Helikon

- **H1 Cache hint.** A new `ModelSettings.cache: Option<CacheHint>`.
  - `CacheHint` (`#[non_exhaustive]`, with a builder or constructor) has `breakpoints:
    CacheBreakpoints` and `ttl: CacheTtl`.
  - `CacheBreakpoints` is a set of flags: `system`, `tools`, `last_message`.
  - `CacheTtl` is `FiveMinutes` (the default) or `OneHour`.
  - The Anthropic provider: when `cache` is `Some`, the hint replaces the instance
    `CacheStrategy` for that request. `OneHour` writes `{"type":"ephemeral","ttl":"1h"}`.
    `FiveMinutes` writes `{"type":"ephemeral"}`, as today. The existing rule stays: a thinking
    block never carries a breakpoint.
  - When `cache` is `None`, the instance `CacheStrategy` applies, as today. Existing callers see
    no change.
  - Other providers ignore the field.
- **H2 Cache-write tokens.** `ModelEvent::Usage` and `TokenUsage` get
  `cache_creation_input_tokens: Option<u32>` (`TokenUsage`: a `u32`, summed across turns like the
  other fields). The Anthropic stream maps `cache_creation_input_tokens`, which `sse.rs` already
  parses and drops today.
- **H3 Last-call usage.** The caller can read the usage of the last model call of a run, not only
  the run sum. If no `AgentEvent` carries per-call usage today, add `RunResult.last_call_usage:
  Option<TokenUsage>`. The host needs it for the compaction trigger (§13.1).
- **H4 Per-run settings.** The host must be able to pass `ModelSettings` per run (or per agent
  build). If `LlmAgent` cannot take model settings today, add that.
- **H0 First task: confirm the breakpoint placement.** Confirm against the Anthropic docs and a
  recorded request that a breakpoint on the last `system` block caches the tools too (Anthropic's
  prefix order is tools, system, messages). One request uses one TTL for all its breakpoints, so
  the order rule for mixed TTLs does not apply.
- **H5 Release.** Normal release-plz flow. The version numbers are release-plz's choice. The
  breaking field additions make minor bumps in 0.x.
- Tests in Helikon: translator tests for each flag set and both TTLs, the hint-over-strategy rule,
  and the usage mapping from an SSE fixture with cache-creation tokens.

## 9. The per-agent context policy

`AgentDefinition` gets a `context: ContextPolicy` field. The `agent` table, `agents.proto` and the
REST body get the same fields. An omitted `context_policy` on create or on a full-replace update
means the defaults.

| Field | Values | Default | PR |
|---|---|---|---|
| `prompt_cache` | `off`, `5m`, `1h` | `5m` | A |
| `overhead_budget_tokens` | 1 to 200000 | 16000 | A |
| `compaction` | `summarize`, `rotate` | `summarize` | B |
| `compact_at_tokens` | empty, or 1024 to the model context window | empty: 60% of the model context window | B |
| `verbatim_runs` | 0 to 10 | 2 | B |

- Each PR adds its own columns in its own migration (`m0007`, `m0008`). The columns are `NOT NULL`
  with the defaults above, except `compact_at_tokens`, which is nullable.
- `[[models]]` config gets a required `context_window_tokens` (greater than `max_output_tokens`)
  in PR B. The service is pre-release, so a new required key is acceptable.
- `AgentAdmin` validates the ranges. A `compact_at_tokens` above the model's context window gives
  `Invalid(compact_at_tokens)`.

## 10. PR A — Prompt caching

- **Breakpoints.** For `5m` and `1h`, the host sets `CacheHint { breakpoints: system +
  last_message, ttl }` on every model request of the run.
  - The `system` breakpoint covers the tools and the agent instructions, because Anthropic puts
    tools before system in the prefix. All threads of one agent share this prefix.
  - The `last_message` breakpoint makes the cache roll forward. The next model call in the run,
    and the next run on the thread, read the earlier history from the cache.
  - `off` sets no hint and the instance strategy stays `None`. So no `cache_control` is sent.
- **Prefix order.** The order stays as it is: instructions (system), tools, thread history, then
  one user message with the memory block and the events. This matches the issue's order and
  ADR (n).
- **The memory block stays in the stored history.** This is a change from the proposal in the
  conversation. If the host removed the memory block from the stored user message, the next run's
  prefix would differ from the cached prefix at that message. Then the full tail of the previous
  run (its user message, its tool turns and its replies) would be written to the cache again on
  every run. Compaction already limits how many copies of the memory block the history can hold.
  So the host keeps the stored message as it was sent.

## 11. PR A — Overhead budget

- The fixed overhead of a run is the estimated token count of: the agent instructions, the
  serialized tool definitions, and the run-start memory block. The host uses Helikon's
  `HeuristicTokenCounter` (characters / 4). It does not make an extra count call.
- The host records the value in a histogram for each run (§12).
- When the value is above `overhead_budget_tokens`, the host logs one `WARN` with the agent id and
  the three parts, and increments a counter. The run continues.

## 12. PR A — Metrics and usage columns

- **Run row.** The `run` table gets `cache_creation_input_tokens` (migration `m0007`). `RunUsage`
  gets the same field. `cached_input_tokens` stays the cache-read count.
- **Agent host metrics** (names are the builder's, in the existing `agent_host_` style):
  - a counter of input tokens with a `kind` label: `uncached`, `cache_read`, `cache_write`
  - a counter of output tokens
  - a histogram of fixed overhead tokens per run
  - a counter of runs over the overhead budget
  - In PR B, a `phase` label (`run`, `flush`, `summary`) on the two token counters.
  - No agent id or org label: that would make the cardinality grow with the number of agents.
  - The cache-hit ratio is `cache_read / (uncached + cache_read + cache_write)`, as a PromQL
    expression or a recording rule.
- **Gateway.**
  - Chat completions: read `usage.prompt_tokens_details.cached_tokens`.
  - Responses: read `usage.input_tokens_details.cached_tokens`.
  - Anthropic: the cache-read and cache-write counts are already parsed.
  - A new counter of cache tokens with labels `route` and `kind` (`read`, `write`). The OpenAI
    routes report only `read`.
  - The charge and the budgets do not change (N2).

## 13. PR B — Compaction

### 13.1 Trigger

- After a run commits with a `Completed` or `Stopped` end, under the same lease, the host checks
  the trigger. Both ends store their session events. It does not check after a deferred or failed
  end.
- The host checks for an open deferred call (AG3) again inside the transaction that writes the
  `compacted` row or closes the thread. If one exists, it writes nothing.
- The context size is the total input of the run's last model call: `input + cache_read +
  cache_write` from H3.
- The host compacts when that size is at least the threshold: `compact_at_tokens`, or 60% of
  the model's `context_window_tokens`.
- **No useless compaction.** Before the flush turn, the host estimates the size after compaction:
  fixed overhead + the summary cap (`max_output_tokens`) + the kept tail (§13.3). If that is still
  at or above the threshold, the host does not compact. It counts the outcome `ineffective` and
  logs a `WARN`. So a thread whose overhead alone is near the threshold does not pay a flush and
  a summary after every run. `AgentAdmin` also rejects a `compact_at_tokens` that is not greater
  than `overhead_budget_tokens`.

### 13.2 Flush turn

- The host runs the agent once more on the same session. The input is the full snapshot after the
  run commit, then one new user-role message: a freshly loaded run-start memory block (so the agent
  sees its memory as it is after the run commit), then the host message. The flush turn uses the
  run's `CacheHint`, so it reads the history that the run just cached. The message says that it comes from the host, that the older context will be removed,
  and that the agent must write to memory anything that it must keep. Its exact text is a
  constant in the host.
- Only the `memory` tool is available. The flush turn has its own small `max_turns` (5) and the
  run timeout. Lease loss or shutdown cancels it.
- The memory changes of the flush turn commit in their own transaction, with the same rules as a
  run commit. The session events of the flush turn are not stored: they would only enlarge the
  history that is about to be compacted.

### 13.3 `summarize`

- **What is kept.** The events of the last `verbatim_runs` runs (grouped by the `run_id` of
  `session_event`) stay as they are. The summary covers everything before them, an earlier
  summary included. A `Stopped` run counts as a run. Only committed runs have rows, and the rows of
  one run are contiguous in `sequence`, because one lease writes them in one commit.
- **The cut is always at a run boundary.** It must also never separate a tool call from its
  result. A deferred call can have its call in one run and its result in a later run. If the cut
  would separate them, the host moves the cut back to before the run that holds the call. A test
  covers this case. Otherwise the request would hold an orphan `tool_result`, which Anthropic
  rejects.
- **Tail too large.** If the estimated size of the kept tail is above 50% of the threshold, the
  host keeps one run fewer, down to zero. Otherwise compaction could not reduce the context, and
  it would run again after every run.
- **The summary call.** A separate model call on the agent's model, which lease loss or shutdown
  can cancel. A host-owned constant is the system prompt. The events to summarize go as
  user-role content. The output cap is the model's `max_output_tokens`.
- **The `Compacted` row.** The host writes one `session_event` row with `kind = 'compacted'` and
  the summary in its payload. A new nullable column `covers_through_sequence` (migration `m0008`)
  holds the last sequence that the summary replaces.
- **Projection.** `PgRunSession::snapshot()` takes the latest `compacted` row. It emits its
  summary as one user-role item, delimited with a per-run nonce and a header that says it is a
  summary of earlier runs and is data, not instructions. Then it projects every non-compacted row
  with a sequence above `covers_through_sequence`. This replaces Helikon's system-role projection
  of `Compacted` (SMA-790 §6.6).
- **Read path.** `read_session` reads the latest `compacted` row and the rows after its
  `covers_through_sequence`, not the whole thread. Otherwise the database read would still grow
  with the thread.

### 13.4 `rotate`

- After the flush turn, the host closes the thread in its own transaction, under the lease, with
  the same `UPDATE thread SET closed = true` that the `ContextLengthExceeded` stop-gap uses. The
  host does not create the successor. The next claim starts a fresh thread, and that thread's
  first commit sets `successor_id` on the old thread (`SUCCESSOR_SQL`, `run_commit/commit.rs`).
  Inbox events that arrive between the run commit and the close go to that next claim. Only memory
  carries over.

### 13.5 Failure

- If the flush turn fails, the host skips compaction this time and logs it. The next run checks
  the trigger again.
- If the summary call fails, the host writes no `compacted` row. The flush memory changes stay
  committed. This is safe, because a memory write does not depend on the summary.
- If the flush turn or the summary call ends with `ContextLengthExceeded`, the host closes the
  thread, as `rotate` does, but without the flush. The summary input is not chunked: a history
  that is too large for one summary call closes the thread. This can only occur after earlier
  compactions failed, because the threshold leaves 40% of the window by default.
- If a normal run ends with `ContextLengthExceeded`, the current stop-gap stays: the host closes
  the thread.
- Lease loss at any step: the host stops and commits nothing more. The next claim sees a thread
  that is still over the threshold and tries again after its run.
- A counter of compactions with labels `policy` and `outcome` (`done`, `failed`,
  `context_exceeded`, `ineffective`).
- **Where flush and summary tokens go.** Only into the token metrics, with `phase` `flush` or
  `summary`. The `run` row keeps the usage of the run itself. No schema change is needed for them.

## 14. PR B — Soak test

- **A new fake model** in the test support code. It records each `ModelRequest`. It simulates the
  Anthropic cache: it stores the prefix at each breakpoint with its TTL, and it reports `Usage`
  with uncached, cache-read and cache-write tokens from the overlap with the stored prefixes.
  Token counts use the same characters / 4 rule. It answers from a script: normal replies, memory
  tool calls, and summary text when the request is a summary call.
- **The test** (a `*_pg` binary): one agent, one thread, 100 runs. Each run adds an event of
  about the same size. The threshold is low, so compaction occurs several times.
  - The cost of a call is `uncached × 1 + cache_write × 1.25 + cache_read × 0.1 + output × 5`.
    The cost of a run is the sum over its model calls, flush and summary calls included. The test
    reads these from the fake model's request log, not from the `run` table.
  - **Flat.** After 10 warm-up runs, the mean cost of runs 91 to 100 is at most 1.2 times the
    mean cost of runs 11 to 20. No single run after the warm-up costs more than 3 times that
    first mean.
  - **Fact.** In run 5 the event holds a fact. In the first flush turn the fake model writes the
    fact to `/notes/index.md`. After the first compaction, the test asserts two things: the
    fact is in the memory block of the next run's request, and the run-5 event text is no longer
    in that request's history.
  - A second, short test runs the same with `rotate`.

## 15. Decided by Sven

- Helikon changes and new Helikon releases are in scope.
- The Anthropic cache TTL is configurable, because the right value depends on the scenario.
- Approach 1: a per-request cache hint in Helikon.
- `summarize` keeps the last two runs word for word, and the count is configurable.

## 16. Calls made by the coordinator (check these)

- The work is split into three PRs (§7). Sven did not object to the two-project split.
- The cache setting is per agent (`prompt_cache` in `ContextPolicy`), with `5m` as the default.
- Two breakpoints: `system` and `last_message`.
- The memory block stays in the stored history (§10). This reverses the proposal from the
  conversation, for the reason given there.
- The overhead is an estimate (characters / 4), not a count call. The default budget is 16000
  tokens.
- The trigger uses the last model call's total input. The default threshold is 60% of the context
  window. `context_window_tokens` becomes a required `[[models]]` key.
- The flush turn has only the `memory` tool, at most 5 model calls, and its session events are
  not stored.
- The tail shrinks when it is above 50% of the threshold.
- No compaction when the estimated size after it is still over the threshold (outcome
  `ineffective`). `compact_at_tokens` must be greater than `overhead_budget_tokens`.
- The trigger also runs after a `Stopped` end. The AG3 check repeats inside the write transaction.
- The flush turn sees the full snapshot plus a freshly loaded memory block, and it uses the run's
  cache hint.
- The summary cut is at a run boundary and never separates a tool call from its result.
- `rotate` only closes the thread. The next claim's first commit links the successor, as today.
- The summary input is not chunked. Too large means the thread closes.
- Flush and summary tokens go only into metrics.
- The summary row uses a new `covers_through_sequence` column, and `read_session` reads from the
  latest summary onward.
- Metrics have no agent or org label.
- The soak-test cost weights are fixed ratios close to Anthropic's prices. They are a test
  measure, not a price.

## 17. Left to the builder

- The exact Helikon type and builder shapes, if they follow H1 to H4.
- The metric names, the proto field numbers and the REST field names, in the existing styles.
- The exact text of the flush message, the summary system prompt and the summary delimiter.
- How the flush turn and the summary call reuse the runner code.
- The soak test's event size and threshold values, if compaction occurs at least three times.

## 18. Residual risks

- **R1** All tenants share one operator Anthropic key, so a cache read can in theory reveal that
  another tenant sent the same prefix. SMA-750 §3 accepted this. Per-agent caching does not make
  it worse, because the cached prefix starts with the agent's own instructions.
- **R2** A prefix below the per-model minimum gets no cache. Agents with short instructions and
  few tools get no gain from the `system` breakpoint.
- **R3** The characters / 4 estimate can be wrong by a large factor for some text. It only drives
  a warning and the tail shrink, not a hard limit.
- **R4** A `1h` cache write costs about 2 times the base input price. A thread whose runs are
  further apart than one hour pays the write and never reads it.
- **R5** Each compaction changes the prefix, so the next run writes the cache again.
