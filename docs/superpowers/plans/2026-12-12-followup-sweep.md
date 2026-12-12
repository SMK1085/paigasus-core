<!-- moon-diagnosis:ok -->
# Follow-up sweep of 2026-12-12: plan

> **For agentic workers:** use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax.

**Goal:** fix the collected follow-ups of SMA-729, SMA-798, SMA-911, SMA-919 and SMA-756 in one sweep PR. Sven approved items A1 to A5. The triage table at the end gives a class to every other candidate.

**Specs:**
- `docs/superpowers/specs/2026-12-10-sma-756-mcp-gateway-design.md`
- `docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md` (§ 7.3 and § 9)

**Branch:** `feature/followup-sweep-2026-12-12`, from main `9266bf97`. Line numbers are from that commit. A task can move the lines of a later task.

## Global constraints

- Paths are relative to the repo root. GW = `rs/crates/services/paigasus-gateway`. HOST = `rs/crates/services/paigasus-agent-host`. TEL = `rs/crates/libs/paigasus-telemetry`.
- Start each shell with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Every source file opens with the SPDX header (`// SPDX-License-Identifier: Apache-2.0`, `#` for YAML). This sweep makes no new source file.
- `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` must pass. Warnings are errors, so do not stage dead code for a later task.
- Do the tasks one after another. One implementer writes at a time.
- Run the full test suite of each crate that you change, not only the filter of the task.
- Commits are conventional commits with a scope. The header has at most 100 characters. Body lines have at most 100 characters. No body line starts with `#NNN` or with `word:` (except the trailer).
- Put no `SMA-NNN` key in a commit subject. Put no SMA-756 key in the branch name or the PR title.
- The last line of each commit is the `Co-Authored-By:` trailer of the model that writes the commit, for example `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. Use your real model name.
- Commits are signed through 1Password. On a signing failure ("failed to fill whole buffer"), stop and report. Do not commit unsigned.
- Never use `--amend`, `--no-verify`, a force-push, a bare `git stash` or `git checkout --`.
- A mutation must compile. Make it by an edit, and remove it by the reverse edit. Report the failing assertion, not only "failed".
- The value of `paigasus-upstream-authorization` never appears in a log, a metric, an event or a `Debug` output.
- Do not install host software. Write prose and comments in ASD-STE100 Simplified Technical English.
- The code blocks below were not compiled. Correct an import or a type name if the compiler asks. Do not change the design without a report.

## Tasks

| # | Task | Items | Model |
|---|---|---|---|
| 1 | Alert on unscoped requests, and the runbook sentence | A1, A3 | sonnet |
| 2 | Langfuse ids on every span of a run | A2 | opus |
| 3 | One timer for an IAM call of the agent host | A4 | sonnet |
| 4 | The observed result waits for the settle task | A5 | sonnet |
| 5 | One bounded, detached close for MCP sessions | C1, C2 | sonnet |
| 6 | MCP rate limit before the label, and the key scope test | C3, C4, C5 | sonnet |
| 7 | Two CI flakes of the consoles | C6, C7 | sonnet |
| 8 | Full gate graph | all | sonnet |

---

### Task 1: alert on unscoped requests (A1), and the runbook sentence (A3)

**Files**
- `ops/observability/prometheus/rules/gateway.rules.yml`: add the rule after `GatewayLimitStoreUnavailable` (lines 28-35).
- `ops/observability/prometheus/rules/tests/gateway.test.yml`: add the cases after the last `GatewayLimitStoreUnavailable` case (about line 125).
- `docs/ops/RUNBOOK-observability.md`: the metric row (line 145), the alert table (after line 292), and a new section before `### Gateway limits: fail-open and Redis requirements` (about line 1820).
- `docs/ops/RUNBOOK-containers.md`: step 5 (lines 771-776).

**Facts**
- `prime_metrics` (`GW/src/application/limits.rs:293`) primes the counter at 0. `GW/tests/limits_metrics_prime.rs:28` pins that. So `increase()` sees the first event. Do not change Rust code.
- The counter exists only with a `[limits]` table that sets a limit.
- `repo:observability-drift` checks that each metric in a rule is registered, and that each `runbook_url` anchor is a heading. It does not check that the alert table is complete. Update the table by hand.

**Steps**
- [ ] Write the promtool cases first. `repo:promtool` then fails, because the alert does not exist.

