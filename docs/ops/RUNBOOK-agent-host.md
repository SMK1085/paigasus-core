# Agent host RUNBOOK — `paigasus-agent-host`

Operator reference for the Prometheus metrics, the Grafana dashboard and the alert rules of the
agent host. The shared parts (the `/metrics` endpoint, the local stack, the privacy rules) are in
`docs/ops/RUNBOOK-observability.md`. This file holds the parts that are specific to the agent host.

The design is in
`docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md`. The service
README is `rs/crates/services/paigasus-agent-host/README.md`.

---

## 1. Overview

The agent host stores events in an inbox. A worker takes the events, runs the agent, and commits
the result. A run can queue messages in the outbox. A dispatcher then sends them. Timers add
events to the inbox later. One section of the metric catalog (section 2) covers each step.

The life of an event:

1. **Insert.** The HTTP ingress or the NATS source stores an event as a `pending` row of
   `inbox_event`. The counters `agent_host_inbox_events_inserted_total`,
   `agent_host_inbox_events_duplicate_total` and `agent_host_inbox_events_payload_mismatch_total`
   count the result. Each has the label `channel`.
2. **Wait.** The inbox sampler reads the inbox every `inbox_sampler.interval_secs`. It sets
   `agent_host_inbox_lag_seconds`, `agent_host_inbox_pending_events` and
   `agent_host_archived_pending_events`.
3. **Claim.** A worker takes the lease of the inbox, then claims the due events. The counters
   `agent_host_claims_total` and `agent_host_lease_takeovers_total` count claims and takeovers. An
   event that has no attempts left goes to `dead`: `agent_host_inbox_events_dead_total`.
4. **Run.** The agent runs. `agent_host_runs_total` counts the end of each run by `class`.
   `agent_host_run_duration_seconds` and the token histograms measure it.
5. **Commit.** The worker commits the run under the lease. A lost lease counts in
   `agent_host_lease_lost_total`. The event goes to `done`: `agent_host_event_attempts`.
6. **Outbox.** A run that sends a message writes `outbox_message` and `outbox_delivery` rows. The
   dispatcher sends them. `agent_host_outbox_deliveries_total` and
   `agent_host_outbox_delivery_latency_seconds` measure the result.
7. **Timers.** The scheduler fires a due timer. The fire inserts an event into the inbox (step 1).
   `agent_host_scheduler_lag_seconds` and `agent_host_timer_fire_lag_seconds` measure it.

The agent host serves `/metrics` on `http_addr` (default `0.0.0.0:8086`) when `metrics.addr` is
not set. Set `metrics.addr` (or `AGENT_HOST_METRICS__ADDR`) to serve it on a separate listener.
Its port must differ from the port of `http_addr`.

---

## 2. Metric catalog

Every name starts with `agent_host_`. A counter name ends with `_total`. Each series that has no
label in this list has no label. No label holds an agent, an organization, a principal, a tool
name, a thread or a run id.

### 2.1 HTTP

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_http_requests_total` | counter | HTTP labels of the shared layer | Requests that the HTTP surface served. |
| `agent_host_http_request_duration_seconds` | histogram | as above | The duration of a request. |
| `agent_host_http_inflight_requests` | gauge | none | Requests in progress. |

### 2.2 Inbox and lease

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_inbox_events_inserted_total` | counter | `channel` (`http`, `nats`) | Events stored as new rows. |
| `agent_host_inbox_events_duplicate_total` | counter | `channel` | Inserts that found a stored row with the same key. |
| `agent_host_inbox_events_payload_mismatch_total` | counter | `channel` | Duplicates whose type or data differ from the stored row. |
| `agent_host_inbox_events_dead_total` | counter | `reason` (`max_attempts`, `screened`) | Events that moved to `dead`. Both reasons start at 0. |
| `agent_host_inbox_last_dead_timestamp_seconds` | gauge | none | The Unix time of the last event that a claim moved to `dead` after the last attempt. |
| `agent_host_claims_total` | counter | none | Claims that committed with at least one event. Each claim opens one run. |
| `agent_host_lease_lost_total` | counter | `operation` | Lease losses. The values are listed in `names.rs`. |
| `agent_host_lease_takeovers_total` | counter | none | Takes of an expired lease that no release ended. See section 2.2.1. |
| `agent_host_inbox_lag_seconds` | gauge | none | The age of the oldest due pending event, in seconds. 0 when none is due. |
| `agent_host_inbox_pending_events` | gauge | none | The number of `pending` events of the inboxes that this host can take, due or not. It stops at 100001. |
| `agent_host_archived_pending_events` | gauge | none | The `pending` events of inboxes whose agent is archived. No worker takes them. |
| `agent_host_inbox_sampler_last_success_timestamp_seconds` | gauge | none | The Unix time of the last good inbox sample. |
| `agent_host_event_attempts` | histogram | none | The `attempts` of an event when it goes to `done` or `dead`. |
| `agent_host_nats_messages_terminated_total` | counter | none | NATS messages that the host ended with `term`, because the body does not parse. |
| `agent_host_nats_messages_tenancy_skipped_total` | counter | none | NATS messages that the host acked and skipped, because the event does not name the inbox org. |
| `agent_host_nats_messages_unmapped_total` | counter | none | NATS messages on a subject that no channel maps. |

The inbox gauges come from one statement of the inbox sampler. These facts apply to them:

- **Absent until the first good sample.** `agent_host_inbox_lag_seconds`,
  `agent_host_inbox_pending_events` and `agent_host_archived_pending_events` do not exist before the
  first good read. `agent_host_inbox_last_dead_timestamp_seconds` and
  `agent_host_outbox_last_dead_timestamp_seconds` do not exist before the first dead event. An
  absent series does not fire an alert.
- **Pending includes events in a run.** An event that a run holds stays `pending` until the run
  commit. So `agent_host_inbox_pending_events` counts the events of a run that is still in
  progress.
- **The lag base time.** The lag is the time since the event became due. The base time is
  `GREATEST(received_at, not_before)`. An event that comes back after a retry delay does not look
  old at once. An event in a leased inbox counts too.
- **The sampler timestamp.** The sampler writes `agent_host_inbox_sampler_last_success_timestamp_seconds`
  once at its start, then only after a good read. After a restart, a sampler that never succeeds
  looks fresh until its timestamp is older than the staleness threshold. The stale alert then fires
  after its `for`.

#### 2.2.1 Lease takeovers

A take of an expired lease counts as a takeover when no release ended that lease. A crash, a kill,
a lost lease, a dropped lease and a re-take by the same holder all count.

A release that runs after the lease expiry changes nothing: the lease is already expired, so the
next take counts a takeover.

During a rolling deploy, the count can be wrong in both directions. Both effects end when the
deploy ends.

- **Over-counted.** A lease that an old binary released counts once. The old binary does not know
  the column `inbox_lease.released`.
- **Under-counted.** An old binary does not reset `released`. A row that an old binary inserts gets
  the default `released = true`. A takeover of such a lease is then not counted.

Migration `m0011` adds the columns `released` and `taken_over` to `inbox_lease`.

### 2.3 Timers and scheduler

The scheduler series that follow exist only when `timers.enabled` is true.

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_timer_fired_total` | counter | `kind`, `origin`, `outcome` | Timer firings. |
| `agent_host_timer_fire_errors_total` | counter | `class` (`permanent`, `transient`) | Timer rows that a pass could not fire. |
| `agent_host_timer_failed_total` | counter | `kind`, `origin` | Timer rows that a pass set to `failed`. |
| `agent_host_timer_cancel_not_active_total` | counter | none | Timer cancels that found the timer not live. |
| `agent_host_timer_tool_calls_total` | counter | `tool`, `outcome` | Calls of the timer tools. |
| `agent_host_timer_operator_changes_total` | counter | `action` (`pause`, `resume`, `cancel`), `result` (`changed`, `not_active`, `not_found`, `archived`, `forbidden`, `error`) | Operator changes of agent timers. A resume that ends as `failed` counts as `changed`. The host sets each series to zero at boot. |
| `agent_host_scheduler_pass_duration_seconds` | histogram | none | The duration of one scheduler pass. |
| `agent_host_scheduler_lag_seconds` | gauge | none | The age of the oldest due active timer after a pass. 0 when none is due. |
| `agent_host_scheduler_last_pass_timestamp_seconds` | gauge | none | The Unix time of the last pass that finished. |
| `agent_host_scheduler_last_success_timestamp_seconds` | gauge | none | The Unix time of the last pass whose lag read succeeded. |
| `agent_host_timer_fire_lag_seconds` | histogram | `kind` | Seconds from `scheduled_at` to the fire that inserted an event. A resumed follow-up that is in the past keeps its `scheduled_at`, so the value is the length of the pause plus the wait. |

The scheduler writes `agent_host_scheduler_last_success_timestamp_seconds` once at its start, then
only after a good pass. After a restart, a scheduler that never succeeds looks fresh until its
timestamp is older than the staleness threshold. The stale alert then fires after its `for`.

### 2.4 Runs and workers

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_runs_total` | counter | `class` (`completed`, `stopped`, `deferred`, `waiting`, `skipped`, `deterministic`, `transient`, `host_fault`, `screened`, `discarded`, `shutdown`) | Runs that ended. An archived agent stops a deferred run, so it counts `stopped`. |
| `agent_host_run_duration_seconds` | histogram | none | The duration of a run, from before the claim to the end of the commit. |
| `agent_host_events_screened_total` | counter | none | Events that the screen flagged. |
| `agent_host_commit_memory_conflicts_total` | counter | none | Run commits that the memory store refused with a version conflict. |
| `agent_host_commit_outcome_unknown_total` | counter | none | Commits whose COMMIT statement failed, so the outcome is unknown. |
| `agent_host_worker_restarts_total` | counter | none | Restarts of a worker of the pool. |
| `agent_host_worker_host_fault_paused` | gauge | none | 1 while the worker pool pauses after host-wide host faults, else 0. |
| `agent_host_worker_models_paused` | gauge | none | The number of models whose runs pause after host faults (a gateway 403 or 404, a quota refusal or a silent model). |
| `agent_host_memory_s3_skipped_objects_total` | counter | `reason` | Memory objects that a read skipped or refused. |
| `agent_host_memory_s3_partial_applies_total` | counter | none | S3 memory change sets that the store applied in part. |
| `agent_host_memory_refusals_total` | counter | `kind` | Memory tool commands that the host refused. |

### 2.5 Tokens and compaction

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_input_tokens_total` | counter | `kind`, `phase` | Input tokens of model calls. |
| `agent_host_output_tokens_total` | counter | `phase` | Output tokens of model calls. |
| `agent_host_run_input_tokens` | histogram | none | The input tokens of the run phase of one run. |
| `agent_host_run_output_tokens` | histogram | none | The output tokens of the run phase of one run. |
| `agent_host_run_overhead_tokens` | histogram | none | The estimated fixed overhead of one run. |
| `agent_host_overhead_budget_breaches_total` | counter | none | Runs whose overhead is above the budget of the agent. |
| `agent_host_compactions_total` | counter | `policy`, `outcome` | Compactions of threads. |

The flush and summary tokens are in the counters only. The per-run histograms hold the run phase.

### 2.6 Outbox

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_outbox_messages_total` | counter | `kind` (`message`, `approval_request`) | Messages that a committed run wrote. Both `kind` values start at 0. |
| `agent_host_outbox_undeliverable_total` | counter | none | Messages that a run wrote with no delivery. |
| `agent_host_outbox_recent_skipped_total` | counter | none | Run commits whose `/messages/recent.md` line was dropped. |
| `agent_host_outbox_deliveries_total` | counter | `kind`, `result` (`sent`, `retry`, `dead`) | Sends that reached a result. A digest is one send, so it counts once. `dead` starts at 0 for each `kind`. |
| `agent_host_outbox_channel_faults_total` | counter | `kind`, `reason` | Channel faults of sends. |
| `agent_host_outbox_digests_total` | counter | `kind` | Digests that were sent. A digest is one send of the held messages of one agent inbox. |
| `agent_host_outbox_oldest_pending_age_seconds` | gauge | `kind` | The age of the oldest delivery that is not final. 0 when none. |
| `agent_host_outbox_dead_deliveries` | gauge | none | The count of `dead` deliveries. |
| `agent_host_outbox_last_dead_timestamp_seconds` | gauge | none | The Unix time of the last delivery that went to `dead`. |
| `agent_host_outbox_delivery_latency_seconds` | histogram | `kind` | Seconds from the base time of a delivery to its recorded `sent`. The value includes a pacing hold. A digest gives one sample, from its first member. |
| `agent_host_run_reports_total` | counter | `report` (`message`, `silent`) | Committed runs, by the run report. |

The delivery latency base time is `coalesce(outbox_delivery.redriven_at, outbox_message.created_at)`.
The value includes any planned delay: a back-off, a pacing hold, or a quiet-hours hold before a
digest. So a high latency does not always mean that the dispatcher is slow.


### 2.7 Tool-call decisions

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_tool_decisions_total` | counter | `decision`, `tier` | Final decisions of tool calls. |
| `agent_host_tool_decision_seconds` | histogram | none | The time of one decision. |
| `agent_host_tool_decision_record_failures_total` | counter | none | Decision records that the host could not write. |

### 2.8 Trace export

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_trace_spans_dropped_total` | counter | `exporter`, `reason` (`queue_full`, `shutdown`) | Spans that the trace pipeline dropped before it sent them. |
| `agent_host_trace_export_failures_total` | counter | `exporter` | Export calls that failed. |

The label `exporter` is the `name` of an exporter in `[[telemetry.traces.exporters]]`. Both counters
start at 0 for each configured exporter, and `agent_host_trace_spans_dropped_total` starts at 0
for each `reason`. When no exporter is configured, the series do not exist. No alert reads these
counters yet. See section 5.6.

### 2.9 Egress proxy

The egress proxy sidecar (`paigasus-egress-proxy`) exports these metrics on its own `/metrics`
endpoint. No label holds an organization, a principal, a host or a credential id.

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_egress_requests_total` | counter | `outcome` (`injected`, `passed`, `denied_host`, `denied_ip`, `denied_fronting`, `denied_method`, `ambiguous_binding`, `credential_unusable`, `upstream_error`, `refresh_failed`, `limited`, `suspended`) | Requests through a run proxy, by result. |
| `agent_host_egress_credentials_skipped_total` | counter | `reason` (`unknown_key`, `auth_failed`, `invalid_binding`) | Credentials that a run does not get, at registration or at a reload. |
| `agent_host_egress_refreshes_total` | counter | `outcome` (`ok`, `reused`, `invalid_grant`, `error`, `commit_failed`) | OAuth token refreshes. |
| `agent_host_egress_runs_registered` | gauge | none | The runs that the sidecar holds now. |
| `agent_host_egress_registration_failures_total` | counter | `reason` (`refused`, `capacity`, `store_unavailable`, `bad_request`, `internal`) | `RegisterRun` calls that the sidecar did not accept. |
| `agent_host_egress_credentials` | gauge | `state` (`active`, `disabled`, `needs_reauthorization`, `unreadable`) | Credential rows in each state. A sampler sets all four states every 60 s. A failed read keeps the last values. |
| `agent_host_egress_suspended` | gauge | none | 1 while every run is suspended (HTTP 503), else 0. |
| `agent_host_egress_log_lines_dropped_total` | counter | none | Denied-request log lines that the per-run rate limit dropped. |
| `agent_host_egress_last_registration_failure_timestamp_seconds` | gauge | none | The Unix time of the last refused `RegisterRun` call. 0 until the first failure. |
| `agent_host_egress_last_refresh_failure_timestamp_seconds` | gauge | none | The Unix time of the last refresh with the outcome `invalid_grant`, `error` or `commit_failed`. 0 until the first failure. |

The sidecar sets each counter series to 0 at start (`prime_all` in `src/metrics.rs`). It also sets
`agent_host_egress_suspended` and the two last-failure timestamp gauges to 0 at start. So
`increase()` sees the first event of a new pod after its first scrape. A failure before the first
scrape gives a first sample above 0, and `increase()` reads 0 for it. The last-failure timestamp
gauges cover that case.
The sidecar suspends all runs in two cases. The first case: two store checks fail in a row. The
suspension ends after the first good check. The second case: the re-check task ended. That
suspension stays until you restart the pod. The alerts that read these metrics are in section 4.

### 2.10 Deferred tool call approvals

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_approval_requests_total` | counter | none | Deferred tool calls that a run commit wrote as approval requests. Starts at 0. |
| `agent_host_approval_replies_total` | counter | `result` (`recorded`, `repeated`, `closed`, `expired`, `forbidden`, `not_found`) | Replies to approval requests. Each `result` starts at 0. A reply that fails with no credential (401), an IAM fault, a bad decision body, a store fault or an internal fault is not counted. |
| `agent_host_approval_refusals_total` | counter | `reason` (`client`, `agent_marker`) | Approval reads and decisions refused before the token check. Each reason starts at 0. |
| `agent_host_approval_resolutions_total` | counter | `outcome` (`executed`, `denied`, `expired`, `superseded`, `outcome_unknown`, `refused`, `abandoned`) | Approval rows that reached `resolved`. Each row counts at most once, after the commit that resolved it. A commit with an unknown outcome counts no row, also when it landed. Each `outcome` starts at 0. |
| `agent_host_approval_wait_seconds` | histogram | none | Seconds from the creation of a request to the decision of a person. |
| `agent_host_approvals_open` | gauge | none | Rows in the state `open`. The outbox housekeeping pass of each replica sets it, so it needs `outbox.enabled`. Each replica reports the same value: use `max()` in a dashboard, not `sum()`. |
| `agent_host_approval_oldest_open_seconds` | gauge | none | The age of the oldest `open` row by the database clock. 0 when none is open. A value that grows shows a stuck approval before the expiry ends it. Each replica reports the same value: use `max()`, not `sum()`. |

