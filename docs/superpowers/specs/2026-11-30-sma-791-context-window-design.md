# SMA-791 — Context window management: lean overhead, prompt caching, compaction with flush-to-memory

- Linear: SMA-791 (project Paigasus Agent Host). Blocked by SMA-790 and SMA-851, both Done.
- Related: SMA-750 (gateway `/v1/messages`), SMA-785 ADR (f) and (n), SMA-789 (memory store),
  SMA-790 (worker run loop), SMA-852 (agent registry).
- Repositories: `paigasus-helikon` (one PR and a release) and `paigasus-core` (two PRs).
- Path aliases: `HOST` = `rs/crates/services/paigasus-agent-host`, `CORE` =
  `rs/crates/libs/paigasus-agent-host-core`, `HLK` = `paigasus-helikon/crates`.

## 1. Intent

A long-lived agent runs many times on one thread. Each run sends the agent instructions, the tool
definitions, the thread history and one new user message (the run-start memory block and the
events) to the model. Today nothing caches that prefix, nothing measures it, and nothing limits
the history. So the cost of each run grows with the thread. A thread that gets too long ends with
`ContextLengthExceeded`, and the host closes it.

The goal is that the per-run cost of a long-lived agent stays flat. The fixed overhead must stay
small and cached. The history must have an upper limit. A fact that the agent learned must
survive when the host removes old history.

## 2. Goals

- **G1 Prompt caching.** The host sets Anthropic cache breakpoints on every model request, so that
  the tools, the instructions and the stored history are read from the cache. Each agent selects
  the cache setting: off, 5 minutes or 1 hour.
- **G2 Overhead budget.** The host measures the fixed tokens of each run (instructions, tools,
  run-start memory). It warns when a run is over the agent's budget. The run continues.
- **G3 Metrics.** The host records uncached input, cache-read, cache-write and output tokens, and
  the fixed overhead per run. The cache-hit ratio follows from these. The gateway also reads the
  cached tokens of its OpenAI routes.
- **G4 Compaction.** When a thread is near its threshold after a run, the host compacts it. Each
  agent selects `summarize`, `rotate` or `off`. `summarize` keeps the last N runs word for word
  (default 2, configurable).
- **G5 Flush to memory.** Before it compacts or rotates, the host gives the agent one turn to
  write to memory what must persist.
- **G6 Proof.** A soak test of 100 runs shows a flat per-run cost and a working cache. The same
  test shows that a fact which the agent wrote in the flush turn is in the loaded memory after
  compaction. Negative controls show that the test fails when compaction or the cache is broken.

## 3. Non-goals

- **N1** An OpenAI model provider in the agent host. SMA-851 added Anthropic only. OpenAI caching
  is automatic on the vendor side. This issue only adds the gateway's OpenAI cache metrics.
- **N2** Cost-weighted gateway budgets or cache-aware pricing (SMA-750 M4).
- **N3** Deletion or retention of old `session_event` rows. Compaction stops reading them. It
  does not delete them.
- **N4** Native Anthropic memory tool types (SMA-830) and native compaction features of a vendor.
- **N5** Dashboards beyond what the `repo:observability-drift` gate needs for the new names.
- **N6** A check before a run that predicts `ContextLengthExceeded`. The stop-gap stays.

## 4. Anti-goals

- **AG1** Untrusted content must never enter the system role (ADR (n)). The summary, the memory
  block and the summarized events stay user-role.
- **AG2** Compaction must not lose a committed memory write or a committed run. A failed
  compaction leaves the thread as it was.
- **AG3** Compaction must not run on a thread with an open deferred call (ADR (f)).
- **AG4** The gateway does not add `cache_control`. In observe mode it forwards the request bytes
  unchanged (SMA-750 R3). In enforce mode it rewrites the body (SMA-750 D9). Then a policy change
  makes one cache miss.
- **AG5** No Helikon `CompactingSession` (ADR (f), rejected at ADR :508).
- **AG6** The flush turn must not give an agent a tool that its definition does not hold.
- **AG7** Compaction must not repeat after every run. A failing or useless compaction must stop.

## 5. Constraints