```yaml
  # GatewayLimitUnscopedRequests: sum by (job) (increase(...[10m])) > 0, for: 0m. One request after a primed 0.
  - interval: 1m
    input_series:
      - series: 'gateway_limit_unscoped_requests_total{job="gateway",instance="gw-1"}'
        values: '0 0 1 1 1 1'
      # Control: a replica that never counts adds no second alert.
      - series: 'gateway_limit_unscoped_requests_total{job="gateway",instance="gw-2"}'
        values: '0x5'
    alert_rule_test:
      - eval_time: 1m
        alertname: GatewayLimitUnscopedRequests
        exp_alerts: []
      - eval_time: 3m
        alertname: GatewayLimitUnscopedRequests
        exp_alerts:
          - exp_labels: { severity: warning, job: gateway }
            exp_annotations: { summary: "<the same text>", description: "<the same text>", runbook_url: "<the same text>" }

  # Quiet: a primed series that never moves, and a series that stays at an old value.
  - interval: 1m
    input_series:
      - series: 'gateway_limit_unscoped_requests_total{job="gateway",instance="gw-1"}'
        values: '0x15'
      - series: 'gateway_limit_unscoped_requests_total{job="gateway",instance="gw-2"}'
        values: '7x15'
    alert_rule_test:
      - eval_time: 14m
        alertname: GatewayLimitUnscopedRequests
        exp_alerts: []
```

- [ ] Add the rule.

```yaml
      - alert: GatewayLimitUnscopedRequests
        # SMA-729. The warn line is rate-limited, so this counter is the only exact signal. The expected value is 0.
        # The series is primed at 0, so increase() sees the first event.
        expr: sum by (job) (increase(gateway_limit_unscoped_requests_total[10m])) > 0
        for: 0m
        labels: { severity: warning }
        annotations: { summary: "Gateway requests have a scope that names no organization", description: "In the last 10m the gateway got at least one inference request whose scope PRN names no organization. No org limit and no budget can apply to such a request. With an org rate or a budget configured, the caller gets 500 internal. With only a principal rate, the request is admitted. See RUNBOOK-observability.md, section \"GatewayLimitUnscopedRequests\".", runbook_url: "docs/ops/RUNBOOK-observability.md#gatewaylimitunscopedrequests--a-request-scope-names-no-organization-warning" }
```

- [ ] Add the row to the alert table: `` | `GatewayLimitUnscopedRequests` | `sum by (job) (increase(gateway_limit_unscoped_requests_total[10m])) > 0` | warning | ``. Add "Alert: `GatewayLimitUnscopedRequests`." to the metric row.
- [ ] Add the section `### `GatewayLimitUnscopedRequests` — a request scope names no organization (warning)`. Give it the parts Meaning, Confirm and Remediation, as its neighbours have.
  - Confirm: read the `warn` line `chat request scope names no organization`. It gives the principal and the scope of the first request in each 10 s window. Use the counter for the number.
  - Causes, in this order: an API key with the root scope that is used for inference; a scope PRN that the gateway cannot parse; an IAM defect.
  - Remediation: give the caller a key with an org, team or project scope. For a scope that names an org, treat it as a defect.
- [ ] A3: in `RUNBOOK-containers.md` step 5, after "a check before the tag fails row 8c.", add: "If the checks of the removal pull request finished before the tag existed, re-run them after the `tag-<svc>` job is complete. A new tag does not start the checks again."

**Mutations**
- Change `> 0` to `>= 0`: the two quiet assertions fail.
- Change `increase(...[10m])` to the raw counter: the case with the constant 7 fails.
- Change the anchor in `runbook_url`: `every_runbook_url_anchor_is_a_heading_of_its_file` fails.

**Verify**
```bash
promtool check rules ops/observability/prometheus/rules/*.rules.yml
promtool test rules ops/observability/prometheus/rules/tests/*.test.yml
( cd rs && cargo nextest run --locked -p paigasus-observability --test drift )
```

**Commit:** `feat(repo): alert on gateway requests with no organization in the scope`. The scope `ops` is not allowed.

---

### Task 2: Langfuse ids on every span of a run (A2)

**Files**
- `TEL/src/span.rs` (helpers, 66-68), `TEL/src/provider.rs` (`build`, the processor loop before `builder.build()`), `TEL/src/lib.rs:31`.
- `HOST/src/application/worker/run.rs`: `run_span` (668-690) and `run_claim` (the line that records `paigasus.agent.id`, about 221).
- `HOST/src/application/worker/compaction.rs`: the `agent_host.compaction` span (288-296).
- `HOST/src/adapters/helikon/runner.rs`: `langfuse_tracer` (64-74) and its two calls (114, 193).
- `HOST/tests/trace_tree_pg.rs`: lines 212-217 and 440-442.
- The SMA-798 spec § 7.3 and § 9, and `docs/ops/RUNBOOK-agent-host.md` § 5.3 (line 597).

**What is there now**
- The runner calls `set_metadata` on `agent_host.run` (or on the compaction root). Helikon copies the ids to `invoke_agent` and `agent.turn` only.
- The principal is not known when the root span opens. The resolver reads it later, in `run_claim`. By then the root span has started, so its OpenTelemetry parent context cannot change.
- The OpenTelemetry SDK does not remove a duplicate attribute. A second write of a key adds a second entry.

**Design**
- At the creation of a root span, put an empty shared cell in its OpenTelemetry context. Each child inherits the context of its parent, so each child can read the cell.
- When the ids are known, fill the cell and set the ids on the root.
- One span processor reads the cell when a child starts, and sets the two attributes.