### 2.11 The Bash tool sandbox

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_sandbox_available` | gauge | none | 1 when the sandbox of the Bash tool passed the boot probe, 0 when it failed. The host exports it only when `[sandbox]` is set. So 0 means: configured and not working. |

### 2.12 Replay of a dead event

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_event_replays_total` | counter | `result` (`replayed`, `not_dead`, `archived`, `ends_approval`, `not_found`, `error`) | Replays of a dead inbox event that reached the store (SMA-799). A call counts one result. A refusal before the store (a bad caller, an unknown inbox) counts nothing. Each `result` starts at 0. |

### 2.13 Write of a memory file

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_memory_edits_total` | counter | `action` (`put`, `delete`), `result` (`done`, `conflict`, `invalid`, `limit`, `archived`, `error`) | Memory file writes of the operator API that passed the access check (SMA-799). A write counts one result. A refused caller counts nothing. The label has no path. Each pair starts at 0. A rise of `conflict` means that a person and a run, or two people, changed the same file. A rise of `error` means a store fault: read the logs of the host. |

### 2.14 TLS of the gRPC listener

These families exist only when `[grpc_tls]` is set (SMA-1064). Each replica reports its own values.

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_grpc_tls_certificate_expiry_timestamp_seconds` | gauge | none | The end date of the certificate that new gRPC connections get, in Unix seconds. |
| `agent_host_grpc_tls_reload_failures_total` | counter | none | Reload attempts that kept the old certificate. The host reads the two files every 60 s. A file that cannot be used counts on each attempt. It starts at 0. |
| `agent_host_grpc_tls_handshake_failures_total` | counter | `reason` (`failed`, `timeout`, `evicted`) | TLS handshakes that did not complete: a TLS error (for example a plain-text client), no end in 5 s, or closed because 512 handshakes were open. Each `reason` starts at 0. |

### 2.15 The external agents

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `agent_host_agent_routes_skipped_total` | counter | none | External agents that an answer of `ListAgentRoutes` left out. It counts one for each agent and each answer. The warning in the log names the agent and the cause. Cause 1: the row holds a word that this binary does not know. The usual reason is an old replica next to a newer release: replace the old replica. Cause 2: the agent has a credential, and the request did not set `accepts_sealed_credentials`. The gateway is then too old: it cannot send the credential, and it answers 404 for this agent. Deploy a gateway later than 0.12.0. |
| `agent_host_agent_route_events_total` | counter | `result` (`published`, `dropped`, `off`) | SMA-1175. One for each committed write of an external agent that changed the registry, and one for each credential report of a gateway that changed the stored credential result. It is the hint on `agents.route.changed`. `published` means that the host handed the event to the NATS client, not that the server took it: a publish that the server refuses shows only as a server error in the log of the host (`the NATS server reported an error`), for example when the identity `agent-host-consumer` has no grant. `dropped` means that the queue of 1024 events was full or closed, or that the client refused the event. `off` means that the host has no `[nats]` section. A lost event is no fault of a write: the gateway finds the change at its next pull. |
| `agent_host_agent_observation_reports_total` | counter | `kind` (`health`, `credential`, `framework`), `result` (`applied`, `ignored`) | Report entries of the gateways. `ignored` means that the entry was late or not valid. A framework entry over a limit also logs a warning with the name of the field (SMA-1050). The host does not count an entry that has no kind. |
| `agent_host_agent_probe_lag_seconds` | gauge | none | The age of the oldest due health probe at the last claim that returned an agent. Each replica reports the lag of its own last claim, so a dashboard uses `max()`. The value stays when no gateway claims, and also when the claims return no agent. So an old value does not prove a current lag. The series of a replica does not exist before its first claim that returns an agent. |

These two metrics need a gateway that probes. The detection work of SMA-1052 does not change the lag
series. When gateways probe, a lag above one
period for some minutes means that the gateways fall behind, but only while the value still
changes. The gauge keeps its last value when a claim returns no agent. So first make sure that the
lag is current: the `health` series of `agent_host_agent_observation_reports_total` must increase.
The fix is then more probe capacity in the gateways, or one more gateway replica.

---

## 3. Run the local stack

The local stack is Prometheus and Grafana in `ops/observability/`. See
`docs/ops/RUNBOOK-observability.md` section 3 for the compose commands. The agent host runs natively.

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"

# 1. In terminal 1, start Postgres and the agent host. The script makes a throwaway Postgres
#    container, and it runs until Ctrl-C. dev.sh binds the HTTP API to a random loopback port,
#    and Prometheus in Docker cannot reach it. So put /metrics on its own listener, on the port
#    that prometheus.yml scrapes.
AGENT_HOST_METRICS__ADDR=0.0.0.0:8086 rs/crates/services/paigasus-agent-host/scripts/dev.sh
#    /metrics: http://127.0.0.1:8086/metrics

# 2. In terminal 2, start Prometheus and Grafana.
cd ops/observability
docker compose up
```

The compose stack also starts Tempo. Tempo takes OTLP traces on port 4318 and serves its API on
port 3200. Grafana has a Tempo data source, and the dashboard has a Traces row. To send traces
to it, see section 5.7. Tempo has no volume. When you remove the container, the traces are lost.
Use this stack for development only.

This start serves metrics only. `dev.sh` starts only Postgres, and it sets
`AGENT_HOST_WORKER__ENABLED=false` by default. With the workers off, no sampler runs and no event
gets a run, so the Inbox, Runs and Tokens rows stay empty. To run events, set
`AGENT_HOST_WORKER__ENABLED=true`. The worker then needs the `[permissions]` section, and
`[permissions]` needs the `[iam]`, `[gateway]` and `[nats]` sections (see the README). Start IAM,
the gateway and NATS first.

The ingress and the agent API need the `[iam]` section, and every request needs a valid IAM
bearer token. To run a whole event without a model provider, use the feature `test-model`.
`dev.sh` runs `cargo run` without features, so it cannot start this build. Start the host
yourself, with the environment that `dev.sh` prints: `cargo run --locked -p paigasus-agent-host
--features test-model`. Set `PAIGASUS_TEST_MODEL_SCRIPT` to a JSON script file. The host then
registers the model `scripted`. A release build with this feature does not compile.

The listener `0.0.0.0:8086` has no authentication, and it is open on every interface of the
machine. Use it only on a development machine, and block the port in the firewall on an untrusted
network.

Prometheus scrapes the agent host as the job `agent-host` on `host.docker.internal:8086`. The
rules file `ops/observability/prometheus/rules/agent-host.rules.yml` loads with the other rules.

### Dashboard tour

The dashboard "Paigasus Agent Host" (`agent-host.json`) has six rows. This is how one event moves
through them:

1. **Inbox.** The event arrives. The insert rate rises. `agent_host_inbox_pending_events` goes
   to 1, and the lag gauge shows the age of the event.
2. **Runs.** A worker claims the event. The claim rate rises. The event stays `pending` while the
   run is in progress, so the lag gauge continues to rise. The run commits, and the run `class`
   `completed` rises. The pending count goes back to 0.
3. **Timers.** If the run set a timer, the timer row shows the scheduler lag and the fire lag.
   When the timer fires, the event goes into the inbox again (step 1).
4. **Outbox.** If the run sent a message, the delivery result `sent` rises, and the latency
   histogram shows the time to the send.
5. **Tokens.** The token histograms show the input and the output of the run.
6. **Traces.** When trace export to Tempo is on (section 5), this row shows the traces of the run.

---

## 4. Alerts → runbook entries

The rules are in `ops/observability/prometheus/rules/agent-host.rules.yml`. The rule tests are
in `ops/observability/prometheus/rules/tests/agent-host.test.yml`. The thresholds are **starting
points**. To change one, edit the number in the `expr` or the `for:` in the rules file, and update
the rule test. The thresholds live only in that file.

| alert | threshold | `for` | severity |
|---|---|---|---|
| `AgentHostInboxOldestPendingAge` | lag above 300 s | 5m | warning |
| `AgentHostInboxSamplerStale` | sampler timestamp older than 120 s | 2m | warning |
| `AgentHostModelRunsPaused` | the runs of a model are paused (`agent_host_worker_models_paused` above 0) | 15m | warning |
| `AgentHostDeadLetterGrowth` | a dead inbox event or a dead delivery in 15m | 0m | warning |
| `AgentHostSchedulerLag` | scheduler lag above 120 s | 5m | warning |
| `AgentHostSchedulerStale` | scheduler timestamp older than 300 s | 2m | warning |
| `AgentHostEgressRegistrationFailures` | a refused `RegisterRun` in 15m | 0m | warning |
| `AgentHostEgressRefreshFailures` | a failed OAuth refresh in 15m | 0m | warning |
| `AgentHostEgressCredentialsNeedAttention` | a credential in `needs_reauthorization` or `unreadable` | 15m | warning |
| `AgentHostEgressSuspended` | the egress proxy answers 503 to every run | 2m | critical |
| `AgentHostSandboxUnavailable` | `agent_host_sandbox_available == 0` | 5m | warning |
| `AgentHostGrpcCertificateReloadFailing` | failed reloads of the gRPC certificate in 3m | 15m | warning |
| `AgentHostGrpcCertificateExpiringSoon` | the gRPC certificate expires in less than 24 hours | 5m | warning |

**The host is not scraped.** If Prometheus does not scrape the host at all, the alerts are
silent, because no series exists. `TargetDown` (`targets.rules.yml`) covers this case once the
`agent-host` scrape job exists.

### AgentHostInboxOldestPendingAge

**Meaning.** The oldest due pending inbox event is older than 300 s for 5m. The expression is
`max by (job) (agent_host_inbox_lag_seconds) > 300`. The workers do not take events, or the inbox
fills faster than the workers drain it.

**Likely causes:**

- Every worker is busy with long runs, or the pool is too small.
- The worker pool pauses after host faults (`agent_host_worker_host_fault_paused` is 1).
- The runs of one model pause after model-scoped host faults (`agent_host_worker_models_paused` is more than 0). The log line `the runs of one model pause after host faults in a row` names the model.
- A lease is held by a pod that is stuck. The lease expires after `lease.ttl_secs`.
- The model provider or the gateway is slow, so runs are long.

The sampler runs only on a pod with `worker.enabled = true`. If the workers are off on every pod,
no sampler runs: the inbox gauges disappear, and this alert and `AgentHostInboxSamplerStale` do
not fire. `TargetDown` does not fire either, because the pods still serve `/metrics`. Check
`count(agent_host_inbox_sampler_last_success_timestamp_seconds)`. A result with no series means
that no sampler runs. If the timestamp exists but `agent_host_inbox_lag_seconds` does not, the
sampler started but no read has succeeded yet: read the pod log after the line
`the inbox sampler started`.

The gauge counts only inboxes of active agents with a model that the host serves. The host serves the
`anthropic`, `openai` and `openai_compatible` models that IAM lists for its gateway key, to the agents
of the organization of that key. A model with `api_support` `responses` is served on the
`/v1/responses` route of the gateway. The gateway needs `[responses] enabled = true` for it.
If an agent has a model that the host does not serve, its events wait with no worker. The sampler does
not count these events, so this alert does not fire for them. The first SQL query below has no model
filter, so it shows these events too. Compare the model of each agent with the served names. The last
log line `the model catalog changed` lists them.

**Confirm:**

```promql
max by (job) (agent_host_inbox_lag_seconds)
agent_host_inbox_pending_events
max(agent_host_worker_host_fault_paused)
max(agent_host_worker_models_paused)
sum by (class) (rate(agent_host_runs_total[5m]))
```

```sql
-- the oldest due pending events, with the base time of the lag gauge
SELECT inbox_id, id, status, attempts, received_at, not_before, last_error,
       now() - GREATEST(received_at, not_before) AS age
FROM inbox_event
WHERE status = 'pending' AND not_before <= now()
ORDER BY age DESC LIMIT 20;

-- who holds the lease of that inbox
SELECT inbox_id, holder, token, expires_at, released, taken_over
FROM inbox_lease WHERE inbox_id = '<inbox id>';
```

**Remediation:**

1. If the pool is paused, read the log of the pod for the host fault, and fix its cause.
2. If the runs are slow, check the gateway and the model provider.
3. If the pool is too small, add pods, or raise the claim and worker settings.
4. If the events belong to an agent with a model that the host does not serve, make or enable the
   model in IAM (`ModelService`) for the organization of the gateway key. Use the provider
   `anthropic`, `openai` or `openai_compatible`. The host reads the models
   every 30 seconds, so no restart is necessary. A model with limits out of range is not served, and
   the host logs a warning. See `docs/ops/RUNBOOK-model-credentials.md`, section "Agents on
   OpenAI-family models". Archive the agent only to dispose of it on purpose: archiving does not process
   its `pending` events (no worker claims the inbox of an archived agent), and it cancels the
   active timers of the agent.
5. To tune the alert, change `300` or `for: 5m` in the rules file.

### AgentHostInboxSamplerStale

**Meaning.** The inbox sampler of one instance has had no good read for more than 120 s for 2m.
The expression is
`max by (job, instance) (time() - agent_host_inbox_sampler_last_success_timestamp_seconds) > 120`.
The lag gauge of that instance is then stale. A dead sampler would freeze the gauge at a quiet
value, so this alert watches the sampler itself.

After a restart, the sampler writes the timestamp once at its start. A sampler that never succeeds
looks fresh until the timestamp is older than 120 s. The alert then fires after its `for`.

**Likely causes:**

- The database is slow or unreachable. A read that times out does not move the timestamp.
- The statement timeout `inbox_sampler.timeout_secs` is too short for the size of the inbox.
- The sampler read hangs or fails, or the main pool has no free connection. A very large backlog can make
  the read time out. The lag sub-select reads every due pending event of the served inboxes. So the
  alert can fire during a backlog.
- The sampler interval `inbox_sampler.interval_secs` is large, close to the threshold.

**Confirm:**

```promql
time() - agent_host_inbox_sampler_last_success_timestamp_seconds
```

```sql
-- the statements of the sampler that run now or run long
SELECT pid, state, now() - query_start AS running, left(query, 120) AS query
FROM pg_stat_activity
WHERE datname = current_database() AND state <> 'idle'
ORDER BY running DESC;