- Helikon `ModelRequest`, `ModelSettings`, `CacheStrategy` and `ModelCapabilities` are
  `#[non_exhaustive]`. The host pins Helikon crates with `=` versions. Helikon is 0.x, so a
  breaking change is a minor version.
- Anthropic accepts at most 4 cache breakpoints. Below a per-model minimum (about 1024 tokens for
  Sonnet, 2048 for Opus) a breakpoint writes nothing. Anthropic puts `tools` before `system` in
  the cache prefix. A read needs an exact byte prefix that ends at a breakpoint of an earlier
  request. The lookback from a breakpoint is about 20 content blocks.
- For newer models, Anthropic rejects a request whose input plus `max_tokens` is above the
  context window.
- `prepare_rows` (`HOST/src/adapters/persistence/session_store.rs:21-47`) removes the run-start
  memory part before a user message is stored. A test pins this (`:117-123`). SMA-789 §6.10 and
  SMA-790 §6.4 decided it, so that a thread does not collect old copies of memory. **This design
  keeps that rule.**
- `session_event.payload` is `jsonb`. `jsonb` changes the key order of objects and the host
  replaces U+0000 with U+FFFD. So the stored bytes of a tool call can differ from the bytes that
  the model sent in the run.
- Compaction runs after the run commit, under the same lease (ADR (f)). The lease can be lost at
  any time. A fence locks the lease row with `lock_live_lease` and then checks the expiry in a new
  statement (`rs/CLAUDE.md`, "Postgres fences").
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
3. **The gateway adds `cache_control`.** Rejected: it puts agent policy in the gateway, and the
   gateway cannot know where the stored history ends.

A second, smaller choice: the user-role projection of the summary lives in the host's
`PgRunSession::snapshot()`, as SMA-790 §6.6 says. A Helikon option on `project()` would also
work, but the ADR (n) rule belongs to the host.

## 7. Delivery

| PR | Repository | Contents |
|---|---|---|
| H | `paigasus-helikon` | §8. Then a release-plz release. |
| A | `paigasus-core` | The Helikon bump, §9 (caching and budget fields), §10, §11, §12 |
| B | `paigasus-core` | §9 (compaction fields), §13, §14 |

PR A starts after the Helikon release is on crates.io. PR B starts after PR A merges, because the
compaction trigger reads the token counts that PR A adds. Between PR A and PR B, threads behave as
today: no compaction, and `ContextLengthExceeded` closes the thread.

## 8. PR H — Helikon

- **H0 First task: confirm the Anthropic rules.** Against the Anthropic docs and a recorded
  request, confirm:
  - A breakpoint on the last `system` block caches the tools too.
  - The `ttl: "1h"` form, and whether it needs an `anthropic-beta` header.
    (`HLK/paigasus-helikon-providers-anthropic/src/http.rs:30` sets beta headers per instance.)
  - The input plus `max_tokens` rule for the context window.
  - Whether a two-run sequence with tool calls and thinking blocks still reads the cache across
    runs.
  Record the results in the PR. One request uses one TTL for all its breakpoints, so there is no
  rule for mixed TTLs.
- **H1 Cache hint.** A new `ModelSettings.cache: Option<CacheHint>`.
  - `CacheHint` (`#[non_exhaustive]`, with a constructor) has `breakpoints: CacheBreakpoints` and
    `ttl: CacheTtl`.
  - `CacheBreakpoints` has `system: bool`, `last_message: bool` and `after_message:
    Option<usize>`. `after_message = Some(i)` puts a breakpoint on the last non-thinking block of
    message `i` of `ModelRequest.messages`. The host uses it to mark the end of the stored
    history.
  - `CacheTtl` is `FiveMinutes` (the default) or `OneHour`.
  - The Anthropic provider: when `cache` is `Some`, the hint replaces the instance
    `CacheStrategy` for that request. `OneHour` writes `{"type":"ephemeral","ttl":"1h"}`.
    `FiveMinutes` writes `{"type":"ephemeral"}`, as today. The existing rules stay: a thinking
    block never carries a breakpoint, and at most 4 breakpoints are set.
  - When `cache` is `None`, the instance `CacheStrategy` applies, as today. Existing callers see
    no change.
  - Other providers ignore the field.