```rust
// TEL/src/span.rs
/// The span attribute for the Langfuse session.
pub const SESSION_ID_KEY: &str = "langfuse.session.id";
/// The span attribute for the Langfuse user.
pub const USER_ID_KEY: &str = "langfuse.user.id";

pub(crate) struct Ids { pub(crate) session: String, pub(crate) user: String }

/// The ids of one trace. A child span inherits the OpenTelemetry context of its parent, so it
/// reads the same cell. It is a typed context value and not baggage: no propagator sends it.
#[derive(Clone, Default)]
pub(crate) struct TraceIds(pub(crate) Arc<OnceLock<Ids>>);

/// Prepare the root span `span` to share its ids with its descendants. Call it right after the
/// span is made, before the first enter, link or event. Returns `false` when the span has
/// already started, or when no trace layer is installed.
pub fn prepare_trace_ids(span: &tracing::Span) -> bool {
    span.set_parent(Context::new().with_value(TraceIds::default())).is_ok()
}

/// Set the ids on `span` and on each descendant that starts later. The first call wins.
pub fn set_trace_ids(span: &tracing::Span, session: &str, user: &str) {
    let cx = span.context();
    let Some(cell) = cx.get::<TraceIds>() else { return };
    if cell.0.set(Ids { session: session.to_owned(), user: user.to_owned() }).is_ok() {
        set_metadata(span, SESSION_ID_KEY, session);
        set_metadata(span, USER_ID_KEY, user);
    }
}
```

```rust
// TEL/src/provider.rs. Register it once, not once for each exporter: a second copy adds duplicates.
#[derive(Debug)]
struct TraceIdsProcessor;

impl SpanProcessor for TraceIdsProcessor {
    fn on_start(&self, span: &mut Span, cx: &Context) {
        // `cx` is the context of the parent. The cell of a root is still empty here.
        if let Some(ids) = cx.get::<TraceIds>().and_then(|c| c.0.get()) {
            span.set_attribute(KeyValue::new(SESSION_ID_KEY, ids.session.clone()));
            span.set_attribute(KeyValue::new(USER_ID_KEY, ids.user.clone()));
        }
    }
    // on_end: nothing. force_flush and shutdown_with_timeout: Ok(()).
}
```

- The host calls `prepare_trace_ids(&span)` in `run_span`, directly after `info_span!`.
- `run_claim` calls `set_trace_ids(&Span::current(), thread, agent.principal)` directly after it records `paigasus.agent.id`. The user is `agent.principal.as_prn().canonical()`.
- The compaction site knows both ids. It calls `prepare_trace_ids` and then `set_trace_ids`, both before `follows_from`.
- The runner sets no id. `langfuse_tracer` becomes `TracerHandle::builder().with_tag("agent-host").build()`. Without this change, `invoke_agent` and `agent.turn` get each id two times.

**Which data leaves the host**
- The values are the same two ids as today: the thread id and the principal PRN. They go to the same exporters. Sven answered Q2 of the SMA-798 spec: a principal id is metadata, not content.
- Two changes are visible. More spans hold the ids. A run that ends before the model call (a screened run, or a principal that is not allowed) now also holds them.
- `agent_host.timer.fire` and `agent_host.outbox.deliver` are separate roots with `parent: None`. They get no cell and no ids. The test below proves it.
- The ids are never a `tracing` field, so the JSON log does not change. Do not use OpenTelemetry baggage: a propagator can send it to another service.

**Tests first**
- [ ] `TEL/src/span.rs`, `the_ids_reach_every_later_descendant`: prepare a root, start a child `early`, set the ids, then start `c` and a grandchild `g`. Check `r`, `c` and `g` for both ids. Check that `early` has none. Use two exporters, so the test also covers "metadata goes to every exporter".
- [ ] Same file, `an_id_is_written_once_on_each_span`: read the raw `SpanData` through `Capture::store`, and count the entries with each key. The `attributes` map of `FinishedSpan` hides duplicates.
- [ ] Same file, `a_root_made_inside_the_run_gets_no_ids`: inside the entered root, make `info_span!(parent: None, "other")` with `other` in `root_spans`. It has no id. Also check that `prepare_trace_ids` on a span that has started gives `false`.
- [ ] `HOST/tests/trace_tree_pg.rs`: change `for span in [root, invoke]` to a loop over all spans of the run trace. It must include `chat`, `execute_tool`, `agent_host.run.commit`, `.attempt` and `agent_host.outbox.write`. It fails now at the `chat` or the commit span. Add the same loop for the compaction trace. In the timer and the outbox delivery tests of that file, assert that neither key is present.
- [ ] `HOST/src/application/worker/run.rs`: a run whose principal is not allowed holds both ids on its root.