SELECT count(*) FROM inbox_event WHERE status = 'pending';
```

**Remediation:**

1. Check the connection from the pod to Postgres, and the load of the database.
2. If the reads time out, raise `inbox_sampler.timeout_secs`. It must stay below
   `inbox_sampler.interval_secs`.
3. If the pool has no free connection, find the long statements with the SQL above, and end them.
4. To tune the alert, change `120` or `for: 2m`. Keep the threshold above the interval plus the
   timeout.

### AgentHostModelRunsPaused

**Meaning.** The runs of one model or more have paused after model-scoped host faults for 15m. The
expression is `max by (job) (max_over_time(agent_host_worker_models_paused[2m])) > 0`. The events
of a paused model are not due. So `AgentHostInboxOldestPendingAge` does not count them. The
`max_over_time` part bridges the short time between a pause and the probe run that starts the next
pause.

**Limit.** That time lasts until the events of the model are due again. After a pause, this is about
`retry.base_delay_secs`. With the default of 30 s, the alert works. Above about 150 s, the alert is
late. Above about 720 s, the gauge stays at 0 for more than 2m after each pause, and the alert
cannot fire. The gauge goes to 0 at most 15 s after a pause ends: the worker pool ends the pauses
that are over every 15 s, also while every worker task is inside a long run.

**Likely causes:**

- The gateway answers 403 for the model. For example, the key of the host has no grant for it.
- The gateway answers 404 for the model. For example, an administrator removed or renamed it.
- The model has `api_support` `responses`, and the Responses route of the gateway is off. The
  gateway then answers 404.
- A call for the model gets 429 `insufficient_quota` or `billing_error`. The token budget of the
  organization is used up, or the account of the vendor has no credit. With a used-up gateway budget,
  the models pause one at a time.
- The model sends no data for longer than `gateway.read_timeout_ms`. The `error` of the run starts
  with `the model gave no output before the read timeout ended`. If all models pause for this
  reason, check first if the gateway hangs.

**Confirm:**

```promql
max by (job, instance) (agent_host_worker_models_paused)
sum by (class) (rate(agent_host_runs_total[5m]))
```

The log line `the runs of one model pause after host faults in a row` names the model.

**Actions:**

1. Read the model name in the log line.
2. In IAM, check that the model exists and that the organization of the gateway key can use it.
   For a `responses` model, check that the gateway has `[responses] enabled = true`. See
   `docs/ops/RUNBOOK-model-credentials.md`, section 13. That section also describes the read
   timeout and the reasoning items of these models.
3. Correct the model, the grant, the budget or the vendor account. The next probe run then succeeds, and the pause ends.
4. If you cannot correct the model, change the model of each agent that uses it.

### AgentHostDeadLetterGrowth

**Meaning.** An inbox event ran out of attempts, or an outbox delivery went dead, in the last 15m.
The work is not retried. The expression has four terms joined with `or`: the increase of
`agent_host_inbox_events_dead_total{reason="max_attempts"}`, the increase of
`agent_host_outbox_deliveries_total{result="dead"}`, and the two last-dead timestamp gauges. The
counters start at 0, so `increase()` sees the first event. A restarted pod can still report a first
sample that is above 0, so the two timestamp gauges cover that case.

**A screened event does not fire this alert.** The reason `screened` is an expected rejection by
the screen. It counts in `agent_host_inbox_events_dead_total{reason="screened"}` and shows on the
dashboard. The alert reads only the reason `max_attempts`.

**Likely causes:**

- An event fails on every attempt: a bad payload, a tool error, a model error that does not clear.
- The gateway or the model provider fails for a long time, so each attempt of many events fails.
- A delivery gets a permanent error: a bad webhook URL, a refused secret or an address that
  the mail server rejects.
- A delivery is too old. The age rule moves it to `dead`.

**Confirm:**

```promql
sum by (reason) (increase(agent_host_inbox_events_dead_total[1h]))
sum by (kind) (increase(agent_host_outbox_deliveries_total{result="dead"}[1h]))
agent_host_outbox_dead_deliveries
sum by (kind, reason) (increase(agent_host_outbox_channel_faults_total[1h]))
```

```sql
-- dead inbox events. inbox_event has no time of death. The last attempt was due at
-- not_before, so an old event that died recently sorts near the top. Remove the LIMIT,
-- or filter on inbox_id or ce_type, to see all of them.
SELECT id, inbox_id, ce_type, attempts, received_at, not_before, last_error
FROM inbox_event WHERE status = 'dead' ORDER BY not_before DESC, received_at DESC LIMIT 50;

-- dead deliveries
SELECT d.id, d.channel_id, d.attempts, d.last_error, m.created_at
FROM outbox_delivery d JOIN outbox_message m ON m.id = d.message_id
WHERE d.state = 'dead' ORDER BY m.created_at DESC LIMIT 20;
```

**Remediation:**

1. Read `last_error` of the rows. Fix the cause: a payload, a tool, a channel setting.
2. For an inbox event, send a replacement event after the fix, with a new CloudEvent `id`. The
   inbox keeps one event for each `(inbox_id, source, ce_id)`. If you send the same `id` again,
   the ingress returns HTTP 202 with the existing event, the event stays `dead`, and no run
   starts. To run the same event again, replay it (see "Replay a dead event" in section 6,
   "The agents console").
   A timer event (`agents.timer.fired`) cannot be sent this way. The HTTP ingress refuses every
   type that starts with `agents.`, and the scheduler does not fire a dead timer event again. A
   schedule fires again at its next cron time. For a missed follow-up, send the agent a normal
   event that asks it to do the missed work, or to set the follow-up again
   (`schedule_follow_up`). Put the note of the timer in that event: the agent can get the event in
   a new thread, and a fired follow-up is not in `list_timers`. Read the note from the dead event:
   `SELECT envelope -> 'data' ->> 'note' FROM inbox_event WHERE id = '<event id>';`
3. For a delivery, use the redrive route (`POST .../delivery/dead/{delivery}/redrive`). Its age
   starts again, and so does its latency base time.
4. The alert has `for: 0m` and a 15m window. It stays active for up to 15m after the event. To
   tune the window, change `[15m]` and `900` in the rules file.

### AgentHostSchedulerLag

**Meaning.** The oldest due active timer is more than 120 s late for 5m. The expression is
`max by (job) (agent_host_scheduler_lag_seconds) > 120`. The scheduler series exist only when
`timers.enabled` is true, so this alert is quiet when timers are off. The scheduler is slow, or
its passes fail.

**Likely causes:**

- A pass fails. `agent_host_timer_fire_errors_total` rises.
- A pass is slow: a large backlog of due timers, with `timers.pass_limit` too small.
- The database is slow, or `timers.statement_timeout_ms` is too short.
- `timers.poll_interval_secs` is large.

**Confirm:**

```promql
max by (job) (agent_host_scheduler_lag_seconds)
sum by (class) (rate(agent_host_timer_fire_errors_total[5m]))
histogram_quantile(0.95, sum by (le) (rate(agent_host_scheduler_pass_duration_seconds_bucket[5m])))
histogram_quantile(0.95, sum by (le, kind) (rate(agent_host_timer_fire_lag_seconds_bucket[5m])))
```

```sql
SELECT id, kind, origin, status, next_fire_at, fire_attempts, failure,
       now() - next_fire_at AS late
FROM timer
WHERE status = 'active' AND next_fire_at <= now()
ORDER BY next_fire_at LIMIT 20;
```

**Remediation:**

1. If `failure` is set, fix the cause. A `permanent` error sets the timer to `failed`.
2. If the backlog is large, raise `timers.pass_limit` or lower `timers.poll_interval_secs`.
3. If a statement times out, raise `timers.statement_timeout_ms`.
4. To tune the alert, change `120` or `for: 5m`.

### AgentHostSchedulerStale

**Meaning.** The timer scheduler of one instance has had no good pass for more than 300 s for 2m.
The expression is
`max by (job, instance) (time() - agent_host_scheduler_last_success_timestamp_seconds) > 300`. The
lag gauge of that instance cannot be trusted. The series exist only when `timers.enabled` is
true.

The scheduler writes the timestamp once at its start, then only after a good pass. After a restart,
a scheduler that never succeeds looks fresh until the timestamp is older than 300 s. The alert then
fires after its `for`.

**Likely causes:**

- The lag read fails on every pass: the database is unreachable or slow.
- The scheduler task ended.
- A pass takes longer than 300 s.

**Confirm:**

```promql
time() - agent_host_scheduler_last_success_timestamp_seconds
time() - agent_host_scheduler_last_pass_timestamp_seconds
```

```sql
SELECT status, count(*), min(next_fire_at) AS oldest
FROM timer GROUP BY status;
```

If the last-pass timestamp is fresh and the success timestamp is old, the passes finish but the
lag read fails. If both are old, the loop does not run.

**Remediation:**

1. Check the connection from the pod to Postgres, and the load of the database.
2. If the loop does not run, restart the pod, and read the log for the cause.
3. To tune the alert, change `300` or `for: 2m`. Keep the threshold above
   `timers.poll_interval_secs`.

### AgentHostEgressRegistrationFailures

**Meaning.** The egress proxy sidecar did not accept at least one `RegisterRun` call in the last
15m. The expression is
`sum by (job) (increase(agent_host_egress_registration_failures_total[15m])) > 0 or max by (job) (agent_host_egress_last_registration_failure_timestamp_seconds) > time() - 900`.
The run has no stored credentials. The label `reason` of the counter names the cause. The
counters start at 0, so `increase()` sees a failure after the first scrape. The timestamp gauge
covers a failure before the first scrape.

**Likely causes:**

- `refused`: the run is not `running`, or its lease token or holder does not match. The lease can
  also be expired. The sidecar uses one code for all of these.
- `capacity`: the sidecar holds `max_runs` runs.
- `store_unavailable`: the sidecar cannot read the database.
- `bad_request` or `internal`: a version mismatch between the worker and the sidecar, or a fault
  in the sidecar.

**Confirm:**

```promql
sum by (reason) (increase(agent_host_egress_registration_failures_total[1h]))
agent_host_egress_runs_registered
agent_host_egress_suspended
```

**Remediation:**

1. Read the sidecar log for the line `register_run refused`. It has the run id and the code.
2. For `capacity`, check `agent_host_egress_runs_registered`. Raise `max_runs`, or find runs that
   do not end.
3. For `store_unavailable`, check the connection from the sidecar to Postgres. See also
   `AgentHostEgressSuspended`.
4. For `refused`, check the state and the lease of the run in the database.

### AgentHostEgressRefreshFailures

**Meaning.** The sidecar failed at least one OAuth token refresh in the last 15m. The expression is
`sum by (job) (increase(agent_host_egress_refreshes_total{outcome=~"invalid_grant|error|commit_failed"}[15m])) > 0 or max by (job) (agent_host_egress_last_refresh_failure_timestamp_seconds) > time() - 900`.
The outcomes `ok` and `reused` are healthy and do not count. The counters start at 0, so
`increase()` sees a failure after the first scrape. The timestamp gauge covers a failure before
the first scrape.

**Likely causes:**

- `invalid_grant`: the token endpoint refused the refresh token. The user revoked the grant, or the
  token expired. The sidecar then sets the credential to `needs_reauthorization`.
- `error`: the token endpoint did not answer, answered with an error status, or answered with a
  bad body. The sidecar waits 30 s before it tries again.
- `commit_failed`: the sidecar got a new token but could not store it. A rotated refresh token
  can be lost. The sidecar then sets the credential to `needs_reauthorization`.

**Confirm:**

```promql
sum by (outcome) (increase(agent_host_egress_refreshes_total[1h]))
agent_host_egress_credentials{state="needs_reauthorization"}
```

```sql
-- last_error is a fixed code. It has no token and no secret.
SELECT c.id, c.state, t.last_error, t.refreshed_at, t.expires_at
FROM credential c LEFT JOIN credential_token t ON t.credential_id = c.id
WHERE t.last_error IS NOT NULL OR c.state <> 'active';
```

**Remediation:**

1. Read `last_error`. A row can have no `credential_token` row before its first good refresh. Then
   read the sidecar log: the line has the credential id and a fixed code.
2. For `invalid_grant`, ask the owner to authorize the credential again.
3. For `error`, check the token endpoint and the network path of the sidecar. The sidecar
   refuses private and metadata addresses for the token endpoint, so a code `address_denied` means
   a bad endpoint address.
4. For `commit_failed`, check the database. Then ask the owner to authorize the credential again.
5. After an upstream refuses a token with a 401, the sidecar sets `expires_at` of its token row
   to the time of the refusal. So an `expires_at` in the past with a recent `refreshed_at` is a
   token that the upstream refused. No sidecar uses it again.
6. An upstream that refuses every token with `invalid_token` causes one call to the token endpoint
   for each refusal. Each call counts as `ok`, so this alert stays quiet. The load on the token
   endpoint grows. Check the upstream, not the sidecar.

### AgentHostEgressCredentialsNeedAttention

**Meaning.** At least one stored credential is in the state `needs_reauthorization` or
`unreadable` for 15m. The expression is
`max by (job) (agent_host_egress_credentials{state=~"needs_reauthorization|unreadable"}) > 0`. Runs
cannot use that credential. The sidecar sets all four states every 60 s. A state with no row reads
0. If a read fails, the gauge keeps its last values.

**Likely causes:**

- `needs_reauthorization`: a refresh failed and cannot recover alone (`invalid_grant` or `commit_failed`).
- `unreadable`: the sidecar cannot open the sealed secret. The key that sealed it is not in the
  key ring any more, or the stored data changed.

**Confirm:**

```promql
agent_host_egress_credentials
sum by (reason) (increase(agent_host_egress_credentials_skipped_total[1h]))
```

```sql
SELECT id, state, key_id, updated_at, updated_by
FROM credential WHERE state IN ('needs_reauthorization', 'unreadable');
```

**Remediation:**

1. For `needs_reauthorization`, ask the owner to authorize the credential again.
2. For `unreadable`, compare `key_id` with the key IDs in the key ring of the sidecar. If the key
   is missing, add it to the key ring again. If the key is correct, the owner must save the
   credential again.
3. The alert clears 60 s after the last row leaves the bad state, and `for: 15m` applies again
   to a new row.

### AgentHostEgressSuspended

**Meaning.** The sidecar has been suspended for 2m. It answers HTTP 503 to every request of every
run. The expression is `max by (job) (agent_host_egress_suspended) > 0`. This is a critical alert:
no run can use a credential or reach an egress domain through the proxy.

**Likely causes:**

- The sidecar cannot read the database. Two checks in a row failed. The suspension ends after the
  first good check.
- The re-check task ended (a fault in the sidecar). The sidecar stays suspended. A good database
  does not end it. Only a restart does.

**Confirm:**

```promql
agent_host_egress_suspended
sum by (outcome) (increase(agent_host_egress_requests_total{outcome="suspended"}[5m]))
```

**Remediation:**

1. Read the sidecar log. Two lines mean a database fault: `an egress re-check failed` and
   `the egress store failed in a row; every run is suspended`. The line
   `the egress re-check stopped; every run is suspended` means the re-check task ended.
2. For a database fault, fix the connection from the sidecar to Postgres. The sidecar ends the
   suspension by itself after the next good check. The next check starts within 30 s and can
   take up to 20 s, so the suspension ends at most 50 s after the database answers again.
3. If the re-check task ended, restart the pod. Report the log line, because the task must not end.

### AgentHostSandboxUnavailable

**Meaning.** The sandbox of the Bash tool failed its boot probe on at least one agent host for 5m.
The expression is `min by (job) (agent_host_sandbox_available) == 0`. The host exports the gauge
only when `[sandbox]` is set. Every run on that host gets the refused Bash tool. The host never
falls back to an open network.

**Confirm:**

```promql
agent_host_sandbox_available
```

**First check.** Read the `error` line of the boot log of the failed host. It names the step of the
probe and the errno. The text of the failure can hold host paths, so it is in a `debug` line only.
A step `unsupported_platform` means that the host does not run on Linux x86_64 or aarch64.

**Remediation.** Find the step in `docs/ops/RUNBOOK-agent-host.md#7-the-bash-tool-sandbox`. Each
step has an entry named `Probe step: <step>`, with the cause and the fix. Most failures come from
the seccomp profile, the AppArmor profile or the node settings. Restart the pod after the fix,
because the host runs the probe once at boot.

### AgentHostGrpcCertificateReloadFailing

**Meaning.** `increase(agent_host_grpc_tls_reload_failures_total[3m]) > 0` for 15 minutes on one
replica. The host reads the two files of `[grpc_tls]` every 60 s, and each attempt kept the old
certificate. New connections get the old certificate until it expires. The metric exists only when
`[grpc_tls]` is set.

**First check.** Read the `error` line of the host log. It names the file and the cause. It never
holds the content of a file.

**Remediation.** Fix the Secret that `agentHost.grpcTls.existingSecret` names. The key must match the
certificate, both files must be PEM, and the key must not be encrypted. The kubelet updates the files
in the pod, and the host loads them at the next read. A restart is not necessary. Do not restart the
pod before the files are good: a boot with a bad certificate fails.

### AgentHostGrpcCertificateExpiringSoon

**Meaning.** The certificate that one replica gives to new gRPC connections expires in less than 24
hours. After that, every client refuses it, and the consoles show no agent page and no approval page.

**Confirm:**

```promql
agent_host_grpc_tls_certificate_expiry_timestamp_seconds - time()
```

**First check.** Look at `AgentHostGrpcCertificateReloadFailing`. If it also fires, the renewal is
there and the host cannot load it: use that section. That alert fires only after 15 minutes. So also
look for the host error `the gRPC certificate was not replaced`, and at
`agent_host_grpc_tls_reload_failures_total`. When both show no failure, the
host serves the certificate of its files. Compare its expiry with the expiry in the Secret. If they are
the same, there is no renewal yet, or the new certificate is also too short. Then look at the tool that renews the certificate, for example the `Certificate` of cert-manager.

**Remediation.** Renew the certificate. The host serves it at most 60 s after the kubelet updates the
files. A certificate that lives 24 hours or less needs another threshold in the rules file.

---

## 5. Traces

The agent host can export traces with OTLP over HTTP with protobuf. The export is off by
default.

### 5.1 Turn on trace export

Add one `[[telemetry.traces.exporters]]` entry for each backend. Trace export is on when the
list holds at least one exporter. With no exporter, the host builds no OpenTelemetry layer.

```toml
[telemetry.traces]
sample_ratio = 1.0            # default
shutdown_timeout_secs = 5     # default, 1 to 60

[[telemetry.traces.exporters]]
kind = "otlp"
name = "tempo"                # the metric label `exporter`; [a-z0-9_-]{1,32}; unique
endpoint = "http://localhost:4318/v1/traces"
capture_content = false       # default
root_spans = ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"]  # default
timeout_secs = 10             # default, 1 to 60
max_queue_size = 2048         # default
max_export_batch_size = 512   # default
scheduled_delay_ms = 5000     # default
```

