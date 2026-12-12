# SMA-798 — Agent host observability: run, inbox, timer and outbox telemetry

- Linear: [SMA-798](https://linear.app/smaschek/issue/SMA-798/observability-run-inbox-timer-and-outbox-telemetry)
- Date: 2026-12-07 (revision 2, after the builder check and the spec challenge)
- Status: Revision 5 (2026-12-10): section 7 reworked after the phase 2 spec challenge. Approved on
  2026-12-10, with ADR-0030 accepted.
  Revision 3 was approved on 2026-12-08 (phase 1 shipped as SMA-910, PR 599).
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
- C6. New crates must pass `:deny`, `:osv` and `:machete`. ADR-0029 (Accepted 2026-12-08,
  implemented by SMA-912) makes aws-lc-rs the single rustls provider and reverses the old
  ring-only rule. `deny.toml` keeps the bans on `openssl-sys` and `native-tls`. A new crate
  selects no TLS provider of its own (revision 4).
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

Phase 2 is a second PR, on the branch `feature/sma-798-observability-run-inbox-timer-and-outbox`
(SMA-798). It starts after the ADR (7.1) is Accepted. SMA-911 (phase 1b) is open in parallel.
If this PR merges first, Linear closes SMA-798 while SMA-911 is still open. That is accepted:
SMA-911 has its own issue and closes on its own PR.

### 7.0 Changes in revision 5

Revision 5 applies the rulings R1 to R15 on the phase 2 spec challenge (2026-12-10).

- R1. A custom sampler decides the root allow list at span start. It writes an exporter mask
  into `TraceState`. The `on_end` filter only reads that mask (7.2).
- R2. `agent_host.run` opens only after a claim returns events. The `agent_host.inbox.claim`
  span, the attribute `paigasus.claim.empty` and the empty-claim drop are removed (7.3).
- R3. The HTTP adapter has a timeout for each request, a connect timeout and a 64 KiB cap on the
  response body. `timeout_secs` is set for each exporter (default 10) (7.2).
- R4. The host reads no `OTEL_*` variable. The adapter builds the outgoing header map itself, and
  the code sets every SDK value. A test proves that the variables change nothing (7.2, 8).
- R5. Shutdown is an explicit `async fn shutdown`. `serve` awaits it on every exit. The
  processors shut down in parallel, each with a bound (7.2).
- R6. `langfuse.user.id` is the inbox principal of the run, not the event `source` (7.3).
- R7. The content rule is a prefix list. It strips span, span event and link attributes. Error
  events do not become status text or exceptions (7.4).
- R8. The log test uses the production layer stack, with a positive control and a bite proof
  (7.4, 8).
- R9. Three new tests: a blocking exporter, the HTTP adapter against a local server, and one
  Docker-backed span-tree test with the real runner and committer (8).
- R10. The host counts dropped spans and export failures through an observer trait. Two new
  metrics are primed at 0. There is no new alert in phase 2 (7.2).
- R11. Content capture is a setting of the runner adapter, not of the worker. The telemetry
  helpers have no OTel type in their signatures (7.2, 7.3, 7.4).
- R12. `agent_host.timer.fire` opens in `attempt` after the timer row is locked (7.3).
- R13. Smaller items: span fields, span limits, the memory bound, the CA rule, endpoint and
  header checks, the digest span, the `traceparent` parser, the `.enter()` ban and the filter
  targets (7.2, 7.3).
- R14. `trace_id` and `span_id` in JSON log lines move to a follow-up (section 9).
- R15. Phase 2 does not wait for another TLS change. A key rotation needs a restart. The chart
  mount for `headers_file` and the compaction content are follow-ups (7.2, section 9).

### 7.1 ADR

ADR-0030 in the paigasus-core "Architecture Decision Records" Notion database: "Pluggable trace
export from services over OTLP". The draft is ready for review. It records:

- Services export traces through a list of exporters in config. OTLP over HTTP/protobuf is the
  first kind. Helikon ADR-5 chose OpenTelemetry with GenAI conventions for the SDK and left the
  export wiring as an example. This ADR covers the service side.
- The plug-in point is a serde-tagged enum (7.2). A new kind is a new variant.
- One tracer provider. A sampler applies the root allow list at span start. Each exporter has a
  `FilteringProcessor` that applies the mask and the content rule.
- Content is opt-in for each exporter. An exporter without the opt-in gets no attribute that
  matches the content prefix list.
- Config is the only source of telemetry settings. The host reads no `OTEL_*` variable.
- The service owns the HTTP client: an adapter over the service's `reqwest::Client`, with a
  timeout. TLS follows ADR-0029. The OTel crates enable no TLS feature and select no rustls
  provider.
- A principal identifier is metadata, not content. It goes to every exporter, with or without
  `capture_content` (Sven, Q2, 2026-12-08).
- An explicit async shutdown flushes the exporters with a deadline. Dropped spans and export
  failures are counted through an observer trait.
- Rejected: a Langfuse SDK per service; a required OpenTelemetry Collector (it stays an option);
  a trait-object exporter registry (all kinds compile into the binary, so an enum is enough); a
  `reqwest::blocking::Client`; the root filter in `on_end` only.

### 7.2 Crate and plug-in point

**Crate and versions.**

- A new lib crate `paigasus-telemetry` holds the OTel code. Versions (research of 2026-12-10;
  nothing OTel is in `rs/Cargo.lock` today, and Helikon 0.12 uses OTel only as a
  dev-dependency, so no shared context type constrains the choice): `opentelemetry`,
  `opentelemetry_sdk`, `opentelemetry-otlp` and `opentelemetry-http` 0.33.1, and
  `tracing-opentelemetry` 0.34.0. All with `default-features = false`. `opentelemetry-otlp`
  gets the features `http-proto` and `trace` only. A probe showed no `aws-lc-*`, `openssl-sys`
  or `native-tls` from these crates. They need `reqwest` 0.13.1 or later (the workspace has
  0.13.5).
- The public helpers of `paigasus-telemetry` have no OTel type in their signatures (R11). The
  host calls, for example, `link_traceparent(&tracing::Span, &str, &[(&'static str, String)])`,
  `traceparent_of(&tracing::Span) -> Option<String>`, `set_content(&tracing::Span, key, &str)`
  and `set_metadata(&tracing::Span, key, &str)`. Only `paigasus-telemetry` names OTel types.

**One provider and the root allow list (R1).**

- `paigasus_telemetry::init` builds one `SdkTracerProvider` and one `tracing-opentelemetry`
  layer. Each configured exporter adds one chain to the provider: `FilteringProcessor` →
  `BatchSpanProcessor` → `ObservedExporter` → OTLP `SpanExporter` → `TokioHttpClient`. So every
  exporter sees the same trace ids and span ids.
- The rule: **a span goes to exporter X only when the root of its trace is in X's
  `root_spans`.**
- The decision is made at span start. A child span ends before its root, so a filter in
  `on_end` cannot know the root of a child. The challenge showed this. `on_end` therefore only
  reads a decision that already exists.
- `RootSampler` implements `ShouldSample` and is the provider's only sampler:
  - A span with a parent copies the decision and the `TraceState` of its parent.
  - A root span gets the set of exporters whose `root_spans` holds the span name. An empty set
    gives `SamplingDecision::Drop`. Otherwise the sampler applies `sample_ratio` (trace id ratio).
    A sampled root gets `RecordAndSample` and the `TraceState` entry `paigasus=<mask>`. The mask
    has one bit for each exporter index, in lowercase hex.
  - So `sample_ratio` applies to allowed roots only, and every child follows its root.
- The `FilteringProcessor` of exporter `i` reads `span_context.trace_state()` in `on_end`. It
  passes the span on only when bit `i` is set.
- Boot refuses more than 32 exporters, so the mask fits in a `u32` (my call).
- `tracing-opentelemetry` 0.34 starts the OTel span late: at the first enter, at the first child,
  or at the close. The sampler runs then. A host root span sets no `otel.name`, so its name at
  that time is the name in `root_spans`.
- The mask is local. The host never writes a `tracestate` into an outgoing `traceparent`, and it
  ignores an incoming `tracestate` (R13).
- `nats_message` and the other existing roots are not in the default lists. They get `Drop`, so
  their spans are not recorded and reach no exporter.

**The `FilteringProcessor`.** Its `on_end` takes the `SpanData` and does these steps in order:

1. It returns at once when bit `i` of the mask is not set. This is not a drop. It is not counted.
2. When the exporter has no `capture_content`, it removes every content attribute (7.4).
3. It truncates every string attribute value to 32 KiB: on the span, on each span event and on
   each link (R13).
4. When its in-flight count is at `max_queue_size`, it drops the span and counts it with the
   reason `queue_full`. After the shutdown starts, it drops the span with the reason `shutdown`.
5. Otherwise it adds 1 to the in-flight count and passes the span to the inner
   `BatchSpanProcessor`. The `ObservedExporter` subtracts the batch length after each export,
   success or failure.

The in-flight count covers the queued spans and the spans in an export. So the inner queue of the
batch processor never overflows without a count. `on_end` never blocks the run path.

**The HTTP adapter (R3, R4).**

- The `BatchSpanProcessor` runs on its own OS thread and drives the export with
  `futures_executor::block_on`. That thread has no tokio runtime. An async `reqwest::Client` is
  not supported there directly.
- `paigasus-telemetry` therefore has a `TokioHttpClient` that implements
  `opentelemetry_http::HttpClient`. It holds a `reqwest::Client`, a tokio `Handle` captured at
  `init`, the endpoint URL, the exporter's header map and the timeout.
- `send_bytes` spawns the request on the runtime through the `Handle`. Inside the spawned task,
  `tokio::time::timeout(timeout_secs, ..)` bounds the request and the body read. The timer runs
  inside the task because the batch thread has no runtime for a tokio timer.
- The caller holds the `JoinHandle` in an abort-on-drop guard. When the export future is dropped,
  the guard aborts the task. A spawn after the runtime stopped returns an error, not a panic.
- The `reqwest::Client` sets `connect_timeout` to the smaller of 5 s and `timeout_secs`. It
  follows no redirect (`redirect::Policy::none()`), so a header is never sent to a second host.
- The adapter reads at most 64 KiB of the response body. It discards the rest.
- `timeout_secs` is set for each exporter (default 10, range 1 to 60).
- The adapter sends each request to the configured `endpoint`, as given. `opentelemetry-otlp`
  0.33 also uses `with_endpoint` as given and appends nothing (research, 2026-12-10).
- The adapter builds the outgoing header map itself. From the SDK request it keeps only
  `content-type` and `content-encoding`. Then it adds the headers of the exporter's
  `headers_file`. It drops every other SDK header. The code does not call `with_headers`.
- Why: the OTLP builder reads `OTEL_EXPORTER_OTLP_HEADERS` and
  `OTEL_EXPORTER_OTLP_TRACES_HEADERS` at build time and adds them to every request
  (`opentelemetry-otlp` 0.33.1, `exporter/http/mod.rs:293-298`). The own header map stops that.
- Rejected: `reqwest::blocking::Client`. It starts a second runtime thread and needs the
  `blocking` feature.

**No environment configuration (R4).**

- The host reads no `OTEL_*` variable. The host config is the only source.
- The code sets each value that the SDK can also read from the environment: the protocol
  (HTTP/protobuf), the timeout, the `BatchConfig` fields `max_queue_size`,
  `max_export_batch_size` and `scheduled_delay`, the sampler, the `SpanLimits` and the
  `Resource`. In `opentelemetry_sdk` 0.33.1 the setters for `max_export_timeout` and
  `max_concurrent_exports` exist only behind an experimental async-runtime feature, and the sync
  processor does not use those fields. No compression feature is compiled, so the exporter sends
  no compression and ignores an environment value (`Compression` has only `Gzip` and `Zstd`).
- The `Resource` comes from `Resource::builder_empty()` with `service.name` and
  `service.version`. So `OTEL_RESOURCE_ATTRIBUTES` and `OTEL_SERVICE_NAME` change nothing.
- The code sets the retry policy with `with_retry_policy` (0.33 has it). A retry sleeps on the
  batch thread, so it does not block the run path.
- A test sets each variable that the SDK reads and checks that nothing changes (section 8).

**TLS and the CA rule (R13, R15).**

- Each exporter has its own `reqwest::Client`. The host builds it after the process TLS setup
  (ADR-0029, and the provider that the host installs at boot today).
- The OTel crates enable no TLS feature and select no rustls provider. Phase 2 does not wait for
  another TLS change. It uses the host's TLS setup that exists when it merges.
- `extra_ca_bundle_path` (optional, for each exporter) **ADDS** to the trust store, as the other
  `extra_` knobs do (`rs/CLAUDE.md`). It is the eleventh CA knob, and it is on the ADD side.

**Config and its checks.** The repo's style applies: figment, the `AGENT_HOST_` env prefix,
secrets in `*_file` paths with redacted `Debug` and `Serialize`.

```toml
[telemetry.traces]
sample_ratio = 1.0                       # applies to allowed roots; children follow the root
shutdown_timeout_secs = 5

[[telemetry.traces.exporters]]
kind = "otlp"
name = "tempo"                           # the metric label `exporter`; bounded by config
endpoint = "http://localhost:4318/v1/traces"
capture_content = false                  # default
root_spans = ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"]  # default
timeout_secs = 10                        # default
max_queue_size = 2048                    # default
max_export_batch_size = 512              # default
scheduled_delay_ms = 5000                # default

[[telemetry.traces.exporters]]
kind = "otlp"
name = "langfuse"
endpoint = "https://cloud.langfuse.com/api/public/otel/v1/traces"
headers_file = "/run/secrets/langfuse-otlp-headers"   # redacted; never inline
extra_ca_bundle_path = "/etc/ssl/extra/ca.pem"        # optional; ADDS
capture_content = true
```

- The plug-in point is a serde-tagged enum:

  ```rust
  #[serde(tag = "kind", rename_all = "snake_case")]
  enum ExporterConfig { Otlp(OtlpExporterConfig) }
  ```

  A new backend kind is a new variant and one `match` arm in `paigasus-telemetry`. No service
  changes.
- `endpoint` is the full signal URL, so the path `/v1/traces` is part of the value.
- Boot checks each exporter. A bad exporter config fails the boot. A backend that is down never
  fails the boot (R13). Boot refuses:
  - a `name` that is not unique or does not match `[a-z0-9_-]{1,32}` (my call; A1);
  - an `endpoint` that does not parse, or whose scheme is not `http` or `https`;
  - an `endpoint` with userinfo or with a query;
  - an `http://` endpoint to a host that is not loopback, when `headers_file` is set or
    `capture_content` is true;
  - an empty `root_spans`, a `timeout_secs` out of range, or a `sample_ratio` outside 0 to 1;
  - more than 32 exporters.
- `headers_file` is parsed strictly at boot. Each non-empty line is `Name: value`, with a valid
  header name and value. The names `content-type`, `content-encoding`, `content-length` and
  `host` are refused. An error names the file and the line number. It never shows the value.
- A key rotation needs a restart. The runbook says so (R15).
- **Langfuse headers and endpoint.** The current Langfuse docs (checked 2026-12-10 at
  `langfuse.com/integrations/native/opentelemetry` and the Public API page) give this set. The
  runbook copies it into the example `headers_file`:

  ```text
  Authorization: Bearer sk-lf-...
  langfuse-project-id: <project id>
  x-langfuse-ingestion-version: 4
  ```

  - The Bearer token is the secret key only. The current pages do not mention the older
    `Authorization: Basic base64(pk:sk)` form.
  - Without `x-langfuse-ingestion-version: 4`, the docs say that ingested data can be late by up
    to 10 minutes (the Public API page says 15).
  - The signal URL is `<host>/api/public/otel/v1/traces`. The base `<host>/api/public/otel` is
    only for clients that append `/v1/traces`. Our `endpoint` is the full signal URL, so we use
    the first form.
  - Langfuse accepts OTLP over HTTP/protobuf and HTTP/JSON. It does not accept gRPC. Our
    exporter uses HTTP/protobuf.
  - A self-hosted Langfuse must be v3.22.0 or later. The docs tell users with `4xx` errors to
    upgrade to the latest version.
  - Nobody tested this set against a server. The code does not depend on it, because the
    headers come from the file. The first Langfuse deployment confirms it.
- No exporter in config means no OTel layer, no provider and no new runtime cost.

**Span limits and the memory bound (R13).**

- `SpanLimits` are set in code: at most 628 events for each span (500 for the claim batch limit,
  plus 128) and 500 links. The other limits keep the SDK defaults (128).
- The host adds no attribute for dropped events or links. The OTLP `dropped_*_count` fields
  carry that.
- The memory bound for one exporter is `max_queue_size` spans. A span holds at most 128
  attributes, 628 events and 500 links, and every string value is at most 32 KiB. The bound
  applies to each exporter on its own.

**Visibility (R10).**

- `paigasus-telemetry` has a trait `TraceExportObserver`. It has no dependency on a metrics crate.
  It reports `spans_dropped(exporter, reason, count)` and `export_failed(exporter)`.
- The `ObservedExporter` counts each failed export. It logs the failure at a rate limit: at most
  one warning for each exporter in 60 s, with the count since the last warning. The log line holds
  the exporter name and the HTTP status or the error class. It never holds a header value or the
  response body.
- The host implements the observer with two metrics in `names.rs` and `names::ALL` (C1):

  | Name | Type | Labels |
  |---|---|---|
  | `agent_host_trace_spans_dropped_total` | counter | `exporter`, `reason` (`queue_full`, `shutdown`) |
  | `agent_host_trace_export_failures_total` | counter | `exporter` |

- `exporter` is the configured name. Config bounds it, so it is not an id (A1).
- The host primes both counters at 0 for each configured exporter and each `reason`.
- The runbook gets an entry for the two counters. Phase 2 adds no alert (follow-up, section 9).

**Shutdown (R5).**

- `init` returns a `Telemetry` value with `async fn shutdown(self, deadline: Duration)`.
  `Telemetry` owns the processors through a wrapper. The provider gets a thin delegate for each.
- `shutdown` calls `shutdown_with_timeout(deadline)` on all processors in parallel, each in its
  own `tokio::task::spawn_blocking`. The SDK call blocks its thread, and the `TokioHttpClient`
  needs the runtime, so the runtime must still run.
- `telemetry.traces.shutdown_timeout_secs` (default 5) is the deadline for each processor.
- `serve` in `main.rs` loads and checks the config and calls `init`. Its body then moves into an
  inner function. `serve` awaits `telemetry.shutdown(..)` on every result of that function, after
  the drain and before `serve` returns.
- Today `serve` returns from several places: the `?` exits, the shutdown signal during boot
  (`main.rs:306`), a boot failure after the bind (`main.rs:312`) and the end after the drain
  (`main.rs:404`). All of them now go through the one awaited shutdown.
- `drain_for` plus `shutdown_timeout_secs` must fit in the termination grace period of the pod.
  The runbook says so.

**Logging and the layer filter.**

- `paigasus-logging` stays small. Its `init` (today `init(service, default_level)` at
  `paigasus-logging/src/lib.rs:28`, with one global env filter) gets a variant that takes an
  optional extra layer. The env filter moves onto the JSON layer only (a per-layer filter).
- JSON log lines get no `trace_id` and no `span_id` in phase 2 (R14, section 9).
- The OTel layer has its own fixed filter: the Helikon target prefix `paigasus::core` and the
  host's target `paigasus_agent_host` at INFO. Every other target is off, `opentelemetry*`,
  `reqwest` and `hyper` included. So `RUST_LOG` does not change what is exported.
- The layer is built with `with_location(false)`, `with_threads(false)`,
  `with_tracked_inactivity(false)`, `with_error_events_to_status(false)`,
  `with_error_events_to_exceptions(false)`, `with_error_fields_to_exceptions(false)` and
  `with_error_records_to_exceptions(false)` (R7). So spans carry no `code.*`, `thread.*` or
  busy/idle attributes, and an error event sets no status and adds no exception.
- ERROR-level events never reach the layer (ruling C). They go to the JSON log only. The status
  of a run span comes from the run class (7.3).
- A `tracing` event inside an exported span becomes an OTel span event. The fixed filter decides
  which events pass.

### 7.3 Spans in the agent host

**Rules for every span.**

- A future is attached to its span with `.instrument(span)`. A nextest in the agent host fails
  when `src/` holds `.enter()` (R13). `in_scope` around a synchronous closure stays allowed: it
  cannot hold a guard across an `await`.
- The lease keeper heartbeat task stays out of the run trace. (Helikon core 0.9 and runtime-tokio
  0.4 start no task.)
- Span attributes may hold ids. Metric labels may not (A1).

**`agent_host.run`** — the root span (explicit `parent: None`) for one claim with events.

- The span opens only after `keeper.claim(..)` returns `Ok(Some(claim))` (`run.rs:144-146`, R2).
  An empty claim opens no span.
- The serve loop (`run.rs:130-176`) calls one new function `claim_and_run` for each claim. It
  times the claim, opens the root span on `Some`, and awaits `run_claim` and the commit with
  `.instrument(span)` (R13).
- Attributes: `paigasus.claim.duration_ms` (the time of the claim call), `paigasus.run.id`,
  `paigasus.inbox.id`, `paigasus.thread.id`, `paigasus.agent.id`, `paigasus.run.event_count`,
  and at the end `paigasus.run.class` and the token totals.
- The span declares every field at creation. The ids are declared `Empty` and recorded right
  after creation (R13). `count_run` (`run.rs:592`) records `paigasus.run.class` on the current
  span, so each run end records its class once.
- Status (R7): the host sets the status from the run class. `transient`, `deterministic`,
  `host_fault` and `discarded` set `ERROR`. `completed`, `screened`, `stopped` and `shutdown`
  leave it unset (my call).
- Five run ends write no run record that the worker counts. The worker drops the lease, and
  `agent_host_runs_total` does not count the run. These ends also set `ERROR`, with this
  description:
  - a back-off that failed: `transient` or `host_fault`;
  - a lost lease at the screen-out write: `discarded`;
  - a commit or a screen-out write with an unknown outcome: `outcome_unknown`. This value is not
    a class of `agent_host_runs_total`. The commit case also adds 1 to
    `agent_host_commit_outcome_unknown_total`.
- An empty claim can move events to `dead` (`reason="max_attempts"`). It exports no trace. The
  metric `agent_host_inbox_events_dead_total` and `AgentHostDeadLetterGrowth` (5.6) cover it.
- **Links:** for each event whose envelope has a valid CloudEvents distributed-tracing
  `traceparent` extension, one span link to that context, with link attributes
  `cloudevents.event_id`, `cloudevents.event_source`, `cloudevents.event_type`. The host calls
  `link_traceparent`.
- **`traceparent` parser (R13):** it accepts version `00` only, exactly 55 characters, lowercase
  hex, a trace id and a span id that are not all zero, and two flag digits. It ignores
  `tracestate`. A value that fails gives no link and no error.
- **Span events:** for each event, one span event `cloudevents.event` with the same three
  attributes. So every event is in the trace, keyed by its CloudEvents id, with or without
  `traceparent` (N6).

**Langfuse metadata (R6, R11).**

- `HelikonAgentRunner::run` (`runner.rs:133-155`) builds a `TracerHandle` with
  `TracerHandle::builder()` with `with_tag("agent-host")` only. It sets no session id and no user
  id (changed on 2026-12-12): the trace pipeline puts them on each span, and a second write adds a
  duplicate attribute.
  `run_context` in `adapters/helikon/permissions.rs` (about line 224) gets a new parameter for it.
  Today it passes `TracerHandle::default()`.
- The session id is the thread id. The user id is the inbox principal, as canonical PRN text. It
  is not the `source` of an event: the HTTP ingress sets `source` to `urn:paigasus:agents:http:<prn>`
  (`ingress.rs:37,104`), and a timer event has a host `source`. A principal identifier is metadata
  (Q2), so it goes to every exporter.
- Phase 2 adds no `actorprn` attribute.
- Helikon core 0.9 then records the tag on its `agent.run` span (`invoke_agent`) and on each
  `agent.turn` span (`agent.rs:992-1019`, `1444-1464`).
- `langfuse.session.id` and `langfuse.user.id` are on each span of a run and of a compaction
  (2026-12-12). The host calls `prepare_trace_ids` on the root, right after it makes the span. This
  puts an empty cell in the OpenTelemetry context of the root, and each descendant inherits it.
  `set_trace_ids` fills the cell and sets the ids on the root. `run_claim` calls it when the
  resolver has returned the agent. The compaction calls it at once. One span processor in
  `paigasus-telemetry` then sets the two ids on each descendant at its start.
- A span that starts before the ids are known does not get them. A run whose resolve fails has no
  ids. A run that ends before the model call (screened, or a principal that is not allowed) has
  them.
- The cell is a typed context value. It is not baggage and not a `tracing` field, so no propagator
  sends it and the JSON log does not show it. `agent_host.timer.fire` and
  `agent_host.outbox.deliver` are separate roots, and they get no ids.
- Known gap: Helikon records `langfuse.trace.tags` as a JSON string, and Langfuse expects a
  string array. The host does not work around this. Follow-up in the Helikon repo (section 9).

**Children of `agent_host.run`.** The span tree of one run with a tool call and an outbox write
is (R9):

```text
agent_host.run
├── invoke_agent <agent>            (Helikon `agent.run`)
│   └── agent.turn
│       ├── chat <model>
│       └── execute_tool <tool>
└── agent_host.run.commit
    └── agent_host.run.commit.attempt
        └── agent_host.outbox.write
```

- Helikon `agent.run` has no explicit parent (`agent.rs:992`), so the current span
  `agent_host.run` becomes its parent. This needs no Helikon change.
- `agent_host.run.commit` is a child around `commit_record` (`run_commit/commit.rs:86`). It has one
  child `agent_host.run.commit.attempt` for each `attempt`, with the attribute
  `paigasus.commit.attempt` and the status `ERROR` on a rollback.
- `agent_host.outbox.write` is a child of the attempt span around `write_outbox`, with
  `paigasus.outbox.message_count`.

**`agent_host.compaction`.** The compaction (the flush turn and the summary call) runs after the
run. It gets its own root `agent_host.compaction`, so its Helikon spans do not become orphan
traces. The host creates this span while it still holds the run span, calls
`compaction_span.follows_from(&run_span)`, and then drops the run span (R11). A `tracing` span
closes when its last handle drops, so the host does not hold the run span during the compaction.
The compaction root carries no content in phase 2 (R15).

**`agent_host.outbox.deliver`.** A root span for each send in the outbox loop
(`outbox_loop.rs`, the spawned send task). Attributes: `paigasus.outbox.kind`, the result, and
`paigasus.run.id` of the head item (`ClaimedSend.items[0].run`). A digest send also gets
`paigasus.outbox.digest_size` (the item count). The span never holds `subject` or `body` (R13).
(My call: no stored `traceparent` on `outbox_message`, to keep the SMA-792 code untouched; the
run id joins them.) It is not in the default `root_spans`.

**`agent_host.timer.fire` (R12).** A short root span in the scheduler fire.

- `PgScheduler::attempt` (`scheduler.rs:253`) opens it after the `SELECT … FOR UPDATE OF t SKIP
  LOCKED` returns a row (`scheduler.rs:261-264`) and before `build_fire_event`. A pass with no
  due row opens no span. The rest of the fire runs inside the span.
- `build_fire_event` gets a new parameter `traceparent: Option<&str>`. The value comes from
  `traceparent_of(&span)`, only when the span is sampled. The event then carries a `traceparent`
  extension, so the run that handles it links to the fire.
- A fire that retries writes a new `traceparent`. That is not a payload mismatch: the duplicate
  check compares the type and the data only (`inbox_repository.rs:147`).
- `fire_due` (`scheduler.rs:408-416`) opens no span. Each fire is its own root.

### 7.4 Content

- Content means the run input text (the rendered events of the user turn) and the run output
  text. `HelikonAgentRunner::run` sets them on `agent_host.run` with `set_content`, as
  `langfuse.observation.input` and `langfuse.observation.output` (R11). Langfuse reads these keys
  first (research, 2026-12-10). Tempo shows them as plain attributes.
- `content_capture: bool` (true when at least one exporter has `capture_content`) is a field of
  `HelikonAgentRunner`. `main.rs` sets it when it builds the runner. It is not a worker setting,
  and there is no global (R11). The runner sets content only when the field is true.
- `set_content` calls `OpenTelemetrySpanExt::set_attribute`. That path is OTel-only, so the JSON
  log layer never sees content. Content is never a `tracing` field.
- Each content attribute is truncated to 32 KiB, with `paigasus.content.truncated = true`.
- **The content rule (R7).** An attribute is content when its key equals one of these prefixes or
  starts with it. The list is one closed constant `CONTENT_KEY_PREFIXES`:
  - `gen_ai.prompt`, `gen_ai.completion`, `gen_ai.input.`, `gen_ai.output.`,
    `gen_ai.tool.call.`;
  - `langfuse.observation.input`, `langfuse.observation.output`, `langfuse.trace.input`,
    `langfuse.trace.output`;
  - `mlflow.span`, `input.value`, `output.value`.
- The `FilteringProcessor` of an exporter without `capture_content` removes these keys from span
  attributes, span event attributes and link attributes.
- The list also covers keys that the host does not set today. So a later setter cannot leak
  content through the strip.
- Error strings and the fields of `tracing` events follow the JSON-log rule, not the content rule.
  Such a field is in the JSON log already, so it may also be in a span event. The JSON-log rule
  (A2) keeps content out of both. The layer turns no error event into a status text or an
  exception (7.2).
- Tests: section 8.

### 7.5 Local stack

- Add Grafana Tempo to `ops/observability/docker-compose.yml`, with OTLP HTTP on 4318, and a
  Grafana datasource `tempo` in provisioning.

### 7.6 Dashboard and "done when" for phase 2

- The agent-host dashboard gets a row **Traces** with a Tempo search panel (TraceQL
  `{ name = "agent_host.run" }`).
- Verification: start the local stack and the agent host with the scripted test model, send one
  event that makes the agent use a tool and write to the outbox, and see one trace with the tree
  of 7.3, with `paigasus.claim.duration_ms` on the root and a `cloudevents.event` span event for
  the trigger. The runbook records the steps.
- The automated tests of section 8 (phase 2 rows) pass, and each one is proven to bite.

## 8. Testing summary

| What | How |
|---|---|
| Metric names | `names.rs` registration tests, `repo:observability-drift` |
| Primes | one `prime_*_at_zero` test for each new prime, the two trace counters included (phase 2) |
| Buckets | one render test for each override |
| Takeover counter | `*_pg`: expired with no release → +1; released then taken → +0; first take → +0; a release that commits while a take waits → +0; a take that rolls back → +0 |
| Inbox sampler | `*_pg`: values, the cap, the `not_before` base time, the timestamp not set on a failed read |
| Scheduler success timestamp | not set when the lag read fails |
| Fire lag, delivery latency, per-run tokens | `*_pg` or unit tests on rendered text |
| Alerts | promtool tests (5.6), Rust fault test (6), runbook anchor check |
| Chart | golden case `agent-host`, refusal test, rules-copy drift check (phase 1b) |
| Root allow list (phase 2) | in-memory exporters: a child of an allowed root reaches only the exporters whose list holds the root; a root in no list gives `Drop`; `sample_ratio` applies to allowed roots only; the mask survives a child that ends before its root |
| Content strip (phase 2) | two in-memory exporters, one with and one without `capture_content`; one key for each prefix, on a span, a span event and a link; the 32 KiB cap |
| Content not in the JSON log (phase 2) | the production layer stack on a thread-local subscriber: a new `paigasus_logging::test_support` variant with the JSON layer on a buffer writer and the OTel layer over an in-memory exporter, `capture_content = true`. Positive control: the marker is in the exported span. Check: the marker is not in the JSON text. Bite proof: change `set_content` to `Span::record` and see the check fail |
| Blocking exporter (phase 2) | an exporter whose export never returns: runs take their normal time, the in-flight count stays at `max_queue_size`, and `queue_full` drops are counted |
| HTTP adapter (phase 2) | `TokioHttpClient` against a local axum server on a `multi_thread` runtime: the path is the configured endpoint as given; the header set is exact; the body decodes as an OTLP protobuf request; a server that never answers gives an error within `timeout_secs` plus 1 s, and the task is aborted |
| No `OTEL_*` effect (phase 2) | one test process sets `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_EXPORTER_OTLP_TRACES_HEADERS`, the `*_TIMEOUT`, `*_COMPRESSION` and `*_PROTOCOL` variables, the four `OTEL_BSP_*` variables, `OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG`, the three `OTEL_SPAN_*_COUNT_LIMIT` variables, `OTEL_RESOURCE_ATTRIBUTES`, `OTEL_SERVICE_NAME` and `OTEL_SDK_DISABLED`, and checks that the request, the resource and the limits do not change |
| Config checks (phase 2) | one refusal test for each rule of 7.2; a `headers_file` error names the line number and not the value; a backend that is down does not fail the boot |
| `traceparent` (phase 2) | valid input gives a link; negative tests: uppercase hex, version other than `00`, zero trace id, zero span id, a wrong length, extra fields; `tracestate` is ignored |
| Span tree (phase 2) | one Docker-backed `*_pg` test with `HelikonAgentRunner`, the scripted test model and `PgRunCommitter`, in the `docker-containers` filter (C5): the tree of 7.3, the links, the span events, `paigasus.claim.duration_ms`, the status from the class, and no span for an empty claim |
| Timer, compaction, outbox spans (phase 2) | the fire event carries the `traceparent` of `agent_host.timer.fire`; `agent_host.compaction` has a link to the run; `agent_host.outbox.deliver` has the head run id and `paigasus.outbox.digest_size`, and no subject or body |
| Shutdown (phase 2) | the processors shut down in parallel, each within `shutdown_timeout_secs`; a processor whose shutdown blocks does not hold the others past the deadline |
| No `.enter()` (phase 2) | a nextest in the agent host fails on `.enter()` in `src/` |
| No exporter configured | the subscriber builds with no OTel layer |
| `RUST_LOG=warn` | spans are still exported |

Each new test must be proven to bite: delete the hook and see the test fail.

## 9. Follow-ups (not in SMA-798)

- Cost per run, when the Gateway reports a price for each call (N1).
- Helikon: content for each model call and tool call under an opt-in (N4).
- Helikon: record `langfuse.trace.tags` as a string array, not a JSON string (7.3).
- Trace export for IAM and the gateway, and `traceparent` on gateway calls (N3).
- `traceparent` injection in event producers (N6).
- ~~The outbox latency base time when SMA-792 PR 2 adds pacing (5.7).~~ Done on 2026-12-08: see 5.7.
- The agent host in the kind e2e (6A.4).
- `trace_id` and `span_id` in JSON log lines when the OTel layer is on (R14).
- An alert on `agent_host_trace_export_failures_total` and `agent_host_trace_spans_dropped_total`
  (R10).
- The chart: a mount for `headers_file`, and a termination grace period that holds `drain_for`
  plus `shutdown_timeout_secs`, after SMA-911 merges (R15).
- Content on the compaction root (`agent_host.compaction`) (R15).
- ~~Langfuse user id and session id on every span of a run.~~ Done on 2026-12-12: see 7.3. Langfuse
  filters and aggregates by these ids only when each span has them, not only the root (Langfuse
  docs, 2026-12-10). Sven asked for this follow-up on 2026-12-10.
- A TLS gRPC listener for the chart's IAM backend (SMA-911 spec 5.8). The agent host accepts plain
  text only for a loopback host, so its worker cannot use the chart's own IAM backend today.

## 10. Open questions for Sven

- Q1. **Answered (2026-12-08):** ship the alerts as a `PrometheusRule`, and add the agent host to
  the chart. Section 6A.
- Q2. **Answered (2026-12-08):** a principal identifier is metadata, not content. 7.1 and 7.3
  use this answer.

## 11. Left to the builder

- Histogram bucket boundaries inside the ranges of 5.5.
- The exact config keys of 7.2, in the style of the existing configs. The defaults of 7.2 stay.
- ~~The `opentelemetry` crate versions.~~ Settled in revision 4 (7.2). The builder confirms that
  they pass `:deny`, `:osv` and `:machete` in the real workspace.
- ~~The queue sizes and the span limits of 7.2.~~ Settled in revision 5 (7.2).
- ~~Whether the 0.33 OTLP builder exposes a retry policy.~~ Settled: it does (7.2).