**Mutations**
- Do not register `TraceIdsProcessor` (keep it used with `let _ = TraceIdsProcessor;`): the descendant test and the tree test fail.
- Register it two times: the "written once" test fails.
- Restore `with_session_id` and `with_user_id` in the runner: extend the tree check with a raw count if the fixture permits it. If not, record that this mutation is not covered in HOST.

**Docs:** in the SMA-798 spec, update the "Langfuse metadata" list of § 7.3, and mark the § 9 entry as done on 2026-12-12. In the runbook § 5.3, add one line: each span of a run and of a compaction holds `langfuse.user.id` and `langfuse.session.id`.

**Verify**
```bash
cd rs && cargo nextest run --locked -p paigasus-telemetry
cargo nextest run --locked -p paigasus-agent-host --features test-model --no-fail-fast   # needs Docker
cargo clippy -p paigasus-telemetry -p paigasus-agent-host --all-targets --all-features -- -D warnings && cargo fmt --check
```

**Commit:** `feat(rs): put the Langfuse ids on every span of an agent run`

---

### Task 3: one timer for an IAM call of the agent host (A4)

**Files:** `HOST/src/adapters/iam/client.rs`: `bounded` (207-221), `build_channel` (277-303), the tests (541-640).

**Cause:** two timers have the same length. `bounded` gives `DeadlineExceeded`. `Endpoint::timeout` gives `Cancelled`. `tokio::time::timeout` polls the inner future first. Under load both timers expire before one poll, and the inner one wins. The failed CI run showed this: `Cancelled` from the tonic `TimeoutExpired`.

**Decision:** make one timer win. Remove `.timeout(call_timeout)` from the endpoint. Every RPC in this file goes through `bounded` (lines 144-203), so each call keeps its limit. Accepting both codes in the test would keep an unstable error code in production. Keep `connect_timeout` and the TLS handshake timeout.

**Steps**
- [ ] Write the test first. It makes both timers expire before one poll, so it does not need load.

```rust
/// The whole-call bound is the only timer of a call. The thread is blocked past the bound, so every
/// timer of the call is due at the next poll. A second timer in the endpoint would win with `Cancelled`.
#[tokio::test]
async fn a_late_poll_still_gives_deadline_exceeded() {
    let addr = silent_server().await;
    let call = tokio::spawn(bounded_call(cfg(&format!("http://{addr}"), IamTlsConfig::LoopbackInsecure)));
    tokio::time::sleep(Duration::from_millis(SHORT_MS / 2)).await;
    std::thread::sleep(Duration::from_millis(2 * SHORT_MS));
    assert_eq!(call.await.expect("the call task"), tonic::Code::DeadlineExceeded);
}
```

- [ ] Run it 20 times before the fix and record the result. The expected code is `Cancelled`. If it passes before the fix, stop and report: the stated cause is then not proven.
- [ ] Remove the endpoint timeout. Correct the comments at 207-212 and 280-283: `bounded` is the only timer of a call, and the endpoint must not get a second one.
- [ ] In `the_call_timeout_bounds_a_silent_h2c_server` (line 584), accept `DeadlineExceeded` only.
- [ ] In the stall test (line 638), correct the last comment. Under load the headers can arrive after the bound, so the elapsed time does not prove that they arrived.

**Mutation:** add `.timeout(call_timeout)` again. The new test fails with `Cancelled`.

**Verify**
```bash
cd rs && for i in $(seq 20); do cargo nextest run --locked -p paigasus-agent-host --lib adapters::iam::client || break; done
cargo clippy -p paigasus-agent-host --all-targets --all-features -- -D warnings && cargo fmt --check
```

**Commit:** `fix(rs): bound an agent-host IAM call with one timer`

---

### Task 4: the observed result waits for the settle task (A5)

**Files**
- `GW/src/application/tool_history.rs`: `observe` (549-575), `settle` (577-600), the test `Fake` (699-797), new tests after line 1380.
- `GW/src/application/mcp/decisions.rs`: `PendingCallEvent` (96-106), `decide_call` (264-287), `observe` (349-355).

**Cause:** when `reserve` fails, `settle` appends the call event in one task, and `observe` writes the result in another. The store writes a result only while its call event exists. If `observe` runs first, the store drops the result and reports success.

**Decision: order the two tasks. Do not retry.**
- Order needs no store change. The gateway already knows which settle task belongs to the call.
- A retry needs a new "no call event" answer in the port, in the memory store and in the Redis script. That answer cannot tell "not written yet" from "denied" or "expired". A retry also needs a delay and a limit.
- The wait is inside the task that `observe` already starts, so the latency path does not change.
- The settle task has at most two store calls, each bounded by the history deadline. So the observe task takes at most three deadlines. With the default of 1 s, that is 3 s, and the shutdown drain has 5 s (`CHARGE_DRAIN_BUDGET`). With a deadline above 1.6 s, a shutdown in this state can lose the result. The drain then logs it, as today.
- The signal is a drop guard. It fires when the settle task ends, panics or is dropped. So the observe task cannot wait forever.