Each exporter can also set `headers_file` and `extra_ca_bundle_path`.

- `endpoint` is the full URL of the traces endpoint. The path `/v1/traces` is part of the value.
- `extra_ca_bundle_path` is a PEM file. It ADDS trust anchors to the system store. It does not
  replace the store. Put roots only in the file.
- The root allow list: a span goes to exporter X only when the root of its trace is in the
  `root_spans` of X. A span with a root that X does not list never goes to X.
- `sample_ratio` applies to the allowed roots only. A trace that no exporter allows is not
  sampled and is not exported.
- Boot refuses a config that is not valid. It refuses more than 32 exporters, a name that is not
  unique, an `endpoint` with user info or a query, and an empty `root_spans`. It refuses an
  `http://` endpoint to a host that is not loopback when `headers_file` or `capture_content` is
  set. A backend that is down does not stop the boot.
- ERROR-level log events never reach the trace exporters. They go to the JSON log only. The status
  of a run span comes from the class of the run. The classes `transient`, `deterministic`,
  `host_fault` and `discarded` set the status to error, with the class as the description. The
  classes `completed`, `screened`, `stopped` and `shutdown` leave the status unset.
- Some run ends write no run record that the worker knows of. The worker drops the lease, and the
  runs counter does not count the run. These ends also set the status to error:
  - a back-off that failed: the description is `transient` or `host_fault`;
  - a lost lease at the screen-out write: the description is `discarded`;
  - a commit or a screen-out write with an unknown outcome: the description is `outcome_unknown`.
    This value is not a class of `agent_host_runs_total`. The commit case also adds 1 to
    `agent_host_commit_outcome_unknown_total`.

### 5.2 What the host ignores

No `OTEL_*` environment variable has an effect. The host builds each request itself. No proxy
variable has an effect on the exporters either. To change the export, change the config file.

### 5.3 Langfuse

Use this exporter entry. Do not put a key in the config file.

```toml
[[telemetry.traces.exporters]]
kind = "otlp"
name = "langfuse"
endpoint = "https://cloud.langfuse.com/api/public/otel/v1/traces"
headers_file = "/run/secrets/langfuse-otlp-headers"
extra_ca_bundle_path = "/etc/ssl/extra/ca.pem"   # optional; ADDS
capture_content = true
```

The `headers_file` holds one `Name: value` header on each line:

```text
Authorization: Bearer sk-lf-...
langfuse-project-id: <project id>
x-langfuse-ingestion-version: 4
```

- The endpoint is `<host>/api/public/otel/v1/traces`.
- Langfuse accepts HTTP/protobuf and HTTP/JSON. It does not accept gRPC. The host uses HTTP/protobuf.
- A self-hosted Langfuse must be v3.22.0 or later.
- Without `x-langfuse-ingestion-version: 4`, the data can arrive up to 10 minutes late.
- Nobody tested this set of headers against a Langfuse server yet. The code does not depend on it.
- The host reads `headers_file` at boot only. A key rotation needs a restart.
- Boot refuses a header with an empty value, for example `Authorization:` with nothing after it.
- Boot refuses a file with more than 64 headers.
- Each span of a run and of a compaction holds `langfuse.user.id` and `langfuse.session.id`. A run
  whose resolve fails has no ids, because the principal is not known. A filter by user or by session
  in Langfuse does not show that run.
- `capture_content = true` is necessary for the input and the output of a run. Without it, Langfuse
  gets no input and no output.

### 5.4 Content and privacy

The host strips content from the spans of an exporter that has no `capture_content = true`. The
strip removes each attribute whose key is, or starts with, one of these values. The strip covers
the attributes of spans, span events and links.

```text
gen_ai.prompt
gen_ai.completion
gen_ai.input.
gen_ai.output.
gen_ai.tool.call.
langfuse.observation.input
langfuse.observation.output
langfuse.trace.input
langfuse.trace.output
mlflow.span
input.value
output.value
```

- The host truncates each string attribute value to 32 KiB (32768 bytes) on the span, on each span
  event and on each link. It cuts at a UTF-8 character boundary. This cut adds no attribute.
- The host also cuts a content value (prompt or completion) to 32 KiB when it sets the value. Only
  this cut sets the attribute `paigasus.content.truncated` to `true`. So the attribute marks a cut
  content value only.
- The principal id of the inbox is metadata. It goes to every exporter, with or without
  `capture_content`.
- The fields of log events follow the rule of the JSON log. They never hold content.

### 5.5 Shutdown and the grace period

On shutdown, the host first drains the outbox. Then it shuts down the trace processors in parallel.
Each processor gets `shutdown_timeout_secs`.

The drain time plus `shutdown_timeout_secs` must fit in the termination grace period of the pod.
With the defaults, the drain is up to 42 s: the send timeout of 30 s, the record timeout of 10 s
and a margin of 2 s, with the outbox on. The trace shutdown is up to 5 s. The total is 47 s. The
chart default of `terminationGracePeriodSeconds` is 60 s.

The chart check accepts a grace period of `outbox.send_timeout_secs` + 13 s or more. At that
minimum, the trace shutdown gets only about 1 s. A chart follow-up will raise that minimum. Until
then, set a larger `agentHost.terminationGracePeriodSeconds` when you change `send_timeout_secs`
or `shutdown_timeout_secs`.

### 5.6 Trace export counters

The two counters are in section 2.8. The host primes both at 0 for each exporter. No alert reads
them yet.

- `agent_host_trace_spans_dropped_total{exporter,reason}` counts spans that the pipeline dropped.
  - `reason="queue_full"`: the queue of the exporter was full. The backend is too slow, or it is
    not reachable. Check the backend and the network. Check `agent_host_trace_export_failures_total`
    for the same exporter. If the backend is healthy, raise `max_queue_size` or lower
    `scheduled_delay_ms`.
  - `reason="shutdown"`: the exporter was shutting down, and a span arrived. A few of these on
    each pod stop are normal. A large count means that the pod stopped during busy work. Check
    the grace period (section 5.5). This reason also counts each span that was still in the
    queue or in an export when the shutdown of the exporter failed or reached
    `shutdown_timeout_secs`. A slow or unreachable backend causes these. The worker can still
    send such a span if the process lives longer, so the count can be too high, but not too low.
- `agent_host_trace_export_failures_total{exporter}` counts export calls that failed. Check these
  items in order:
  1. The backend: is it reachable from the pod, and does it answer on the `endpoint`?
  2. The `headers_file` and the key: a 401 or 403 means that the key is wrong or has expired.
  3. `timeout_secs`: a slow backend can exceed it. A failed call can also come from a timeout.
  4. `max_queue_size` and `max_export_batch_size`: a batch that is too large can exceed the limit
     of the backend.
  5. The log line `trace export failed`. The host writes at most one of these warnings in 60 s
     for each exporter. The `failures` field is the number of failures since the last warning.
     The line names the exporter and the HTTP status or the error class. It never holds a
     header value.

### 5.7 See a trace locally

1. Start Tempo with the local stack:

   ```bash
   cd ops/observability
   docker compose up -d tempo
   ```

2. Add this exporter to the config of the agent host (see section 3 for how to start the host):

   ```toml
   [[telemetry.traces.exporters]]
   kind = "otlp"
   name = "tempo"
   endpoint = "http://localhost:4318/v1/traces"
   ```

3. Make one run happen. A real run needs the full set of section 3:
   - IAM, the gateway and NATS are running, and the config has the `[iam]`, `[gateway]`,
     `[nats]` and `[permissions]` sections;
   - the host runs with `AGENT_HOST_WORKER__ENABLED=true` (for a run with no model provider, use
     the `test-model` build of section 3);
   - you have an IAM bearer token;
   - an event reaches the inbox: `POST /v1/inboxes/{inbox}/events` with a CloudEvent in the
     body (see "Event ingress" in `rs/crates/services/paigasus-agent-host/README.md`).

   No real host run to Tempo is recorded yet. The real-host check is open.
4. Search Tempo with TraceQL. The trace can take up to 30 seconds to be searchable:

   ```bash
   curl -sG http://localhost:3200/api/search --data-urlencode 'q={ name = "agent_host.run" }'
   ```

   The answer lists a trace with `rootTraceName` `agent_host.run`. Grafana shows the same trace in
   the Traces row of the dashboard.
5. Stop the stack with `docker compose down`. Tempo has no volume, so this also removes the traces.

Alert on a value of `agent_host_approval_oldest_open_seconds` that grows toward `approvals.ttl_secs`.
It shows an approval that nobody answers. The expiry then ends the call.

An overdue parked event waits at least 60 seconds before the host tries it again. The host claims
it normally, and its overdue rows expire at the resolution step. So a lost expiry timer delays the
end of a call, and does not stop it.

#### Keys and settings

The section `[approvals]` of `agentHost.configToml` holds these keys. The detail is in the crate
README, section "Approvals".

| Key | Default | Note |
|---|---|---|
| `approvals.token_key_file` | none | Required. The whole file is the key, a trailing newline included. 32 to 4096 bytes. |
| `approvals.previous_token_key_file` | none | The old key of a rotation. It only verifies. |
| `approvals.link_base_url` | none | Required. An `https` URL. |
| `approvals.approver_clients` | required | 1 to 16 entries of `issuer` (https, the issuer that IAM reports) and `client_id`. A token of another client gets 403. |
| `approvals.ttl_secs` | `259200` | 72 hours. Range 300 to 2592000. |
| `approvals.display_args_max_bytes` | `4096` | Range 256 to 16384. |
| `approvals.max_open_per_inbox` | `20` | Range 1 to 500. |

Make the key file with a command that writes no newline, and make the Secret from the file:

```sh
openssl rand -base64 32 | tr -d '\n' > token-key
kubectl create secret generic agent-host-approvals --from-file=token-key=./token-key
```

Do not use `echo` for the key. `echo` adds a newline. Two replicas that read files made in
different ways get different keys, and each refuses the tokens of the other. The host refuses a key
file over 4096 bytes at boot.

#### Rotate the token key

Use two phases. A one-phase swap fails during the pod roll: an old pod cannot verify a token that
a new pod signed.

1. Put the NEW key in the entry for `previous_token_key_file`. Keep the old key in
   `token_key_file`. Change `agentHost.secretsVersion`, so the pods roll. Every replica now
   accepts both keys and still signs with the old key.
2. After every pod runs phase 1, swap the two keys. The new key signs, and the old key only
   verifies. Roll again.
3. Remove the old key after `approvals.ttl_secs`. Then no open link uses it.

#### Console access to the gRPC port

The confirmation page of gateway-console calls `ApprovalService` over gRPC. It needs two chart
values. `agentHost.grpcPort` opens the port `grpc` on the Pod and the Service, and sets
`PAIGASUS_AGENTS_GRPC_URL` in the console env. `grpc_addr` in `agentHost.configToml` must use the
same port, for example `grpc_addr = "0.0.0.0:9096"`, and the host needs its `[iam]` section. The
chart refuses a render where the two ports differ. If you use your own NetworkPolicy, allow
gateway-console to reach the agent-host port `grpc`. For TLS on this port, set `agentHost.grpcTls`
(`docs/ops/RUNBOOK-chart.md` § 14). The address in the console env then starts with `https://`. The agents console uses the same port for
`AgentService` (section 6, "The agents console").

#### Upgrade order for migration m0014 (SMA-799)

Migration `m0014_add_replay` adds columns and indexes to `inbox_event`, `run` and `run_event`.
The egress sidecar waits for the last migration. So after an upgrade, the sidecar of the new
release does not start until a new agent host pod has applied m0014. Do the upgrade in this order:

1. Deploy the new agent host first. Its boot applies m0014.
2. Deploy the new egress sidecar after that, or together with the host.
3. Do not deploy the new sidecar next to an old host. It waits with no time limit.

The migration runs in one transaction. It adds columns, fills `dead_reason`, adds a CHECK and builds
five indexes. `ALTER TABLE inbox_event` takes an `ACCESS EXCLUSIVE` lock, and the transaction holds
the lock until the end of the backfill and the index builds. So the migration stops the reads AND
the writes of `inbox_event`: the claims, the ingress dedup and the pages of the console. The index
builds also lock `run` and `run_event` against writes. Do the upgrade at a time of low load.

Stop the old agent host pods before the new pod applies m0014. Use the `Recreate` strategy. The
chart does this. An old worker that still runs locks `run` before `inbox_event`. The migration
locks them in the opposite order. Postgres can then abort the migration with a deadlock.
Another result is possible. The commit of the old worker can hit its `lock_timeout` of 5 seconds.
The event can then run again with its tool calls. We derived this deadlock from the lock orders.
We did not reproduce it.

An old agent host pod that still runs keeps working with the new schema, because the new columns
are nullable or have a default. This is true for the schema only. It does not make a rolling
upgrade safe. An old pod that RESTARTS after m0014 does not start. To roll back, see the README of the
agent host, section "Rollback", `#### m0014`. Run the m0014 block before the m0013 block.

#### Upgrade order for migration m0015 (agent timers)

Migration `m0015_add_timer_paused` lets a timer have the status `paused`. It replaces the status
CHECK and two indexes of `timer`. The egress sidecar waits for it, as it waits for the last
migration. So the sidecar of the new release does not start until a new agent host pod has applied
m0015. Do the upgrade in this order:

1. Run m0015 before an agent definition lists a timer tool. Deploy the new agent host. Its boot
   applies the migration.
2. Deploy the new egress sidecar after that, or together with the host.
3. Replace ALL replicas of the agent host before an operator pauses a timer. An old replica
   selects only `active` rows, in its scheduler and in its tools. So it ignores a `paused` timer.
   An archive on an old replica does not cancel a `paused` timer. The timer then stays paused. An
   old replica that restarts after m0015 does not start, because it does not know the migration.
4. Do not list a timer tool in an agent definition before the console with the Timers tab is
   deployed. Until then, the four timer RPCs are the only operator control. A run gets a timer tool
   only when the definition lists it. A definition that lists `schedule_follow_up` or
   `create_schedule` must also list `list_timers` and `cancel_timer`. The **Create agent** page of
   the agents console offers the four timer tools only when the host has the capability
   `agents.timers`.
5. Run the check A1 (below) before the upgrade and after it.

**Check A1.** The query lists each live agent whose definition lists a timer tool:

```sql
SELECT org_id, id, name FROM agent WHERE archived_at IS NULL AND tools && ARRAY['schedule_follow_up','create_schedule','list_timers','cancel_timer'];
```

