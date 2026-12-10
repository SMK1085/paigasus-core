# SMA-798 — Agent host observability: run, inbox, timer and outbox telemetry

- Linear: [SMA-798](https://linear.app/smaschek/issue/SMA-798/observability-run-inbox-timer-and-outbox-telemetry)
- Date: 2026-12-07 (revision 2, after the builder check and the spec challenge)
- Status: draft, for approval (revision 3: Q1 and Q2 answered)
- Depends on: SMA-790 (Done), SMA-322 (Done), SMA-792 / PR 597 (outbox; must be merged before
  phase 1 code starts)

## 1. Intent

When nobody watches the agent host, telemetry is how an operator knows that it is healthy. The
operator must see that events wait too long, that events die, that timers fire late, and that
outbox deliveries fail. The operator must also follow one run from the inbox claim to the outbox
write, in one trace.

Tracing must be **pluggable**. Langfuse is a named future target, and other tools will follow.

### Done when

1. The local stack dashboard shows a run from the inbox claim to the outbox write: metrics in
   phase 1, and the trace in phase 2.
2. The three required alerts (oldest pending event age, dead-letter growth, scheduler lag) fire
   in a fault-injection test (section 6).
3. `docs/ops/RUNBOOK-agent-host.md` exists, and every new alert points to a heading that exists
   in it (checked by a test, 5.6).
4. The Helm chart can deploy the agent host, and it ships the same alerts as a `PrometheusRule`
   (phase 1b, section 6A).

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. Complete the agent-host metric set and make the provisional names final.
- G2. Alerts with promtool tests, and a Rust fault test that proves the host emits the exact
  series and label values that the alerts read.
- G3. An agent-host dashboard and a scrape job in the local stack.
- G4. One OpenTelemetry trace for each run, with a pluggable exporter list. OTLP is the first
  exporter kind.
- G5. Message content in traces is opt-in for each exporter and off by default.
- G6. A runbook for the agent host.

**Non-goals**

- N1. Cost per run. The Gateway is the correct owner of prices. SMA-798 adds per-run token
  histograms only (decision of 2026-12-07).
- N2. Metrics export other than Prometheus. Pluggability applies to traces only.
- N3. Trace export for IAM and the gateway, and `traceparent` on the host's calls to the
  gateway. Follow-up.
- N4. Content for each model call and each tool call. Helikon core 0.9 does not record content
  in its spans. Follow-up in the Helikon repo.
- N5. A real Prometheus server in the test suite.
- N6. `traceparent` injection in event producers (IAM, gateway, external senders). The host reads
  `traceparent` when an event has it. It does not change the producers. (Builder question 3; my
  call.)

**Anti-goals** (a failure even if the code works)

- A1. A metric label that holds an agent, an org, a principal, a tool name, a thread or a run id.
- A2. Message content that reaches an exporter which did not opt in, or that reaches the JSON log.
- A3. An alert that stays quiet because its gauge froze when the loop that sets it died or failed.
- A4. A trace exporter that blocks the run path, or that can use unbounded memory, when the
  backend is down.

## 3. Constraints

- C1. Metric names live in `paigasus-observability/src/names.rs` and in `names::ALL`.
  `repo:observability-drift` requires that every `agent_host_*` token in a rule or a dashboard is
  in `ALL`.
- C2. `repo:promtool` runs `promtool test rules rules/tests/*.test.yml`. A new rules file needs a
  test file with a firing case and a quiet case for each alert.
- C3. A counter that an `increase()` alert reads is primed at 0 at boot, and the alert also has a
  "last event timestamp" arm, as `GatewayDecisionLogRedisReset` has. A prime alone does not cover
  a counter whose first scrape already reads N > 0.
- C4. A **value** gauge that several replicas set is read with `max by (job)`. A **liveness
  timestamp** is checked for each instance: `max by (job, instance) (time() - ts)`.
- C5. A new Docker-backed test binary goes into the `docker-containers` filter in
  `rs/.config/nextest.toml`. `tests/docker_inventory.rs` checks this.
- C6. New crates must pass `:deny`, `:osv` and `:machete`. The workspace is ring-only:
  `deny.toml` bans `aws-lc-rs`, `aws-lc-sys`, `openssl-sys` and `native-tls`.
- C7. A significant choice gets a Notion ADR before code. Phase 2 needs one. Phase 1b needs none:
  it follows the chart's existing patterns and the release-chain procedure of `ci/images/chains.toml`.
- C8. Linear closes an issue on the first merged PR that names it, and it links PRs by branch
  name. Phase 1 and phase 1b therefore go on one Linear sub-issue each: SMA-910 (phase 1) and
  SMA-911 (phase 1b), each from its own branch `feature/sma-NNN-<slug>`. Their PR titles, bodies and commits do not name SMA-798. The current
  branch `feature/sma-798-…` is kept for phase 2.
- C9. SMA-792 PR 2 (pacing and digest) will change `outbox_loop.rs` and `delivery_queue.rs`
  again. The outbox hooks in SMA-798 stay small.
- C10. Tests run Postgres 16. No `RETURNING OLD` (Postgres 18).

## 4. Approaches

| | Approach | Trade-off |
|---|---|---|
| A | One PR with all of it | One review. A large diff over shared crates, the stack, the host and docs, with the new OTel dependencies in the same PR. |
| B | Trace plumbing first, then agent-host telemetry | The shared infrastructure gets its own review, but the alerts and the dashboard come last. |
| **C** | **Metrics first, then traces** | **Chosen.** Phase 1 has no new dependency and no open decision. Phase 2 waits for the ADR, and that wait blocks nothing else. |

Decisions that Sven made on 2026-12-07:

- Full OpenTelemetry export (not log correlation only).
- The outbox telemetry builds on SMA-792 after PR 597 merges.
- Fault-injection proof: promtool rule tests, plus a light Rust `*_pg` test. No real Prometheus.
- Cost: tokens per run now, cost later.
- Tracing is pluggable, with Langfuse as a future target.
- Content capture: opt-in for each exporter, off by default.

## 5. Phase 1 — metrics, alerts, dashboard, runbook

### 5.1 Metrics that exist and stay

These names become final. Remove the comment "The names are provisional; SMA-798 owns them"
from `names.rs`.

| Signal | Existing metric | Change in SMA-798 |
|---|---|---|
| Inbox age | `agent_host_inbox_lag_seconds` | Set by the new inbox sampler (5.3), not by `acquire_next`. Base time changes (5.3). |
| Archived pending | `agent_host_archived_pending_events` | Set by the inbox sampler. |
| Run outcomes | `agent_host_runs_total{class}`, `agent_host_run_duration_seconds` | Buckets fixed (5.5). |
| Dead events | `agent_host_inbox_events_dead_total` | New label `reason` (5.2). |
| Lease losses | `agent_host_lease_lost_total{operation}` | none |
| Scheduler lag | `agent_host_scheduler_lag_seconds`, `agent_host_scheduler_last_pass_timestamp_seconds` | none; a new success timestamp (5.2) |
| Tokens | `agent_host_input_tokens_total{kind,phase}`, `agent_host_output_tokens_total{phase}` | none |
| Outbox | `agent_host_outbox_deliveries_total{kind,result}`, `agent_host_outbox_oldest_pending_age_seconds{kind}`, `agent_host_outbox_dead_deliveries` (PR 597) | `result="dead"` primed for every `kind` (5.2) |

### 5.2 New metrics and label changes

All new names go into `names.rs`, `names::ALL`, `describe_agent_host_metrics()` and a
registration test.

| Name | Type | Labels | Where it is set |
|---|---|---|---|
| `agent_host_inbox_pending_events` | gauge | none | inbox sampler (5.3) |
| `agent_host_inbox_sampler_last_success_timestamp_seconds` | gauge | none | inbox sampler, only after a successful read; primed at task start |
| `agent_host_inbox_last_dead_timestamp_seconds` | gauge | none | where `agent_host_inbox_events_dead_total{reason="max_attempts"}` increases |
| `agent_host_lease_takeovers_total` | counter | none | `acquire_next` and `acquire`, after the take transaction commits (5.4); primed at 0 |
| `agent_host_scheduler_last_success_timestamp_seconds` | gauge | none | `run_scheduler_loop`, only after a pass whose lag read succeeded; primed at loop start |
| `agent_host_timer_fire_lag_seconds` | histogram | `kind` | `fire_one`, after `txn.commit()` succeeds, for `outcome = inserted` only; value `now() - scheduled_at` (not `next_fire_at`, which a back-off moves) |
| `agent_host_outbox_delivery_latency_seconds` | histogram | `kind` | `PgDeliveryQueue::record`, `SendResult::Sent` branch, after commit; value from `SENT_SQL` (5.7) |
| `agent_host_outbox_last_dead_timestamp_seconds` | gauge | none | where `agent_host_outbox_deliveries_total{result="dead"}` increases |
| `agent_host_run_input_tokens` | histogram | none | `record_usage`, for `UsagePhase::Run` only (ruling F5) |
| `agent_host_run_output_tokens` | histogram | none | same |

Label change: `agent_host_inbox_events_dead_total` gets the label `reason`, with values
`max_attempts` (a claim moved the event to `dead`, `claim.rs`) and `screened` (the screen moved it,
`run_commit/screen.rs`). Both values are primed at 0. The doc in `names.rs` names both paths.

Per-run tokens (my call): the value is the run's own usage (`UsagePhase::Run`), so every run that
reached the model gets one sample, whatever its class. Flush and summary tokens do not count;
they stay in the aggregate counters with their `phase`.

### 5.3 Inbox sampler

The lag gauge is set today in `acquire_next`, which runs only between leases. When all workers
are busy, no poll occurs, so the gauge freezes exactly when a backlog grows.

Design: a new task `run_inbox_sampler`, in the shape of `run_scheduler_loop`, spawned in `main.rs`
with the worker pool.

- It runs every `inbox_sampler.interval` (default 15 s) with a client-side deadline (default 5 s).
- One statement reads the lag, the pending count and the archived-pending count, for the models
  that this binary serves (`serving_models`).
- The lag base time changes from `received_at` to `GREATEST(received_at, not_before)`: the age is
  the time since the event became due. So an event that comes back after a retry delay does not
  look old at once. (Challenger question; my call.)
- The pending count is capped: `SELECT count(*) FROM (SELECT 1 … LIMIT 100001)`. The panel shows
  "≥ 100000" at the cap.
- "Pending" includes events that a run holds (they stay `pending` until the commit). `names.rs`
  and the runbook say so.
- It sets `agent_host_inbox_sampler_last_success_timestamp_seconds` only after a successful read.
- The gauge writes in `acquire_next` and the `LAG_SQL` read there are removed.

### 5.4 Lease takeover detection

A normal end of a lease calls `release` (`run.rs`, every `LeaseEnd` except a lost lease). So a
lease that expired with no release means a crash, a kill or a lost lease.

Design:

- Migration: `inbox_lease.released boolean NOT NULL DEFAULT true` and
  `inbox_lease.taken_over boolean NOT NULL DEFAULT false`. The default `true` means that leases
  released before the deploy do not count as takeovers.
- `RELEASE_SQL` sets `released = true`.
- `TAKE_SQL`: the INSERT branch sets `released = false, taken_over = false`. The conflict branch
  sets `taken_over = NOT inbox_lease.released, released = false`. That expression reads the
  locked and re-checked row, so a release that commits while the take waits is seen. The
  statement returns `token, taken_over`.
- `acquire_next` and `acquire` increment the counter only after their transaction commits. The test that
  races a take against a wait needs `acquire`.
- During a rolling deploy, an old binary does not set `released` on release. Its leases count as
  takeovers once. The runbook says so.
- A `LeaseEnd::Dropped` lease and a re-take by the same holder after expiry count as takeovers.

### 5.5 Histogram buckets

`configured_builder()` gives every histogram 0.005 s to 10 s. Each new histogram, and
`agent_host_run_duration_seconds`, gets a `set_buckets_for_metric` line, and each override has a
render test:

| Histogram | Buckets |
|---|---|
| `agent_host_run_duration_seconds` | 0.5 s to 3600 s |
| `agent_host_timer_fire_lag_seconds` | 0.1 s to 3600 s |
| `agent_host_outbox_delivery_latency_seconds` | 0.1 s to 86400 s |
| `agent_host_run_input_tokens`, `agent_host_run_output_tokens` | 1 000 to 4 000 000 |

### 5.6 Alerts

A new file `ops/observability/prometheus/rules/agent-host.rules.yml`, group `agent-host`, in the
format of `gateway.rules.yml`. Each alert has `summary`, a `description` that names its runbook
section, and `runbook_url: docs/ops/RUNBOOK-agent-host.md#<anchor>`.

Each staleness check is its own alert, so that each alert has one meaning.

| Alert | Expression (sketch) | `for` | Severity |
|---|---|---|---|
| `AgentHostInboxOldestPendingAge` | `max by (job) (agent_host_inbox_lag_seconds) > 300` | 5m | warning |
| `AgentHostInboxSamplerStale` | `max by (job, instance) (time() - agent_host_inbox_sampler_last_success_timestamp_seconds) > 120` | 2m | warning |
| `AgentHostDeadLetterGrowth` | `sum by (job) (increase(agent_host_inbox_events_dead_total{reason="max_attempts"}[15m])) > 0` **or** `sum by (job) (increase(agent_host_outbox_deliveries_total{result="dead"}[15m])) > 0` **or** `max by (job) (agent_host_inbox_last_dead_timestamp_seconds) > time() - 900` **or** `max by (job) (agent_host_outbox_last_dead_timestamp_seconds) > time() - 900` | 0m | warning |
| `AgentHostSchedulerLag` | `max by (job) (agent_host_scheduler_lag_seconds) > 120` | 5m | warning |
| `AgentHostSchedulerStale` | `max by (job, instance) (time() - agent_host_scheduler_last_success_timestamp_seconds) > 300` | 2m | warning |

Notes:

- Screened events do not fire the dead-letter alert. A screen flag is an expected security
  result. The dashboard shows `reason="screened"` in its own panel. (Challenger finding; my call.)
- The scheduler series exist only when `timers.enabled` is true. With no series, both scheduler
  alerts are quiet, which is correct.
- The staleness alerts depend on the exporter keeping a frozen series. `configured_builder()` sets
  no idle timeout. A test or a comment at `configured_builder()` states this dependency.
- The thresholds are starting values. The runbook names them and says how to tune them.

Promtool tests in `rules/tests/agent-host.test.yml`, for each alert a firing case and a quiet case,
and also:

- two instances, one fresh and one stale: the stale one fires (both staleness alerts);
- scheduler lag frozen at 0 with an old success timestamp: `AgentHostSchedulerStale` fires;
- a dead counter whose first sample is already above 0, with a fresh last-dead timestamp:
  `AgentHostDeadLetterGrowth` fires;
- a `reason="screened"` increase alone: quiet.

Runbook anchors: `tests/drift.rs` in `paigasus-observability` gets a check that each
`runbook_url` anchor in the rules files matches a heading slug in the target file.

### 5.7 Outbox hooks

- `SENT_SQL` returns the latency from `sent_at` to the base time
  `coalesce(outbox_delivery.redriven_at, outbox_message.created_at)`. (Correction, 2026-12-08:
  `outbox_delivery` has no `created_at` column, `m0009_create_outbox.rs`. This base time is the
  one that `OLDEST_SQL` in `delivery_queue.rs` already uses. It is in one constant, so a later
  pacing step can move it in one place.) The runbook says that the value includes any planned
  delay.
  (Update, 2026-12-08, after the merge of SMA-792 pacing and digest: the base time does not
  change. A pacing hold is a planned delay, so the latency and the oldest-pending age include
  it. The age rule of a claim, `HEAD_SQL` and `DIGEST_ROWS_SQL`, now also uses the one
  `base_time!()` macro. A digest is one send: `SENT_SQL` records one latency sample, from the
  base time of the head. The head has the lowest `seq` of the digest. The other members go to
  `digested` and record no sample.)
- A prime of `agent_host_outbox_deliveries_total{result="dead"}` for every `kind` value, in a
  `prime_outbox_metrics()` called from `main.rs`.
- The dead counter increments in `application/outbox_loop.rs` (`Dispatcher::finish` and
  `record_housekeeping`), not in `PgDeliveryQueue::record`. The outbox last-dead timestamp is set
  at those two places.
  A digest that fails for good counts one dead send, as `main` counts one send for every other
  result of a digest. Every member row goes `dead`, and `agent_host_outbox_dead_deliveries`
  counts the rows. An expiry counts one for each expired row.
- These are the only outbox changes in phase 1 (C9).

### 5.8 Local stack and dashboard

- `ops/observability/prometheus/prometheus.yml`: a job `agent-host` that scrapes
  `host.docker.internal:8086`. Metrics are on by default and are served on `http_addr` when
  `metrics.addr` is unset (checked in `config.rs`). The README and the runbook name the port and
  the `AGENT_HOST_METRICS__ADDR` override.
- `ops/observability/grafana/dashboards/agent-host.json`, `uid` `paigasus-agent-host`, in the
  format of `gateway.json`. Rows:
  1. **Inbox**: pending events, oldest pending age (`max by (job)`), inserts and duplicates by
     channel, dead events by reason, sampler freshness.
  2. **Runs**: runs by class, run duration (p50/p95), claims, lease takeovers and losses, worker
     restarts and host-fault pause.
  3. **Timers**: scheduler lag, fire lag (p95), fired by kind and outcome, fire errors.
  4. **Outbox**: delivery latency (p50/p95) by kind, deliveries by result, oldest pending age, dead
     deliveries.
  5. **Tokens**: tokens per run (p50/p95), token rate by kind and phase.
- "A run end to end" in phase 1: one event goes through the panels in order (pending → claim →
  run completed → outbox sent). The runbook documents how to start the agent host locally for
  this (Postgres, the ingress auth, the scripted test model behind the `test-model` feature).

### 5.9 Runbook

`docs/ops/RUNBOOK-agent-host.md`, in the shape of `RUNBOOK-observability.md`:

1. Overview: the life of an event (inbox → claim → run → commit → outbox), with the metric for
   each step.
2. Metric catalog for every `agent_host_*` name: labels and meaning, including "pending includes
   events in a run" and the takeover rules of 5.4.
3. Run the local stack with the agent host, and a dashboard tour.
4. Alerts → runbook entries. One `###` entry for each alert, with **Meaning.**, **Likely
   causes:**, **Confirm:** (PromQL and SQL against `inbox_event`, `inbox_lease`, `timer`,
   `outbox_delivery`), **Remediation:**.
5. Traces (phase 2).

`RUNBOOK-observability.md` gets a short pointer to the new runbook.

The alerts also ship to production as a `PrometheusRule` from the Helm chart, together with an
agent-host Deployment (Sven, Q1, 2026-12-08). That work is phase 1b (section 6A). The rules file
`ops/observability/prometheus/rules/agent-host.rules.yml` stays the one source of truth.

## 6. Fault-injection test (phase 1)

**Rule level (promtool).** Section 5.6.

**Host level (Rust).** One new Docker-backed test binary `tests/alert_signals_pg.rs` (C5). It
installs a recorder from `configured_builder()`, and reads the **rendered text exposition** after
each fault, in the way of `the_overhead_histogram_has_token_buckets`. It parses sample values, not
`# TYPE` lines.

1. **Stuck inbox.** Insert a pending event that became due long ago, and run no worker. One
   sampler pass must render `agent_host_inbox_lag_seconds` above 300,
   `agent_host_inbox_pending_events 1`, and a fresh sampler timestamp.
2. **Dead event.** Insert an event with `attempts` at `max_attempts`. A claim must move it to
   `dead` and render `agent_host_inbox_events_dead_total{reason="max_attempts"} 1` (from a primed
   0) and a fresh last-dead timestamp.
3. **Late scheduler.** Run `run_scheduler_loop` (or its pass function) on `PgScheduler` with a
   timer that is overdue, and hold the fire with the existing `AfterInsertHook` seam. The rendered
   `agent_host_scheduler_lag_seconds` must be above 120, and the success timestamp fresh.
4. **Dead outbox delivery.** Run one `Dispatcher` pass whose sender returns
   `SendResult::Permanent` for a claimed delivery. The rendered
   `agent_host_outbox_deliveries_total{result="dead",kind=…}` must go from 0 to 1, with a fresh
   outbox last-dead timestamp.

Last, the test reads `agent-host.rules.yml` and checks that every metric name **and every label
matcher** (for example `reason="max_attempts"`, `result="dead"`) in an alert expression occurs in
the rendered text. The expression extraction of `tests/drift.rs` moves to a public
`paigasus_observability::promql` module, so that both tests use it. `configured_builder()`
becomes public for this test. The thresholds live
only in the rules file; the Rust test does not copy them, except that its faults are sized to be
above them.

## 6A. Phase 1b — the agent host in the Helm chart

Phase 1b is its own sub-issue and PR (C8). It starts after the phase 1 PR merges, because it
ships phase 1's rules file. Facts from the chart survey of 2026-12-08:

- `rs/Dockerfile` builds the agent host, and `.github/workflows/images.yml` builds and smokes it
  (`/healthz`, `/readyz` on 8086). There is **no release chain**: no `[chain.agent-host]` in
  `ci/images/chains.toml`, and no jobs in `release.yml`.
- The chart renders backends from `range .Values.zones`. A zone is a console zone with a
  `basePath`, an ingress route and a `PAIGASUS_ZONES` entry. `paigasus.serviceSlugs` must equal the
  `enum Capability` slugs (check 1a). The `else` branch of `backend-deployment.yaml` is
  gateway-shaped. The agent host has no console and no capability.
- The chart deploys neither Postgres nor NATS. `postgres.existingSecret` holds the IAM DSN. The
  agent host needs a database of its own (`agent-host.toml.example`).
- The chart has no ServiceMonitor, PodMonitor, PrometheusRule or metrics port today.

### 6A.1 Release chain

Add the chain `agent-host` by the procedure in the `chains.toml` header: `chains.toml`,
`ci/images/run.sh` (its tables already hold `agent-host`), `images.yml`, new jobs in `release.yml`,
a `CHAIN_APPROVALS` entry in `ci/actionlint/release_guard.py`, and an `UNRELEASED_CHAINS` entry in
`helm_render.py` until the first release. The images go to `ghcr.io/smk1085/paigasus-agent-host`
and `docker.io/smaschek/paigasus-agent-host`. The first release publishes a new public image.

### 6A.2 Chart shape (my call)

- The agent host is **not a zone**. It renders from a new top-level values block `agentHost`, in
  new templates `agent-host-deployment.yaml`, `agent-host-service.yaml` and
  `agent-host-configmap.yaml`, outside the `zones` range. `serviceSlugs`, `enum Capability`,
  `PAIGASUS_ZONES` and the route rules do not change. A zone would need a capability and a console
  that do not exist.
- `agentHost.enabled` defaults to `false`. The default render and the existing goldens do not
  change. Read the value with `dig` (`--reuse-values`, per `charts/CLAUDE.md`).
- Configuration:
  - `agentHost.database.existingSecret` (key `database-url`) → `AGENT_HOST_DATABASE_URL`. It is
    required only when `agentHost.enabled` is true, through `paigasus.validate`. It is not
    `postgres.existingSecret`, because the agent host needs its own database.
  - `agentHost.config` is a free map, rendered with `toToml` into a ConfigMap and mounted as
    `agent-host.toml` in the working directory. The chart does not model every config key.
  - `agentHost.gateway.apiKeySecret` (optional) is mounted as a file, and its path is set as
    `gateway.api_key_file`.
  - A checksum annotation of the ConfigMap restarts the pod on a config change.
- Pod: port `http` 8086, probes `/healthz` (liveness) and `/readyz` (readiness, which waits for
  the migration). The security context is the same as the IAM backend's. One replica by default.
  The lease protocol allows more replicas.
- `image.tag` equals the crate version (row 8a).

### 6A.3 Prometheus objects

- `agentHost.metrics.serviceMonitor.enabled` (default `false`): a `ServiceMonitor`
  (`monitoring.coreos.com/v1`) that scrapes `/metrics` on the `http` port.
- `agentHost.metrics.prometheusRule.enabled` (default `false`): a `PrometheusRule` with the groups
  of the rules file. Optional `additionalLabels` on both objects, for the operator's rule selector.
- **One source for the rules.** Helm cannot read a file outside the chart. The chart keeps a copy
  at `charts/paigasus/files/agent-host.rules.yml` and renders it with `.Files.Get`. A drift check
  fails when the copy is not byte-equal to `ops/observability/prometheus/rules/agent-host.rules.yml`.
  The builder puts the check in `repo:observability-drift` or `repo:helm-render`, and registers its
  inputs so a change to either file affects the gate.
- The alert expressions use `job` and `instance`. With a ServiceMonitor, `job` is the Service
  name. The rules do not name a job value, so they work in both places.
- The runbook gets a section "Deploy with the Helm chart": the values, the two Prometheus objects,
  and the Prometheus Operator CRDs that they need.

### 6A.4 Gates and tests

- `render.sh` gets a new golden case `agent-host` with `agentHost.enabled`, the ServiceMonitor and
  the PrometheusRule on. Re-baseline with `render.sh --update`.
- `helm_render.py`: update `RENDERED_IMAGES` only if a default subset renders the agent host (it
  does not, by 6A.2). Add the new required-when-enabled values where the chart scripts and
  `STUB_VALUES` need them. A new chart script raises `CHART_SCRIPT_FLOOR` in both pins
  (`charts/CLAUDE.md`).
- A refusal test: `agentHost.enabled` without `agentHost.database.existingSecret` fails the render.
- No new template text may contain the word `gateway` in the iam-only render (row 2). The
  agent-host templates render nothing when disabled, so that render stays clean.
- `ci/kind`: the kind e2e does not deploy the agent host in phase 1b. The chart has no NATS values, and the worker needs NATS. Follow-up.

## 7. Phase 2 — pluggable trace export

Phase 2 is a second PR, on this branch (SMA-798). It starts after the ADR (7.1) is Accepted.

### 7.1 ADR

A new ADR in the paigasus-core "Architecture Decision Records" Notion database: "Pluggable trace
export from services over OTLP". It records:

- Services export traces through a list of exporters in config. OTLP over HTTP/protobuf is the
  first kind. Helikon ADR-5 chose OpenTelemetry with GenAI conventions for the SDK and left export
  wiring as an example. This ADR covers the service side.
- The plug-in point (7.2), the content rule (7.4), the root-span allow list, the defaults (no
  exporter, no export).
- The HTTP client: built by the service with the ring provider, passed to the OTLP exporter with
  `with_http_client`, and the CA rule for exporter endpoints (ADD or REPLACE, per `rs/CLAUDE.md`).
- A principal identifier (for example a CloudEvents `source` that holds a PRN) is metadata, not
  content. It goes to every exporter, with or without `capture_content` (Sven, Q2, 2026-12-08).
- Rejected: a Langfuse SDK per service; a required OpenTelemetry Collector (it stays an option);
  a trait-object exporter registry (all kinds compile into the binary, so an enum is enough).

### 7.2 Crate and plug-in point

- A new lib crate `paigasus-telemetry` holds the OTel code. `paigasus-logging` stays small. Its
  `init` gets a variant that takes an optional extra layer, puts the env filter on the JSON layer
  only (a per-layer filter), and when the OTel layer is on, adds `trace_id` and `span_id` to JSON
  log lines.
- The OTel layer has its own fixed filter: the host's and Helikon's targets at INFO, and
  `opentelemetry` and the HTTP client crates off. So `RUST_LOG` does not change what is exported.
- One `SdkTracerProvider` with one span processor for each configured exporter, and one
  `tracing-opentelemetry` layer over it. So every exporter sees the same trace and span ids.
- The plug-in point is a serde-tagged enum:

  ```rust
  #[serde(tag = "kind", rename_all = "snake_case")]
  enum ExporterConfig { Otlp(OtlpExporterConfig) }
  ```

  A new backend kind is a new variant and one `match` arm in `paigasus-telemetry`. No service
  changes.
- Each exporter's processor is wrapped in a `FilteringProcessor` (a `SpanProcessor` whose
  `on_end` takes the `SpanData`, applies the exporter's rules, and passes it to the inner
  `BatchSpanProcessor`). The rules are: the root-span allow list, the empty-claim drop (7.3), and
  the content strip (7.4).