```rust
/// The end of one settle task. `observe` waits for it, so a result never comes before the call
/// event that a failed reserve left to the append.
#[derive(Debug, Clone)]
pub struct Settled(CancellationToken);

// settle(...) -> Option<Settled>. Each early return gives `None`. At the spawn:
let settled = Settled(CancellationToken::new());
let done = settled.0.clone().drop_guard();
self.tasks.spawn(async move {
    let _done = done; // moved into the task: it fires on the end, on a panic and on a drop
    this.run_settle(session, principal, key, plan).await;
});
Some(settled)

// observe(&self, ctx, event_id, tool, after: Option<Settled>), first lines of its task:
if let Some(Settled(done)) = after {
    done.cancelled().await;
}
request.now_ms = this.now_ms(); // after the wait, so the result is not older than its call
```

`PendingCallEvent` gets `pub settled: Option<Settled>`. `decide_call` stores the value that `settle` returns. `McpDecisions::observe` passes a clone. The LLM call sites in `GW/src/adapters/http/interception.rs` (67, 188, 273) ignore the value.

**Tests first**
- [ ] Add `Mode::FailReserveSlowAppend(Duration)` to the `Fake`. `reserve` gives an error, and `append` sleeps and then passes. Extend the matches in `gate` and `reserve`.
- [ ] `an_observed_result_waits_for_the_append_of_a_failed_reserve`: make a session; call `reserve` for `("c-1","a")` with the id `u(1)`; call `settle` with `Allow` and `u(1)`; call `observe` for `u(1)` and `"a"` at once; drain. Check that the store holds one call event and one result event with `observed`. It fails now: there is no result event. Use a 50 ms append and a 1 s deadline.
- [ ] `an_observe_after_a_failed_append_ends`: use `Mode::Fail`, and drain under a 2 s timeout. The drain ends.
- [ ] `the_settled_signal_fires_when_the_settle_task_is_dropped`: put the guard in a future, drop the future without a poll, and check that `cancelled()` returns.
- [ ] `observe` with `None` still writes its event. An existing test covers this path if it does not go through `settle`. Add one if none does.

**Mutations**
- Remove the wait (`let _ = after;`): the first test fails.
- Move `done` out of the task, so that it drops at the end of `settle`: the first test fails.

**Docs:** change the doc comment of `observe`. State the order, and state the rest of the risk: if the append itself fails, the result is also lost, and `gateway_tool_history_store_errors_total{op="append"}` counts it.

**Verify**
```bash
cd rs && cargo nextest run --locked -p paigasus-gateway --lib application::tool_history
cargo nextest run --locked -p paigasus-gateway --no-fail-fast   # needs Docker
cargo clippy -p paigasus-gateway --all-targets -- -D warnings && cargo fmt --check
```

**Commit:** `fix(rs): write an observed tool result after its call event`

---

### Task 5: one bounded, detached close for MCP sessions (C1, C2)

**Files**
- `GW/src/application/mcp/export.rs`: `Upstream::close` and `Drop` (62-91), `close_session` (93-109).
- `GW/src/application/mcp/proxy.rs`: `close_session` (698-722), with calls at 506, 545, 553, 609, 627, 637 and 660.
- `GW/tests/mcp_proxy.rs`: after `a_refused_initialize_answer_closes_the_session` (about line 526).

**C1, a defect.** The proxy waits for the `DELETE` inline. A client that goes away during that wait can cancel the `DELETE`, and the server session stays open. The export already solves this with its own task, but no test covers that task (P2-5).

**C2, missing tests.** The early end of an SSE answer to `initialize` does close the session now (line 506). A malformed JSON answer does too (line 609). No test covers these two paths.

**Change**
- Keep one request builder: the free function `close_session` in `export.rs`. Make it `pub(super)`, and change its two log texts from "MCP export session" to "MCP session".
- Add beside it:

```rust
/// Run [`close_session`] on its own task and wait for it: a caller that drops this future does not
/// cancel the DELETE. The wait is at most [`CLOSE_SESSION_TIMEOUT`].
pub(super) async fn close_session_detached(/* the same arguments */) {
    let _ = tokio::spawn(close_session(/* … */)).await;
}
```

- `Upstream::close` and the proxy method both call it. The proxy method keeps its choice of the version. The credential moves as a `SecretString` and goes to the route URL only.

**Tests first**
- [ ] C2: add the test `an_initialize_answer_with_no_response_closes_the_session` with two replies, both with `mcp-session-id: s-lost`: `Reply::json("{not json")`, and `Reply::sse(format!("data: {PROGRESS}\n\n"))` that ends. For each, check the JSON-RPC reason `mcp-upstream-unavailable`, no `mcp-session-id` in the answer, and one `DELETE` with `s-lost`. These cases pass at once, because the code is correct. The mutations are their proof.
- [ ] C1: add a unit test in `export.rs`, `a_dropped_close_still_sends_the_delete`. Bind a `TcpListener` on `[::1]:0`. Build `McpClients` with a private target `::1/128` for the org, as `tests/mcp_proxy.rs` does. Poll the `close_session_detached` future one time, then drop it. Accept a connection within 2 s, and check that the bytes start with `DELETE ` and hold the session id.