- **H2 One meaning for `input_tokens`, and cache-write tokens.**
  - `TokenUsage` already says that cached tokens are "counted as `input_tokens`"
    (`HLK/paigasus-helikon-core/src/runner.rs:598-601`). The OpenAI provider does that. The
    Anthropic provider does not (`stream.rs:110-123`). PR H makes Anthropic follow the documented
    contract: `input_tokens` = Anthropic `input_tokens + cache_read_input_tokens +
    cache_creation_input_tokens`.
  - `ModelEvent::Usage` and `TokenUsage` get `cache_creation_input_tokens: Option<u32>`
    (`TokenUsage`: `u32`, summed across turns). The Anthropic stream maps the value that `sse.rs`
    already parses and drops.
  - This changes every provider crate and the evals crate that build `ModelEvent::Usage`. They are
    all in the Helikon workspace and change in the same PR.
- **H3 Last-call usage.** `RunResult` gets `last_call_usage: Option<TokenUsage>`: the usage of the
  last model call of the run. The host needs it for the compaction trigger (§13.1).
- **H4** `build_agent` already sets `ModelSettings` on each run (`HOST/src/adapters/helikon/mod.rs:36-42`).
  So no Helikon change is needed to pass the hint per run.
- **H5 Release.** Normal release-plz flow. The version numbers are release-plz's choice.
- Tests in Helikon: translator tests for each breakpoint set and both TTLs, the hint-over-strategy
  rule, the 4-breakpoint limit, `after_message` on a message that ends with a thinking block, and
  the usage mapping from an SSE fixture with cache-read and cache-write tokens.

## 9. The per-agent context policy

`AgentDefinition` gets a `context: ContextPolicy` field. `AgentFields`
(`CORE/src/registry.rs:23-28`), the `agent` table, `agents.proto` and the REST body get the same
fields.

| Field | Values | Default | PR |
|---|---|---|---|
| `prompt_cache` | `off`, `5m`, `1h` | `5m` | A |
| `overhead_budget_tokens` | 1 to 200000 | 16000 | A |
| `compaction` | `summarize`, `rotate`, `off` | `summarize` | B |
| `compact_at_tokens` | empty, or a value in the valid range below | empty | B |
| `verbatim_runs` | 0 to 10 | 2 | B |
| `summary_max_tokens` | 256 to the model's `max_output_tokens` | 4096 | B |

- **Partial updates.** In proto, each field is `optional` (enums have an `UNSPECIFIED` zero
  value). In REST, each field can be absent. On create, an absent field gets the default. On
  update, an absent field keeps its stored value. So an older client does not reset a tuned
  policy.
- Each PR adds its own columns in its own migration (`m0007`, `m0008`). The columns are `NOT NULL`
  with the defaults above, except `compact_at_tokens`, which is nullable.
- **Model window.** `[[models]]` config gets a required `context_window_tokens` (at least
  `max_output_tokens` + 2 and at most 2000000, so the input room is at least 2 and admits the smallest
  overhead budget, which is at least 1 and less than the room) in PR A, not in PR B. `RunCapabilities` gets
  `model_limits(model) -> Option<ModelLimits>`. `ModelLimits` holds `max_output_tokens` and
  `context_window_tokens`. Its `input_room()` is the window minus `max_output_tokens`. A model
  without limits (a test model, `HOST/src/adapters/helikon/model_registry.rs:53-57`) never
  compacts.
- **Input room.** `room = context_window_tokens − max_output_tokens`. This is the largest input
  that Anthropic accepts (H0 confirms).
- **Threshold.** The effective threshold is `compact_at_tokens`, or `0.6 × room` when it is
  empty.
- **Validation** in `AgentAdmin`, on the effective threshold:
  `overhead_budget_tokens + summary_max_tokens < threshold ≤ room`. A failure gives
  `InvalidField("compact_at_tokens")` (`HOST/src/application/agents/mod.rs:173`).