- Config, in the repo's style (figment, `AGENT_HOST_` env prefix, secrets in `*_file` paths with
  redacted `Debug` and `Serialize`):

  ```toml
  [telemetry.traces]
  sample_ratio = 1.0                       # parent-based

  [[telemetry.traces.exporters]]
  kind = "otlp"
  name = "tempo"                           # bounded by config; used in logs
  endpoint = "http://localhost:4318/v1/traces"
  capture_content = false                  # default
  root_spans = ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"]  # default

  [[telemetry.traces.exporters]]
  kind = "otlp"
  name = "langfuse"
  endpoint = "https://cloud.langfuse.com/api/public/otel/v1/traces"
  headers_file = "/run/secrets/langfuse-otlp-headers"   # redacted; never inline
  capture_content = true
  ```

  The builder confirms whether the pinned `opentelemetry-otlp` appends `/v1/traces` to the
  endpoint, and the examples and the runbook follow that.
- No exporter in config means no OTel layer, no provider and no new runtime cost.
- Memory bounds (A4): each batch processor has a set `max_queue_size` and
  `max_export_batch_size`, and drops spans when its queue is full. `SpanLimits` for events and
  links are raised to at least `claim.batch_limit` (500), or the overflow is counted in an
  attribute `paigasus.events.dropped`. Export errors go to the log at a rate limit.