**Mutations**
- Call `close_session` directly in `close_session_detached`, with no spawn: the C1 test fails.
- Put `if false` around the call at line 506, then at line 609: one C2 case fails for each.

**Verify**
```bash
cd rs && cargo nextest run --locked -p paigasus-gateway --lib application::mcp
cargo nextest run --locked -p paigasus-gateway --test mcp_proxy --test mcp_export --test mcp_credential
cargo clippy -p paigasus-gateway --all-targets -- -D warnings && cargo fmt --check
```

**Commit:** `fix(rs): end a refused MCP session when the client goes away`

---

### Task 6: MCP rate limit before the label, and the key scope test (C3, C4, C5)

**Files**
- `GW/src/adapters/http/mcp.rs`: the module doc (6-9), the doc of `export` (79-81), `admit` (98-127, the route at 108 and the limit at 110).
- `GW/tests/mcp_proxy.rs`: `McpIam` (62-94), the limit tests (about 1525).
- `rs/crates/libs/paigasus-gateway-core/src/json.rs:116-119`.
- The SMA-756 spec line 257, and `docs/ops/RUNBOOK-tool-policies.md:1780`.

**C3 (M3): the rate limit before the route lookup.**
- Today a request for an unknown label gets 404 and uses no rate. So a caller with `InvokeMcpTool` can try labels with no limit.
- The change moves the two blocks in `admit`. The order becomes: the org of the scope, the request rate, the label. The code cost is three lines.
- It is safe. The 429 does not depend on the label, so it shows nothing about a label. The 404 body stays the same for an unknown, disabled and foreign label. A root-scope key still gets 404 before the limiter, so it does not raise the counter of Task 1.
- One visible effect: a 404 and a 503 `mcp-registry-unavailable` now use one unit of the request rate. That rate is shared with the LLM path.
- [ ] Test first, `an_unknown_label_uses_the_request_rate`: with a principal rate of 2, send three requests for `nope`. Expect 404, 404, 429. It fails now with a third 404. Then send one request for `github`, and expect 429 with the same body as the 429 for `nope`.
- [ ] Mutation: put the route lookup first again. The test fails.
- [ ] Update the module doc, the spec line ("authentication, then authorization, then the request rate, then the label") and the runbook bullet (an unknown label also uses the request rate).

**C4: a team key asks `InvokeMcpTool` on its own scope.**
- IAM does not read the scope of a key. The resource PRN that the gateway sends is the control. No MCP test pins it.
- [ ] Record the resource PRN in `McpIam::is_authorized_self` (a `resources` field, as in `tests/mcp_export.rs`).
- [ ] Test `a_team_key_asks_invoke_mcp_tool_on_its_own_scope`: use `TEAM_PRN` of `tests/mcp_export.rs:41` as the scope. For `POST`, `GET` and `DELETE`, the recorded pair is (`InvokeMcpTool`, the team PRN). It passes at once.
- [ ] Mutation: in `GW/src/adapters/http/auth.rs`, send the org PRN for every action (use the branch of `MANAGE_TOOL_CATALOG_ACTION`, and return the org PRN for `Narrower`). The test fails.

**C5: the doc comment of `fold_sibling`.** It says that the fold matches a Go client. Rust uses the full case mapping, and Go uses one rune for one rune. Add: "Rust maps `ß` to `ss` and `ﬀ` to `ff`, and Go does not. So this fold refuses some pairs that a Go client keeps apart. It never accepts a pair that a Go client joins through these mappings." Do not change the code.

**Verify**
```bash
cd rs && cargo nextest run --locked -p paigasus-gateway --test mcp_proxy --test mcp_export --test limits_metrics
cargo nextest run --locked -p paigasus-gateway-core
cargo clippy -p paigasus-gateway -p paigasus-gateway-core --all-targets -- -D warnings && cargo fmt --check
```

**Commit:** `fix(rs): apply the request rate before the MCP label lookup`

---

### Task 7: two CI flakes of the consoles (C6, C7)

**Files**
- `ts/apps/iam-console/tests/standalone-runtime.test.ts:96-112` and `ts/apps/gateway-console/tests/standalone-runtime.test.ts:95-111`.
- `ts/apps/iam-console/moon.yml:217` and `ts/apps/gateway-console/moon.yml:198`.

**C6: `TimeoutError` in `standalone-runtime.test.ts`.**
- The `fetch` has a 5 s abort signal and is inside `try`. The read `await res.text()` is outside it. The same signal also aborts the body read. So a slow body throws out of the retry loop.
- [ ] Proof of the cause first: in the `iam-console` copy, for a moment, throw `new DOMException('x', 'TimeoutError')` on the first body read. The test fails with that error.
- [ ] Move the body read into the `try`. Build the answer there, and keep `answer` as `undefined` after a failure. The 60 s limit of the loop stays.