- **At run time,** the host clamps the threshold to `room` when the model or its window changed
  after the agent was saved, and logs a `WARN`.

## 10. PR A — Prompt caching

- **The request order stays:** tools, instructions (system), the stored history, then one new
  user message with the run-start memory block and the events. This matches the issue's order and
  ADR (n). The stored history holds no memory block (§5).
- **Three breakpoints** for `5m` and `1h`, with the agent's TTL, on every model request of the
  run:
  - `system`: covers the tools and the instructions. All threads of one agent share this prefix.
  - `after_message` = the last message of the stored history: the next run sends the same stored
    history, so it reads this entry. This breakpoint is necessary because the stored user message
    has no memory block, but the message that the model saw in the run did. So no other cache
    entry ends at the stored history.
  - `last_message`: makes the cache roll forward inside the run, from one model call to the next.
    It also keeps the 20-block lookback short on a run with many tool calls.
  - `off` sets no hint. The instance strategy stays `None`, so no `cache_control` is sent.
- **What a run pays.** The tools, the instructions and the stored history are cache reads. The
  previous run's tail (stored form) and the new user message are a cache write. The model calls
  inside the run read the earlier calls of the same run.
- **Byte stability.** The bytes of the stored history must be identical on every run. Each run
  reads the history from `jsonb`, so the key order is the same each time. A test proves it: two
  reads and two request builds from the same stored rows give byte-identical bodies, with tool
  arguments whose keys are not in alphabetical order.
- **Cache-hint location.** `build_agent` sets `settings.cache`. The `after_message` index comes
  from the history length of the session snapshot.

## 11. PR A — Overhead budget

- The fixed overhead of a run is the estimated token count of: the agent instructions, the
  serialized tool definitions, and the run-start memory block. The host uses Helikon's
  `HeuristicTokenCounter` (characters / 4). It does not make an extra count call.
- The host records the value in a histogram for each run (§12).
- When the value is above `overhead_budget_tokens`, the host logs a `WARN` with the agent id and
  the three parts, at most once per agent per 10 minutes, and increments a counter on every
  breach. The run continues.

## 12. PR A — Metrics and usage columns

- **Run row.** The `run` table gets `cache_creation_input_tokens` (migration `m0007`). `RunUsage`
  gets the same field. `cached_input_tokens` stays the cache-read count. `input_tokens` now
  follows H2 (cached tokens included).
- **Agent host metrics.** The names are the builder's, in the existing `agent_host_` style:
  - a counter of input tokens with labels `kind` (`uncached`, `cache_read`, `cache_write`) and
    `phase` (`run` in PR A; `flush` and `summary` added in PR B). `uncached = input −
    cache_read − cache_write`.
  - a counter of output tokens with the label `phase`
  - a histogram of fixed overhead tokens per run
  - a counter of runs over the overhead budget
  - Every label combination starts at zero (first-sample rule).
  - No agent id or org label: that would make the cardinality grow with the number of agents.
  - The cache-hit ratio is `cache_read / (uncached + cache_read + cache_write)`, as a PromQL
    expression or a recording rule. A failed run reports no usage, so the ratio counts only runs
    that ended with usage.
- **Gateway.**
  - Chat completions: read `usage.prompt_tokens_details.cached_tokens`.
  - Responses: read `usage.input_tokens_details.cached_tokens`.
  - Anthropic: the cache-read and cache-write counts are already parsed.
  - A new counter of cache tokens with the labels `route` and `kind` (`read`, `write`). The
    OpenAI routes report only `read`.
  - The charge and the budgets do not change (N2).

## 13. PR B — Compaction

### 13.1 Structure

- **A pure core module** (`CORE/src/compaction/`). It works over `SessionRow` values and plain
  numbers: the trigger, the run grouping, the tool-pair cut, the tail shrink, the size estimates
  and the guard (§13.6). It has unit and property tests. It has no I/O.
- **Ports.** `RunWorker` calls the module and these ports:
  - `AgentRunner::flush` — runs the flush turn (§13.3).
  - `Summarizer::summarize` — runs the summary call (§13.4).
  - A session reader for the rows from the latest summary onward.
  - `RunCommitter::commit_flush`, `commit_compaction` and `close_thread`.