- Shutdown flushes the provider with a deadline. `init` returns a guard that does this.
- `content_capture: bool` (true when at least one exporter has `capture_content`) is returned by
  the telemetry init and injected into the worker settings. No global.

### 7.3 Spans in the agent host

- `agent_host.run` — the root span (explicit `parent: None`) for one claim. Attributes:
  `paigasus.run.id`, `paigasus.inbox.id`, `paigasus.thread.id`, `paigasus.agent.id`,
  `paigasus.run.event_count`, at the end `paigasus.run.class` and the token totals. Span
  attributes may hold ids; metric labels may not (A1).
  - A claim that returns no events sets `paigasus.claim.empty = true`. The `FilteringProcessor`
    drops such roots, so an empty claim exports nothing.
  - **Links:** for each event whose envelope has a valid CloudEvents distributed-tracing
    `traceparent` extension, one span link to that context, with link attributes
    `cloudevents.event_id`, `cloudevents.event_source`, `cloudevents.event_type`.
  - **Span events:** for each event, one span event `cloudevents.event` with the same three
    attributes. So every event is in the trace, keyed by its CloudEvents id, with or without
    `traceparent` (N6).
  - Langfuse values: the host passes a `TracerHandle` with session id = thread id and the tag
    `agent-host` into the run context (today it passes `TracerHandle::default()`, so this is a
    host change). `langfuse.user.id` gets the principal PRN of the trigger, because a principal
    identifier is metadata (Q2). My call: the `source` of the first event in the claim, when that
    `source` is a PRN. Otherwise the attribute is not set.