```ts
let answer: Omit<Answer, 'output'> | undefined;
try {
  // `redirect: 'manual'`: a redirect must reach the assertions, not be followed (SMA-705 T15).
  const res = await fetch(url, { redirect: 'manual', signal: AbortSignal.timeout(5_000) });
  // The signal also covers the body read, so the read is inside the `try`: a slow body is retried.
  answer = { status: res.status, body: await res.text(), headers: res.headers };
} catch {
  // not listening yet, or this attempt hung and timed out
}
```

- [ ] Repeat the proof after the fix: the loop tries again and the test passes. Remove the temporary throw. Make the same change in the other app.

**C7: TS6053 in `typecheck`.**
- `tsconfig.json` includes `.next/types/**/*.ts`. `next build` of the same app deletes and writes those files. `typecheck` has no edge to the build, so the two tasks can overlap.
- [ ] Change `deps` of `typecheck` to `['~:build', 'contracts:generate']` in both apps. Add a comment with the reason. The `test` task already has this edge.
- The cost: a local `typecheck` now needs the build of the app. CI runs both tasks in any case.
- [ ] Before and after, run `moon action-graph iam-console-ts:typecheck --dot`. Before the change it has only `contracts:generate` as another task. After it, it has `iam-console-ts:build`.
- [ ] Run the affected-graph suite. It asserts exact task sets, and an edge schedules a task but does not select it. So no set must change. If a set changes, stop and report. Do not edit the expected set.

**Verify**
```bash
moon run iam-console-ts:typecheck gateway-console-ts:typecheck iam-console-ts:test gateway-console-ts:test
moon run ts:fmt ts:lint
/bin/bash ci/affected-graph/run.sh     # needs system bash 3.2 on this Mac
```

**Commit:** `test(ts): stop two races in the console test and typecheck tasks`

---

### Task 8: full gate graph