Before the console is deployed, the query must return no row. A row means that an agent can wake
itself, and no console shows its timers. Deploy the console, or remove the timer tools from that
definition. A removal stops only new timer calls. The existing timers of the agent keep firing. To
stop them, pause or cancel each one with `PauseTimer` or `CancelTimer` (see "Pause, resume or
cancel an agent timer"), or archive the agent.

**Rollback.** See the README of the agent host, section "Rollback", `#### m0015`. The block sets each
`paused` timer to `cancelled`. The README also holds an optional statement that cancels the active
`agent` timers. Use it when the old binary will run and an operator can no longer control the
timers. Run the m0015 block before the m0014 block.

#### Upgrade order for migration m0016 (external agents)

Migration `m0016_create_external_agent` adds a column to `agent` and to `inbox`, and three tables for
the external agents (SMA-1039). Each hosted agent and each inbox keeps its values. The egress sidecar
of this release waits for the last migration, `m0021_add_agent_detection_work` (see the fifth section
after this one). Do
the upgrade in this order:

1. Deploy the IAM that knows the actions `ManageExternalAgents` and `ReadAgentRoutes`. An older IAM
   makes the new API answer 503. The other APIs do not change.
2. Deploy the new agent host. Its boot applies the migration. The migration takes an
   `ACCESS EXCLUSIVE` lock on `inbox` and then on `agent` for a short time. Stop the old pods first, or
   use the `Recreate` strategy (the chart does). The lease poll of an old pod only waits for the
   migration. But a write that locks `agent` first, for example the archive of an agent, can deadlock
   with it. If the new pod stops with `deadlock detected`, no change was made. The next start tries the
   migration again.
3. Deploy the new egress sidecar after the host, or together with it.
4. Replace ALL replicas before you register the first external agent. An old replica shows an
   external agent as an agent with no model. An old replica that restarts after m0016 does not start.

**Rollback.** See the README of the agent host, section "Rollback", `#### m0016`. The block deletes the
external agents and their change record. Run the m0016 block before the m0015 block.

#### Upgrade order for migration m0017

Migration `m0017_add_agent_credential` adds the columns for the credential of an external agent to
`agent_external` (SMA-1045). Each existing external agent has no credential. The egress sidecar waits
for the last migration, `m0021_add_agent_detection_work` (see the fourth section after this one). Do the
upgrade in this order:

1. Deploy the IAM that knows the action `ResealAgentCredentials` before the host. With an older IAM, only
   the two reseal calls fail: `ListExternalAgentCredentialsToReseal` and
   `ResealExternalAgentCredential`. They answer `UNAVAILABLE` with the reason `iam-unavailable`. A set
   and a clear of a credential work.
2. Deploy the new agent host. Its boot applies the migration.
3. Deploy the new egress sidecar after the host, or together with it. A new sidecar next to an old
   host waits with no time limit.
4. Replace ALL replicas before you set the first credential. An old replica does not know the new change
   actions, so `ListAgentChanges` of that agent fails with `store-unavailable`. An old replica also gives
   the route with no credential, so the gateway calls the agent without it.

**Rollback.** See the README of the agent host, section "Rollback", `#### m0017`. The block loses the
credentials of the external agents. An admin must set them again. Run the m0017 block before the m0016
block.

#### Upgrade order for migration m0018

Migration `m0018_add_agent_probe_work` adds five columns to `agent_observation` for the health probes
and the credential result of an external agent (SMA-1047). The egress sidecar waits for the
last migration, `m0021_add_agent_detection_work` (see the third section after this one). Do the upgrade in this order:

1. Deploy the new agent host. Its boot applies the migration.
2. Deploy the new egress sidecar after the host, or together with it.
3. Replace ALL replicas before you deploy a gateway that probes. An old replica does not reset the
   new columns. An old replica that restarts after m0018 does not start.

**Rollback.** See the README of the agent host, section "Rollback", `#### m0018`. The block loses the
credential results and the probe schedule. It loses no value that an admin set. Run the m0018 block
before the m0017 block.

#### Upgrade order for migration m0019 (the change feed of the agent routes)

Migration `m0019_create_agent_route_feed` adds the tables `agent_route_head` and `agent_route_org`
(SMA-1175). They hold the change numbers of the external agents. A gateway reads them each 30 s to find
the organizations that changed. The egress sidecar waits for the last migration, `m0021_add_agent_detection_work`
(see the second section after this one). Do the upgrade in this order:

1. If the deployment uses the route change event, give the new NATS grants and credentials first. See
   [`RUNBOOK-nats.md` section 12](RUNBOOK-nats.md#12-the-route-change-event-of-the-external-agents-sma-1175).
2. Deploy the new agent host. Its boot applies the migration.
3. Deploy the new egress sidecar after the host, or together with it. A new sidecar next to an old
   host waits with no time limit.
4. Replace ALL replicas before you deploy the new gateway. An old replica that still runs gives its
   writes no number, so the change feed does not show them. An old replica that restarts after m0019
   does not start.
5. Deploy the new gateway. A new gateway with an old agent host works, but only in the polled mode. See
   [`RUNBOOK-external-agents.md`, "The rollout order of the change feed"](RUNBOOK-external-agents.md#the-rollout-order-of-the-change-feed).

**Rollback.** See the README of the agent host, section "Rollback", `#### m0019`. The block loses the
change numbers. It loses no value that an admin set. Run the m0019 block before the m0018 block. A
later upgrade makes a new epoch. Each gateway then loads the routes of each organization in memory again.

**After a restore or a failover of the database,** set a new epoch. The step is in
[`RUNBOOK-external-agents.md`](RUNBOOK-external-agents.md#after-a-restore-or-a-failover-of-the-agent-host-database).

#### Upgrade order for migration m0020 (the framework of the external agents)

Migration `m0020_add_agent_framework` adds the declared framework to `agent_external` and the detection result
to `agent_observation` (SMA-1050). Each existing external agent has no value. The values are for display only.
The egress sidecar waits for the last migration, `m0021_add_agent_detection_work` (see the next section). Do
the upgrade in this order:

1. Deploy the new agent host. Its boot applies the migration. Today's gateway and consoles work with it.
   The migration waits at most 30 s for its two tables. If it does not get them, the boot fails and no
   change was made. The next start tries the migration again. **From a version before 0.13.0, stop all old
   pods first** (the chart does, with the `Recreate` strategy). The same boot then also applies m0018, which
   locks `agent_observation` before. An old pod that reads the external agents at that time blocks m0020
   until the 30 s end.
2. Deploy the new egress sidecar after the host, or together with it. A new sidecar next to an old
   host waits with no time limit.
3. Replace ALL replicas before an admin declares a framework, and before you deploy a gateway that reports
   frameworks. An old replica cannot list the changes of an agent with a declared value
   (`store-unavailable`). A change of the URL on an old replica does not clear the detection. An old
   replica that restarts after m0020 does not start.

**Rollback.** See the README of the agent host, section "Rollback", `#### m0020`. The block loses the declared
frameworks and the detection results. An admin must declare each framework again. Run the m0020 block before
the m0019 block.

#### Upgrade order for migration m0021 (the detection probes of the external agents)

Migration `m0021_add_agent_detection_work` adds three columns to `agent_observation` for the schedule of the
detection probes (SMA-1052). Each existing active external agent is due at once. The egress sidecar waits for
this migration, because it is the last one. Do the upgrade in this order:

1. Deploy the new agent host. Its boot applies the migration. An older gateway works with it and asks for
   no detection work.
2. Deploy the new egress sidecar after the host, or together with it. A new sidecar next to an old
   host waits with no time limit.
3. Deploy the new gateway. It then runs one detection probe for each external agent. A new gateway next to an
   older host gets no detection work, and its health probes work.

An old replica that restarts after m0021 does not start.

**Rollback.** See the README of the agent host, section "Rollback", `#### m0021`. The block loses only the
schedule. Run the m0021 block before the m0020 block. Before you start the old host, remove
`external_agents.detection_period_secs` and `AGENT_HOST_EXTERNAL_AGENTS__DETECTION_PERIOD_SECS` when they are
set: an old host does not start with a key that it does not know. You can keep the gateway.

#### The credentials of external agents

The README of the agent host, "The credential of an external agent", holds the routes, the rules of a
write and the reseal calls. Turn the credentials on in this order:

1. Deploy IAM, and then the agent host on ALL replicas (see "Upgrade order for migration m0017").
2. Deploy a gateway later than 0.12.0 on ALL replicas. It sends the credential. An older gateway answers
   404 `agent-not-found` for each agent with a credential.
3. Set the public key of the gateway: `external_agents.recipient_public_key_file`, or
   `agentHost.externalAgents.recipientPublicKeySecret` in the Helm chart. The host then reports
   `agents.external.credential`, but only when `grpc_addr` is also set. The public key must belong to a
   private key that **each** gateway has.
4. Deploy an agents console later than 0.11.0.

**Errors of a write.** The answer holds the code. Only `agent-credential-sealing-failed` also writes a
log line.

| Code | How to find the cause | What to do |
|---|---|---|
| `agent-credential-decision-required` (400) | `GET /v1/external-agents/{agent}` has `credential_set: true`, and the request changes the URL. | Send the new URL again with a new credential, or with `null` to remove the stored one. |
| `agent-credential-not-configured` (400) | `/v1/service-info` has no `agents.external.credential`. | Set the public key (step 3). A clear works without it. |
| `agent-credential-sealing-failed` (503) | Read the `error` lines of the host. `cannot read the recipient public key file of the agent credentials` has the `path` and the `kind`. `io` means that the host cannot read the file. `length` means that the file does not hold exactly 32 bytes. `the seal of an agent credential failed` has the `key_id`. | Correct the file or the Secret. Then do the write again. The host reads the file on each seal, so a restart is not necessary. |
| `agent-credential-changed` (409) | For a set: the state changed in each of 3 tries. A reseal ran, or the host read a new public key. `GET /v1/external-agents/{agent}/changes` shows `reseal_credential` rows. For the reseal call: the stored generation or key id is not the expected one. | Do the write again after the reseal ends. For the reseal call, read the list again. |

**Replace a credential at the agent.** A write reaches the gateway in about 1 s with the route
change event, and in a little more than 30 s without it (see [`RUNBOOK-external-agents.md`, "How a change
reaches the gateway"](RUNBOOK-external-agents.md#how-a-change-reaches-the-gateway)). When the
gateway cannot load the routes, it uses the old state for at most 300 s. Then it answers 503
(`agent-registry-unavailable`) until a load is successful. Do these steps:

1. Let the agent accept the old and the new credential.
2. Set the new credential with `PUT /v1/external-agents/{agent}/credential`. This ends the open runs of
   the agent.
3. Wait 300 s. Then revoke the old credential at the agent.

**A removal is not a revocation.** A person who can write in the database can put back an old blob, and
the gateway opens it. To revoke a credential, revoke it at the agent.

##### A change of the gateway key

This is the agent host part of a key rotation. The complete procedure is
[section 5 of `RUNBOOK-model-credentials.md`](RUNBOOK-model-credentials.md#5-rotate-the-gateway-key).
Step 2 of that section sends you here. `<new key id>` is the key id of its step 1, and `public-key` is a
file in its working directory.

**Do not start here.** First give each gateway the new private key
([step 1](RUNBOOK-model-credentials.md#step-1-add-the-new-private-key-to-each-gateway)). If you do not, a
gateway cannot open a credential that the agent host seals to the new key.

1. Find out if the agent host has a public key setting, `external_agents.recipient_public_key_file`. Look in
   all three places: the chart value, `configToml` and the environment of the pods.

   ```bash
   helm get values <release> -n <namespace> --all -o json |
     jq -r .agentHost.externalAgents.recipientPublicKeySecret
   helm get values <release> -n <namespace> --all -o json |
     jq -r .agentHost.configToml | grep -i recipient_public_key_file
   kubectl -n <namespace> get pods -o json \
     -l app.kubernetes.io/name=agent-host,app.kubernetes.io/instance=<release> |
     jq -r '.items[].spec.containers[].env[]? | select(.name | test("recipient_public_key_file"; "i"))
       | "\(.name)=\(.value)"'
   ```

   With a GitOps tool, find the first two values in the chart values of the tool. Then use one row:

   | Result | What you do |
   |---|---|
   | The chart value has a name. | This is the Secret. Its entry is `public-key`. Do items 2 to 6. |
   | The chart value is empty, but `configToml` or the environment has the setting. | Find the Secret and the entry that the pod mounts at this path, for example in `agentHost.secretFiles`. Do items 2 to 6 with them. In item 4, change `agentHost.secretsVersion` in place of `agentHost.externalAgents.secretVersion`. |
   | No place has the setting. | The agent host has **no public key setting**. It refuses each new credential. Do not do items 2 to 4. Do item 5 with its part "With no public key setting", and then item 6. |

   With no public key setting, you do not have to know if the agent host stored a credential before. The
   command of section 5 finds it: it then stops with `has no public key setting` and
   `has stored credentials`. Then **set the public key**: make a Secret with the entry `public-key` from the
   new file `public-key`, and set `agentHost.externalAgents.recipientPublicKeySecret` to its name. Then do
   items 3 to 6.

2. Replace the public key in this Secret. If IAM uses the same Secret and the same entry, you did this
   already. Then continue at item 3. The command changes only this entry. With the chart value
   `recipientPublicKeySecret`, the name of the entry is `public-key`:

   ```bash
   AGENT_RECIPIENT_SECRET="<the name of the Secret>"
   AGENT_RECIPIENT_ENTRY="<the name of the entry>"
   [ "$(wc -c < public-key)" -eq 32 ] &&
     kubectl -n <namespace> patch secret "$AGENT_RECIPIENT_SECRET" --type=merge \
       -p "{\"data\":{\"$AGENT_RECIPIENT_ENTRY\":\"$(base64 < public-key | tr -d '\n')\"}}"
   ```

   With Sealed Secrets, use the commands of section 5, "Before you start", with
   `SECRET="<the name of the Secret>"`, `ENTRY="<the name of the entry>"` and `SOURCE="./public-key"`.

3. Make sure that the Secret **in the cluster** has the new public key:

   ```bash
   AGENT_RECIPIENT_SECRET="<the name of the Secret>"
   AGENT_RECIPIENT_ENTRY="<the name of the entry>"
   kubectl -n <namespace> get secret "$AGENT_RECIPIENT_SECRET" -o json |
     jq -er --arg entry "$AGENT_RECIPIENT_ENTRY" '.data[$entry] // empty' |
     base64 -d | openssl dgst -sha256 -r | cut -c1-16
   ```

   The output must be `<new key id>`. If it is different, wait until your tool changes the Secret, and
   look again. The output `e3b0c44298fc1c14` is the hash of empty input: the command did not find the
   Secret or its entry. Then check the two names. **Do not do item 4 before the output is correct.** Then write down
   the time: `date -u +%Y-%m-%dT%H:%M:%SZ`.

4. Change `agentHost.externalAgents.secretVersion` to a value that it did not have before. The agent host
   pods then restart. The chart stops the old pods first, so the agent host does not answer for a short
   time. For `<chart>` and `--version`, see "The Helm chart" in section 4.5 of
   `RUNBOOK-model-credentials.md`.

   ```bash
   helm upgrade <release> <chart> -n <namespace> --reuse-values \
     --set-string agentHost.externalAgents.secretVersion=<new value>
   kubectl -n <namespace> rollout status deployment/<agent host deployment>
   ```

5. **The agent host pod check: no agent host pod has the old key.** Look at all agent host pods:

   ```bash
   kubectl -n <namespace> get pods -o json \
     -l app.kubernetes.io/name=agent-host,app.kubernetes.io/instance=<release> |
     jq -r '.items[].metadata
       | [.name, .creationTimestamp, .deletionTimestamp // "<none>"]
       | @tsv'
   ```

   Each line shows the name, the start time and the delete time of one pod. The list must have one line
   for each replica. Each delete time must be `<none>`. A pod with a delete time still stops. Wait, and
   look again.

   **With a public key setting:** each start time must be later than the time of item 3. When you do this
   check again later, also do item 3 again. The output must still be `<new key id>`. Do not write down a
   new time.

   **With no public key setting:** do item 1 again. No place must have the setting. Then ask **each** pod of
   the list. A pod reads the setting only at its start, so an old pod can still have it.

   All requests use the same local port. If the port forward to the pod before still runs, `curl` asks that
   pod again, and its good result is no proof for this pod. So do this for **each** pod:

   1. In the second terminal, stop the port forward that still runs there with Ctrl-C.
   2. Start the port forward to this pod in that terminal. It must show `Forwarding from 127.0.0.1:8086`. If
      it shows an error, do not send the request. Find the port forward that still uses the port, stop it, and
      start again.
   3. Send the request.

   ```bash
   kubectl -n <namespace> port-forward pod/<agent host pod> 8086:8086
   ```

   ```bash
   curl -sS http://127.0.0.1:8086/v1/service-info -H @admin-header |
     jq -r '.capabilities[] | select(startswith("agents.external"))'
   ```

   The output must be exactly one line: `agents.external`.

   - The line `agents.external.credential` also shows: this pod has a public key setting. If no place of
     item 1 has the setting, restart the agent host, and do this check again. If a place has it, use the
     correct row of item 1.
   - No output, or an error: this is no proof. Check the port forward, the token and the release of the agent
     host. The release must be later than 0.11.1. The agent host must also have the setting `grpc_addr`. In
     the chart, this is `agentHost.grpcPort`, and it is empty by default. Without it, the list of capabilities
     is empty, and the command of section 5 cannot call the agent host. Set it if it is missing. Then do this check again.

6. Go back to section 5. If its step 2 sent you here, continue with step 3. The command of its step 4 seals
   the stored credentials to the new key. You do not set them again by hand.

**The command stopped with `the agent host seals to the key <a>, not to the target key <b>`.** Then the agent
host that answered **has** a public key setting, also when item 1 found none. Do this:

1. Compare `agents.host.grpc_addr` of the gateway with the address of your agent host. With a different agent
   host, use the namespace and the release of that agent host in all items.
2. Do item 1 again. If a place has the setting, do items 2 to 6.
3. If no place has it, an old pod answered. Restart the agent host. Then do item 5 with its part "With no public key
   setting":

   ```bash
   kubectl -n <namespace> rollout restart deployment/<agent host deployment>
   kubectl -n <namespace> rollout status deployment/<agent host deployment>
   ```

Then run the command again.

If you run the agent host without the chart, use the setting `external_agents.recipient_public_key_file`
in place of the chart value. Make sure that each agent host process that uses this database reads the new
public key file. With no setting, send the request of item 5 to each process.

**Why each pod is important.** Each replica seals to the public key that it reads, and it lists the
credentials for this key. The command asks one replica only. A replica with the old key can seal a new
credential to the old key after the command found nothing.

**Do not remove the old key from here.** All conditions for the removal are in one list:
[step 8 of section 5](RUNBOOK-model-credentials.md#step-8-remove-the-old-private-key-from-the-gateways).

#### Rollout order

1. Deploy IAM and the gateway first. An older IAM makes every Defer a Deny. This is safe. An older
   IAM also sends an empty `authorized_party` (SMA-954), so every approval is 403.
2. Deploy the agent host with no `[approvals]` section. The boot runs all migrations.
   The egress sidecar of the same release waits for the last migration, `m0021_add_agent_detection_work`. Deploy
   the sidecar and the host together. A new sidecar next to an old host waits with no time limit.
3. Deploy the gateway-console confirmation page of the second release (PR 2). With the Helm chart,
   set `agentHost.grpcPort` and put `grpc_addr` with the same port in `configToml`. The chart then
   sets `PAIGASUS_AGENTS_GRPC_URL` of gateway-console. Without the chart, set `grpc_addr` on
   the agent host and point `PAIGASUS_AGENTS_GRPC_URL` of gateway-console at it. The host serves
   `ApprovalService` only when `[approvals]` is on. First check the console env. It must hold
   `PAIGASUS_AGENTS_GRPC_URL`, and the value must point at the agent host gRPC Service. The chart
   renders `http://<release>-<chart>-agent-host:<grpcPort>`, for example
   `http://paigasus-paigasus-agent-host:9096`. With `agentHost.grpcTls` it starts with `https://`. Run
   `kubectl exec <console pod> -- printenv PAIGASUS_AGENTS_GRPC_URL`. Compare the value with the
   agent host Service name from `kubectl get svc` and with `agentHost.grpcPort`. Until
   `[approvals]` is on, open the page with a well-formed test token: `/gateway/approvals/v1.`
   followed by 43 `A`, a `.`, and 43 `A` again. The page must show `Approvals are not available
   in this deployment.` The same text also shows when the URL is unset, and when the URL points at
   another gRPC server. So the text alone does not prove that the page reaches the host. The env
   check shows only that the URL is set and that it names the Service. The text shows only that the
   page made a call that did not reach an `ApprovalService`. Neither one shows that the Service has
   a ready pod. Run `kubectl get endpoints <agent host Service name>`. It must list the agent host
   pods. An empty list means that the Service selects no ready pod. Each pod address shows a port.
   Compare that port with the port in `grpc_addr`. Without the chart, the `targetPort` of the
   Service must equal the port in `grpc_addr`. Another error means that the
   page cannot reach the host. Fix that before step 4. Without the page, each approval link opens a missing page, and the deferred
   call waits for the full `approvals.ttl_secs`.
4. Make the key Secret. Add `[approvals]` and `timers.enabled = true` to `configToml`.
   `[approvals]` must hold `approver_clients`. Roll every replica. From then on a Defer pauses the
   run.
5. Deploy the new egress sidecar, then the consoles (SMA-954). Then run the post-deploy check.

Post-deploy check (SMA-954). Send `curl -H 'paigasus-agent-egress: 1'` to
`<console-origin>/<base-path>/auth/login` of each console, and to
`GET <agent-host>/v1/approvals/<id>`. Expect 403. Send the same request without the header. Expect
no 403. This check puts the marker on the request from outside the sandbox. So it covers the
public endpoint path only. A hop that only sidecar traffic uses can still drop the marker. Before
you enable sandbox egress, do the acceptance check from a sandbox (spec 6.8, the SMA-924
acceptance row).

Rollback of the agent host: remove `approver_clients` from `configToml` before the older binary
starts. A rollback of a console removes the marker refusal at that
console. A rollback of the sidecar stops the marking, so it reopens both the console path and the
agent host path. A rollback of IAM removes the policy write refusal and `authorized_party`;
approvals then fail closed. No rollback gives a signal.

Troubleshooting: "every approval is 403 after the upgrade". Check the IAM version first. Then
compare the issuer and the client id in the `warn` line
`approval refused: the token is not from an approver client` with `approver_clients`. The counter
`agent_host_approval_refusals_total{reason="client"}` rises for each such refusal. The value
`reason="agent_marker"` counts a request that carried the marker.

The resume side runs from step 2. So if you remove `[approvals]` later, no thread waits with no
time limit.

#### What happens when a thread closes

When a commit closes a thread, the host ends its open rows in the same transaction. A hash
mismatch gives the outcome `refused`. Every other close gives `abandoned`. The host also cancels the
expiry timers and unparks the events of the thread.

If `agent_host_approval_resolutions_total{outcome="abandoned"}` or `{outcome="refused"}` increases,
read the logs. The host writes an `error` line for each `abandoned` row and a `warn` line for each
`refused` row.

An archived agent does not resume. Its deferred run stops and writes no approval request.

---

## 6. Deploy with the Helm chart

The chart `charts/paigasus` can deploy the agent host (SMA-911). The block is `agentHost`. It is off
by default. Read `charts/paigasus/README.md` (section "The agent host") for the developer view.

### Values

| Key | Meaning |
|---|---|
| `agentHost.enabled` | Default `false`. It must be a boolean. |
| `agentHost.replicas` | Default `1`. |
| `agentHost.image.{repository,tag}` | The tag is pinned to the agent-host version. An empty tag uses the chart `appVersion`. |
| `agentHost.terminationGracePeriodSeconds` | Default `60`. It must be larger than `outbox.send_timeout_secs` + 12. The default send timeout is 30 s. |
| `agentHost.database.existingSecret` | Required. A Secret with the key `database-url`. |
| `agentHost.gateway.apiKeySecret` | Optional. A Secret with the key `api-key`. |
| `agentHost.secretFiles` | Optional. A list of `{name, secretName, key}`. |
| `agentHost.secretsVersion` | Optional. Change it to restart the pod. |
| `agentHost.externalAgents.recipientPublicKeySecret` | Optional. A Secret with the key `public-key`: 32 raw bytes, the X25519 public key of the gateway. The chart refuses it with an image tag of `0.11.1` or earlier. |
| `agentHost.externalAgents.secretVersion` | Optional. Change it after an in-place rotation of that Secret, so the pod restarts. |
| `agentHost.configToml` | Required. The text of `agent-host.toml`. The chart writes it as given. The file always ends with one newline. This does not change the TOML. |
| `agentHost.grpcPort` | Optional. The port of the gRPC listener. The agents console and the approval page need it. Set `grpc_addr` in `configToml` to the same port. |
| `agentHost.resources` | Optional. Kubernetes resource requests and limits. |
| `agentHost.metrics.serviceMonitor.{enabled,interval,additionalLabels}` | Optional. A Prometheus Operator ServiceMonitor. |
| `agentHost.metrics.prometheusRule.{enabled,additionalLabels}` | Optional. A Prometheus Operator PrometheusRule with the alert rules. |

The chart makes one Deployment, one Service, one ConfigMap, and optionally the two Prometheus
objects. The Deployment uses the `Recreate` strategy. The agent host serves HTTP on port 8086.
The probes use `/healthz` and `/readyz`. The chart sets `AGENT_HOST_HTTP_ADDR`.

### The database Secret

The agent host has its own Postgres database. It does not use the IAM database. Make a Secret with
the key `database-url`. The value is the complete DSN. Set `agentHost.database.existingSecret` to the
name of the Secret. The chart sets `AGENT_HOST_DATABASE_URL` from it. The agent host runs its
migrations at boot.

### Secret files

`agentHost.gateway.apiKeySecret` names a Secret with the key `api-key`. The chart mounts it
read-only at `/etc/paigasus/agent-host-secrets/gateway/api-key`. The chart sets
`AGENT_HOST_GATEWAY__API_KEY_FILE` to this path.

Each `agentHost.secretFiles` entry mounts one key of one Secret, read-only, at
`/etc/paigasus/agent-host-secrets/<name>/<key>`. You write this path into `configToml`. Use it for
`permissions.iam_api_key_file`, `outbox.secret_key_file` and the other `*_file` keys. The `name` `gateway` is
reserved.

### No secret in `configToml`

The chart puts `configToml` into a ConfigMap. A ConfigMap is not a secret store. So the chart
refuses a `configToml` that sets:

- `http_addr` or `database_url` (refusal R3). The environment overrides both without a message.
  A DSN in a ConfigMap leaks its password.
- a user name or a password in a URL key (refusal R4). The keys are `nats.url`,
  `permissions.decisions.url`, `gateway.base_url`, `iam.grpc_addr` and `memory.s3.endpoint`.
  A value such as `nats://user:pass@host` and a value such as `user:pass@host` are both refused.

Put each secret in a Secret, and use the `*_file` keys with `secretFiles`. The full list of
refusals is in `charts/paigasus/README.md`.

### What the worker needs

The worker is the part of the agent host that runs the agents (`[worker] enabled = true`).

- With the worker off, you get the HTTP API, the migration and the database metrics. The rule
  group has ten alerts. Three of the first five can fire. The two sampler alerts cannot fire.
  The four egress alerts need the egress-proxy sidecar. The chart deploys that sidecar in a later
  issue (SMA-924). So these four cannot fire today. The tenth alert,
  `AgentHostSandboxUnavailable`, needs no worker. It can fire with the worker off, when
  `[sandbox]` is set and the boot probe fails.
- With the worker on, you need four more things. The chart does not make them for you.
  - The agent host's own Postgres database.
  - NATS with the agent-host identities.
  - An IAM gRPC endpoint over TLS. The IAM of the same chart can be this endpoint (see below).
  - A gateway over `https`.

The gRPC port of the chart's own IAM is plain text by default. The agent host accepts plain text only
for a loopback host. So turn on TLS for that port (`zones.iam.backend.grpcTls`, SMA-972). The steps, the
needed versions and the rollback are in `docs/ops/RUNBOOK-chart.md` section 13. Then set `[iam]` in
`configToml`:

```toml
[iam]
grpc_addr = "https://<IAM Service name>:9090"
tls = { mode = "tls", ca_cert_path = "/etc/paigasus/iam-grpc-ca/ca.crt" }
```

- The IAM Service name is normally `<release>-paigasus-iam-backend`. Section 13 of the chart runbook
  shows how to read it.
- The chart mounts the CA of `grpcTls.caBundle` at this path. The file name is the value of
  `caBundle.key`. This CA replaces the system roots for the connection to IAM.
- The agent host reads the CA once, at start. After a change of the CA, change
  `grpcTls.caBundle.version`. The pod then restarts.
- The chart refuses an `[iam]` section that cannot work with its own IAM (refusal R11 in
  `charts/paigasus/README.md`).
- The agent host connects at its first call to IAM. So a Ready pod does not prove that the address and
  the CA are correct. A wrong CA shows as `iam-unavailable` on each request.

This applies to `[iam]` also when the worker is off, for example for the agents console.

### The agents console

The agents console (`zones.agents`, SMA-799) reads agents, inboxes, events, runs and approvals from
this host. The steps to turn it on are in `docs/ops/RUNBOOK-chart.md` section 12. The host asks IAM for
each call of the console, so it needs a working `[iam]` section (see "What the worker needs"). It can use
the IAM of the same chart when `zones.iam.backend.grpcTls` is on. The console uses
two addresses of the agent-host Service:

- HTTP, port 8086: `GET /v1/service-info`. Every console calls it to find the state of the host.
- gRPC, port `agentHost.grpcPort`: `AgentService`, `OperatorService` and `ApprovalService`.

The host reports these capabilities on `/v1/service-info`:

| Capability | Number | The host reports it when |
|---|---|---|
| `agents.registry` | 9 | `grpc_addr` is set. `AgentService` is mounted. |
| `agents.operations` | 11 | `grpc_addr` is set. It shows that the host serves `OperatorService`. |
| `agents.approvals` | 12 | `grpc_addr`, `[iam]` and `[approvals]` are set. The approval desk exists. |
| `agents.memory` | 13 | `grpc_addr` is set and `memory.backend` is `postgres`. A host with `s3` memory does not report it. |
| `agents.timers` | 14 | `grpc_addr` is set. The timer RPCs use Postgres only, so a replica with no scheduler also reports it. |
| `agents.authoring` | 17 | `grpc_addr` is set. It shows that the host serves `GetAgentOptions`. |
| `agents.external` | 19 | `grpc_addr` is set. It shows that the host serves `ExternalAgentService` and `AgentRouteService`. |
| `agents.external.credential` | 22 | `grpc_addr` and `external_agents.recipient_public_key_file` are set. It shows that the host can seal a credential of an external agent. The host reports it also when the file is missing. |

Each console page makes no gRPC call without the capability of its section. The Memory tab of an
inbox needs `agents.memory`. The Timers tab needs `agents.timers`. Without
`agents.registry`, the agent pages show "Agents are not available". Version `0.5.0` and older
versions report none of the three. A host that has the memory RPCs is a release later than `0.6.0`. A host that reports only `agents.registry` shows the agent
pages and no inbox page.

To check the capabilities, forward the port and send an access token that IAM accepts:

```bash
kubectl port-forward svc/<agent host Service name> 8086:8086
curl -sS -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8086/v1/service-info
```

The answer of a host with `grpc_addr`, `[approvals]`, Postgres memory and no
`external_agents.recipient_public_key_file` holds
`"capabilities":["agents.registry","agents.operations","agents.approvals","agents.memory","agents.timers","agents.authoring","agents.external"]`. Read
another answer as follows:

- `"capabilities":[]`: `grpc_addr` is not set, or the host is too old.
- No `agents.approvals`: `[approvals]` is not set. The console shows "Approvals are not
  configured on this host".
- No `agents.timers`: `grpc_addr` is not set, or the host is too old. The console shows no Timers
  tab.
- No `agents.memory`: `memory.backend` is `s3`, or the host is too old. The inbox page has no
  Memory tab. The memory RPCs still answer on an `s3` host, but a run reads only the Postgres
  store, so the console does not offer the editor.
- No `agents.authoring`: the host is too old. It does not serve `GetAgentOptions`. The console hides
  **Create agent**. **Bind inbox** still works.
- No `agents.external`: the host is too old. It has no registry of external agents.
- No `agents.external.credential`: the host cannot seal a credential.
  `external_agents.recipient_public_key_file` is not set, `grpc_addr` is not set, or the host is too
  old. Do not send a credential to such a host. A host with no setting refuses a new or a resealed
  credential. It can still clear a credential. A host that is too old ignores the field in gRPC: it
  registers the agent with no credential and gives no error. The console shows no credential field for the
  two hosts. A host that is too old has no route to remove a credential either: upgrade it first.
- `agents.external.credential` is present, but a write of a credential fails with
  `agent-credential-sealing-failed`: the host cannot use the file of the public key, or the seal
  failed. Make sure that the file is at the path and holds the 32 bytes of the key.
- 404: `configToml` has no `[iam]` section. The route is then off.
- 401: the host refuses the token.

A capability shows that the host has the listener and the config. An answer with the list also shows
that the HTTP route works and that the host reached IAM, because the host asks IAM about the token
before it answers. A request with no token gets 401 and the host does not ask IAM. When the host
cannot reach IAM, the answer is 503. The answer does not show that the gRPC port of the host works,
or that the Service sends this port to the pod. To prove that, open the **Agents** page of an
organization in the agents console. It does not show that a user may read an inbox. IAM decides that for each call.

#### Upgrade order for the operator API

Do the upgrade in this order. Section 5, "Upgrade order for migration m0014" and the seven sections after it, give the order for
the migration and the sidecar. Follow it.

1. Deploy the new agent host. Its boot applies m0014, m0015, m0016, m0017, m0018, m0019, m0020 and m0021. The new
   capabilities appear on `/v1/service-info`.
2. Deploy the new egress sidecar after the host, or together with it.
3. Check the host after the upgrade. `GET /v1/service-info` must list `agents.operations`. The
   table `agent_host_migrations` must hold the rows `m0014_add_replay`, `m0015_add_timer_paused`,
   `m0016_create_external_agent`, `m0017_add_agent_credential`, `m0018_add_agent_probe_work`,
   `m0019_create_agent_route_feed`, `m0020_add_agent_framework` and `m0021_add_agent_detection_work`.
   No pod may wait for them.
4. Deploy the new agents console after the host. An older host has no `agents.operations`, and the
   console hides the inbox pages for it.

The memory RPCs need no migration. For them, deploy the host first, then the console. A console that
runs before the host has no Memory tab, because the host does not report `agents.memory`. Do not
roll the host back to a version before the memory RPCs while a console is open: the editor then
gets an error on each call.

#### Replay a dead event

An owner or an admin of the organization replays a dead event in the console. The host sets the
event to `pending` with `attempts = 0`. The normal claim then takes it. So the event screen runs
again, and every tool call gets the normal permission decision. A replay does not skip a check.

To replay a dead event, do these steps:

1. Open the agents console. Open the inbox, then the tab "Events". Choose the filter "Dead".
   Only the owner of the inbox and an admin of the organization can replay.
2. Open the event. The page shows the dead reason: `max_attempts`, `screened` or "unknown". An
   admin sees the reason word only. The owner also sees the last error text.
3. If the page says that the agent is archived, do not replay. The host gives `agent-archived`,
   and the event stays dead. A replay needs an agent that is not archived.
4. Select "Replay". Read the text. Select "Replay" again. If a second dialog asks to end an open
   approval request, only the owner can confirm it.
5. Check the result. The event changes from `pending` to `done`. The counter
   `agent_host_event_replays_total{result="replayed"}` rises by 1. If the event is `dead` again,
   read the dead reason and the logs of the host before you replay again.

- **A replay repeats work.** The host cannot know which effects of an earlier attempt happened. A
  tool call that already ran can run again. The screen checks a screened event again.
- **Two replays at the same time:** one succeeds. The other gets `event-not-dead`.
- **An archived agent** gives `agent-archived`. The event stays dead.
- **The lock order** is: the agent row `FOR SHARE`, then the thread, then the event. This is the
  order of the commit and of the archive. The claim has another order (the lease, the deferred
  threads, then the events), and it takes no agent lock. Keep the replay order in any manual SQL
  that changes these rows.
- **A thread that waits for an approval.** A replay of an event that names this thread ends the
  open approval of the owner. An admin gets `replay-ends-approval`. The owner must confirm the end.
  An event that the claim parks is accepted, and the answer says `waiting_on_approval`.
- **The record.** `replay_count` shows the number of replays. `replayed_at` and `replayed_by` show
  the last replay only. The host writes one `info` line for each replay, with the caller PRN, the inbox and the event. The line has no
  event content.

Replays by result: `sum by (result) (increase(agent_host_event_replays_total[1h]))`. A rise of
`not_dead` means that two operators replay the same event. A rise of `error` means a store fault:
read the logs of the host.

The operator API is gRPC only. It has no HTTP route.

| Reason | gRPC status | Meaning and action |
|---|---|---|
| `event-not-dead` (931) | `FAILED_PRECONDITION` | The event is not `dead`. Reload the page. Replay again only if the event is `dead`. |
| `replay-ends-approval` (932) | `FAILED_PRECONDITION` | The replay ends an approval, and the owner did not confirm it. The owner must confirm in the dialog. An admin must not replay this event. |

Do not send the same request again without a change. Read the state first.

**Limits that the project accepted:**

- An admin replay of an event that is bound to a deferred thread can close the thread. This
  happens when the runs of the event fail five more times, for example in an outage of the model
  gateway. The close abandons the open approval of that thread. This cause existed before SMA-799.
  The time to the close is about 15 minutes with the default settings. The five failed claims take
  450 seconds (retry delays of 30, 60, 120 and 240 seconds). The event becomes dead, and the thread
  closes, at the next claim after a further 480 seconds. The jitter of the delays is 0.8 to 1.2.
  The time depends on `retry.base_delay_secs`, `retry.max_delay_secs` and `claim.max_attempts`.
- `waiting_on_approval` means that the next claim parks the event. It can be false for an event
  that an earlier claim bound to a deferred thread.
- `confirm_end_approval` names no approval id. If another approval opens between the two dialogs
  of the owner, it ends too.
- The server cannot prove that the owner read the prompt on the by-id path of a decision.

#### Correct a memory file

The owner of an inbox reads and changes the memory files of the agent in the agents console. The
tab is "Memory" on the inbox page. An admin (a caller with `ManageAgents`, for example the role
`agent_admin`) sees paths and sizes only. The role `org_admin` has no `ManageAgents`. An admin of a
service-account inbox can read and write, in the scope of the inbox principal. This needs a host
with `worker.enabled = true` and a successful lookup of the principal. Without them the host treats
the principal as a person, and the admin sees paths and sizes only (see "Inboxes of a service
account"). The host needs the capability `agents.memory`. A run of the agent reads these files, so a
change affects the next run.

To correct a file, do these steps:

1. Open the inbox, then the tab "Memory". If the tab is absent, check the capability (see "The
   agents console" above).
2. Select the file. Read the note about a run. If it says that a run is active, wait. A write of a
   run to the same path makes the run start again, and the run can repeat its tool calls.
3. Change the text. Select "Save". The save is off while the text equals the loaded text.
4. Read the result. A conflict keeps your text and shows the newer text. Choose "Keep my text" or
   "Use the newer text". After "Use the newer text" no save is needed, because your text then equals
   the stored text. Save only if you kept your text or changed the text.

To make a file, select "New file", type a path and a text, and save. To delete a file, select
"Delete" and confirm. The agent cannot read a deleted file again.

**Limits of the editor:**

- A file with a CR character is view only. A textarea changes CR and CRLF to LF, so the editor does
  not edit such a file. The user who may edit can still delete it.
- A file over 131,072 bytes is view only. The editor limit is the smaller value of
  `memory.caps.max_file_bytes` and 131,072 bytes. The default host limit is 65,536 bytes.
- A tab switch loses a text that is not saved. The page shows a note under the editor.
- A host with `memory.backend = "s3"` does not report `agents.memory`, so the inbox page has no
  Memory tab. No run uses S3 memory: the boot refuses `s3` with `worker.enabled = true`
  (`WorkerNeedsPostgresMemory`), and a host with `worker.enabled = false` starts no run. Only the
  owner can change such a file, with a direct call of the memory RPCs on `grpc_addr`. The call needs
  an OIDC user. The memory RPCs refuse an API key. An admin of a service-account inbox cannot do it,
  because a host with `worker.enabled = false` treats every principal as a person.
- A path is visible to an admin (the role `agent_admin`). Do not put private data in a path.
- The memory of an archived agent is read only. A write gives `agent-archived`.

| Reason | gRPC status | Meaning and action |
|---|---|---|
| `memory-conflict` (933) | `ABORTED` | The file changed, or it is missing, or it exists. Load the newer text and decide. |
| `invalid-memory-file` (934) | `INVALID_ARGUMENT` | The metadata `rule` is `path-invalid`, `path-is-directory`, `path-under-file` or `content-nul`. Change the path or the text. |
| `memory-limit-reached` (935) | `FAILED_PRECONDITION` | The metadata `limit` is `file-bytes`, `store-bytes` or `store-files`. Make the text smaller, or delete a file. |

**The metric.** `agent_host_memory_edits_total{action,result}` (section 2.13) counts each write that
passed the access check. Writes by result:
`sum by (action, result) (increase(agent_host_memory_edits_total[1h]))`. A rise of `conflict` means
that a person and a run, or two people, changed the same file. A rise of `error` means a store
fault: read the logs of the host. The host writes one `error` line with a fixed text and no cause.

**Logs.** A successful write makes one `info` line with the action, the caller PRN and the inbox.
The line has no row id, because the only id of a file is its path, and a path never goes into a log.

**Limits that the project accepted:**

- **A write that loses its client.** If the client disconnects after the store commits, the write
  stays, and the host may write no `info` line and count nothing. The write is correct. Check the
  file in the console, not the log.
- **The archive race.** An archive can land between the check of the agent and the write. A write
  can then succeed for an agent that is archived now.
- **The delete race on S3.** `DeleteMemoryFile` on an S3 store sends a `HEAD` for the version and
  then a `DELETE` that has no condition. A write between the two requests is lost. The Postgres
  store does not have this race: it checks the version inside one transaction. Only a direct call
  reaches an S3 store, because the console has no Memory tab for it.
- **Two creates at the same time.** A create of `/a` and a create of `/a/b` at the same moment can
  leave a file under a file. The create of `/a/b` checks its parents before the commit, and a
  change set has no guard for a parent. The memory tool of the agent has the same race. The effect:
  the list shows both paths, and the path rule refuses a new file under `/a`. To repair it, the
  owner deletes one of the two files. An update and a delete have no path rule, so they still work.
- **The run flag.** `run_active` can be wrong. A run that starts after the read makes it false. A
  crashed run that no claim has closed yet keeps it true.
- **A lost answer.** If the console loses the answer of a save or a delete, it says that the result
  is not known. Load the file to see its state.

#### Pause, resume or cancel an agent timer

An agent that lists the timer tools makes follow-ups and schedules. The owner of the inbox, and an
admin, can control them with four RPCs of `OperatorService`: `ListTimers`, `PauseTimer`,
`ResumeTimer` and `CancelTimer`. The host must report `agents.timers`. The agents console has a
Timers tab for them. Use the tab. If the console has no Timers tab, call the RPCs directly.

To use the tab, do these steps:

1. Open the agents console. Open the inbox, then the tab "Timers". If the tab is absent, check the
   capability `agents.timers` (see "The agents console" above).
2. Choose the filter "Live" or "Failed". "Live" shows `active` and `paused` timers.
3. Select "Pause", "Resume" or "Cancel" on the row. "Cancel" asks for a confirmation, and a cancel
   cannot be undone. An archived agent has no buttons.
4. Read the notice. If the timer was not live any more, the tab reads the list again and shows the
   current state. If the result is not known, select "Load the list".

An admin of a person's inbox sees "Only the owner can see this" in place of the note and the failure
text.

To call the RPCs directly, do these steps:

1. Call `ListTimers` with the inbox PRN. The filter `live` shows `active` and `paused` timers. The
   filter `failed` shows `failed` timers. An admin of a person's inbox does not get the fields `note`
   and `failure`.
2. Call `PauseTimer` for an `active` timer. The timer does not fire until a resume. A paused timer
   still counts against `timers.max_active_per_inbox`.
3. Call `ResumeTimer` for a `paused` timer. A follow-up fires at the next scheduler tick if its time
   is past. A schedule goes to its next slot after the database time. A missed slot does not fire.
   If the schedule cannot be computed, the answer shows the timer as `failed`.
4. Call `CancelTimer` for an `active` or `paused` timer. A cancel cannot be undone.

If a timer is not in the status that the change needs, the host answers `timer-not-active` (HTTP
409, gRPC `FAILED_PRECONDITION`). Read the list again and look at the current status. This happens
when a follow-up fired between your list and your call. If the agent is archived, the answer is
`agent-archived`. Use the counter `agent_host_timer_operator_changes_total` to see the results. The
host writes one `info` line for each change. The line has no note and no failure text.

The agent sees a paused timer in `list_timers`. It can cancel the timer. It cannot resume it.

A pause does not stop the agent. The agent can cancel a paused timer of origin `agent`. It can then
make a new timer. A pause does not free a timer slot: only a cancel frees it. Archiving an agent
cancels all live timers (`active` and `paused`) of all inboxes of the agent, for every origin.

#### Inboxes of a service account

No person owns an inbox whose principal is a service account. For such an inbox, an admin sees the
fields of the owner: event bodies, run output and errors. An admin never sees the approval tool,
prompt or arguments, and never decides an approval (`approval-forbidden`). Such an admin can also
list, read, write and delete the memory files of the inbox, in the scope of the inbox principal. The host learns the kind
of the principal from IAM through the principal check of the worker pool. A host with
`worker.enabled = false` has no principal check. The host then treats every principal as a person,
and an admin of a service-account inbox sees the admin view only. The host writes one `info` line
for this at boot. If the lookup fails for one call, the principal also counts as a person.

### The Prometheus objects

The ServiceMonitor and the PrometheusRule need the Prometheus Operator CRDs. An install without them
fails with the message of the API server. Install the CRDs first, or keep both switches off.

The rules aggregate `by (job)` and have no namespace label. So install the PrometheusRule from only
one release in a cluster. Two releases give duplicate alerts.

The `runbook_url` annotation of each alert is a path relative to the repository root. For example,
`docs/ops/RUNBOOK-agent-host.md#agenthostinboxsamplerstale`. It is not a full URL.

### Rotate a Secret

The agent host reads every secret once at boot. Kubernetes updates a mounted file after a Secret
changes, but the process does not read it again. After you change a Secret in place, change
`agentHost.secretsVersion`. The pod then restarts. The chart cannot see the content of an external
Secret.

The one exception is the public key of `agentHost.externalAgents.recipientPublicKeySecret`. The agent
host reads it again for each seal, so a new key needs no restart. Kubernetes updates the mounted file
after a delay. To use the new key at once, change `agentHost.externalAgents.secretVersion`. Before you
change this key, read ["A change of the gateway key"](#a-change-of-the-gateway-key).

### Roll back

A migration does not roll back. An older binary does not start on a database that holds a migration
it does not know. The Deployment uses `Recreate`, so `helm rollback` starts the old pod at once. That
pod cannot start on a migrated database. Do the steps in this order.

1. Scale the Deployment to 0 (`kubectl scale deployment <name> --replicas=0`). Wait until all its
   pods stop. Do not only delete the pods: the ReplicaSet then starts new ones, and a new pod runs
   the migrations again. Keep the Deployment at 0 until step 2 is complete.
2. Restore a backup from before the upgrade. Or follow the rollback steps of that migration in the
   crate README (`rs/crates/services/paigasus-agent-host/README.md`, "Rollback").
3. Run `helm rollback <release> <revision>`.

---

## 7. The Bash tool sandbox

The agent host can give an agent the `Bash` tool (SMA-925). The tool runs each command in a
sandbox. The sandbox is an unprivileged user namespace with a read-only root filesystem, a
Landlock rule set and a seccomp filter. The sandbox has no network of its own. Its only way out is
a relay to the run proxy of the egress sidecar. The sidecar adds the credentials on the wire, so
the sandbox holds placeholder values only.

The tool is off unless `[sandbox]` is set. `[sandbox]` needs `[egress]`. The keys are in the
service README (`rs/crates/services/paigasus-agent-host/README.md`, "The `[sandbox]` keys"). This
section holds what you must set up around the host, and the entries for each fault.

How to read this section:

- A fault of a run has a `#### Sandbox fault: <cause>` entry.
- A failed boot probe has a `#### Probe step: <step>` entry.
- Both kinds of error line name this section.

### What the host does with the sandbox

- **At boot.** The host makes `workspace_dir` if it is missing, with mode 0700. It takes an
  exclusive lock on `<workspace_dir>/.lock` and holds it while the process runs. If another
  process holds the lock, the boot fails. Any other I/O error of this step also stops the boot.
  Then the pod restarts in a loop. No gauge 0 and no alert appear, because the probe does not run.
  To see the cause, read the `error` line in the log of the previous container
  (`kubectl logs <pod> --previous`). Then the host deletes each directory in `workspace_dir`
  whose name is a UUID in lower case with hyphens. These are the run directories of a process that
  ended without cleanup. The
  host keeps every other entry and logs one `warn` line for each: `the sandbox workspace root holds
  an entry that is not a run directory; the startup wipe kept it`. Delete such an entry by hand.
- **The probe.** The host runs the boot probe once, also when `worker.enabled` is `false`. It
  reads the root certificates of the root filesystem, then starts a real sandbox and checks it from
  the inside (part 1). Then it does a dry build of the real backend, with no process (part 2). A
  pass sets `agent_host_sandbox_available` to 1 and logs one `info` line. A failure sets it to 0
  and logs one `error` line. The line names the step, the errno and this section. The text of the
  failure can hold host paths, so it is in a `debug` line only.
- **A failed probe does not stop the host.** Every run then gets a refused `Bash` tool with the
  text `the sandbox is not available on this host`. The host never falls back to an open network.
- **The gauge.** The host exports `agent_host_sandbox_available` only when `[sandbox]` is set. So
  the value 0 means "configured and not working". With no `[sandbox]`, there is no series, and the
  alert `AgentHostSandboxUnavailable` cannot fire.
- **The agent API.** The API refuses to create or update an agent that lists `Bash` when
  `[sandbox]` is not set. The answer is HTTP 409 with the reason `sandbox-not-configured`. The
  check uses the config, not the probe. So every replica gives the same answer. An update of an
  agent that already has `Bash` is refused too, on a host with no `[sandbox]`.
- **Per run.** The worker opens one sandbox run before the first model call of a run that has
  `Bash`. It registers the run with the sidecar, makes `<workspace_dir>/<run_id>/work`, and binds
  that directory into the sandbox as `/workspace`. It closes the run at every end of the run: the
  sidecar unregisters the run, and the host deletes the run directory.

### Close time and shutdown

`close` can take a long time. It waits for a re-register that is in progress (up to 5 s). Then it
writes the bundle and calls the sidecar, with the limit `[egress].seal_timeout_secs`. On shutdown
this can be longer than the drain time of 10 s. The guard of the run then does the cleanup.
The run is not given back, so its attempt counts as used. A slow shutdown can cost one attempt of
each event of an open run.

The result of a register call can be unknown: the time limit ended, the answer was lost or broken,
or the run stopped during the call. Then the sidecar can hold the registration, so the host sends
one unregister in the background. The run does not wait for it. An error code of the sidecar is a
refusal, and the host sends no unregister after it. A failed unregister, in the background or at
`close`, logs a `warn` line and is not a run error. The sidecar then removes the run by itself, at
the next re-check after the lease is gone or the deadline passed. The same applies, with no `warn`
line, if the sidecar handles the background unregister before the register.

### The pod

The host needs a pod with two containers and some volumes. The Helm chart does not deploy the
egress sidecar yet (SMA-924). So you write these fields yourself.

**Containers.**

- `agent-host`, user 65532. It runs the agent host.
- `egress-proxy`, user 65533. It is a native sidecar: an init container with
  `restartPolicy: Always`, so it starts first. Mount the key files (KEK) in this container only.

**Volumes.**

| Volume | Mounted in | Use |
|---|---|---|
| `emptyDir` for the sockets | both containers | The control socket and the run sockets. Give the pod a supplementary group for the socket mode. |
| `emptyDir` with a `sizeLimit` | `agent-host`, at `workspace_dir` | The run directories. See "The `workspace_dir` rules". |
| a root filesystem, read-only | `agent-host`, at `rootfs_dir` | See "The root filesystem". |
| `emptyDir` or `tmpfs` | `agent-host`, at `/tmp` | The probe needs a writable `/tmp`. |

**Pod fields.**

- `setHostnameAsFQDN: false`. The lease holder is `<HOSTNAME>/<pid>`. The sidecar checks that the
  holder starts with the host name. A fully qualified name breaks the check. See
  `#### Sandbox fault: registration_refused`.
- `shareProcessNamespace: false`.
- `automountServiceAccountToken: false`.
- A network policy that blocks the cloud metadata service for the pod.
- Do not use `privileged`. Do not add a capability. The sandbox needs none.

An example for the `agent-host` container:

```yaml
containers:
  - name: agent-host
    securityContext:
      runAsUser: 65532
      appArmorProfile:
        type: Unconfined
      seccompProfile:
        type: Localhost
        localhostProfile: operator/paigasus/agent-host-sandbox.json
    volumeMounts:
      - { name: rootfs, mountPath: /opt/agent-sandbox, readOnly: true }
      - { name: workspace, mountPath: /var/lib/agent-sandbox }
      - { name: tmp, mountPath: /tmp }
volumes:
  - name: workspace
    emptyDir: { sizeLimit: 2Gi }
  - name: tmp
    emptyDir: {}
```

#### The seccomp profile

The default seccomp profile of the container runtime refuses `unshare`, `mount`, `pivot_root`
and the other calls of the sandbox setup. With that profile, the probe fails. Use the shipped
profile `ops/seccomp/agent-host-sandbox.json`. It is the moby default profile plus seven calls. It
adds no capability. `ops/seccomp/README.md` lists each added call with its call site, and says how
to update the file and how to install it with the Security Profiles Operator.

The file uses the Docker profile format, with rules that depend on a capability. Do not copy it
as it is into a `SeccompProfile` object. Resolve it first, as the README says. A copy that loses
the conditions gives the agent host the rules of `CAP_SYS_ADMIN`.

`Unconfined` seccomp also works. It removes the filter of the container, so use it only if you
cannot install the profile. The seccomp filter that the sandbox installs inside each sandbox
still applies.

#### AppArmor

The `runtime/default` AppArmor profile refuses `mount`. On a node with AppArmor, use one of
these:

- an AppArmor profile that permits `mount` and user namespaces;
- `appArmorProfile.type: Unconfined` for this container (as in the example). This option removes
  AppArmor confinement for the whole agent-host container, not for the host. Landlock and the
  seccomp filter still apply to the sandbox.

#### Node settings

| Setting | Needed value | When |
|---|---|---|
| `user.max_user_namespaces` | more than 0 | Bottlerocket sets it to 0. |
| `kernel.unprivileged_userns_clone` | 1 | Only kernels that have this setting (some Debian kernels). |
| `kernel.apparmor_restrict_unprivileged_userns` | 0 | Ubuntu 23.10 and later restrict unprivileged user namespaces. |
| Landlock in the LSM list | `landlock` in `lsm=` | The kernel boot parameter. |

The `info` line of a passed probe shows `landlock_abi`, `tcp_port_rule` and `proc_available`.
A new `/proc` mount fails in a normal container, so `proc_available` is `false` there. The
sandbox then has no `/proc`. To get a `/proc`, set `hostUsers: false` and
`procMount: Unmasked` on the pod. This is optional.

#### Platform table

| Platform | Status |
|---|---|
| k3s, EKS and ECS on EC2, AKS, GKE Standard | Works with the settings above. |
| Fargate, GKE Autopilot | Not available. The pod cannot change these settings. |
| macOS and Windows | Not available. The step is `unsupported_platform`. Use this only for development. |

The table comes from research, and some cells are not verified. The boot probe is the real test.
The host runs on Linux x86_64 or aarch64 only.

### The root filesystem

`rootfs_dir` is the root filesystem of the sandbox. The host reads it, read-only. Build it from
`images/agent-sandbox/Dockerfile`. The image has `bash`, `coreutils`, `curl`, `git` and
`ca-certificates`. It has no release chain, so build it in your own pipeline and push it to your
own registry. Two files in it must exist as regular files, with no symlink on their path:
`/etc/paigasus/ca-bundle.pem` and `/etc/ssl/certs/ca-certificates.crt`. The sandbox binds the run
bundle over both. The host reads the root certificates from the second file at boot. The files
must be readable by uid 65532.

Make `rootfs_dir` in one of two ways:

- **An image volume.** Mount the image as a read-only volume at `rootfs_dir`, if your cluster
  supports image volumes.
- **An init container.** Run an init container with the image. It copies the directories of the
  image into an `emptyDir` that it mounts at `/target`. Mount the `emptyDir` read-only in
  `agent-host` at `rootfs_dir`. Do not copy `/` itself: `/target` is inside `/`, and `/proc`,
  `/sys` and `/dev` are mounts of the container. This command copies the image directories and
  makes the empty mount points:

  ```
  cd / && cp -a bin etc home lib* opt root sbin srv tmp usr var workspace /target/ \
    && mkdir /target/dev /target/proc
  ```

`rootfs_dir` must not be inside `workspace_dir`, and `workspace_dir` must not be inside
`rootfs_dir`.

### The `workspace_dir` rules

- One `workspace_dir` for each agent-host process. The lock on `.lock` refuses a second process.
  Do not share one volume between replicas.
- Use an `emptyDir` with a `sizeLimit`, or set an `ephemeral-storage` limit on the container. The
  host does not limit the size of `work/`. A command can fill the disk.
- The path is absolute. It is not `/`.
- The directory belongs to uid 65532, mode 0700. The host makes it if it is missing.
- The host deletes the run directories at the next start. Do not keep data there.

### The policy permit for `Bash`

`Bash` is in the `destructive` tier. The default agent policy refuses it. An agent needs a
`permit` in the policy of its org. This example permits `Bash`:

```
@id("bash-invoke")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { context.tool == "Bash" };

@id("bash-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
when { context.tool == "Bash" };
```

The first permit lets the call run when a person is present. Without the second permit, an
unattended `Bash` call needs an approval (Defer). Add the second permit only if you accept a
`Bash` call with no person to approve it. See `docs/tool-policies/tenant-guide.md` for the rules
of the policy language.

The built-in guards of Helikon also check each `Bash` command before the policy. They match these
commands:

- Privilege escalation: `sudo`, `doas`, `su`, `pkexec` or `run0`.
- A destructive delete: a recursive force-remove of `/` or of the home directory.
- A write to a protected system path: `/`, `/etc`, `/usr`, `/bin`, `/sbin`, `/sys`, `/boot` or
  `/dev`. Safe devices, for example `/dev/null`, are not protected.
- A write to a protected repository or secret path: `.git`, `.ssh`, `.env` or `.env.*`.

For `Bash`, a write is a redirect, `tee` or `dd`. The guards read a command that a redirect, an
assignment or a substitution hides, for example `X=$(date +%s) sudo id`. They do not read every form
of a command, so they are not a sandbox. The host has no approval handler for a guard, so the call
is denied. A few harmless lines are denied too, for example `echo x >!/etc/passwd`.

### Credential guidance and key rotation

- Use least-privilege tokens. Prefer tokens that cannot make other tokens.
- Keep the `egress_domains` of each agent short.
- A command in the sandbox can use a credential through the sidecar. It cannot read the
  credential. Treat each credential as usable by any command of the agent.

To rotate a key, do these steps in order:

1. Add the new key file to `vault.key_files` of every sidecar. Restart each sidecar.
2. Change `vault.primary_key_id` to the new key. Restart each sidecar again.
3. Confirm that each sidecar loaded the new primary key.

The sidecar reads its key ring only at start. The README of the egress proxy has the full steps.

### Incident procedure

Use this after a suspected compromise of a worker:

1. Rebuild the agent-host fleet from known images.
2. Make a new key (KEK). Add it to every sidecar and restart each sidecar. Make it primary, and
   restart each sidecar again. Confirm that each sidecar loaded the new primary key.
3. Create each credential again from its source. Get new tokens at the issuer. Select the old rows
   by the key id **inside the sealed blob**, not by the `key_id` column. The column is not
   authenticated. Delete those rows. Then remove the old key from `vault.key_files` and restart
   each sidecar.
4. Read the audit log lines for the time of the compromise.

### Sandbox faults

Each fault of the sandbox ends the run with a `HostFault`. No fault is a deterministic error,
because each one comes from the host, the pod or the sidecar, not from the event. The events of
the run are delayed and keep their attempt. Many faults in a row can open the host-fault breaker
of the worker. The host logs one `error` line for each fault. The line has the cause and a link to
its entry here. The detail of a failed backend build is in a `debug` line only, because it can
hold host paths. An open error that comes after the lease is lost, or during a shutdown, is not a
fault: the run ends as a lost lease or a shutdown, with no `error` line.

#### Sandbox fault: sidecar_unreachable

**Cause.** The sidecar did not answer `RegisterRun`. The connect failed, or the control time limit
(`[egress].seal_timeout_secs`) ended.

**Fix.**

1. Check that the `egress-proxy` container runs and is ready.
2. Check that `[egress].control_socket` is the path of the socket in the shared `emptyDir`.
3. Check the mode and the group of the socket. The `agent-host` user must be able to connect.
4. If the sidecar is slow, read its log. A database fault in the sidecar can make it slow.

#### Sandbox fault: sidecar_error

**Cause.** The sidecar answered `RegisterRun` with an error code. The line names the code:
`capacity`, `store_unavailable`, `internal` or `seal_failed`.

**Fix.**

- `capacity`: the sidecar holds the most runs that it allows. Wait, or add sidecar capacity.
- `store_unavailable`: check the connection from the sidecar to Postgres. See also
  `AgentHostEgressSuspended`.
- `internal`: read the sidecar log.
- `seal_failed`: check that the sidecar has the key that sealed the credential. Check the key ring.

#### Sandbox fault: registration_refused

**Cause.** The sidecar refused `RegisterRun` while the host holds the lease. The sidecar checks the
lease holder in the database. The holder must start with `<HOSTNAME>/`. If the pod host name is a
fully qualified name, the check fails.

**Fix.**

1. Set `setHostnameAsFQDN: false` on the pod.
2. Check that the `HOSTNAME` variable of the `agent-host` container equals the host name of the
   `egress-proxy` container.
3. Check the state and the lease of the run in the database.

If the host loses the lease, the run does not fault. It ends as a lease loss does.

#### Sandbox fault: bad_request

**Cause.** The sidecar answered `bad_request` to `RegisterRun`. The usual cause is two binaries of
different versions: the agent host and the sidecar do not speak the same control protocol.

**Fix.** Deploy the agent host and the sidecar from the same release. Restart the pod.

#### Sandbox fault: protocol

**Cause.** The sidecar sent a reply with the wrong id or the wrong variant. Something other than
the sidecar can hold the socket, or the versions differ.

**Fix.** Check which process listens on `[egress].control_socket`. Check the versions of both
containers. Read the sidecar log.

#### Sandbox fault: local_io

**Cause.** A local step of the open failed: making a directory, a full disk, or the write of the CA
bundle. The `error` line holds the error text, without a path.

**Fix.**

1. Check the free space of `workspace_dir`. A full `sizeLimit` is a common cause.
2. Check that uid 65532 owns `workspace_dir` and that the volume is writable.
3. Delete old entries in `workspace_dir` that the startup wipe kept.

#### Sandbox fault: backend_build

**Cause.** `NamespaceBuilder::build()` refused the configuration. The `error` line holds no
detail. The detail can hold host paths, so it is in a `debug` line only.

**Fix.**

1. Set the log level to `debug` for the agent host. Read the `debug` line of the failed build. It
   holds the Helikon text.
2. Check that `rootfs_dir` is a directory and the two bind destinations exist (see "The root
   filesystem").
3. Check that the limits in `[sandbox]` are valid for your kernel.

This fault is uncommon after a passed boot probe, because the probe does the same build.

### Probe steps

The `error` line of a failed probe has the field `step` and the field `errno`. Find the step here.
For more text, set the log level to `debug`. The `debug` line has the detail, and it can hold
host paths.

#### Probe step: unsupported_platform

**Cause.** The host does not run on Linux x86_64 or aarch64. The sandbox has no code for other
targets. This is expected on macOS and Windows.

**Fix.** Run the host on a supported Linux platform. For development on another OS, leave
`[sandbox]` unset.

#### Probe step: rootfs_ca_roots

**Cause.** The host could not read `<rootfs_dir>/etc/ssl/certs/ca-certificates.crt`. The file is
missing, is a symlink, or the user cannot read it. The read follows no symlink.

**Fix.** Check that `rootfs_dir` is mounted. Check that the file is a regular file that uid 65532
can read. Build the root filesystem from `images/agent-sandbox`.

#### Probe step: dry_build

**Cause.** The dry build failed. It makes a scratch directory under `workspace_dir`, writes a
bundle and builds the real backend. It starts no process. The cause is one of these: the scratch
directory or the bundle cannot be written, or `NamespaceBuilder::build()` refused the settings.
A bind destination that is missing or is a symlink in the root filesystem gives this too.

**Fix.** Check the same points as in `#### Sandbox fault: local_io` and
`#### Sandbox fault: backend_build`. Read the `debug` line.

#### Probe step: user_namespace

**Cause.** `unshare` could not make a user namespace. The errno tells why:

- `EPERM`: a seccomp profile, an AppArmor profile, or `kernel.unprivileged_userns_clone=0` refuses it.
  On Ubuntu 23.10 and later, `kernel.apparmor_restrict_unprivileged_userns=1` refuses it.
- `ENOSPC`: `user.max_user_namespaces` is 0 or the limit is reached.
- `EINVAL`: a thread started before `run_sandbox_init_if_requested`. This is a build fault, not a
  setting. Report it.

**Fix.** Install the shipped seccomp profile `ops/seccomp/agent-host-sandbox.json`. Use an AppArmor
profile that permits user namespaces, or `Unconfined`. Set the node sysctls as in "Node settings".

#### Probe step: id_map

**Cause.** The host could not write the uid map or the gid map of the new namespace. The write
goes to `/proc/self`. A security module can refuse it after the `unshare` call succeeded.

**Fix.** Check the same settings as for `user_namespace`. Read the `debug` line: it names the file.

#### Probe step: hostname

**Cause.** `sethostname` failed. The seccomp profile does not allow `sethostname`, or the UTS
namespace is not allowed.

**Fix.** Use the shipped seccomp profile. It adds `sethostname`.

#### Probe step: mount_propagation

**Cause.** The host could not make `/` private in the new mount namespace. The usual cause is that
seccomp or AppArmor refuses the `mount` call.

**Fix.** Use the shipped seccomp profile. Set the AppArmor profile to `Unconfined` or to a profile
that permits `mount`.

#### Probe step: root_bind

**Cause.** The host could not bind `rootfs_dir` as the new root. Often `mount` is refused, or
`rootfs_dir` is not a directory.

**Fix.** Check the seccomp and AppArmor settings, as for `mount_propagation`. Check `rootfs_dir`.

#### Probe step: proc

**Cause.** The host could not mount `/proc`. The probe reports a refused mount as
`proc_available: false` and does not fail. A failure at this step means another error.

**Fix.** Read the errno and the `debug` line. For a `/proc` in the sandbox, use `hostUsers: false`
with `procMount: Unmasked`.

#### Probe step: landlock

**Cause.** The host could not apply the Landlock rules. The kernel has no Landlock, or Landlock is
not in the LSM list.

**Fix.** Use a kernel with Landlock. Add `landlock` to `lsm=` in the kernel boot parameters.

#### Probe step: seccomp

**Cause.** The host could not install the seccomp filter of the sandbox.

**Fix.** Check that the container seccomp profile allows `seccomp` and `prctl`. Use the shipped
profile.

#### Probe step: listener

**Cause.** The host could not make the relay listener inside the sandbox. The listener uses the
port 3128 on the loopback interface of the new network namespace.

**Fix.** Read the errno and the `debug` line. Check the seccomp profile for the socket calls.

#### Probe steps that no operator setting fixes

Other steps can appear: `init_hello`, `root_read_only`, `workspace_bind`, `file_bind`, `tmp`,
`dev`, `pivot_root`, `detach_old_root`, `loopback`, `close_fds`, `drop_caps`, `no_new_privs`,
`fd_handoff`, `go`, `init_exited`, `protocol` and the steps that start with `check_`. The
`check_` steps are the checks that the probe makes from inside the sandbox. A failed check means
that the sandbox does not give a guarantee. Most of these failures come from a missing seccomp or
mount permission, or from a kernel without Landlock. First use the shipped seccomp profile, the
AppArmor setting and the node settings above. Then run the probe again by restarting the pod. If
the step stays, copy the `error` line and the `debug` line into a bug report.