- `agent_host.inbox.claim` — a child around `claim_events`.
- Helikon `invoke_agent` / `chat` / `execute_tool` — children of `agent_host.run`, with no
  change to Helikon. Rule: the future that holds the claim, the run and the commit is wrapped with
  `.instrument(span)`. No `enter()` guard is held across an `await`. The lease keeper heartbeat
  task stays out of the run trace. (Helikon core 0.9 and runtime-tokio 0.4 start no task.)
- `agent_host.run.commit` — a child around `commit_record`, with one child
  `agent_host.run.commit.attempt` for each attempt (attribute `paigasus.commit.attempt`, error
  status on rollback). `agent_host.outbox.write` is a child of the attempt span, with
  `paigasus.outbox.message_count`.
- Compaction (the flush turn and the summary call) runs after `run_claim`. It gets its own root
  `agent_host.compaction` with a link to the run span, so its Helikon spans do not become orphan
  traces.
- `agent_host.outbox.deliver` — a root span for each send in the outbox loop, with `kind`, the
  result and `paigasus.run.id`. (My call: no stored `traceparent` on `outbox_message`, to keep
  the SMA-792 code untouched; the run id joins them.) It is not in the default `root_spans` list.
- `agent_host.timer.fire` — a short root span in the scheduler fire. The timer event it inserts
  gets a `traceparent` extension, so the run that handles it links to the fire.