- [ ] Commit everything first. Then run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md`, with the unpiped exit status.
- [ ] No local bash runs every gate. Re-run a gate that needs the other bash directly, as the root `CLAUDE.md` says.
- [ ] On a failure, copy `.moon/cache/ciReport.json` and the task state directory before a re-run. Then use the diagnosis steps of the root `CLAUDE.md`.
- [ ] Report each failed target and its cause. Change no source file in this task.
- [ ] PR title: `fix(repo): follow-up sweep of 2026-12-12`. The PR body lists the items of this plan and the NEEDS-SVEN rows. It must not contain a closing keyword with an SMA key.

---

## Triage

Classes: FIX is in this PR. SKIP needs no change. NEEDS-SVEN is a product decision or a large design.

### FIX (beyond A1 to A5)

| Id | Item | Reason | Task |
|---|---|---|---|
| C1 | The proxy close loses the `DELETE` when the client goes away; no test for P2-5 | A real session leak, and an untested path | 5 |
| C2 | P2-4 paths without a test: an SSE answer that ends early, and a malformed JSON answer | The code is correct since PR 614, but nothing pins it | 5 |
| C3 | M3: the rate limit before the route lookup | An unknown label has no limit today. The change is three lines and shows no label | 6 |
| C4 | No test that a team key asks `InvokeMcpTool` on its own scope | A missing test of a security control | 6 |
| C5 | The doc comment of `fold_sibling` | It is wrong about the Go rule | 6 |
| C6 | `standalone-runtime.test.ts` `TimeoutError` | The body read is outside the retry | 7 |
| C7 | The TS6053 race on `.next/types` | A missing task edge | 7 |

### NEEDS-SVEN

| Id | Item | Recommendation |
|---|---|---|
| N1 | `name_collision` never fires for an MCP policy | Keep the documented limit. A fix must tie `tools/call` to an earlier list result, which needs state for each session. |
| N2 | O1: the MCP version 2026-07-28 | Make a separate issue. It changes the session and the header rules. |
| N3 | M4: deny the gateway's own addresses | Keep the runbook warning. The gateway binds `0.0.0.0`, so the code must list the host interfaces (a new dependency or a pod IP setting). It still misses the Service address and a pod IP of another replica. A partial deny looks like a full control. If Sven wants a control, use a hop header that the MCP route refuses. |
| N4 | New: the IAM client of the gateway has no timeout (`GW/src/adapters/iam/client.rs:245-263`) | Add one. An IAM that accepts a connection and does not answer holds each gateway request. The agent host has a limit. The value and the 503 behaviour are a decision. |

### SKIP

| # | Item | Reason |
|---|---|---|
| 1 | An `initialize` SSE that ends early leaves the session open | Already fixed (`proxy.rs:503-510`). C2 adds the test. |
| 2 | A raw comma in a password sends a fragment to DNS | Already fixed. The split is gone, and `a_dependency_boot_error_never_prints_a_part_of_a_password` pins it. |
| 3 | `parse_message` accepts a request with `result` or `error` | Already fixed (M1). |
| 4 | 429 on `notifications/initialized` gives 502 | Already fixed, with a test. |
| 5 | The floor outage test asserts only `Lookup::Ready` | Already fixed (M2). |
| 6 | The net-guard module doc names webhooks only | Already fixed (M5). |
| 7 | The 133-character runbook line | Already gone. The longest prose line of § 14 has 101 characters. |
| 8 | `mcp_export.rs:464` and spec § 5.1.4 say that IAM applies the key scope | Already fixed in the test comment. |
| 9 | No explicit test for an escaped `method` key | Task 18 of SMA-756 added the Unicode-escape rows. |
| 10 | Real IAM answer for a root-scope key that asks `InvokeMcpTool` (403 or 404) | The answer does not depend on the label, so it shows nothing. No request goes upstream. |
| 11 | `filtered_list` can change a huge integer | Only an integer above 64 bits in a schema changes, to the nearest double. A JavaScript client reads the same value. An exact fix needs raw JSON in the whole path. |
| 12 | `listChanged` has no boolean check | No model reads it, and an SDK refuses another type. |
| 13 | Tests or lines in an unusual order (`json.rs`, `classify.rs`), the split import in `webhook.rs` | Style only. |
| 14 | Long comment lines (`proto.rs:496`, `config.rs`) | Style only. `cargo fmt` accepts them. |
| 15 | `list_items` has an unused `_label` parameter; `check_numbers` drops its detail | No effect on behaviour. |
| 16 | The proptest oracle is one-way, and key mode 2 can be vacuous | Table tests cover the same rules. |
| 17 | `body.rs` reads any non-zero `o` as observed; a test name can mislead | Only the gateway writes this field. |
| 18 | The memory contract depends on the case order | Test code only. The order is fixed, and the suite passes. |
| 19 | `ws` and `wss` have a port mapping that nothing uses | Harmless. |
| 20 | `decision_log.export` is not named in a doc comment | The code covers it. The runbook names it. |
| 21 | No test asserts the connect log line; no `127.0.0.2` on macOS | The address result is tested. Linux CI has the address. |
| 22 | The route token ignores a label change in case only; a URL with no host logs the reason `scheme` | No wrong decision results. |
| 23 | A placeholder load counts as `ok`, and IAM settings apply before the first floor | Intended (§ 9.3, the last known rule). |
| 24 | `Class::ALL` and the primer test use lists by hand | The risk is a missing zero series. It is low. |
| 25 | No test for the label `class` of a 200 to a notification; both full caps give `principal_rate` | Metric detail only. |
| 26 | `initialize` over SSE can take two times `json_timeout_ms` | It is bounded, and the runbook states the limits. |
| 27 | No deterministic test that an SSE answer moves the slot into the relay | `a_get_stream_holds_its_slot_until_the_client_goes` and the POST slot test cover the guard. |
| 28 | The notice for a malformed result has no `ref=` and no record | Intended by the spec. |
| 29 | A `Retry-After` date gives 1 s | Intended, and documented in `too_many`. |
| 30 | `mcp_interop` panics on a Docker host with no network; `server.mjs` has no `try` | The same as the other suites. |
| 31 | `McpServerNotFound` has no test for the envelope `type`; the proto comment of reason 325 omits the root key | The status and the reason are pinned. A proto edit regenerates four languages for one comment. |
| 32 | The credential history check reads one scope; the SMA-756 plan has old numbers | The check reads the stored events of the request. The plan is a historical record. |

## Changes during the work

The text above is the plan as written. The code differs in these points. The code is correct.

- **Observe bound (line 287).** The plan says three deadlines and 1.6 s. One MCP call makes
  one settle or one append, never both. So the observe task has two deadlines. With the default of
  1 s that is 2 s, and a deadline above 2.5 s can lose the result at shutdown.
- **`close_session` (line 350).** The function is private in `export.rs`, not `pub(super)`. The proxy
  uses `close_session_detached`, which is `pub(super)`.
- **`fold_sibling` (line 405).** The doc comment names the Rust full case mapping and the Go
  rune-for-rune mapping, as C5 asks. The old sentence that says the fold matches a Go client is gone.
- **Task 5b, added.** `initialize` has a session guard (`SessionGuard` in `proxy.rs`). It sends one
  `DELETE` for a new session id when the answer does not reach the client with that id. It never
  closes an id that the client sent and the server repeated. A dropped request future also ends the
  session.
- **Observed result.** The observe task waits for the settle task, and a failed append loses the
  result. The spec (§ 5.7), the drain doc in `runtime.rs` and the drain log text now say this.
- **Runbook step 5.** This branch first added two sentences to step 5 of `RUNBOOK-containers.md`.
  `main` already has them from PR 615. The final wave removes them so that the file equals `main`.