- **`RunOutput`** gets `last_call_usage` (from H3).
- **Every new write** opens its own transaction and runs `lock_live_lease`. It checks the token of
  the current claim (each claim rotates it), checks `thread.open_deferral` (AG3), and ends with
  `commit_or_poison`. `LeaseLost` and `OutcomeUnknown` stop the compaction and drop the keeper, as
  the run commit does.
- **Timing.** The flush turn and the summary call each have the run timeout. Compaction time is
  not in `agent_host_run_duration_seconds`.

### 13.2 Trigger

- After a run commits with a `Completed` or `Stopped` end, the host checks the trigger. Both ends
  store their session events. It does not check after a deferred or failed end, or when
  `compaction = off`.
- The context size is the `input_tokens` of the run's last model call (H2: cached tokens
  included).
- The host compacts when that size is at or above the threshold (§9), and the guard (§13.6)
  allows it.
- **No useless compaction.** For `summarize`, the host estimates the size after compaction:
  fixed overhead + `summary_max_tokens` + the kept tail (§13.4). If that is at or above the
  threshold, or nothing is left to summarize, the host does not compact. It counts the outcome
  `ineffective` and logs a `WARN`. This check does not apply to `rotate`.

### 13.3 Flush turn

- **An agent without the `memory` tool** gets no flush turn. The host counts this with the outcome
  label of §13.7 and goes on with the summary or the rotate.
- **Input.** A new session over the stored history (`fresh = false`, also on the thread's first
  run). Then one new user-role message: a freshly loaded run-start memory block (the memory as it
  is after the run commit), then the host message. The host message says that it comes from the
  host, that the older context will be removed, and that the agent must write to memory anything
  that it must keep. Its exact text is a constant in the host.
- **Tools.** The flush turn sends the run's exact tool definitions, so the cache prefix matches.
  A call to any tool other than `memory` is refused when it runs, with a tool error text. So the
  flush cannot act (AG6).
- **Cache.** The flush turn uses the run's cache hint. It reads the stored history from the
  entry that the run wrote.
- **Limits.** At most 5 model calls, and the run timeout. Lease loss or shutdown cancels it.
- **Commit.** `commit_flush` writes the memory changes with the same conflict rules as a run
  commit. It stores no session events of the flush turn. `MemoryRejected` stops the compaction
  with the outcome `failed`. The summary call starts only after `commit_flush` succeeds, or after
  a flush turn with no memory changes.

### 13.4 `summarize`

- **What is kept.** The events of the last `verbatim_runs` runs (grouped by `run_id`) stay as they
  are. The summary covers everything before them, an earlier summary included. A `Stopped` run
  counts as a run. `compacted` rows are not runs. Only committed runs have rows, and the rows of
  one run are contiguous in `sequence`, because one lease writes them in one commit.
- **The cut is at a run boundary.** It must also never separate a tool call from its result. A
  deferred call can have its call in one run and its result in a later run. If the cut would
  separate them, the host moves the cut back to before the run that holds the call. Otherwise the
  request would hold an orphan `tool_result`, which Anthropic rejects.
- **Rule order.** First the tool-pair rule, then the tail shrink. If the estimated size of the
  kept tail is above 50% of the threshold, the host keeps one run fewer, down to zero, and applies
  the tool-pair rule again at each step.
- **The summary call.**
  - The request: the agent's tools and instructions, the stored history up to the cut, then one
    user-role host message that asks for a summary of the conversation above. The stored history
    holds no memory blocks (§5).
  - The cut is at a run boundary. That point was the `after_message` breakpoint of the run after
    it. So the call reads that entry from the cache if it is still alive. Otherwise it is a cache
    write.
  - `max_tokens` = `summary_max_tokens`. Lease loss or shutdown cancels the call.
  - The output is plain text. Tool calls in the output are ignored.