- `nats_message` and other existing roots are not in the default allow list, so they do not reach
  an exporter.

### 7.4 Content

- Content means the run input text (the rendered events) and the run output text, with the
  GenAI input-message and output-message attribute keys. The builder confirms which keys Langfuse
  shows as input and output, and uses those.
- Content is set only through one helper that calls `OpenTelemetrySpanExt::set_attribute`. That
  path is OTel-only, so the JSON log layer never sees content. Content is never a `tracing` field.
- The keys are in one closed constant `CONTENT_KEYS`. The `FilteringProcessor` of an exporter
  without `capture_content` removes these keys from span attributes and from span event
  attributes.
- The host sets content only when `content_capture` is true.
- Each content attribute is truncated to 32 KiB, with `paigasus.content.truncated = true`.
- Tests: two in-memory exporters, one with and one without `capture_content`; and a run with
  content capture on writes no content to the JSON log (`paigasus_logging::test_support`).

### 7.5 Local stack

- Add Grafana Tempo to `ops/observability/docker-compose.yml`, with OTLP HTTP on 4318, and a
  Grafana datasource `tempo` in provisioning.

### 7.6 Dashboard and "done when" for phase 2

- The agent-host dashboard gets a row **Traces** with a Tempo search panel (TraceQL
  `{ name = "agent_host.run" }`).
- Verification: start the local stack and the agent host with the scripted test model, send one
  event that makes the agent use a tool and write to the outbox, and see one trace:
  `agent_host.run` → `agent_host.inbox.claim`, `invoke_agent` → `chat` / `execute_tool`,
  `agent_host.run.commit` → attempt → `agent_host.outbox.write`, with a `cloudevents.event` span
  event for the trigger. The runbook records the steps. An automated test with an in-memory
  exporter checks the span tree, the links, the empty-claim drop and the root allow list.

## 8. Testing summary

| What | How |
|---|---|
| Metric names | `names.rs` registration tests, `repo:observability-drift` |
| Primes | one `prime_*_at_zero` test for each new prime |
| Buckets | one render test for each override |
| Takeover counter | `*_pg`: expired with no release → +1; released then taken → +0; first take → +0; a release that commits while a take waits → +0; a take that rolls back → +0 |
| Inbox sampler | `*_pg`: values, the cap, the `not_before` base time, the timestamp not set on a failed read |
| Scheduler success timestamp | not set when the lag read fails |
| Fire lag, delivery latency, per-run tokens | `*_pg` or unit tests on rendered text |
| Alerts | promtool tests (5.6), Rust fault test (6), runbook anchor check |
| Chart | golden case `agent-host`, refusal test, rules-copy drift check (phase 1b) |
| Span tree, links, filters, content | in-memory exporter tests (phase 2) |
| No exporter configured | the subscriber builds with no OTel layer |
| `RUST_LOG=warn` | spans are still exported |