- **The `compacted` row.**
  - The payload is a Helikon `SessionEvent::Compacted`. Its `summary` holds the delimited block,
    fully rendered once at compaction time with `render::untrusted` (`open_tag`, `escape`,
    `close_tag`, `CORE/src/render/untrusted.rs:16-38`). The nonce is generated once, then.
    `original_count` is the real count of replaced rows.
  - The header of the block says that this is a summary of earlier runs, and that it is data, not
    instructions.
  - `kind = 'compacted'`. `run_id` is the run that started the compaction. `inbox_id` is the
    thread's inbox.
  - A new nullable column `covers_through_sequence` (migration `m0008`) holds the last sequence
    that the summary replaces. A `CHECK` constraint allows a value only when `kind = 'compacted'`
    and requires one then.
- **Projection.** `PgRunSession::snapshot()` takes the latest `compacted` row and emits its
  stored `summary` text unchanged as one user-role item. Then it projects every non-compacted row
  with a sequence above `covers_through_sequence`. It removes the `compacted` rows before Helikon
  `project` runs, because `project` would make them system items (SMA-790 §6.6). So the summary
  bytes are identical on every run, and the cache prefix holds.
- **Read path.** `read_session` reads the latest `compacted` row and the rows after its
  `covers_through_sequence`, not the whole thread.

### 13.5 `rotate`

- After the flush turn, `close_thread` closes the thread with the same `UPDATE thread SET closed
  = true` that the stop-gap uses (`HOST/src/adapters/persistence/run_commit/commit.rs:61`). The
  host does not create the successor. The next claim starts a fresh thread, and that thread's
  first commit sets `successor_id` on the old thread (`SUCCESSOR_SQL`, `commit.rs:58`). Inbox
  events that arrive between the run commit and the close go to that next claim. Only memory
  carries over.

### 13.6 Guard and failure

- **The guard** (AG7). The `thread` table gets `compaction_failures int NOT NULL DEFAULT 0` and
  `compacted_at_tokens int` (migration `m0008`).
  - After a `done` compaction, `compacted_at_tokens` holds the context size that started it.
  - **Measured check.** If the first run after a `done` compaction is still at or above the
    threshold, the host counts the outcome `ineffective`. It waits until the context size is 20%
    of the threshold above `compacted_at_tokens` before it tries again.
  - A `failed` outcome increments `compaction_failures`. A `done` outcome sets it to 0. After 3
    failures in a row, the host rotates the thread (the flush is tried once more first).
- **Flush turn fails** (a model error, `Refused`, the turn limit): outcome `failed`, no summary,
  no rotate.
- **Summary call fails:** outcome `failed`. No `compacted` row. The flush memory changes stay
  committed, because a memory write does not depend on the summary.
- **`ContextLengthExceeded` in the flush or the summary:** the host closes the thread without a
  further flush. The summary input is not chunked.
- **`ContextLengthExceeded` in a normal run:** the current stop-gap stays, and the host closes the
  thread with no flush. One run can add more than the space above the threshold. For example, a
  run can have up to 20 events and tool results of up to 16000 characters each.
- **Lease loss** at any step: the host stops and commits nothing more. The next claim sees a
  thread that is still over the threshold, and the trigger runs again after its run.

### 13.7 Metrics

- A counter of compactions with the labels `policy` and `outcome` (`done`, `failed`,
  `ineffective`, `context_exceeded`, `no_memory_tool`). All combinations start at zero.
- Flush and summary tokens go only into the token counters, with `phase` `flush` or `summary`.
  The `run` row keeps the usage of the run itself.

## 14. PR B — Soak test

### 14.1 The cache simulator

- A local HTTP server in the test support code, behind the real `AnthropicModel`, in the style of
  the tests at `HOST/src/adapters/helikon/gateway_model.rs:453-468`. So the test covers the real
  translator and the real breakpoint placement.
- It simulates the Anthropic cache:
  - At each `cache_control` block it hashes the canonical body prefix up to that block and
    stores the hash with its TTL (simulated time). Prefixes below the minimum size are not stored.
  - A read is an exact match of a stored prefix hash at a breakpoint of the new request, within a
    20-block lookback.
  - It answers with SSE and `usage` that holds `input_tokens`, `cache_read_input_tokens` and
    `cache_creation_input_tokens`. Token counts use characters / 4.