Each new test must be proven to bite: delete the hook and see the test fail.

## 9. Follow-ups (not in SMA-798)

- Cost per run, when the Gateway reports a price for each call (N1).
- Helikon: content for each model call and tool call under an opt-in (N4).
- Trace export for IAM and the gateway, and `traceparent` on gateway calls (N3).
- `traceparent` injection in event producers (N6).
- ~~The outbox latency base time when SMA-792 PR 2 adds pacing (5.7).~~ Done on 2026-12-08: see 5.7.
- The agent host in the kind e2e (6A.4).
- A TLS gRPC listener for the chart's IAM backend (SMA-911 spec 5.8). The agent host accepts plain
  text only for a loopback host, so its worker cannot use the chart's own IAM backend today.

## 10. Open questions for Sven

- Q1. **Answered (2026-12-08):** ship the alerts as a `PrometheusRule`, and add the agent host to
  the chart. Section 6A.
- Q2. **Answered (2026-12-08):** a principal identifier is metadata, not content. 7.1 and 7.3
  use this answer.

## 11. Left to the builder

- Histogram bucket boundaries inside the ranges of 5.5.
- The exact config keys of 7.2 and the sampler config, in the style of the existing configs.
- The `opentelemetry` crate versions that pass `:deny` and `:osv` with the ring-only rule.
- The queue sizes and the span limits of 7.2.