- It records every request body. It answers from a script: normal replies, memory tool calls, and
  summary text.

### 14.2 The main test (a `*_pg` binary)

- One agent, one thread: every event carries the same thread id
  (`HOST/src/adapters/persistence/lease_store/claim.rs:263-279` starts a fresh thread without it).
  100 runs, each run adds an event of about the same size, and the simulated time between runs is
  below the TTL. The threshold is set so that a compaction cycle is 5 to 10 runs long.
- **Cost.** The cost of a call is `uncached × 1 + cache_write × 1.25 + cache_read × 0.1 + output
  × 5`. The cost of a run is the sum over its calls, flush and summary calls included. The test
  reads these from the simulator's records, not from the `run` table. The ratios are a test
  measure, close to Anthropic's prices. They are not a price. The test also checks the raw token
  sum (the gateway's charge, which counts cache tokens at full weight).
- **Flat.** The test splits the runs into whole compaction cycles. The amortized cost per run of
  the last complete cycle is at most 1.2 times that of the first complete cycle after run 10. The
  peak cost of a normal (non-compaction) run does not grow from cycle to cycle by more than 10%.
  The same two checks hold for the raw token sum.
- **Cache works.** In normal runs after run 10, `cache_read / input` is at least 0.7. The total
  cost is at most 0.5 times the total cost of the same test with `prompt_cache = off`.
- **Summary bytes are stable.** Two `snapshot()` calls with different run nonces give
  byte-identical summary items (also a unit test).
- **Fact.**
  - The event of run 5 holds a fact. The first compaction occurs after run `5 + verbatim_runs`.
  - The simulator writes the fact to `/notes/index.md` in the flush turn only when the flush
    request contains the run-5 text.
  - The scripted summary does not contain the fact.
  - The test asserts this order: flush turn, memory commit, summary call, `compacted` row.
  - After the compaction, the next run's request has the fact in its memory block, and its
    history no longer holds the run-5 event text.

### 14.3 Other tests

- `rotate`: the same fact check, and the next run starts a fresh thread with a successor link.
- **Negative controls** that must fail the main checks:
  - `compaction = off`: the flat check fails.
  - A per-run nonce on the summary (a test-only switch): the cache check fails.
- The guard: a summary that always fails rotates after 3 failures. A compaction that does not
  reduce the context waits for the 20% margin.
- The tool-pair cut: a deferred call whose call and result are in different runs is never split.

## 15. Decided by Sven

- Helikon changes and new Helikon releases are in scope.
- The Anthropic cache TTL is configurable, because the right value depends on the scenario.
- Approach 1: a per-request cache hint in Helikon.
- `summarize` keeps the last two runs word for word, and the count is configurable.

## 16. Calls made by the coordinator (check these)

- The work is split into three PRs (§7).
- The cache setting is per agent (`prompt_cache`), with `5m` as the default.
- **The memory block stays out of the stored history (§5, §10).** An earlier version of this
  design reversed this. That was wrong, because the code and two accepted specs already keep
  memory out. Instead, a third breakpoint at the end of the stored history (`after_message`)
  gives the cache benefit. Each run then writes the previous run's tail again. That costs more
  than a full read, but it keeps old memory copies out of the context and out of Postgres.
- H2 makes Anthropic follow Helikon's documented `input_tokens` meaning (cached tokens included).
- The overhead is an estimate (characters / 4), not a count call. The default budget is 16000
  tokens.
- The trigger uses the last model call's input. The default threshold is 60% of the input room
  (window − `max_output_tokens`). `context_window_tokens` becomes a required `[[models]]` key in PR A. The port method is
  `RunCapabilities::model_limits(model) -> Option<ModelLimits>`.
- `summary_max_tokens` (default 4096) is separate from the model's `max_output_tokens`.
- `compaction = off` exists, as a kill switch and for the negative control.
- An update with an absent policy field keeps the stored value.
- The flush turn sends the run's exact tools and refuses every call except `memory`. An agent
  without `memory` gets no flush. Its session events are not stored.
- The summary call uses the agent's tools, instructions and stored history as its prefix.
- The summary block is rendered once at compaction time, and its bytes are stored.
- The guard: a 20% margin after an ineffective compaction, and a rotate after 3 failures.
- Metrics have no agent or org label.
- The soak test measures whole compaction cycles and checks the cache and the raw token sum too.

## 17. Left to the builder

- The exact Helikon type and constructor shapes, if they follow H1 to H3.
- The metric names, the proto field numbers and the REST field names, in the existing styles.
- The exact text of the flush message, the summary request and the summary header.
- How the flush turn and the summary call reuse the runner code.
- The soak test's event size and threshold values, within the cycle length of §14.2.

## 18. Residual risks

- **R1** All tenants share one operator Anthropic key, so a cache read can in theory reveal that
  another tenant sent the same prefix. SMA-750 §3 accepted this. The cached prefix starts with the
  agent's tools, then its instructions. Two agents with the same tools and instructions share an
  entry.
- **R2** A prefix below the per-model minimum gets no cache. Agents with short instructions and
  few tools get no gain from the `system` breakpoint.
- **R3** The characters / 4 estimate can be wrong by a large factor for some text. It drives the
  warning, the tail shrink and the `ineffective` estimate. The measured check of §13.6 limits the
  effect of a wrong estimate.
- **R4** A cache write costs 1.25 times (`5m`) or about 2 times (`1h`) the base input price. When
  the runs of a thread are further apart than the TTL, the host pays the write and never reads
  it. Then `prompt_cache = off` is cheaper for that agent.
- **R5** Each compaction changes the prefix after the summary, so the next run writes the cache
  again.
- **R6** One run that adds more than the space above the threshold still ends in
  `ContextLengthExceeded`, and the thread closes without a flush (N6).

## 19. Challenge changelog (Stage 2, 2026-11-30)

The verdict of the spec-challenger was NEEDS REWORK: 2 BLOCKER, 12 MAJOR, 12 MINOR, 5 QUESTION.

**Folded in:**

- BLOCKER: a per-run nonce on the summary broke the history cache. The block is now rendered once and stored (§13.4).
- BLOCKER: the soak test could not fail on a broken cache. It now measures whole cycles, checks the cache ratio against `prompt_cache = off`, and has negative controls (§14).
- MAJOR: the simulator now runs behind the real `AnthropicModel` and models exact-prefix reads (§14.1).
- MAJOR: the fact test is now conditional on the flush input, with a fixed order and one thread id (§14.2).
- MAJOR: the memory reversal was wrong. The existing filter stays, and a third breakpoint was added (§5, §10, §16).
- MAJOR: the flush turn sends the run's exact tools and refuses non-memory calls. An agent without `memory` gets no flush (§13.3).
- MAJOR: the window math now uses the input room and a separate `summary_max_tokens` (§9).
- MAJOR: the new writes are named port methods with lease fences (§13.1, §13.3).
- MAJOR: a guard stops repeated compaction (§13.6).
- MAJOR: the summary call now uses the agent's cached prefix (§13.4).
- MAJOR: byte stability through `jsonb` is stated and tested (§10).
- MAJOR: one meaning for `input_tokens` (H2).
- MAJOR: a pure core module and named ports (§13.1).
- MAJOR: the `compacted` row contract is defined (§13.4).
- MINOR, all folded in: H4, the release scope (H2), the lookback (a third breakpoint), R4, the false claim in §13.5 (now R6), the flush session, the timeouts, the rule order, partial updates, effective-threshold validation, the metrics rules, `compaction = off`, AG4 and R1, and the gap between the PRs.
- QUESTIONS answered: the soak test checks both the weighted cost and the raw token sum. The beta header and thinking blocks go to H0. Deleted memory files no longer stay in history, because the filter stays.

**Not acted on:**

- A flush before the stop-gap close of a normal run's `ContextLengthExceeded`: the flush request would be over the window too (R6, N6).
- A new `ModelEvent` variant instead of a new field: all users of the variant are in the Helikon workspace and change in the same PR, so a field is the clearer contract.

**Sweep changes:**

- A32: the window bound now matches config.rs.
