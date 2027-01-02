# Observability RUNBOOK — `paigasus-iam` / `paigasus-gateway`

Operator-facing reference for the Prometheus metrics, Grafana dashboards, and alert rules
that make the SMA-446 backbone (IAM audit log + transactional outbox + AI Gateway M0) observable.
For the underlying design decisions, see:

- `docs/superpowers/specs/2026-07-13-sma-446-observability-metrics-dashboards-design.md` (this
  deliverable's design — metric catalog §5, endpoint/security §6, alert rules §7.2).
- `docs/superpowers/specs/2026-07-12-sma-446-m5-audit-log-outbox-design.md` (audit log +
  transactional outbox architecture).
- `docs/superpowers/specs/2026-07-13-sma-446-gateway-m0-iam-auth-design.md` (AI Gateway M0
  walking skeleton + IAM-backed auth).

The agent host has its own runbook: [`RUNBOOK-agent-host.md`](./RUNBOOK-agent-host.md). It holds the
metric catalog, the dashboard tour and the alert entries of the `agent_host_*` metrics. The events
of a route change (`agent_host_agent_route_events_total`, SMA-1175) are in its section 2.15.

---

## 1. Overview

Both services expose Prometheus metrics via a **pull** model: each process installs a global
`metrics`-facade recorder at startup (`paigasus_observability::init`) and serves the accumulated
counters/gauges/histograms as a `GET /metrics` endpoint in Prometheus text exposition format
(`text/plain; version=0.0.4`). There is no push gateway and no OpenTelemetry export — metrics are
scrape-only (see §6 for the future OTel option).

| service | default `/metrics` location | notes |
|---|---|---|
| `paigasus-iam` | `http://0.0.0.0:8080/metrics` | merged onto the same HTTP router as the tenancy/authn/authz API (`http_addr`); gRPC (`9090`) is unaffected — there is no `/metrics` over gRPC |
| `paigasus-gateway` | `http://0.0.0.0:8088/metrics` | merged onto the same HTTP router as `/v1/chat/completions` (`http_addr`) |

Both services accept a `[metrics]` config table:

```toml
[metrics]
enabled = true        # install the recorder + expose GET /metrics (default true)
# addr  = "127.0.0.1:9091"   # optional: serve /metrics on its OWN internal listener instead of
                             # the main HTTP port.
```

- `enabled = false` skips installing the recorder entirely — no `/metrics` route is mounted, and
  every `counter!`/`gauge!`/`histogram!` call in the process becomes a cheap no-op against the
  `metrics` crate's default no-op recorder.
- `addr` unset (default): `/metrics` is merged onto the service's main port (`http_addr`) —
  `8080` for IAM, `8088` for the gateway.
- `addr` set to a `SocketAddr`: `/metrics` is served on a **second, separate listener** bound to
  that address instead, on its own graceful-shutdown-aware `axum::serve` task, and is **not**
  mounted on the main router. `validate()` in both `IamConfig` and `GatewayConfig` rejects an
  `addr` equal to `http_addr` (a same-address collision is a config error, not a silent merge).
- Env override: `GATEWAY_METRICS__ENABLED` / `GATEWAY_METRICS__ADDR`, `IAM_METRICS__ENABLED` /
  `IAM_METRICS__ADDR` (figment `__`-nesting), or the `[metrics]` table in `gateway.toml` /
  `iam.toml`.

**IAM's `TraceLayer`** (structured per-request JSON logs) excludes `/metrics` and the health
routes, so a Prometheus scrape (default `scrape_interval: 15s`) does not spam the request-span
logs.

**Security posture (D4) — read this before exposing either service beyond localhost.** `/metrics`
is served **unauthenticated** by design (standard Prometheus scrape convention; the exposition
carries only bounded-cardinality counters/gauges, never secrets, tokens, or PRNs). Exposure is
controlled by **where the endpoint binds**, not by auth — see §4's gateway-posture and
authz-availability entries for what that means operationally for each service.

---

## 2. Metric catalog

Every name below is a `const` in `rs/crates/libs/paigasus-observability/src/names.rs`
(`observability::names`) — the single source of truth. Dashboards and alert rules are checked
against this registry by an automated name-drift test (§5), but **this table is prose and is not
covered by that test** — names here were copy-pasted from `names.rs` and cross-checked
individually.

Histogram buckets (all `*_seconds` histograms): `[0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1,
2.5, 5, 10]` seconds. No `service` label is baked onto any metric — the Prometheus scrape `job`
label (`iam` / `gateway`) distinguishes the two.

### 2.1 Shared HTTP (both services, via `http_metrics_layer`)

| metric | type | labels | meaning / expected range |
|---|---|---|---|
| `iam_http_requests_total` | counter | `route`, `method`, `status_class` | HTTP request count on IAM's HTTP router. `route` is the axum `MatchedPath` template (bounded — never a raw path); `status_class` ∈ `2xx`/`4xx`/`5xx`. |
| `iam_http_request_duration_seconds` | histogram | `route`, `method` | HTTP request latency (full request-response cycle). |
| `iam_http_inflight_requests` | gauge | — | Requests currently being handled on IAM's HTTP router. Expected to track request concurrency; should return to a low baseline between bursts. |
| `gateway_http_requests_total` | counter | `route`, `method`, `status_class` | Same shape, gateway HTTP router (`/healthz`, `/readyz`, `/v1/chat/completions`, …). |
| `gateway_http_request_duration_seconds` | histogram | `route`, `method` | Gateway HTTP latency. **Streaming caveat:** for `stream: true` chat completions this measures **time to the handler returning** (i.e. time-to-first-byte of the SSE stream), not the full stream duration — the SSE body streams lazily after the handler returns (§2.3). Don't read gateway p99 latency panels as end-to-end stream time. |
| `gateway_http_inflight_requests` | gauge | — | Requests currently in flight on the gateway HTTP router. |

`/metrics` and `/healthz`/`/readyz` are excluded from `http_metrics_layer` (or collapse to their
own bounded `route` template) so scrape/health traffic doesn't dominate the RED metrics.

### 2.2 `paigasus-iam` — gRPC, authz, audit, outbox relay, NATS publisher

| metric | type | labels | meaning / expected range |
|---|---|---|---|
| `iam_grpc_requests_total` | counter | `service`, `method`, `grpc_status` | One increment per completed tonic handler call. `service`/`method` are compile-time string literals (e.g. `service="Authorization"`, `method="IsAuthorized"`) — never derived from the request path, so cardinality is bounded to the known RPC set (Tenancy / Authentication / Authorization / ServiceAccount / Audit / ServiceInfo). `grpc_status` is `"ok"` or the canonical tonic status-code name (`permission_denied`, `unavailable`, `invalid_argument`, …). |
| `iam_grpc_request_duration_seconds` | histogram | `service`, `method` | gRPC handler latency, recorded at the same handler-boundary call site as the counter above. |
| `iam_grpc_health_serving` | gauge | — | `1` when this IAM replica reports gRPC health `SERVING`, `0` when it reports `NOT_SERVING`. **Per-replica.** It is `0` before and during the migration, and `1` after the install. After that, the database monitor sets it to `0` when `health.db_failure_threshold` pings fail in a row (SMA-937). Use `max by (job)` to ask whether any replica serves. See §4 `IamGrpcHealthNotServing`. |
| `iam_grpc_tls_certificate_expiry_timestamp_seconds` | gauge | — | SMA-972. The `notAfter` of the leaf certificate that new gRPC connections get, in Unix seconds. Only exists when `[grpc_tls]` is set. **Per-replica**. |
| `iam_grpc_tls_reload_failures_total` | counter | — | SMA-972. Reload attempts that kept the old gRPC certificate. IAM reads the two files every 60 s. A file that cannot be read or used counts on each attempt. Only exists when `[grpc_tls]` is set. A flat zero is the healthy state. |
| `iam_grpc_tls_handshake_failures_total` | counter | `reason` | SMA-972. TLS handshakes on the gRPC listener that did not complete. `reason` ∈ `failed` (TLS error, for example a plain-text client), `timeout` (not done in 5 s), `evicted` (closed because 512 handshakes were not done). Only exists when `[grpc_tls]` is set. |
| `iam_authz_decisions_total` | counter | `decision`, `cache` | Every `CedarAuthorizer::is_authorized` outcome. `decision` ∈ `allow`/`deny`. `cache` ∈ `hit` (served from the decision cache, keyed on the compiled policy set's **content hash** plus the entity generation — deny hits are still re-audited, allow hits are not), `miss` (computed fresh), or `bypass` (the Redis-backed entity-generation counter was unreadable, so the cache was skipped entirely and the decision was computed directly against the last-known-good policy snapshot — see §4 "Authz availability"). The highest-value operational signal in the catalog: allow/deny volume and cache effectiveness. |
| `iam_redis_breaker_state` | gauge | `role` | Per-connection Redis circuit breaker state (SMA-476): `0` = closed, `1` = half_open, `2` = open. Set at construction as well as on every transition, so "no data" always means a scrape/registration problem, never an unset breaker. `role` ∈ `authz`/`api_keys`/`jwks` (closed set — `api_keys` requires `api_keys.introspect_cache.backend = "redis"` AND that cache holding its own connection, i.e. either `authz.cache.backend = "memory"`, or both Redis-backed with `redis_url`s that differ after trimming — SMA-485). **Per-replica** — aggregate with `max by (job, role)`, never `sum`. See §4 "Authz availability posture" and the three breaker alerts (`IamRedisBreakerOpen`/`IamJwksRedisBreakerOpen`/`IamRedisBreakerFlapping`). |
| `iam_redis_breaker_transitions_total` | counter | `role`, `to` | Every breaker state transition. `to` ∈ `open`/`half_open`/`closed`. **Not redundant with the gauge above**: a breaker that opens for 2 s every 30 s reads `0` in most 15–30 s scrapes, so this counter is the only artifact that survives a sub-scrape-interval state — it is what `IamRedisBreakerFlapping` watches. |
| `iam_authz_policy_snapshot_reloads_total` | counter | `outcome` | Every `PolicySnapshot` reload outcome, and each caller that stopped waiting or did not wait for the reload gate. `outcome` ∈ `installed` (a fresher compiled set replaced the live one), `rejected` (an out-of-order reload lost its race and was discarded — benign in isolation), `failed` (the load or Cedar compile errored; the last-known-good snapshot keeps serving), `wait_timed_out` (not a reload attempt: a caller waited 2 s for an in-flight reload and then used the current snapshot), `wait_skipped` (not a reload attempt: a wait already timed out on the reload that still holds the gate, so the caller did not wait and used the current snapshot at once). The caller is a decision or the background poll loop. When a reload hangs, each caller that is already waiting counts one `wait_timed_out`. After that, each stale caller counts one `wait_skipped`, for as long as the same reload holds the gate. A non-zero rate of `wait_skipped` shows that a hang continues. It gives only a lower limit for the length of the hang: a caller counts only when it finds the snapshot stale, the poll-loop ticks count too, and a hang with no stale callers gives no samples. `installed` must stay non-zero: the TTL backstop installs one every `authz.policy_cache_ttl_secs` regardless of generation movement, and silence means revocations are not taking effect (SMA-470). |
| `iam_authz_role_grants_skipped_total` | counter | — | SMA-1073. Role grants that a policy load left out, because this version does not know their scope kind. One increment for each grant and each load. A flat zero is the normal state. An increase means that a later IAM version wrote a grant while this replica still runs. The grant gives no right on this replica. **Per-replica.** Finish the upgrade. |
| `iam_authz_generation_rewinds_total` | counter | `counter`, `outcome`, `reason` | A Redis authz generation counter read back **below** what the process had already observed (SMA-474). `counter` ∈ `policy_gen`/`entity_gen`. `outcome` ∈ `repaired` (jumped forward with an atomic `INCRBY`, persisted so other replicas converge) / `repair_failed` (Redis rejected the write — `INCRBY` is `denyoom`, so `maxmemory` pressure does this; the replica falls back to a process-local generation, which is safe but stops cross-replica cache sharing) / `ceiling` (the repair would overflow Redis's i64 counter — see the remediation below). `reason` ∈ `missing` (the key was gone) / `lower` (it came back at a smaller value, e.g. a failover to a stale replica). **Only ever emitted on the `redis` backend** — the `memory` backend's in-process counters cannot rewind, and the series is *absent* there, which is what keeps `IamAuthzGenerationRewound` silent on a single-replica deployment. On the `redis` backend all 12 label combinations are **registered at zero from boot** (`Generations::from_connection`), so a flat line of zeros is the healthy state, not a missing metric — without that, the series would first appear already at `1` and `increase()` would baseline on it, so a single rewind could never fire the alert. |
| `iam_audit_records_total` | counter | `outcome`, `result` | Every `PgAuditLog::record`/`record_out_of_band` call. `outcome` ∈ `committed` (mutation audit rows) / `denied` (denial audit rows). `result` is `"ok"` for an INSERT that did not error. **Caveat:** this counts insert-attempts-not-erroring, not durably-committed rows — an in-transaction `record` call on a mutation's UoW bumps `result="ok"` before that transaction's outer `commit()`, so a rare downstream rollback leaves the row invisible even though the counter already incremented. This only diverges on the mutation-error path, which is itself visible elsewhere as a `result="error"`/5xx signal, so it doesn't mislead in steady state. |
| `iam_denial_audits_dropped_total` | counter | — | Bumped at `DenialAuditBuffer::push`'s drop-oldest site when the bounded denial-audit buffer is full. **Non-zero means the audit trail for denials has gaps** — see §4 "Denial-audit drops". |
| `iam_denial_audits_enqueued_total` | counter | — | Bumped on every `DenialAuditBuffer::push`, whether or not it also drops. Compare against the dropped counter to gauge loss ratio during a denial burst. |
| `iam_outbox_relay_ticks_total` | counter | `result` (`ok`/`error`) | One increment per relay tick (poll loop iteration), regardless of whether the tick found rows to drain. **This is the relay's liveness signal** — see §4 "Outbox stalled". |
| `iam_outbox_relay_drained_total` | counter | — | Rows locked and processed in a tick (published + failed, including newly-parked), summed from `TickReport.drained`. |
| `iam_outbox_relay_published_total` | counter | — | Rows successfully published in a tick (`drained − failures`). |
| `iam_outbox_relay_publish_failures_total` | counter | — | Rows whose `EventPublisher::publish` call failed in a tick (a subset of `drained`, superset of `parked`). |
| `iam_outbox_relay_parked_total` | counter | — | Rows that were **parked** (poison) in a tick: at `[outbox].max_attempts`, or at once for a permanent failure (SMA-490; `last_error` starts with `permanent: `). `main` primes it at zero when `outbox.relay_enabled` is true. It is a **counter of newly-parked rows this tick**, deliberately not a gauge (a gauge summed per-tick would read `0` on every tick that parks nothing new, hiding a growing parked backlog behind a flat-looking panel). See §4 "Outbox parked events". |
| `iam_outbox_oldest_unpublished_age_seconds` | gauge | — | Age (seconds) of the oldest unpublished-and-unparked row seen in the most recent **poll** tick's batch (`None` → reported as `0`). **Refreshed by poll ticks only** (SMA-489): nudge- and backlog-driven ticks run in `TickMode::Fresh`, which excludes rows with `attempts > 0`, so their batch is not representative of the backlog and they deliberately leave this gauge alone — otherwise, the moment a publisher started failing, every nudged tick would overwrite the real backlog age with `0` or a fresh row's age, resetting `IamOutboxBacklogAgeHigh`'s `for: 5m` pending state on each scrape and (under steady commit traffic) possibly stopping it firing at all. Its refresh rate is therefore exactly `[outbox].poll_interval_secs`, regardless of commit rate. **Freezes at its last value if the relay task wedges while the process stays alive** — it is a backlog-lag signal, not a liveness signal (see §4). |
| `iam_outbox_retention_ticks_total` | counter | `result` (`ok`/`error`) | One increment per `PgOutboxMaintainer` sweep tick (SMA-469), regardless of whether the tick deleted anything. **This is the retention sweep's liveness signal, and it fires on every tick even when `[outbox.retention].enabled = false`** — unlike the audit-retention task, the outbox maintainer is spawned unconditionally and its tick always runs the gauge refresh below, so `enabled = false` never explains silence here. See §4 "IamOutboxRetentionStalled". |
| `iam_outbox_rows_deleted_total` | counter | `reason` (`published`/`parked`) | Rows deleted by a sweep, split by which cutoff (`[outbox.retention].published_days` vs. `parked_days`) triggered the delete. `reason="parked"` staying at `0` is expected in steady state (`parked_days` defaults to `0` = never). |
| `iam_outbox_parked_rows` | gauge | — | The **current** count of parked (dead-letter) rows (`SELECT count(*) … WHERE parked = true`), refreshed on every retention tick — including when `[outbox.retention].enabled = false`, so this gauge (and the alert below) never goes stale just because deletion is paused. **Per-replica, not global-unique**: every IAM replica's maintainer queries the same table and sets the identical count on its own gauge, so N replicas emit N identical series for one fact. **Aggregate with `max by (job)`, never `sum`** — summing reports N× the real backlog. See §4 "IamOutboxDeadLetterBacklog". |
| `iam_outbox_dead_letters_replayed_total` | counter | `scope` (`one`/`bulk`), `beyond_dedup_window` (`true`/`false`/`unknown`) | Parked rows returned to the live queue. `scope="one"` increments by 1 per `POST /v1/outbox/dead-letters/{id}/replay` call; `scope="bulk"` increments by the **number of rows replayed** (not calls) per `POST /v1/outbox/dead-letters/replay` call — counted only after the enclosing transaction commits, so a rolled-back replay is never counted. `beyond_dedup_window` (SMA-471 D4) flags replays that JetStream's `duplicate_window` will **not** collapse, because replay keeps the row's id and therefore its `Nats-Msg-Id`: `"true"` = the row parked longer ago than the assumed window (3600s) so a consumer will very likely see the event twice; `"false"` = parked recently enough that dedup should still absorb it; `"unknown"` = the bulk path, which returns a row count rather than rows and so cannot answer per-row (it is therefore **always** `"unknown"` for `scope="bulk"`). Read it as an exposure estimate, not a verdict — it measures from `parked_at`, not from the first publish attempt that JetStream would have deduplicated against. For a row that parked at `max_attempts`, `parked_at` is about `max_attempts × poll_interval_secs / replicas` later, so the label under-reports `"true"` by roughly that margin. For a row that parked at once (`permanent: `), `parked_at` is close to the first attempt and the event was usually never stored, so `"true"` usually over-warns. The 3600s is a constant, not the stream's real window: if the live stream's `duplicate_window` is below 3600s, `"false"` is not reliable, and IAM logs a WARN when it connects to NATS (SMA-488); above 7200s it logs a WARN that `"true"` over-reports. |
| `iam_outbox_dead_letters_discarded_total` | counter | — | Parked rows permanently discarded via `POST /v1/outbox/dead-letters/{id}/discard`. Counted only after commit, same as the replay counters. |
| `iam_outbox_relay_wakeups_total` | counter | `source` (`notify`/`poll`/`backlog`) | SMA-489: one increment per relay wakeup, labelled by what woke it — a Postgres `LISTEN` notification, the `[outbox].poll_interval_secs` timer, or a backlog continuation after a full batch made progress. **One increment per tick, not per wakeup**, so `sum without (source) (…)` equals `sum without (result) (iam_outbox_relay_ticks_total)`. All three label values are primed at zero at relay start, so `increase()` can fire on the first occurrence of any source. |
| `iam_outbox_publish_lag_seconds` | histogram | — | SMA-489: end-to-end outbox latency (`now - occurred_at`) at the moment a row is successfully published. **This is the only signal that proves the SMA-489 nudge is working in production** — `iam_outbox_oldest_unpublished_age_seconds` cannot, because it resets to `0` on every empty tick and the nudge makes empty ticks far more frequent. |
| `iam_outbox_listener_notifications_total` | counter | — | SMA-489: notifications the `PgOutboxListener` actually received. Distinguishes "Postgres never notified us" (e.g. a transaction-mode pooler silently swallowed `LISTEN`) from "the relay never observed the permit", which `iam_outbox_relay_wakeups_total{source="notify"}` alone cannot. See §4 "IamOutboxNotificationsAbsent". |
| `iam_outbox_notifying_enqueues_total` | counter | — | SMA-495: enqueues that emitted a `pg_notify` — the write-side twin of `iam_outbox_listener_notifications_total`, and the control term `IamOutboxNotificationsAbsent` gates on. **Not 1:1 with the listener counter — do not build a delivery-loss ratio from the pair.** Postgres collapses notifications carrying an identical channel *and* payload within one transaction, and this payload is always empty, so a transaction enqueuing N events increments this N times while delivering exactly **one** notification. **Counted pre-commit**: the outbox writes on a transaction it recovers rather than owns, so there is no post-commit hook — a rolled-back mutation increments this while delivering no notification and draining no row (the alert absorbs that through its separate `drained` term, which is why that term is retained). A **dead-letter replay increments it not at all**, which is the property that makes the alert immune to a replay. Primed at zero iff `[outbox].wake_on_commit = true`, so the series existing means "this replica is configured to nudge"; `[outbox].relay_enabled = false` does not gate it. |
| `iam_outbox_listener_connected` | gauge | — | SMA-489: `1` when the outbox listener holds a live `LISTEN` connection, `0` otherwise. **Per-replica, and the replicas do NOT agree** — use `min by (job)` to ask "are all replicas listening" (never `max` or `sum`), or keep `instance` to see which one is down. |
| `iam_outbox_listener_reconnects_total` | counter | — | SMA-489: successful re-establishments of the outbox listener's `LISTEN` connection. **Counts recoveries, not failures** — a listener down through a long outage increments this once, on recovery, never per failed attempt, so a value that stops climbing mid-incident means "still down". A steadily climbing value means Postgres is churning the listener connection, and every cycle is a window in which notifications were dropped and delivery fell back to the poll. |
| `iam_audit_partition_maintenance_ticks_total` | counter | `result` | One per audit partition-maintenance tick (create-ahead + prune). `result` ∈ `ok`/`error`. Liveness signal — see §4 "Audit partition maintenance stalled". |
| `iam_audit_partitions_created_total` | counter | — | Monthly leaf partitions created by create-ahead. |
| `iam_audit_partitions_dropped_total` | counter | `outcome` | Monthly leaf partitions dropped by retention. `outcome` ∈ `denied`/`committed`. |
| `iam_audit_default_partition_rows` | gauge | — | Rows currently in the audit `DEFAULT` partitions. **Should be 0**; nonzero ⇒ create-ahead fell behind (freezes when the task is stalled while retention stays enabled — the ticks counter is the primary liveness signal there; when retention is **disabled** neither metric exists at all, see §4 "Audit partition maintenance stalled"). |
| `iam_bootstrap_admin_seed_failures_total` | counter | `stage` | Swallowed `BootstrapAdminSeeder` seed failures (SMA-468 D6). `stage` ∈ `list` (the `list_by_principal` existence check errored) / `txn` (the `begin`/`grant_in`/`enqueue`/`record`/`commit` sequence errored). Deliberately has **no alert** (D6) — watch the "Bootstrap-admin seed failures" panel on the IAM dashboard, or query `/metrics` directly. **Read it as a rate, not a level.** It is monotonic, so a single historical failure leaves it nonzero forever, including long after the identity was successfully seeded on a later attempt — an absolute nonzero value proves nothing on its own. What indicates an ongoing lockout is a counter that is **still climbing** (`increase(iam_bootstrap_admin_seed_failures_total[15m]) > 0`, sustained): the seed is idempotent-by-existence, so once the grant row commits this stops incrementing for that identity, and a seed that never commits is retried on every subsequent authentication. Confirm by looking for the grant row itself before concluding lockout. **A low, one-off increase is benign**: two concurrent first authentications by the same bootstrap identity can both pass the existence check and both attempt `grant_in`; the loser violates the unique grant constraint and rolls back under `stage="txn"` while the winner's grant commits — net state is correct and self-correcting. |
| `iam_jit_provisioning_failures_total` | counter | `defect` | Just-in-time provisioning attempts that IAM refused (SMA-698). `defect` ∈ `missing_email` (the access token has no valid `email` claim) / `email_conflict` (another user already has the email). IAM does not link identities by email. It counts refused **requests**, not identities. One user with a bad token makes several refused requests. This happens because a console session makes several IAM calls. The log rate limit (one `warn` line per issuer and defect in 10 s) does not apply to this counter. A lost race between two first logins of one identity is a success and is not counted. Both series are **primed at zero** when metrics are on. A flat zero is the healthy state. `increase()` sees the first failure after the first scrape of the series (see §4 `IamJitProvisioningFailures`, "When the alert is silent"). A refusal also writes a `warn` line that starts with `just-in-time provisioning failed`. The rate limit above applies to this line, so a refusal in the same 10 s window can write no new line. The line names the issuer. Read the issuer there. The counter has no `issuer` label. The alert `IamJitProvisioningFailures` fires on it (§4, SMA-706). |
| `iam_system_rows_retired_total` | counter | `outcome` | Retirements of orphaned system-owned `policy`/`role` rows via `POST /v1/authz/system-policies/{id}/retire` (SMA-481, §4 "Retiring an orphaned system-owned row"). `outcome` ∈ `retired` (the deletes, the `PolicyDeleted` event and the audit row all committed) / `blocked` (surviving grants stopped it — nothing written) / `refused` (`fleet-not-converged`, or a static policy retired without `acknowledge_decision_change` — nothing written). **Not one increment per call:** `403` (non-Root), `409 system-immutable` (the id is still code-defined), `404`, and `409 not-system-owned` all return WITHOUT touching this counter — none of them are the fleet-skew / decision-change / blast-radius concerns it exists to page on. **No alert rule ships for it today** — retirement is a rare, deliberate, Root-only action, so this is a signal you query rather than one that pages you. It is nevertheless the only *monitorable* trace of the action: the `RetireSystemPolicy` `audit_log` row written in the same transaction is durable evidence, but nothing polls `audit_log` for it, and durable is not the same as monitored. |
| `iam_nats_publish_duplicates_total` | counter | — | Only emitted under `[outbox.publisher].backend = "nats"` (SMA-471). Every JetStream publish ack that came back `duplicate = true` — the `Nats-Msg-Id` dedup (D3) collapsing a relay redelivery of a row it already published once (the common case: the first publish's own ack was lost, so the relay retried a row JetStream already has). The adapter treats a duplicate ack as `Ok(())`, same as a fresh publish. Primed at zero in `NatsEventPublisher::connect`, before any publish, specifically so the *first* duplicate can still satisfy an `increase() > 0` query (a metrics-rs counter otherwise only appears at its first increment's value). A rising rate is not itself broken — it means acks are being lost somewhere in the round trip — but a rate that tracks the publish rate closely is worth investigating (§ D3 in the design doc: dedup covers a lost-ack retry, not a crash/DB-outage republish or an operator dead-letter replay, all of which are legitimately-intentional duplicates too). No dedicated alert ships for it (spec §7 — dashboard panels are out of scope); read it from `/metrics` or the dashboard panel. |
| `iam_nats_publish_duration_seconds` | histogram | — | Only emitted under `backend = "nats"`. The JetStream publish-ack round trip (`send_publish` request leg **and** the ack await, both — D2), recorded around every `publish_ack` call regardless of outcome. This sits inside the outbox relay's single lock-holding transaction (§1.3 of the design doc), so a rising p99 here is not just "NATS is slow" — it is directly lengthening how long `event_outbox` row locks and a pool connection are held per tick. Compare against `[outbox.publisher].publish_timeout_secs` (default 2s): a p99 approaching that ceiling means publishes are close to timing out, which is a leading indicator for `IamOutboxPublishFailures` below. |
| `iam_nats_connected` | gauge | — | Only emitted under `backend = "nats"`. `1` when the NATS client reports a live connection, `0` otherwise (`async_nats::connection::State::Disconnected`). Sampled by a **background task** (`spawn_connection_gauge_sampler`) on a 5s interval, deliberately **not** set inside `publish` — during a total outage every row eventually parks, `publish` stops being called at all, and a publish-driven gauge would freeze exactly when it matters most. **Per-replica, and the replicas genuinely disagree** — unlike `iam_outbox_parked_rows` (one global count every replica computes identically, where `max by (job)` is correct), this reports each replica's *own* connection state. `max by (job)` therefore reads `1` while any single replica is still connected, hiding exactly the partial outage worth investigating. Keep `instance` to identify which replica is down, or use `min by (job)` to ask "are **all** replicas connected". Never `sum`. This is the fastest-to-update of the three NATS signals — see "NATS backend: boot hard-fails…" below for how to read this gauge on the running replicas while a *new* pod crash-loops (the new pod has no series). |

### 2.3 `paigasus-gateway` — IAM dependency, OpenAI upstream

| metric | type | labels | meaning / expected range |
|---|---|---|---|
| `gateway_iam_calls_total` | counter | `operation`, `result` | The calls of the vendor key test and of the usage reads to IAM, and every call the gateway's auth middleware makes to IAM. The middleware calls come from **either** `require_iam_auth` (the chat path: `introspect` + `authorize`) **or** `require_authenticated` (SMA-505's capability-discovery path: `introspect`, then `introspect_token` on failure; never `authorize` — that path performs no authorization). `operation` ∈ `introspect` (`IntrospectApiKey`, either middleware and the vendor key test) / `introspect_token` (`Introspect`, `require_authenticated` and the vendor key test) / `authorize` (`IsAuthorized` self-query, `require_iam_auth`, the vendor key test and the usage reads — §4 gateway-M0 design §4.3) / `get_node` (`GetTeam` or `GetProject`, only a usage read of a team or a project, SMA-1158; a refusal maps to `403` `insufficient-permissions`) / `list_model_credentials` (`ListModelCredentials`, only the vendor key test `POST /v1/model-credentials/test`, SMA-995. For this operation, `error` includes a refusal of the list: `PermissionDenied`, `InvalidArgument` and `NotFound` map to a `403` `insufficient-permissions`, not to the `401` below). `result` ∈ `ok` / `denied` (authz `allowed == false`; `Unauthenticated` from either introspect call; OR, on `introspect_token` only, a VALIDATED OIDC identity IAM reports as unprovisioned — `require_authenticated` deliberately accepts that case, SMA-505 D5) / `unavailable` (IAM transport/connection failure: a connect error, or the gRPC code `Unavailable`, `DeadlineExceeded`, `Cancelled` or `Unknown` — maps to a `503` to the caller) / `error` (any other IAM-side error: maps to a `503`, except `PermissionDenied`, which maps to `401`, or to `500` when the authorize call is refused for another reason than an inactive or unprovisioned principal). **`{operation="introspect", result="denied"}` is expected-non-zero, not a symptom:** `require_authenticated` always tries the API-key introspect first, so every legitimate OIDC discovery call increments it once before its `introspect_token` call succeeds — normal traffic. **`{operation="authorize", result="denied"}` and the usage reads (SMA-1158):** a usage page load of a member or of an administrator adds no `denied`. The gateway reads the role grants of the `Introspect` answer. It asks `ReadOwnUsage` first when no role there can give `ReadUsage`. A `denied` from a usage read is a refused right: for example a read of a team by a caller with no right to it, a person with no right to the organization, or an API key with no right. IAM writes one audit record for each. No alert reads `result="denied"` for either operation (see `GatewayIamDependencyUnavailable` below, `result="unavailable"` only). |
| `gateway_iam_call_duration_seconds` | histogram | `operation` | Latency of each IAM call, from the same middleware call sites. |
| `gateway_upstream_requests_total` | counter | `status_class`, `endpoint` | One increment per upstream call (OpenAI or Anthropic). `endpoint` is `chat_completions` or `responses` (SMA-769), or, for the Anthropic upstream (SMA-750), `messages`, `messages_count_tokens` or `models`. `status_class` derived from the upstream HTTP status (`2xx`/`4xx`/`5xx`). **Streaming caveat (TTFB):** for `stream: true` this only covers the initial POST/headers exchange — `OpenAiClient::chat_completion` returns as soon as the response head arrives, and the SSE body streams lazily afterward. A mid-stream terminal SSE error (emitted as a `data: {"error":…}` event, §5 gateway-m0 spec) happens **past** this measured boundary and is **not** counted here. |
| `gateway_upstream_request_duration_seconds` | histogram | — | Upstream call latency — same TTFB caveat as above; do not read this as end-to-end stream duration. |
| `gateway_limit_refusals_total` | counter | `reason` | SMA-677. Chat requests refused by a limit before egress, one per request. `reason` ∈ `principal_rate` / `org_rate` / `org_budget` (the D8 precedence picks one). Primed at 0 when `[limits]` is set; absent without it. |
| `gateway_tokens_charged_total` | counter | `source` | Tokens the charge guard sent to the limit store. `source` ∈ `reported` (the answer's `usage.total_tokens`) / `estimated` (no usage record) / `judge` (SMA-857: judge model tokens that the gateway charged to the tenant budget of the request, with `judge.billing = "tenant"`; operator-billed judge tokens are not counted here). All three values are primed at 0 when `[limits]` is set. Requests admitted under fail-open are not counted here (see "Gateway limits: fail-open and Redis requirements"). Requests with no budget (outcome `no_budget`) are not counted here either. So this counter is not the total token use. See the `chat completion metered` log line. |
| `gateway_cache_tokens_total` | counter | `route`, `kind` | Cached input tokens that an upstream reported. `route` is `chat_completions`, `responses` or `messages`. `kind` is `read` or `write`. The OpenAI routes report only `read`. The charge guard records it, so it exists only with `[limits]`. A request that the gateway did not send upstream adds nothing. Every series starts at 0. |
| `gateway_limit_unscoped_requests_total` | counter | — | Chat requests whose scope PRN names no organization. Expected 0; non-zero is a scope parse mismatch or an IAM defect. With an org rate or a budget configured, these requests get `500 internal`. The `warn` line `chat request scope names no organization` is rate-limited to one per endpoint per 10 s per replica and carries a `suppressed` count (which can include an earlier incident). It shows the principal and scope of the first request in each window only; use this counter, not the log, for the rate (SMA-729). Alert: `GatewayLimitUnscopedRequests`. |
| `gateway_limit_store_unavailable_total` | counter | `op`, `kind` | Limit-store calls that failed or met an open breaker. `op` ∈ `check` (the request was admitted with NO limit) / `charge` (the tokens were NOT counted). `kind` ∈ `io` (Redis down or unreachable) / `server` (Redis answered with an error: OOM under `noeviction`, `READONLY`, a script error) / `decode` (a reply of the wrong shape). |
| `gateway_limit_charges_dropped_total` | counter | `reason` | Charges that were not sent. `reason` ∈ `no_runtime` (a guard dropped outside the async runtime) / `shutdown` (still running after the 5 s shutdown drain) / `period_expired` (more than one day after its budget period ended). |
| `gateway_redis_breaker_state` | gauge | `role` | A Redis circuit breaker: 0 closed, 1 half-open, 2 open. `role` ∈ `limits` (only with `backend = "redis"`) / `decision_log` (the decision log is on) / `agent_call_log` (the call log is on, SMA-1044) / `tool_history` (the tool history uses Redis, SMA-753). Per replica: aggregate `max by (job, role)`, never `sum`. |
| `gateway_redis_breaker_transitions_total` | counter | `role`, `to` | One per transition of that breaker; `to` ∈ `closed` / `half_open` / `open`. Catches a flapping breaker that the gauge misses between scrapes. |
| `gateway_tool_interception_records_dropped_total` | counter | `reason` | Upstream SSE records the tool-call interceptor did not forward; `reason` ∈ `malformed` / `oversized` / `after_done` / `late_fragment`. A conforming upstream keeps this at 0. |
| `gateway_tool_interception_decisions_total` | counter | `decision`, `basis` | One per decided tool call; `decision` ∈ `allow` / `block`, `basis` ∈ `decider` / `on_failure`. |
| `gateway_tool_interception_on_failure_total` | counter | `code` | Failures that took the `on_failure` path; `code` ∈ `hold_limit` / `truncated` / `decider_error` / `malformed`. |
| `gateway_tool_interception_hold_seconds` | histogram | — | Seconds from a hold's first tool-call frame to its completion. |
| `gateway_tool_policy_findings_total` | counter | `side`, `kind`, `detector`, `severity` | SMA-755, SMA-753, SMA-855. Findings that the tool policy saw. `side` is `request` or `response`. On `request`: `name_collision` counts one per colliding tool name, `mixed_sessions` one per request, and `forged_history` one per forged tool result. On `response`: one per finding of a decided call. The three labels `kind`, `detector` and `severity` come from one closed table of 16 valid triples: `(name_collision, kernel, high)`, `(unparsed_arguments, kernel, info)`, `(unparsed_arguments, kernel, medium)`, `(mixed_sessions, kernel, medium)`, `(forged_history, kernel, high)`, `(history_truncated, kernel, low)`, `(undeclared_tool, undeclared_tool, medium)`, `(invalid_args, invalid_args, low)`, `(unseen_host, unseen_host, medium)`, `(secret_in_args, secret_in_args, high)`, `(injection_markers, injection_markers, medium)`, `(injection_markers, injection_markers, high)`, and `(detector_error, D, high)` for D in `kernel`, `built_in`, `webhook`, `judge`. A finding that is not in the table counts as `kind="other"`, `detector="other"`, with its own severity. A webhook has the one `detector` value `webhook`. The label values come from `FindingLabels`. With no webhook kind in the config, the table above is the complete set. For each kind that a configured webhook declares, `FindingLabels` adds `(<kind>, webhook, S)` on the response side, for all four severities. It also adds the three `(detector_error, webhook, S)` severities that the table lacks. A webhook finding of a kind that no webhook declares counts as `kind="other"`, `detector="other"`. No label holds a host, a rule id, a pointer, a webhook name or any content. Primed at 0 with `[tool_policy] enabled = true`: 20 triples on each side. On the response side, with webhook kinds, there are 4 more triples for each declared kind and 3 more `detector_error` triples. The number of series depends on the config: with no webhook kind it is 40, and with N declared kinds it is 40 + 4N + 3. With a judge table (SMA-857), `FindingLabels` also adds four response-side triples: `(judge_block, judge, high)` and `(detector_error, judge, S)` for S in `info`, `low` and `medium`. These are primed at 0 too, so the response side gets 4 more series. |
| `gateway_tool_policy_detector_seconds` | histogram | `side`, `stage` | SMA-855. Seconds that one detector stage takes. `side` is `request` or `response`. `stage` is `built_in`, `webhook` (one sample for each webhook that ran) or `judge`. A webhook or judge that the deadline stops still gives one sample, with a time of about the deadline. A judge that never starts has no sample. |
| `gateway_tool_policy_webhook_failures_total` | counter | `provider`, `reason` | SMA-856. Tool calls whose webhook provider failed. `provider` is the configured provider name (at most 8, set by the operator). It is `unknown` for `unknown_provider`. `reason` is one of 16 fixed words: `request_too_large`, `overloaded`, `transport`, `timeout`, `deadline`, `status`, `response_too_large`, `signature`, `malformed`, `panic`, `error`, `shape`, `check`, `unknown_provider`, `not_permitted`, `retired`. One count for each failed call. A backstop cut of the pipeline counts `deadline` for every call of that provider. So a call that the provider already counted can count twice. No label holds tenant content. |
| `gateway_tool_policy_judge_calls_total` | counter | `outcome` | SMA-857. The judge outcomes of the selected tool calls, labelled by `outcome`. A failure is counted although no request went to a judge model. `outcome` is one of 15 fixed words: `block`, `allow`, `cache_block`, `cache_allow`, `timeout`, `deadline`, `transport`, `overloaded`, `status`, `shape`, `refused`, `no_text`, `not_configured`, `too_large`, `panicked`. The first four are verdicts: `cache_*` is a verdict from the judge cache. The other eleven are failures, and each gives a `detector_error` finding for the call. One count for each selected call. A call that the pipeline does not send to the judge is not counted. Primed at 0 for all 15 values when the detectors are on and a judge is configured. With the detectors on and no judge table, only `not_configured` is primed, because only an IAM opt-in with no judge can move it. `GatewayJudgeFailing` reads it. See `RUNBOOK-tool-policies.md` section 12. |
| `gateway_tool_policy_judge_tokens_total` | counter | `billing` | SMA-857. Judge model tokens. `billing` ∈ `tenant` / `operator`. A `tenant` token is also in `gateway_tokens_charged_total{source="judge"}` when the request has a budget. A cache hit and a failed call count no tokens, so this counter can be lower than the bill of the provider. Primed at 0 for both values when the detectors are on and a judge is configured. |
| `gateway_agent_screen_judge_budget_skips_total` | counter | — | SMA-793. Judges that the agent screen route (`POST /v1/agent-tool-calls/screen`) skipped because the org token budget refused them. The screen still answers 200 with a judge `detector_error` finding (version `budget`), so the skip is not in `gateway_limit_refusals_total`. The skipped judge is not in `gateway_tool_policy_judge_calls_total`. Primed at 0 when `[limits]` is set. |
| `gateway_model_credential_tests_total` | counter | `provider`, `outcome` | Tests of a stored vendor key (`POST /v1/model-credentials/test`) that gave an outcome. `provider` ∈ `anthropic` / `openai` / `openai_compatible`. `outcome` ∈ `accepted` / `answered` / `rejected` / `restricted` / `rate_limited` / `unverified` / `vendor_error` / `unreachable` / `address_refused` / `provider_off` / `key_unreadable`. A refused request adds nothing. Primed at 0 for all 33 pairs. See `RUNBOOK-model-credentials.md` section 11. |
| `gateway_tool_history_store_errors_total` | counter | `op`, `kind` | SMA-753. Tool-history store calls that failed. `op` ∈ `lookup` / `write` / `reserve` / `settle` / `append`; `kind` ∈ `io` / `server` / `decode` / `deadline` (the call ran past the one store budget of the request, `[tool_history] deadline`, or the budget was spent before the call started; then the gateway makes no store call). After the first error in a request the gateway skips the other `lookup`, `write` and `reserve` calls of that request; `settle` and `append` still run. A rise means the history misses events. A store error does not fail the request: the request continues. PR 1 evaluates no temporal history conditions; the history findings (`mixed_sessions`, `forged_history`) and `context.session` do reach Cedar, so a missed lookup can change what a policy on those inputs sees. Primed at 0 for all twenty pairs. |
| `gateway_tool_history_ids_capped_total` | counter | `list` | SMA-753. Ids that a request sent past the cap of 128 in one list. `list` ∈ `calls` / `results` / `refs`. A rise means a client sends more than 128 ids in one turn. The gateway links the session from the first 128 only. Primed at 0 for all three values. |
| `gateway_tool_history_events_trimmed_total` | counter | `reason` | SMA-753. History events that a write removed. `reason` ∈ `retention` (older than 25 hours) / `cap` (past 10,000 events for one tool in one history). A rise of `cap` means a flood of one tool. Primed at 0 for both values. |
| `gateway_tool_history_events_missing_total` | counter | — | SMA-753, SMA-867. History event copies that a write could not find. It counts an append under a reserved id that finds no old member in a set, once for each set. It also counts a settle whose event has no `e:` key, once for each event. Every history key has a TTL, so this comes from an expiry race, from a cap trim between a reserve and its append, or from an evicting `maxmemory-policy`, which can remove any history key. Before you diagnose eviction, look at `gateway_tool_history_events_trimmed_total{reason="cap"}`. A steady rise with no cap trims means eviction: set `maxmemory-policy noeviction` on the history Redis. Primed at 0. |
| `gateway_tool_history_slots_missing_total` | counter | `part`, `reason` | SMA-753. History slots that had no value in a decision, once for each call and slot. `part` ∈ `floor` / `tenant`. `reason` ∈ `disabled` (no `[tool_history]` table) / `store` (a reserve error, a deadline or a budget skip) / `no_session` (the session lookup failed) / `truncated` (a set over a read limit or trimmed inside the window) / `unknown` (an event value that the rule cannot read) / `retention` (a window longer than the retention) / `no_key` (no history key for a string, bool or decimal literal) / `catalog` (`any_catalog_tool` with no known catalog). A missing slot fails closed: a forbid that reads it denies. With `store` or `no_session`, a tenant part that has a history condition is unavailable for that hold, and its `on_unavailable` decides. Its slots then count with `part="tenant"`. Primed at 0 for all 16 pairs. |
| `gateway_decision_log_recorded_total` | counter | — | SMA-755. Decision records that the decision log accepted from the recorder. It counts before the queue. Events that the writer dropped do not reach Redis, so `recorded` minus `written` minus `dropped{reason=~"queue_full\|closed\|redis_unavailable\|write_error\|breaker_open\|backlog_full\|shutdown"}` is an estimate of the events that are still in the writer queue. It is not an exact queue length: a `write_error` batch, or a `shutdown` batch that was in flight, can be in Redis (see `GatewayDecisionLogDrops`). Do not subtract `publish_rejected` or `redis_deleted`: the relay counts those after the write, and they are already in `written`. Primed at 0 with `[decision_log] enabled = true`. |
| `gateway_decision_log_written_total` | counter | — | SMA-755. Events that the writer put into the Redis stream (`<key_prefix>:decisions`). |
| `gateway_decision_log_dropped_total` | counter | `reason` | SMA-755. Events that the gateway dropped. `reason` ∈ `queue_full` (the writer queue was full) / `closed` (the queue was closed after shutdown) / `redis_unavailable` (no Redis connection yet) / `write_error` (the write failed) / `breaker_open` (the decision-log Redis breaker was open) / `backlog_full` (the stream held `stream_max_len` entries) / `publish_rejected` / `redis_deleted` (relay reasons) / `shutdown` (still queued when the shutdown budget ended). Primed at 0 for all nine values. |
| `gateway_decision_log_task_restarts_total` | counter | `task` | SMA-755. Panics that a decision-log task caught before it went on. `task` ∈ `writer` / `relay`. A value above 0 is a defect. Primed at 0 for both values. |
| `gateway_decision_log_published_total` | counter | — | SMA-755. Events that the relay published to the JetStream stream `GATEWAY_DECISIONS` and that got a PubAck. At rest, `written` and `published` rise together. Primed at 0. |
| `gateway_decision_log_redis_resets_total` | counter | — | SMA-755, SMA-821. Losses of Redis decision stream entries that the relays detected. A loss is a lost stream, a lost consumer group, or a return of Redis to an older state. It counts one per incident over all relays. The count happens at the next KV step, so it can be up to one sample period (15 s) late. See `GatewayDecisionLogRedisReset`. Primed at 0. |
| `gateway_decision_log_lost_estimate_total` | counter | — | SMA-755, SMA-821. An estimate of the events in those losses. It is the last stored sample. For a reset it is the newer of the KV sample and the sample of the relay. It is not a bound: it can be too low or too high. Use `sum()` over the instances. Primed at 0. |
| `gateway_decision_log_publish_seconds` | histogram | — | SMA-755. Seconds from the publish of one event to its JetStream PubAck. |
| `gateway_decision_log_backlog` | gauge | — | SMA-755. `XLEN` of the Redis decision stream, sampled every 15 s by each relay. It is not set until the first sample. |
| `gateway_agent_call_log_recorded_total` | counter | — | SMA-1044. Agent call records that the call log accepted from the recorder. It counts before the queue. The eight `gateway_agent_call_log_*` families exist only with `[agents.call_log] enabled = true`. The counters are primed at 0. |
| `gateway_agent_call_log_written_total` | counter | — | SMA-1044. Records that the writer put into the Redis stream (`<key_prefix>:agent_calls`). |
| `gateway_agent_call_log_dropped_total` | counter | `reason` | SMA-1044. Records that the gateway dropped. `reason` has the nine values of `gateway_decision_log_dropped_total`. Primed at 0 for all nine. See `GatewayAgentCallLogDrops`. |
| `gateway_agent_call_log_task_restarts_total` | counter | `task` | SMA-1044. Panics that a task of the call log caught before it went on. `task` ∈ `writer` / `relay`. A value above 0 is a defect. |
| `gateway_agent_call_log_published_total` | counter | — | SMA-1044. Records that the relay published to the JetStream stream `GATEWAY_AGENT_CALLS` and that got a PubAck. |
| `gateway_agent_call_log_redis_resets_total` | counter | — | SMA-1044. Full losses of the Redis data of the call log that a relay detected (the consumer group was gone). It does not count the lost records. A return of Redis to an older state is not counted. No alert reads it. |
| `gateway_agent_call_log_publish_seconds` | histogram | — | SMA-1044. Seconds from the publish of one record to its JetStream PubAck. |
| `gateway_agent_call_log_backlog` | gauge | — | SMA-1044. `XLEN` of the Redis stream of the records, sampled every 15 s by each relay. It is not set until the first sample. |
| `gateway_mcp_messages_total` | counter | `era`, `direction`, `class`, `outcome` | SMA-756, SMA-934. MCP messages that the gateway classified. `era` ∈ `legacy` / `modern`. `direction` ∈ `to_server` / `to_client`. `class` is a row of the spec table 5.4.2 (`initialize`, `initialize_result`, `initialized`, `ping`, `cancelled`, `progress`, `tools_list`, `tools_call`, `tools_list_changed`, `client_refused`, `server_request_refused`, `other_notification`, `response`), a modern class (`discover`, `modern_refused`, `server_request_on_modern_stream`) or `malformed`. `outcome` ∈ `forwarded` / `dropped` / `answered` / `refused` / `rewritten` / `accepted` / `upstream_unavailable` / `legacy_upstream`. `legacy_upstream` counts the legacy answer to a modern request. It is not `upstream_unavailable`, so the alert does not count it. `upstream_unavailable` (with `to_client` and `tools_call`) counts a `tools/call` that the gateway answered with `mcp-upstream-unavailable`, as an HTTP 502 or as a JSON-RPC error. No label holds a server label, a tool, an org or a principal. Primed at 0 for every combination with `[mcp] enabled = true`. `GatewayMcpUpstreamUnavailableHigh` reads it. |
| `gateway_mcp_upstream_duration_seconds` | histogram | `outcome` | SMA-756. Seconds from the start of one MCP upstream request to its response headers, or to its failure. The body read is not in it. `outcome` ∈ `ok` (the server answered a status that the gateway handles, 404 and 429 included) / `address` / `redirect` / `status` (401, 403, 5xx and other statuses that map to an error) / `connect` / `timeout`. A cap applies only to the body read, which is after the sample, so no sample has a `cap` outcome. A request that the gateway cancels before the response headers (the client went away) records no sample. Not primed: a histogram has no zero sample. |
| `gateway_mcp_upstream_refusals_total` | counter | `reason` | SMA-756. MCP upstream requests that the gateway refused or did not forward. `reason` ∈ `address` / `redirect` / `cap` / `status`. A connect failure and a time limit count only in the duration histogram. Primed at 0 for all four values. `GatewayMcpAddressRefusals` reads `address`. |
| `gateway_mcp_tools_hidden_total` | counter | `mode`, `reason` | SMA-756. MCP tools that the gateway removed from a `tools/list` page. `mode` ∈ `off` / `log_only` / `enforce` (the tenant mode). `reason` ∈ `policy` / `invalid_name`. Primed at 0 for the six pairs. |
| `gateway_mcp_streams_open` | gauge | — | SMA-756. The MCP streams that are open now, over every org and principal. Primed at 0. |
| `gateway_agent_route_loads_total` | counter | `result` | SMA-1063. Loads of the external agent routes of one org from the agent host. `result` ∈ `ok` / `unavailable` (no connection, a refusal, a failure, or no credential file) / `unresolved` (the name in `agents.host.grpc_addr` does not resolve) / `unsupported` (the agent host is older than the gateway) / `decode` / `timeout`. No label holds an org or an agent. Primed at 0 for all six values with `[agents] enabled = true`. |
| `gateway_agent_route_pulls_total` | counter | `result` | SMA-1175. Reads of the change feed of the agent host (`ListAgentRouteChanges`): one each 30 s, and some on request. A read of many pages counts one time. `result` ∈ `ok` / `reset` (the change numbers of the agent host do not fit the numbers of the gateway, for example after a restore of its database; the first read after a start is `ok`; a reset that a load found has only the log line `a load of agent routes gave a head number below the cursor of the gateway`) / `stale` (a load moved the cursor during the call, so the gateway dropped the answer and asked again at once; this is no fault) / `unavailable` / `unresolved` / `unsupported` (the agent host is older than the gateway) / `decode` / `timeout`. The log line `the changes of the agent routes could not be read` holds the cause, but not for `unresolved`: that has the line `the name in agents.host.grpc_addr does not resolve`. Primed at 0 for all eight values with `[agents] enabled = true`. |
| `gateway_agent_route_events_total` | counter | `result` | SMA-1175. Route change events (`agents.route.changed`) that the gateway read. `result` ∈ `applied` (an org in the cache must be loaded again) / `ignored` (the cache needs nothing: it does not hold the org, it holds the change already, the change numbers do not fit, or the agent host has no change feed) / `invalid` (not a route change event; the gateway reads the change feed). The subscription exists only with an `[iam_events.nats]` table and `[agents] enabled = true`, and the three series are primed at 0 then. No event is lost for good: the read of the change feed each 30 s finds each change. |
| `gateway_agent_routes_verified_age_seconds` | gauge | — | SMA-1175. The age in seconds of the last complete read of the change feed, set after each read. A good read keeps each unchanged entry usable, and a good load of the routes of one organization keeps its entry usable too. A value above 90 means that the gateway cannot read the change feed. The agent calls of an organization give a 503 when neither the feed nor a good load of its routes kept its entry current for 300 s. Exception: with an agent host that has no change feed (`unsupported`), the age also grows, but the gateway polls each org and the calls work. Before the first good read, the age counts from the start of the gateway. |
| `gateway_agent_routes_behind` | gauge | `kind` | SMA-1175. Orgs in the cache that wait for a reload, set after each read of the change feed. `kind` ∈ `route` (a route changed: the old entry serves for the rest of its 300 s) / `reseal` (only the sealed form of a credential changed, or the credential result of a call: no deadline) / `polled` (entries of an agent host with no change numbers). An org with a route change and a reseal counts in `route` only. So after a reseal run, the gateway has each new blob when 300 s passed after the run, and then `reseal` and `route` are both 0 and `gateway_agent_routes_verified_age_seconds` is below 90 (step 8 of the key rotation in `RUNBOOK-model-credentials.md`). Primed at 0 for all three values. |
| `gateway_agent_routes_oldest_entry_age_seconds` | gauge | — | SMA-1063, SMA-1175. The largest time in seconds since the gateway knew that an entry was current, set after each read of the change feed (30 s). Normally it is below 60. A higher value with a low `gateway_agent_routes_verified_age_seconds` means that one or more changed orgs could not be loaded: look at `gateway_agent_routes_behind{kind="route"}`. From 300 the gateway does not serve the entry, and an agent call for that org gives a 503. The age goes on in a longer outage. An entry that no lookup reads for 3600 s goes away. It is 0 with no entry, also when the agent host is down since the start of the gateway. So look also at the failed loads in `gateway_agent_route_loads_total`. The log line `the agent routes could not be loaded` holds the cause, for example `PermissionDenied` when the role `agent_gateway` is missing. |
| `gateway_agent_runs_total` | counter | `outcome` | SMA-1040. Calls to external agents that ended. The metric also counts the calls that the gateway did not send, with `credential_unavailable` (SMA-1045: the credential of the agent did not open) or `address` (the scheme or the address is not permitted, or the URL has user info). `outcome` has 17 values: `completed`, `agent_error` (the agent ended the run with `RUN_ERROR`), `client_closed`, `address`, `connect`, `timeout`, `redirect`, `credential`, `status`, `not_sse`, `broken`, `stream_limit`, `event_refused`, `idle_limit` (no event of the agent for `sse_idle_timeout_ms`), `route_changed` (the agent was disabled or changed), `registry_unavailable` (the last three: SMA-1043) or `credential_unavailable`. All are at 0 from the start. `client_closed` means that the client went away before the end of the run. A refusal by the authorization, by the route, by the body check or by the stream cap is not in it. The log line `agent run ended` has the label, the caller and the run id. |
| `gateway_agent_run_duration_seconds` | histogram | `outcome` | SMA-1040. Seconds from the start of a call to an external agent to its end, with the event stream. A call with `credential_unavailable` adds a sample of almost 0 s, because the gateway does not send it. The buckets go to 3600 s. |
| `gateway_agent_streams_open` | gauge | — | SMA-1043. Runs of external agents that hold a place in the stream caps now, over every org and principal. A client that does not read holds its place after the end of the run. Primed at 0. |
| `gateway_agent_events_total` | counter | `result` | SMA-1043. Events that the gateway read from external agents. `result` ∈ `passed` / `dropped` (a `RAW` event, a reserved `CUSTOM` event, or an event after the end of the run). A comment is not an event. Primed at 0 for both. |
| `gateway_agent_credential_open_failures_total` | counter | `reason` | SMA-1045. Stored credentials of external agents that the gateway could not open. `reason` ∈ `unknown_key_id` / `aad_mismatch` / `format` / `internal`. One count for each call. No label holds an org or an agent. Primed at 0 for all four values with `[agents] enabled = true`. `GatewayAgentCredentialOpenFailure` reads it. |
| `gateway_agent_probes_total` | counter | `kind`, `result` | SMA-1047, SMA-1052. Probes of external agents that ended. `kind` = `health` has `result` ∈ `reachable` / `not_reachable` / `skipped`. `kind` = `detection` has `result` ∈ `identified` (a rule names a framework) / `unknown` / `incomplete` (the agent gave no final answer, so the stored result stays) / `skipped`. `skipped` is a row that the gateway could not probe, a fault of the gateway, or a defect of the probe. `incomplete` and `skipped` give no report. Primed at 0 for each pair with `[agents] enabled = true`. |
| `gateway_agent_probe_worker_pauses_total` | counter | `reason` | SMA-1047. Starts of a state in which a probe worker makes no claim. Each `kind` of `gateway_agent_probes_total` has its own worker, and each worker counts. `reason` ∈ `not_ready` (the gateway did not resolve each server name that it must refuse yet) / `host_unimplemented` (the agent host is older than the gateway) / `task_ended` (a probe task or the report task ended before the shutdown, which is a defect). Primed at 0 for all three. |
| `gateway_agent_probe_duration_seconds` | histogram | `kind` | SMA-1047, SMA-1052. Seconds of one probe. `kind` ∈ `health` / `detection`. A detection has at most 10 requests, so it can need up to 50 s. The last bucket is 10 s. |
| `gateway_agent_probe_claims_total` | counter | `kind`, `result` | SMA-1047, SMA-1052. Claims of probe work at the agent host. `kind` ∈ `health` / `detection`. `result` ∈ `ok` / `full` (as many rows as the gateway asked for) / `failed`. Primed at 0 for each pair. |
| `gateway_agent_observation_reports_total` | counter | `kind`, `result` | SMA-1047. Observations of external agents for the agent host. `kind` ∈ `health` / `credential` / `framework` (SMA-1052). `result` ∈ `sent` / `failed` (the report call failed, and the entry is gone) / `held_back` (the same credential result went out less than 60 s before) / `dropped` (the report queue had no place, or the report task ended, or the agent host is older than the gateway). No label holds an org or an agent. Primed at 0 for each pair. |
| `gateway_mcp_tool_exports_total` | counter | `outcome` | SMA-756. Tool exports of `GET /mcp/{label}/tools`. `outcome` ∈ `ok` / `unauthorized` / `limit` / `too_many` / `unavailable`. Primed at 0 for all five values. |
| `gateway_usage_records_total` | counter | `kind` | SMA-1122. Usage records that the capture made. `kind` ∈ `model` / `judge`. Primed at 0. The five usage families exist only when usage is on. |
| `gateway_usage_written_total` | counter | `sink` | SMA-1122. Usage records that a backend accepted. `sink` = `store`. Primed at 0. |
| `gateway_usage_dropped_total` | counter | `sink`, `reason` | SMA-1122. Usage records that were lost. `sink` = `store`. `reason` ∈ `queue_full` / `refusal_shed` / `system_shed` / `rejected` / `backend_panic` / `worker_dead` / `shutdown` / `loss_rejected`. Primed at 0 for all eight values. |
| `gateway_usage_queue_depth` | gauge | `sink` | SMA-1122. Usage records that wait in the queue and in the batch of the worker. `sink` = `store`. |
| `gateway_usage_store_up` | gauge | – | SMA-1148. 1 when the migration is done, the last ping was good and the last write of records did not fail. Each replica sets its own value. It exists only when usage is on. |
| `gateway_usage_reads_total` | counter | `method`, `result` | SMA-1158. Usage reads of `UsageService`. `method` is the RPC name. `result` ∈ `ok` (a record that is not there too) / `denied` / `invalid` / `limited` (a bound of the authentications, of one principal or of the replica, or no place at the database within 2 s) / `iam_unavailable` (also when the IAM calls of one read take more than 4 s together) / `store_unavailable` / `too_slow` / `error` / `cancelled` (the call ended with no answer: the client gave up, or the time limit of the server ended it; a read of the database can still go on). Primed at 0 when usage is on. |
| `gateway_usage_read_duration_seconds` | histogram | `method` | SMA-1158. Time of one usage read in seconds, also of a `cancelled` one. |
| `gateway_usage_abandoned_reads_total` | counter | `method`, `result` | SMA-1158. Reads of the database that ended after their call was gone. `result` ∈ `ok` / `invalid` / `store_unavailable` / `too_slow` / `error`. The call counts as `cancelled` in `gateway_usage_reads_total`, so do not add the two counters. Primed at 0 when usage is on. |
| `gateway_grpc_tls_certificate_expiry_timestamp_seconds` | gauge | — | SMA-1158. The `notAfter` of the certificate that new connections of the usage listener get, in Unix seconds. Only exists when `[grpc_tls]` is set. **Per-replica**. |
| `gateway_grpc_tls_reload_failures_total` | counter | — | SMA-1158. Reload attempts that kept the old certificate. The gateway reads the two files every 60 s. Only exists when `[grpc_tls]` is set. |
| `gateway_grpc_tls_handshake_failures_total` | counter | `reason` | SMA-1158. TLS handshakes on the usage listener that did not complete. `reason` ∈ `failed` / `timeout` / `evicted`. Only exists when `[grpc_tls]` is set. |
| `gateway_usage_retention_blocked_total` | counter | – | SMA-1148. Maintenance ticks that deleted nothing, because the clock of the gateway and the clock of the usage database differ by more than 1 hour. Primed at 0. It exists only when usage is on. The alert `GatewayUsageRetentionBlocked` reads it. See [`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md). |
| `gateway_decision_log_generation_check_errors_total` | counter | `kind` | SMA-821. Failed Redis reset checks of the relay against the NATS KV bucket `GATEWAY_DECISIONS_GEN`. `kind` ∈ `timeout` / `permission` / `no_bucket` / `redis` / `foreign_writer` / `other`. Primed at 0 for all six values. See `GatewayDecisionLogGenerationCheckFailing`. |
| `gateway_decision_log_last_reset_timestamp_seconds` | gauge | — | SMA-821. Unix time in seconds of the last Redis reset that a relay of this pod detected. It is not primed: it does not exist until the pod detects a reset. It is per instance. Use `max()` over the instances. |

**The usage capture (SMA-1122).** The gateway can make one usage record for each model request.
The capture is off by default. `[usage] enabled = true` needs a Postgres store (SMA-1148), see
[`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md). The five `gateway_usage_*` families do not
exist while the capture is off.

A record waits in a bounded queue. A request never waits for the queue, and a full queue never
fails a request. `gateway_usage_dropped_total` counts each lost record with its `reason`:

- `queue_full`: the queue was full.
- `refusal_shed`: a record of a refused request arrived when the queue was at least half full.
- `system_shed`: a record of a judge call arrived when the queue was at least half full.
- `rejected`: the backend refused the data of this record.
- `backend_panic`: the backend code panicked while it wrote the batch of this record. The capture
  goes on with the next batch. The error `the usage backend panicked` appears at most one time in
  each minute. This is a defect of the gateway: report it.
- `worker_dead`: the task that writes the records ended while the gateway ran. No record is written
  until a restart. This is a defect of the gateway: restart it and report it.
- `shutdown`: the record arrived after the queue closed, or the worker did not write it in the
  5 s drain budget.
- `loss_rejected`: the database rejected a batch of loss numbers for `usage_loss`, and the gateway
  dropped that batch. These records are already in the metric with their first reason. Do not add
  this reason to the other reasons.

The warning `usage records were dropped` appears at most one time in each minute. The queue is in
memory only. If the process stops hard, the records in the queue are lost and no counter shows them.

**The `chat completion metered` log line** (`info` when tokens > 0, `debug` otherwise) is the
per-org spend record: fields `org`, `tokens`, `source`, `outcome` (`charged` / `store_unavailable`
/ `no_budget` / `zero`), `request_id`, `correlation_id`. No metric label carries an org id
(unbounded); use this line for per-org use, and its `outcome="store_unavailable"` lines for the
spend that fail-open did not charge.

---

## 3. Run the local stack

The local stack (Prometheus + Grafana only — **no service containers**; both services run
natively via `cargo run`) lives under `ops/observability/`. It is dev-only, not for production
use.

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"

# 1. Start the two services (each exposes /metrics on its main HTTP listener by default):
cargo run -p paigasus-iam       # http://0.0.0.0:8080/metrics
cargo run -p paigasus-gateway   # http://0.0.0.0:8088/metrics

# 2. Start Prometheus + Grafana:
cd ops/observability
docker compose up

# 3. Open:
#    Prometheus — http://localhost:9090  (scrapes both services via host.docker.internal)
#    Grafana    — http://localhost:3000  (anonymous admin login; provisioned dashboards
#                 under Dashboards, no manual datasource/import step needed)

# 4. Stop:
docker compose down       # add -v to also drop Prometheus's TSDB volume
```

Prometheus scrapes `host.docker.internal:8080` (job `iam`) and `host.docker.internal:8088` (job
`gateway`) every 15s (`ops/observability/prometheus/prometheus.yml`), and loads every
`prometheus/rules/*.rules.yml` file. The compose file adds `extra_hosts:
["host.docker.internal:host-gateway"]` on the Prometheus service so `host.docker.internal`
resolves on native Linux Docker as well as Docker Desktop (macOS/Windows resolve it natively).
Prometheus and Grafana images are pinned to explicit tags (`prom/prometheus:v3.13.1`,
`grafana/grafana:13.0.3`) — never `:latest`.

### Dashboard tour

Two dashboards are provisioned automatically (`grafana/dashboards/{iam,gateway}.json`, wired via
`grafana/provisioning/`):

**Paigasus IAM** (`iam.json`) — one row per concern:
- HTTP request rate + p95 latency (RED, HTTP).
- gRPC request rate + non-OK ratio (RED, gRPC — gRPC failures don't show up as HTTP 5xx, so this
  panel is the only place to see them at a glance).
- Authz decisions (allow vs. deny rate) + cache hit ratio.
- Redis circuit breaker state (SMA-476, stat panel, `max by (job, role)` — **never** `sum` across
  replicas, every replica reports its own state; `job` is kept so prod and canary don't collapse
  into one series): 0=closed, 1=half-open, 2=open, per `role`. See §4 "Authz availability posture"
  and the three breaker alerts.
- Audit write rate (by `outcome`).
- Denial-audit drop rate — **should be flat 0**; any nonzero value is worth investigating (§4).
- Outbox row: drained rate, published rate, publish-failure rate, parked events (15m window,
  stat panel), oldest-unpublished age (stat panel — the key backlog SLO), relay tick rate,
  dead-letter backlog (stat panel, `max by (job)` — never read this as `sum`, see §2.2), rows
  deleted by the retention sweep (rate, by `reason`).
- JIT provisioning failures (SMA-706): refused just-in-time provisioning requests per second, by
  `defect`. A flat zero is the healthy state. See `IamJitProvisioningFailures` in §4.

**Paigasus Gateway** (`gateway.json`):
- HTTP request rate + p95 latency (RED, HTTP).
- Inflight requests (stat).
- IAM-call rate + p95 latency (the introspect/authorize dependency).
- Upstream (OpenAI) request rate + p95 latency — remember the TTFB caveat (§2.3) when reading
  this for streamed traffic.

---

## 4. Alerts → runbook entries

Alert rules live in `ops/observability/prometheus/rules/*.rules.yml` — one file per service plus
`targets.rules.yml` for cross-service scrape-target health — and each is unit tested against
synthetic series via `promtool test rules` using the paired `rules/tests/*.test.yml` as part of
CI. The alerts of the agent host (`AgentHost*`) have their entries in
[`RUNBOOK-agent-host.md`](./RUNBOOK-agent-host.md) section 4. Thresholds
below are **starting points** — tune `for:` durations and numeric thresholds per environment
(traffic volume, SLOs) once real data is available.

| alert | expr | severity |
|---|---|---|
| `IamDenialAuditDrops` | `rate(iam_denial_audits_dropped_total[5m]) > 0` | warning |
| `IamOutboxBacklogAgeHigh` | `iam_outbox_oldest_unpublished_age_seconds > 300` | warning |
| `IamOutboxEventsParked` | `increase(iam_outbox_relay_parked_total[15m]) > 0` | warning |
| `IamOutboxPublishFailures` | `increase(iam_outbox_relay_publish_failures_total[2m]) > 0` for 2m | warning |
| `IamOutboxRelayStalled` | `rate(iam_outbox_relay_ticks_total[10m]) == 0` | critical |
| `IamOutboxNotificationsAbsent` | `(sum by (job, instance) (increase(iam_outbox_listener_notifications_total[30m])) == 0) and (sum by (job, instance) (increase(iam_outbox_relay_drained_total[30m])) > 0) and on (job) (sum by (job) (increase(iam_outbox_notifying_enqueues_total[30m])) > 0)` for 15m | warning |
| `IamPolicySnapshotReloadsStalled` | `(sum by (job, instance) (increase(iam_authz_policy_snapshot_reloads_total{outcome="installed"}[10m])) or (up{job="iam"} == 1) * 0) == 0` for 5m | critical |
| `IamAuditPartitionMaintenanceStalled` | `sum without (result) (increase(iam_audit_partition_maintenance_ticks_total[2d])) == 0` for 1h | warning |
| `IamOutboxRetentionStalled` | `(sum by (job, instance) (increase(iam_outbox_retention_ticks_total[6h])) or (up{job="iam"} == 1) * 0) == 0` for 2h | warning |
| `IamOutboxRetentionErroring` | `increase(iam_outbox_retention_ticks_total{result="error"}[6h]) > 0` for 2h | warning |
| `IamOutboxDeadLetterBacklog` | `max by (job) (iam_outbox_parked_rows) > 0` for 1h | warning |
| `IamHighErrorRate` | `sum(rate(iam_http_requests_total{status_class="5xx"}[5m])) / sum(rate(iam_http_requests_total[5m])) > 0.05` for 10m | critical |
| `IamGrpcHighErrorRate` | `sum(rate(iam_grpc_requests_total{grpc_status!="ok"}[5m])) / sum(rate(iam_grpc_requests_total[5m])) > 0.05` for 10m | critical |
| `IamGrpcHealthNotServing` | `max by (job) (max_over_time(iam_grpc_health_serving[2m])) == 0` for 2m | critical |
| `IamGrpcCertificateReloadFailing` | `sum by (job, instance) (increase(iam_grpc_tls_reload_failures_total[3m])) > 0` for 15m | warning |
| `IamGrpcCertificateExpiringSoon` | `min by (job, instance) (iam_grpc_tls_certificate_expiry_timestamp_seconds) - time() < 86400` for 5m | warning |
| `IamAuthzRedisCacheBypassed` | `sum(rate(iam_authz_decisions_total{cache="bypass"}[5m])) > 0` for 10m | critical |
| `IamRedisBreakerOpen` | `max by (job, role) (iam_redis_breaker_state{role!="jwks"}) != 0` for 2m | warning |
| `IamJwksRedisBreakerOpen` | `max by (job, role) (iam_redis_breaker_state{role="jwks"}) != 0` for 1m | critical |
| `IamRedisBreakerFlapping` | `max by (job, role) (increase(iam_redis_breaker_transitions_total{to="open"}[10m])) > 5` | warning |
| `IamAuthzGenerationRewound` | `sum by (counter, outcome) (increase(iam_authz_generation_rewinds_total[15m])) > 0` for 5m | warning |
| `IamJitProvisioningFailures` | `sum by (job, defect) (increase(iam_jit_provisioning_failures_total[15m])) > 0` | warning |
| `GatewayHighErrorRate` | `sum(rate(gateway_http_requests_total{status_class="5xx"}[5m])) / sum(rate(gateway_http_requests_total[5m])) > 0.05` for 10m | critical |
| `GatewayIamDependencyUnavailable` | `rate(gateway_iam_calls_total{result="unavailable"}[5m]) > 0` for 5m | critical |
| `GatewayUpstreamErrors` | `sum(rate(gateway_upstream_requests_total{status_class="5xx"}[5m])) / sum(rate(gateway_upstream_requests_total[5m])) > 0.05` for 10m | warning |
| `GatewayLimitsRedisBreakerOpen` | `max by (job, role) (gateway_redis_breaker_state{role="limits"}) != 0` for 2m | warning |
| `GatewayLimitStoreUnavailable` | `sum by (job, op, kind) (increase(gateway_limit_store_unavailable_total[10m])) > 0` | warning |
| `GatewayLimitUnscopedRequests` | `sum by (job) (increase(gateway_limit_unscoped_requests_total[10m])) > 0` | warning |
| `GatewayDecisionLogDrops` | `sum(increase(gateway_decision_log_dropped_total{reason!="shutdown"}[15m])) > 0` | warning |
| `GatewayDecisionLogRedisReset` | `sum(increase(gateway_decision_log_redis_resets_total[15m])) > 0 or max(gateway_decision_log_last_reset_timestamp_seconds) > time() - 900` | warning |
| `GatewayDecisionLogGenerationCheckFailing` | `sum(increase(gateway_decision_log_generation_check_errors_total[15m])) > 0` for 15m | warning |
| `GatewayDecisionLogRelayStalled` | `(max(gateway_decision_log_backlog) > 0 and sum(increase(gateway_decision_log_published_total[5m])) == 0) or max(gateway_decision_log_backlog) > 50000` for 5m | warning |
| `GatewayDecisionLogRedisBreakerOpen` | `max by (job, role) (gateway_redis_breaker_state{role="decision_log"}) != 0` for 2m | warning |
| `GatewayAgentCallLogDrops` | `sum(increase(gateway_agent_call_log_dropped_total{reason!="shutdown"}[15m])) > 0` | warning |
| `GatewayAgentCallLogRelayStalled` | `(max by (job) (gateway_agent_call_log_backlog) > 0 and on (job) sum by (job) (increase(gateway_agent_call_log_published_total[5m])) == 0) or max by (job) (gateway_agent_call_log_backlog) > 50000` for 5m | warning |
| `GatewayAgentCallLogRedisBreakerOpen` | `max by (job, role) (gateway_redis_breaker_state{role="agent_call_log"}) != 0` for 2m | warning |
| `GatewayAgentCallLogTaskRestarts` | `sum(increase(gateway_agent_call_log_task_restarts_total[15m])) > 0` | warning |
| `GatewayToolInterceptionMalformedRecords` | `sum(increase(gateway_tool_interception_records_dropped_total{reason="malformed"}[15m])) > 0` | warning |
| `GatewayDecisionLogTaskRestarts` | `sum(increase(gateway_decision_log_task_restarts_total[15m])) > 0` | warning |
| `GatewayJudgeFailing` | `sum(rate(gateway_tool_policy_judge_calls_total{outcome=~"timeout\|deadline\|transport\|overloaded\|status\|shape\|refused\|no_text\|not_configured\|too_large\|panicked"}[5m])) / sum(rate(gateway_tool_policy_judge_calls_total[5m])) > 0.2` for 10m | warning |
| `GatewayMcpAddressRefusals` | `sum(increase(gateway_mcp_upstream_refusals_total{reason="address"}[10m])) > 5` for 5m | warning |
| `GatewayMcpUpstreamUnavailableHigh` | `sum(rate(gateway_mcp_messages_total{direction="to_client",class="tools_call",outcome="upstream_unavailable"}[5m])) / sum(rate(gateway_mcp_messages_total{direction="to_server",class="tools_call"}[5m])) > 0.05` for 10m | warning |
| `GatewayAgentCredentialOpenFailure` | `sum by (job, reason) (increase(gateway_agent_credential_open_failures_total[10m])) > 0` | warning |
| `GatewayUsageStoreDrops` | `sum by (job, reason) (increase(gateway_usage_dropped_total{sink="store",reason!="shutdown"}[15m])) > 0` | warning |
| `GatewayUsageStoreDown` | `min by (job) (gateway_usage_store_up) == 0` for 5m | warning |
| `GatewayUsageRetentionBlocked` | `sum by (job) (increase(gateway_usage_retention_blocked_total[150m])) > 0` for 3h | warning |
| `GatewayUsageReadsFailing` | in 30m at least 5 usage reads of the gateway, or of one of its replicas, have the result `store_unavailable`, `too_slow`, `error` or `cancelled`, and they are more than 20 % of these and the `ok` reads, for 2m | warning |
| `GatewayUsageReadsIamUnavailable` | in 30m at least 5 usage reads of the gateway, or of one of its replicas, have the result `iam_unavailable`, and they are more than 20 % of these and the `ok` and failed reads, for 2m | warning |
| `GatewayGrpcCertificateReloadFailing` | `sum by (job, instance) (increase(gateway_grpc_tls_reload_failures_total[3m])) > 0` for 15m | warning |
| `GatewayGrpcCertificateExpiringSoon` | `min by (job, instance) (gateway_grpc_tls_certificate_expiry_timestamp_seconds) - time() < 86400` for 5m | warning |
| `TargetDown` | `up == 0` for 2m | critical |

### `IamDenialAuditDrops` — denial-audit rows being dropped

**Meaning.** The denial-audit path is a **bounded, non-blocking, in-process buffer**
(`DenialAuditBuffer`) sitting between `CedarAuthorizer.is_authorized` and the `audit_log` table.
`is_authorized` only ever does a non-blocking enqueue onto this buffer — it never awaits a
Postgres insert, so a denial flood can never stall authorization decisions. When the buffer is
full, a new denial **evicts the oldest queued denial** (drop-oldest) and bumps
`iam_denial_audits_dropped_total`.

**Durability tier (read this before treating a drop as data loss):** mutation audit rows
(`outcome="committed"`) are **exactly-once** — written in the same Postgres transaction as the
mutation, rolling back together. Denial audit rows (`outcome="denied"`) are **best-effort** —
under sustained denial volume that outpaces the drain task, some denial audit entries are
observably lost (never silently). This is a deliberate design tradeoff (M5 audit/outbox spec D8):
a denial flood degrades the audit trail gracefully instead of becoming a write-amplification /
DoS vector against the shared connection pool. There is deliberately **no warning log** at the
drop site itself — that would spam during exactly the burst that's already causing drops (this is
the same throttling concern that motivated removing the old 60-second ticker task in favor of
this counter). The counter + this alert are the intended visibility mechanism.

**Likely causes:** a sustained spike in denied requests (a misconfigured/compromised client
hammering a forbidden action, a broad policy change that turned previously-allowed traffic into
denials, or a scanning/DoS attempt), or `audit.denial_buffer_capacity` set too low for normal
peak denial volume.

**Confirm:**
1. Check `iam_denial_audits_enqueued_total` vs. `iam_denial_audits_dropped_total` rate to gauge
   the loss ratio.
2. Check `iam_authz_decisions_total{decision="deny"}` rate and the IAM logs for which principals/
   actions are being denied — is this a legitimate traffic pattern or an attack?
3. Check `iam_audit_records_total{outcome="denied"}` (successful denial audit inserts) against
   the enqueue rate to see how much of the denial trail actually landed.

**Remediation:**
- If this is a **legitimate but larger-than-provisioned** denial workload, raise
  `[audit].denial_buffer_capacity` (default `4096`, in `iam.toml` / `IAM_AUDIT__DENIAL_BUFFER_CAPACITY`)
  to give the drain task more headroom before the ring buffer wraps, and redeploy.
- If this is an **attack/abuse pattern**, the fix is upstream of the buffer (revoke the offending
  credential, tighten a policy, block at the network layer) — enlarging the buffer alone doesn't
  address a sustained adversarial flood, it only raises the bar.
- A drop event does **not** need a service restart or data-repair action — the buffer keeps
  operating normally; only the dropped entries' audit history is unrecoverable (there is no
  redundant copy of a denial that never made it into `audit_log`).

### `IamOutboxBacklogAgeHigh` — outbox events are backing up

**Meaning.** `iam_outbox_oldest_unpublished_age_seconds` has stayed above 300s (5 minutes) for at
least 5 minutes. The outbox relay task polls `event_outbox` on an interval
(`[outbox].poll_interval_secs`, default `5`), locking a batch of unpublished rows with `SELECT …
FOR UPDATE SKIP LOCKED` (safe across multiple IAM replicas — two replicas never grab the same
row) and handing each to `EventPublisher::publish`. A growing oldest-unpublished age means rows
are being enqueued (by mutation use-cases) faster than the relay is successfully publishing them.

**Likely causes:** the `EventPublisher` implementation is failing/erroring on most publishes.
Which implementation is running depends on `[outbox.publisher].backend`: the default `tracing`
(`TracingEventPublisher`) only fails on serialization-adjacent bugs, while the optional
production backend `nats` (`NatsEventPublisher`, SMA-471) fails whenever the broker is
unreachable or rejecting writes — on that backend check `IamOutboxPublishFailures` and
`iam_nats_connected` first, they are both faster signals than backlog age. Other causes: the relay is running but its
`poll_interval_secs`/`batch_size` are too conservative for current write volume; or the relay
task itself is wedged (in which case `IamOutboxRelayStalled`, below, is the more precise signal —
check that alert too).

**Confirm:**
1. `rate(iam_outbox_relay_ticks_total[5m])` — is the relay still ticking? If it's `0`, this is
   really an `IamOutboxRelayStalled` situation (the age gauge is frozen, not actually growing).
2. `rate(iam_outbox_relay_publish_failures_total[5m])` vs.
   `rate(iam_outbox_relay_drained_total[5m])` — what fraction of drained rows are failing to
   publish?
3. `increase(iam_outbox_relay_parked_total[15m])` — are rows being permanently parked (poison),
   which would explain a subset of the backlog never clearing?
4. IAM logs for `EventPublisher::publish` failures / relay tick errors.

**Remediation:**
- If publish failures dominate: fix/restart whatever `EventPublisher` depends on (broker
  connectivity, credentials, etc.).
- If the relay is healthy but under-provisioned for volume: raise `[outbox].batch_size` and/or
  lower `[outbox].poll_interval_secs` (both in `iam.toml` / `IAM_OUTBOX__*`), then redeploy.
- If `[outbox].relay_enabled = false` was set (which only stops the relay task — outbox rows
  still accrue transactionally and safely), re-enable it; IAM emits a startup `warn` when the
  relay is disabled precisely because an undrained backlog is unbounded in that mode.

### `IamOutboxEventsParked` — a poison event was parked

**Meaning.** `iam_outbox_relay_parked_total` increased in the last 15 minutes — at least one
`event_outbox` row was marked `parked = true`. The relay never selects a parked row again (its poll
predicate is `published_at IS NULL AND parked = false`). A row parks in one of two ways:
- **At once, for a permanent failure** (SMA-490). A retry cannot succeed, so the row parks on that
  attempt, usually its first (`attempts = 1`). Its `last_error` starts with `permanent: `.
- **At `[outbox].max_attempts`** (default **`60`**), for a transient failure that did not stop. Its
  `last_error` has no `permanent: ` prefix.

The metric is deliberately a **counter of newly-parked rows**, not a gauge of the current
parked-row count — a gauge summed per-tick would
read `0` on every tick that parks nothing new and hide a slowly-growing parked backlog behind a
flat panel; `iam_outbox_parked_rows` (§2.2, refreshed on every retention tick) is the exact answer
to "how many rows are parked right now" if needed, or a direct SQL count (below).

**Likely causes.** Read `last_error` first. The `permanent: ` prefix and the number of rows tell you
which case you have.
- **One or a few rows with `permanent: `: a bad event.** The relay parks these at once:
  - an event that is larger than the server's `max_payload` or the stream's `max_msg_size`;
  - an event that cannot be serialized;
  - a row with invalid payload JSON, or with a `schema_version` that is out of range.
- **Many rows with `permanent: ` in seconds: a broker size limit, not an outage.** The server's
  `max_payload` or the stream's `max_msg_size` is below the size of ordinary events. The relay parks
  the whole never-attempted backlog in one run, with one ERROR log line for each row. The circuit
  breaker does not open, and `iam_nats_connected` stays at `1`. Each later event that is too large
  parks on its own first attempt. Use the procedure "Recovery from a wrong broker size limit" below.
  A defect that makes every event of one type fail to serialize looks the same, but its
  `last_error` does not name a size.
- **Many rows without the prefix: an outage.** Suspect an outage, over or still in progress, before
  you suspect a bad event. Only a poll tick retries a row, and it takes at most `batch_size`
  (default `100`) rows in `id` order. So the first `batch_size` rows use their retry budget
  together and park together. If the outage continues, the next `batch_size` rows follow. A longer
  outage parks more rows in waves of `batch_size`, not the whole backlog at once.
- **One or a few rows without the prefix: a rejection that is not on the permanent list.** The list
  is short on purpose. An unknown `event_type` is transient, because in a rollout a newer replica can
  still publish the row. A rejection by the broker that is not about size is transient too. Such a
  row parks only at `max_attempts`.

`IamOutboxDeadLetterBacklog` (below) is the complementary alert for "a parked backlog nobody has
dealt with yet."

**The retry budget.** A transient failure parks after about
`max_attempts × poll_interval_secs / replicas`. The division is there because the poll tick of each
replica selects the same rows and adds 1 to the shared `attempts`. At the defaults (`60` and `5`)
that is about 5 minutes with one replica and about 2.5 minutes with two. SMA-471 raised
`max_attempts` from `5` to `60`, because a routine NATS restart must not dead-letter the in-flight
backlog. If you run more replicas, or lower `poll_interval_secs`, the budget gets shorter: check
that it still covers a broker restart. See the doc comment on `OutboxConfig::max_attempts` in
`rs/crates/services/paigasus-iam/src/config.rs`.

**Confirm:**
1. IAM logs around the parked event's `id` — the relay emits `tracing::error!` with
   `id`/`event_type`/`attempts`/`reason` at the parking site, which usually explains *why* the
   publish failed. The message is `outbox event parked at once (permanent publish error)` or
   `outbox event parked after max attempts (poison)`.
2. **The API is the primary way to inspect parked rows.** `GET /v1/outbox/dead-letters?event_type=&parked_from=&parked_to=&cursor=&limit=`
   (Root-only — enforced inside `DeadLetterService`, not by the Cedar action schema itself; in
   practice this means the caller needs a `platform_admin` grant scoped at Root) returns each
   parked row's `last_error`, `attempts`, `parked_at`, and the raw `payload`, keyset-paginated via
   `cursor`/`next_cursor` exactly like the audit query API. Absent/empty query params are
   unfiltered; `limit` defaults to 50 and is capped at 200. **A caveat, not a bug:** a row with
   `parked_at IS NULL` can never satisfy `parked_from`/`parked_to` (Postgres never evaluates a
   `NULL` comparison as true), so such a row is invisible to `list` whenever either time bound is
   set, and to bulk replay whenever a time bound narrows the match — it stays reachable via an
   unfiltered (or only `event_type`-filtered) query, so nothing is permanently lost. The `m0009`
   migration backfilled `parked_at = now()` for every pre-existing parked row, so exposure to this
   is small in practice, but a triaging operator who knows a row is parked and can't find it in a
   windowed query should think of this before assuming a bug. **A gRPC mirror of this whole
   surface shipped in SMA-501**, for an operator client that isn't HTTP: `OutboxService`'s
   `ListDeadLetters`, `ReplayDeadLetter`, `BulkReplayDeadLetters`, and `DiscardDeadLetter` RPCs
   (`rs/crates/services/paigasus-iam/src/adapters/grpc/dead_letters.rs`) are Root-only exactly
   like the HTTP routes above and registered unconditionally alongside them.
3. **Break-glass fallback (API unreachable only).** Count/inspect parked rows directly against
   Postgres:
   ```sql
   SELECT id, event_type, attempts, occurred_at, aggregate_prn
   FROM event_outbox
   WHERE parked = true
   ORDER BY occurred_at;
   ```

**Before upgrading to (or past) the `m0009` migration, run `SELECT count(*) FROM event_outbox;`.**
`m0009`'s `ALTER TABLE` takes an `ACCESS EXCLUSIVE` lock, and — unlike `m0008`'s partition
DDL — that lock is held for the migration's *entire* remaining body, not released before the
backfill: the `UPDATE … WHERE parked = true AND parked_at IS NULL` (a sequential scan, since its
own supporting index is created only afterward) and both non-concurrent `CREATE INDEX` builds all
run while still holding the same `ACCESS EXCLUSIVE` request the `ALTER TABLE` already queued,
blocking every `PgOutbox::enqueue` for as long as they take. `SET LOCAL lock_timeout = '5s'`
bounds how long Postgres will wait to *acquire* that lock — it does nothing to bound how long the
migration *holds* it once acquired. On a small table this whole sequence is sub-second and
invisible; on a table with a large accumulated backlog — precisely the deployment this feature
exists to rescue — the backfill and index builds scale with row count, not disk size, so a large
`count(*)` means a materially longer migration window with writes blocked throughout. Schedule the
upgrade for a low-traffic window if the count is large.

**Remediation.** The API is the primary recovery path — reach for the SQL fallback at the very
end of this section only when the API itself is unreachable.
- **Replay one row:** `POST /v1/outbox/dead-letters/{id}/replay` returns the named row to the live
  queue; the relay normally picks it up at its next poll at the latest (see step 3 of the size-limit recovery below for the exception). **Discard one row permanently:**
  `POST /v1/outbox/dead-letters/{id}/discard`. Both are Root-only, the same posture as the `GET`
  listed under Confirm above.
- **In the IAM console:** a Root user can also list, replay and discard single entries at
  `/iam/dead-letters` (SMA-629). Each row shows the payload and `last_error`, and a discard asks for
  a confirmation first. The screen appears only when IAM reports the `iam.deadletters` capability,
  which every IAM build since SMA-629 does.
  Since SMA-661 the screen also filters by parked time (both bounds included) and runs a bulk
  replay of the filtered scope. The operator enters a row budget from 1 to 10000, and the
  confirmation names that budget and the scope. A filtered list and a filtered bulk replay both
  leave out a row with no `parked_at`, as described under Confirm above.
- **Bulk replay:** `POST /v1/outbox/dead-letters/replay` with a JSON body
  `{"event_type": …, "parked_from": …, "parked_to": …, "max_rows": N}`. **`max_rows` is required**
  — an absent or zero value is rejected with `400 invalid-bulk-replay` *before any store access*.
  This is deliberate, not an oversight: an "at least one filter must be present" check was
  considered and rejected, because `parked_from = "1970-01-01T00:00:00Z"` trivially satisfies such
  a check while still matching every row — `max_rows` is the actual guard on blast radius. The
  server additionally caps the effective replay count at 10,000 rows regardless of the requested
  `max_rows`; the audit entry records both the requested `max_rows` and the enforced
  `capped_max_rows`, so a request over the cap is auditable rather than silently truncated-looking.
  **There is deliberately no bulk-discard endpoint** — see the `parked_days` bullet below for the
  supported way to retire a backlog in bulk.
- **Recovery from a wrong broker size limit** (many rows with `permanent: ` in seconds). Keep
  `[outbox.retention].parked_days = 0` (the default) until you finish. With a value above 0, the
  retention sweep deletes parked rows that are older than that, and those events are lost.
  1. Raise the limit. `last_error` names it: `max payload size exceeded` is the server's
     `max_payload`, and `message size exceeds maximum allowed` is the stream's `max_msg_size`.
  2. For `max_payload`, restart **every** IAM replica. The NATS client checks the size against a
     value that it caches for each connection. Do not rely on a NATS config reload to update that
     value. The server checks `max_msg_size`, so that limit needs no restart.
  3. Replay ONE row. The relay normally tries it at the next poll tick (`poll_interval_secs`)
     at the latest. It can take longer: the relay drains in `id` order, so if `batch_size` or more older rows keep failing transiently, they fill each poll batch first.
     Confirm that the row is not in the dead-letter list again and that it is published
     (`SELECT published_at FROM event_outbox WHERE id = '<row-id>'`). If it parked again, its new
     `last_error` names the limit that is still in use. A replay keeps the old `last_error`, so read
     it together with a new `parked_at`.
  4. Bulk replay with `parked_from` and `parked_to` set to the incident. One call replays at most
     10,000 rows, so repeat the call until it returns `"replayed": 0`. Bulk replay cannot select by
     cause: without the time window it also replays unrelated dead letters.
  5. Only now set `parked_days` back to a value above 0, if you use one.

  With more than one replica, each replica has its own cached `max_payload`. One replica with the
  old value can park a row that another replica can publish. Steps 2 and 3 recover that row too.
- **Confirm the root cause is actually fixed before any bulk replay.** A replay sets `attempts` to
  0. If the cause is a permanent failure and is still there, each row parks again on its next
  attempt. If the cause is an outage and is still there, each row uses a full retry budget again
  before it parks.
- **A large replay drains in one run, not in one batch for each poll interval.** The drain
  normally starts at the next poll tick at the latest (later if `batch_size` or more older rows
  keep failing transiently and fill the poll batches). A replay sends no notification itself, but replayed
  rows have `attempts = 0`, so a notification from another commit can start it earlier. After a
  full batch that made progress, the relay starts the next batch at once, and it continues until a
  batch is not full or makes no progress. The time is about the number of rows × the time of one
  publish (`iam_nats_publish_duration_seconds`), because the relay publishes one row at a time.
  Replayed rows keep their old, low `id`, and the relay drains in `id` order. So new events usually
  wait behind the replay. This is not a strict order: `FOR UPDATE SKIP LOCKED` lets the relay of
  another replica take the next rows, which can include new events. Schedule a large replay for a
  low-traffic window, or replay in smaller calls. If every row of a batch fails with a transient
  failure, the run stops and the rest of the rows wait for a later tick.
- **`404` on any of the three replay/discard endpoints conflates several distinct states**: no row
  exists with that id, a row that was never parked (still live, or already published), a row
  another actor (or another attempt of the *same* retry) already replayed or discarded, and —
  rarely — a row the relay is mid-tick on and about to park. Do not chase a phantom id; re-`GET`/
  `list` to confirm the row's current state before assuming a bug.
- **Replay is not idempotent, and that is intentional — a `404` on retry is the expected
  success-after-timeout signal, not a failure.** If a client times out waiting for a `replay`
  response, the safe move is to simply retry the call: if the first attempt actually succeeded,
  the retry gets `404`, and that `404` *is* confirmation recovery already happened — it is not an
  error to keep chasing. A retried *bulk* replay is a fresh query, though, and can match a
  different row set than the first attempt did (rows outside the original cursor/time bounds may
  now qualify) — don't assume a retried bulk call is a strict no-op.
- **Replay deliberately exercises the outbox's at-least-once delivery contract.** The relay was
  already at-least-once (a publish that succeeds followed by a failed commit re-publishes the same
  event), so every downstream consumer must already be idempotent — a manual replay just forces
  that path to run on demand rather than introducing a new failure mode.
- **Discard destroys delivery, not just evidence.** The underlying event already committed inside
  IAM; discarding means it will now **never** reach any consumer — with a real broker-backed
  `EventPublisher` (SMA-471) that becomes a permanent, silent divergence between IAM's own state
  and everything downstream of it. The discard's audit entry is deliberately **lossless**: it
  carries the complete event, payload included, and is the documented reconciliation input for
  whatever manual/compensating action the now-undelivered event requires. **Write down a
  reconciliation plan before discarding** — once discarded, that audit entry is the event's only
  remaining trace.
- **Bulk retirement of an old backlog uses `[outbox.retention].parked_days`, not a bulk-discard
  call — there is deliberately no bulk-discard endpoint.** To retire a large accumulated parked
  backlog on a schedule: set `parked_days` to a deliberate window (e.g. `30`), let the retention
  sweep delete rows older than that window on its normal `interval_secs` cadence, then set
  `parked_days` back to `0`. Unlike a bulk `DELETE`, this stays **reversible right up until the
  sweep actually runs** — an operator who changes their mind before the next tick loses nothing.
  **Unlike a discard through the API, this path leaves no audit trail at all** — `PgOutboxMaintainer`
  deletes each row with only a counter increment (`iam_outbox_rows_deleted_total{reason="parked"}`),
  none of the discarded-event audit entry's payload, actor, or correlation id — so choose the
  per-row API discard above instead whenever the deleted events might need reconstructing later,
  and reserve `parked_days` for backlogs you're confident are safe to lose without a trace.
- If a row's payload is genuinely malformed (a bug in the writer, not a downstream outage), it will
  never publish successfully no matter how many times it's replayed; leave it parked (or discard it
  with a recorded reconciliation plan) and open a follow-up to fix the writer. If you replay a row
  that fails permanently, it is normally in the dead-letter list again after the next poll tick.

**Break-glass fallback (API unreachable only).** If the HTTP API itself is down, a row can still
be un-parked directly in Postgres — this mirrors the API's own `REPLAY_ONE_SQL` exactly, including
its `AND parked = true` guard, not just the `parked_at`/`attempts`/`parked` reset:
```sql
UPDATE event_outbox
SET parked = false, attempts = 0, parked_at = NULL
WHERE id = '<parked-row-id>' AND parked = true;
```
The `AND parked = true` guard is not decoration: it is what makes a live or already-published row
untouchable through this path, so a mistyped id can never silently zero a healthy row's `attempts`
or clear its `parked_at`. If the id you paste in isn't actually parked, this statement affects
**zero rows** — that is the guard working as intended (your id was wrong, or the row already
recovered), not a failure to retry by dropping the guard.
Prefer the API's `replay` endpoint whenever it is reachable — besides being the documented path, it
is also what produces the audit trail (`ReplayOutboxDeadLetter`, in `audit_log`); a direct SQL
`UPDATE` bypasses that entirely and leaves no record that the recovery action happened.

### `IamOutboxPublishFailures` — outbox publishes are failing (warning)

**Meaning.** `iam_outbox_relay_publish_failures_total` increased in each 2-minute window for the
`for: 2m` hold. A row's `EventPublisher::publish` call failed during relay ticks. At the repo's
15 s scrape interval, a failure spell of about 90 s or more fires the alert about 2 to 3 minutes
after onset. That 90 s figure needs the 15 s cadence: at a 1 m interval, a 90 s spell can give only
two true evaluations and not fire. One isolated failure does
NOT fire it, on purpose: SMA-471 D9 absorbs a short broker restart with no operator action. The
alert resolves about 2 to 3 minutes after the last failure (SMA-713).

This is the **earliest** outbox signal for a transient failure. It can fire before
`IamOutboxBacklogAgeHigh` (which needs the backlog to age past 5 minutes). With one replica it also
fires before `IamOutboxEventsParked`, which for a transient failure needs a row to use its retry
budget: about `max_attempts × poll_interval_secs / replicas`, so about 5 minutes at the defaults
with one replica and about 2.5 minutes with two (see above). For a permanent failure,
`IamOutboxEventsParked` is the early signal: the row parks on its first attempt. `main` primes the
counter at zero when `outbox.relay_enabled` is true, and `relay.rs` increments it by 0 on every
tick. So `increase()` sees the first failure once Prometheus has scraped a zero sample. A row
that parks before the first scrape of a new process (a backlog drained at startup) is not seen by
`increase()`; the dead-letter list still shows it.

**Scrape interval.** This rule **needs a scrape interval of 1 m or less** for reliable detection.
At that interval, the 2-minute window holds at least 2 samples at every evaluation. At a longer
interval, the sample count in the window depends on the phase of the scrapes against the
evaluations. Detection is then phase-dependent: the alert can stay silent, but it does not always
stay silent. The repo scrapes every 15 s (`ops/observability/prometheus/prometheus.yml:3`).

**One alert for each replica.** The rule is per series, so each IAM replica gives its own alert
with its `instance` label. A broker outage gives one alert for each replica. This repo has no
Alertmanager routing. If your Alertmanager does not group by `alertname` or `job`, expect one
notification for each replica.

**When the alert is silent:**
- one isolated failure, or a failure spell shorter than about 45 s (by design);
- one event that fails permanently, for example an oversized payload: it counts one failure and
  parks at once, so `IamOutboxEventsParked` fires instead;
- a failure spell of about 45 to 75 s, for some phases against the 1-minute evaluation tick;
- a scrape interval longer than 1 minute, for some phases (detection is phase-dependent);
- `outbox.relay_enabled = false` (no relay runs, and `main` does not prime the series);
- `outbox.publisher.backend = "tracing"` (a publish almost never fails);
- `metrics.enabled = false` (no series);
- a broker that is down at boot: `NatsEventPublisher::connect` fails, `boot_deferred` returns
  `Err` and the process drains and exits. No relay tick runs. Look for `CrashLoopBackOff` and the
  log line `boot failed after the listeners were bound`;
- a tick that returns `Err` before `relay.rs` counts its failures (the row query,
  `active.update` or `txn.commit` fails). The failures of that tick are not counted.

A short spell that does not fire this alert is still visible in the counter, in the relay log
(`outbox event publish failed; will retry`) and in `event_outbox.last_error`. If such a spell
parks a row, `IamOutboxEventsParked` fires.

**Likely causes.** With the `tracing` backend (the default) this alert should never fire —
`TracingEventPublisher::publish` only errors on serialization-adjacent bugs. With
`backend = "nats"` (SMA-471) the far more common cause is the broker itself: unreachable
(`NatsPublisherError::Disconnected`, `::Connect`, or a tripped [D11] breaker short-circuiting
before dialling), or refusing the write (stream deleted out from under a running service, subject
permission revoked). An oversized payload shows on `IamOutboxEventsParked`, not here: the row parks
on its first attempt, so it does not fail again and again. This alert can fire too if oversized
events keep coming.

**Confirm:**
1. `iam_nats_connected` (§2.2) — is the NATS client's own view of the connection down? A flat `0`
   points straight at broker connectivity; a `1` alongside failing publishes points at something
   more specific (permissions, a deleted stream).
2. IAM logs / `event_outbox.last_error` on the affected rows — `relay.rs`'s `describe_error` walks
   the full `source()` chain of `NatsPublisherError`, so the row's `last_error` names which
   `NatsPublisherError` variant fired, not just "backend error".
3. `rate(iam_outbox_relay_publish_failures_total[5m])` vs. `rate(iam_outbox_relay_drained_total[5m])`
   — is this every row failing (broker down) or a subset (a rejection of some rows that is not
   permanent, for example an unknown `event_type`)?
4. `histogram_quantile(0.99, rate(iam_nats_publish_duration_seconds_bucket[5m]))` (§2.2) — publishes
   consistently near `[outbox.publisher].publish_timeout_secs` point at a slow/blackholed broker
   rather than a fast, clean rejection.

**Remediation:**
- Broker down or unreachable: restore NATS connectivity (or wait out a routine restart — D9 raised
  `max_attempts` specifically so this no longer needs urgent action within the first ~25 seconds).
  `async-nats` reconnects in the background on its own once the broker returns; no service restart
  is needed.
  When this alert fires, the outage lasted at least about 45 s, and usually 90 s or more. That is
  longer than a routine restart blip. If `iam_nats_connected` is back at 1 and the counter is flat
  again, the alert resolves about 2 to 3 minutes later.
- Stream deleted or permission revoked: this does not self-heal — `NatsEventPublisher` never
  recreates or re-authenticates a stream after boot (D7 is boot-time only). Restore the stream
  (or the permission) and, if the stream itself was recreated from scratch, restart IAM so
  `connect`'s D7 verification runs again against the new stream's config.
- Oversized payload: this is a permanent failure. The row parks on its first attempt, `last_error`
  starts with `permanent: ` and names the size problem, and the circuit breaker does not open. The
  guard test `an_event_above_max_payload_is_permanent_and_does_not_open_the_breaker` asserts this.
  Use the `IamOutboxEventsParked` playbook above.
- If failures stop but the backlog is still elevated, check `IamOutboxBacklogAgeHigh` next — a
  resolved publish-failure spell can still leave a backlog that needs `batch_size`/
  `poll_interval_secs` tuning to drain promptly.

### NATS backend: boot hard-fails on an unreachable broker or a drifted stream (SMA-471)

**What happens.** IAM boots in this order (SMA-571; the line numbers are for
`rs/crates/services/paigasus-iam/src/main.rs`):

1. Validate the config, load the gRPC certificate and connect to Postgres (`:71`, `:136-144`).
2. Bind the HTTP and gRPC listeners, and the metrics listener if metrics are enabled and
   `metrics.addr` is set (`:161-176`). The log line is `paigasus-iam listeners bound; migrating`
   (`:286`).
3. Migrate the database (`boot_deferred`, `:463`) and build the application state (`:481`).
4. With `[outbox.publisher].backend = "nats"`, call `NatsEventPublisher::connect` (D7,
   `:566-568`).
5. Start the outbox relay (`:648-672`), then install the application routes (`:802`). Only then
   can `/readyz` answer `200`.

If step 4 fails, IAM logs `boot failed after the listeners were bound; draining`, drains the
listeners for at most 10 s (`:316-329`), and exits nonzero (`:33-41`). Under an orchestrator this
presents as **`CrashLoopBackOff`**, not a degraded-but-serving pod. Every failure in steps 3 to 5
writes the same log line, so read its `error` field. If the log has no `listeners bound; migrating`
line, the failure is in step 1 or 2, before NATS.

**What you see before the exit.** The ports are bound, but the replica never becomes ready:

- `/healthz` answers `200`. `/readyz` answers `503 {"status":"migrating"}`, also after the
  migration is complete. So `migrating` here does not prove that the migration is the problem.
- `/metrics` is live if metrics are enabled, and `iam_grpc_health_serving` is `0`. The pod has no
  `iam_nats_connected` series, because its sampler starts only after `connect` succeeds. Read that
  gauge on the replicas that already run. `0` there also points to a shared cause: the broker, or a
  bad credential or CA rotation (`RUNBOOK-nats.md` §5 and §6). `1` there makes the config, the
  credentials or the network path of the new pod more likely, but it shows only the connection. It
  does not rule out stream drift or a JetStream fault on the broker.
- The window is short. After the migration it is usually less than 2 s, plus about 5 s for each
  broker address that does not answer, plus `publish_timeout_secs` (default 2 s) if a JetStream
  request gets no answer. A scrape can miss it, so do not use a missing series as evidence.
- `TargetDown` can fire, because the port is closed between the restarts. If scrapes do hit the
  window and no other replica serves, `IamGrpcHealthNotServing` can fire. The cause is then NATS,
  not the database.
- The migrations of step 3 stay applied. A crash loop on NATS does not roll back the schema.

**Why boot-time rather than a background retry.** A NATS-backed deployment that started serving
HTTP/gRPC traffic with no working delivery sink would look healthy on every existing check while
silently accumulating an outbox backlog with no bound (D7's rationale). Failing the boot before the
replica becomes ready is the deliberate trade: the listeners are bound at that time, but `/readyz`
answers `503`, so the replica stays out of the Service's endpoints. See spec §3.3 and §7 for why
`/readyz` does *not* also gate on NATS health post-boot (a broker outage on an already-running
replica does not take it out of rotation; `IamOutboxPublishFailures` above,
`IamOutboxBacklogAgeHigh`, and `iam_nats_connected` are that signal instead).

**The causes, all fatal at boot, told apart by the error text.** The `boot failed…` log line has
only the outer message in its `error` field, e.g. `nats connect failed`. The cause follows on
stderr when the process exits, as plain text: `Error: nats connect failed`, then a `Caused by:`
list.

- **Broker unreachable or credentials rejected.** `NatsPublisherError::Connect`, `nats connect
  failed`. The `Caused by:` list tells them apart, e.g. `IO error: Connection refused`, `timed out`
  or `authorization violation`. (Upstream `async-nats` renders the cause in both its own `Display`
  and `source()`, so the innermost text can appear twice — that duplication is upstream's
  rendering, not a bug here.) **Remediation:** restore broker reachability (network, DNS, the
  `nats-server` process itself) or fix the `url`/`credentials_file` config, then let the
  orchestrator restart the pod (or restart it manually).
- **Stream config drift (D7).** `NatsPublisherError::StreamConfigDrift`. `connect` ensures the
  `IAM_EVENTS` stream exists (`get_or_create_stream`) but — deliberately — does **not** reconcile
  an already-existing stream's config, because this service must never silently reshape a stream
  external consumers already depend on. Instead it verifies the live stream's `retention`,
  `duplicate_window`, `storage`, `subjects`, and `max_age` against what `[outbox.publisher]`
  requires and hard-fails if any is weaker. The error names exactly which field and both values,
  e.g. `stream IAM_EVENTS has duplicate_window = 120s, but this service requires 3600s`, or
  `stream IAM_EVENTS has retention = interest, but this service requires limits` — the
  retention case is the most consequential: an `Interest`- or `WorkQueue`-retention stream
  silently discards messages on arrival once this PR ships (no consumer subscribes yet), so
  rejecting it at boot rather than adopting it is intentional, not overly strict. **Remediation:**
  which operator action works depends on the field the error names. `duplicate_window` is editable
  in place with `nats stream edit`, and so is a `retention` drift to `interest` — neither needs
  touching the stream's data. `storage` is never editable in place, and `retention` cannot be
  changed to or from `workqueue` either (both rejected outright by JetStream's Stream Update API):
  fixing either means delete-and-let-`connect`-recreate `IAM_EVENTS`, which is a maintenance window
  and, unless drained first, data loss — only safe if no other consumer already depends on the
  stream's current config. Either way, an alternative is to relax `[outbox.publisher]`'s own config
  to match an intentionally different existing stream. This is never transient — restarting the pod
  without changing anything reproduces the identical failure every time.
- **Credentials file or stream setup.** `nats credentials file <path> could not be loaded` or `could
  not be parsed`: see [`RUNBOOK-nats.md`](./RUNBOOK-nats.md) §4. `jetstream stream IAM_EVENTS could
  not be ensured` (a missing grant, a wrong `inbox_prefix`, or no JetStream): see its §3.

**Confirm which case you're in** from the log, not from metrics: no series names the cause. Read
`kubectl logs --previous` (or the platform-equivalent) on the crash-looping pod. Do not filter for
JSON, because the `Error:` and `Caused by:` lines are plain text.

> **Permissions, TLS and credentials** have their own runbook: [`RUNBOOK-nats.md`](./RUNBOOK-nats.md)
> (SMA-493). After the boot, a denied *event* publish does not fail its *request* with a permissions
> error — it times out, so it never crash-loops like anything in this section. (A missing stream
> grant or a wrong `inbox_prefix` does fail the boot: see its §3.) It is not silent, though: the
> broker's permissions-violation text is still logged at `error` level (`RUNBOOK-nats.md` §1), and
> `IamOutboxPublishFailures` (§4 above) still fires when publishes keep timing out for about 90 s or more.

### `IamOutboxRelayStalled` — the relay has stopped ticking (critical)

**Meaning.** `rate(iam_outbox_relay_ticks_total[10m]) == 0` for 10 minutes — the relay's poll
loop has stopped incrementing its tick counter even though the IAM **process is still up**
(`up == 1`, so `TargetDown` does **not** fire for this). This is the **true relay-liveness
signal**, and it exists specifically because `iam_outbox_oldest_unpublished_age_seconds` cannot
serve that role: the age gauge is only refreshed when a tick observes a non-empty batch, so a
relay task that has wedged (deadlocked, panicked out of its loop without crashing the process,
stuck on a hung Postgres query, etc.) **freezes the age gauge at its last observed value** instead
of climbing — a naive "is the backlog age high" check would miss a stalled-but-alive relay
entirely, or worse, look falsely healthy if the freeze happened while the age was still low.

**Likely causes:** the relay task panicked/exited without bringing down the process (should not
happen under normal Rust panic-unwind semantics inside a `tokio::spawn`ed task, but a bug is
possible); the relay is stuck on a long-running or deadlocked Postgres query (e.g. lock
contention on `event_outbox`); the shutdown-watch fired unexpectedly and the loop exited but
the process didn't restart; or `[outbox].relay_enabled = false` in config (in which case this
"alert" is expected and should be silenced/acknowledged, not treated as an incident — check
config first).

**Confirm:**
1. Verify the IAM process is actually up (`up{job="iam"} == 1`) — if it's down instead, this is
   really a `TargetDown` situation and a process restart, not a stalled-task situation.
2. Check `[outbox].relay_enabled` in the running config — `false` means no relay task was ever
   spawned, which is a config/deployment fact, not an incident.
3. Check for long-running/blocked queries against `event_outbox` on the Postgres side
   (`pg_stat_activity`), and IAM logs for signs of a panic or an unhandled error in the relay
   loop around the time ticks stopped.

**Remediation:**
- If the relay is disabled by config and that's intentional, silence the alert for that
  environment rather than treating it as an incident.
- If the relay task has genuinely wedged, a **process restart** of `paigasus-iam` is the fastest
  recovery (the relay task is re-spawned on boot; `event_outbox` rows are durable in Postgres, so
  a restart loses no data — the relay simply resumes where it left off via its
  `published_at IS NULL AND parked = false` poll predicate).
- If a Postgres-side lock/hang caused the stall, resolving that (killing a blocking session,
  etc.) may let the existing relay task recover without a restart — check whether ticks resume
  before restarting the service.

### `IamOutboxNotificationsAbsent` — commit nudges are not arriving (warning)

Rows are being written and drained, but the listener has received no `iam_outbox_event`
notification for 30 minutes. Delivery has silently fallen back to `[outbox].poll_interval_secs`
(~5 s), which is correct but not what this deployment is configured for.

There are three terms. The two that describe *this replica* — the listener term and the `drained`
term — aggregate `by (job, instance)`, so this fires **per replica**. The third,
`iam_outbox_notifying_enqueues_total`, aggregates `by (job)`: a notifying enqueue lands on whichever
replica served the mutation, so "was a nudge emitted at all" is a deployment-level question, not a
per-replica one. Start by checking how many replicas are alerting — that alone splits the two causes
below.

Most likely causes, in order:

1. **A transaction- or statement-mode connection pooler** in front of Postgres — the cause when
   **every** replica is alerting. PgBouncer's `transaction` and `statement` modes do not support
   `LISTEN`; the writer's `pg_notify` still succeeds, so nothing else looks wrong. Point
   `[outbox].listen_database_url` at a direct or session-mode endpoint.
2. **One replica's listener is down or wedged** — the cause when only *some* replicas are
   alerting. `NOTIFY` is broadcast to every listening session, so a healthy replica's counter
   climbs regardless of what its neighbours do. Check `iam_outbox_listener_connected` (keep
   `instance`, or aggregate with `min by (job)` — never `max` or `sum`, the replicas do not
   agree) and `iam_outbox_listener_reconnects_total` for that instance.
3. ~~A dead-letter replay draining during a quiet period.~~ **No longer possible (SMA-495).** This
   used to be this alert's one false positive: not every drained row was ever notified about, because
   a replay (SMA-469, `POST /v1/outbox/dead-letters/…/replay`) returns parked rows to the live queue
   with a direct `UPDATE` that emits **no** `pg_notify`, so replayed rows wait for the poll by
   design. The evidence term is now `iam_outbox_notifying_enqueues_total`, which a replay does not
   increment, so a replay cannot satisfy this alert however quiet the deployment is. There is
   nothing to rule out here any more.

   The counterpart caveat: that counter is incremented **pre-commit** (the outbox has no post-commit
   hook), so a window in which every mutation *rolls back* climbs it while delivering nothing. The
   `iam_outbox_relay_drained_total` term is retained precisely to absorb that — nothing commits, so
   nothing drains, and the alert stays silent. See also the full-notification-queue note below,
   which is one way to reach exactly that state.

`[outbox].wake_on_commit = false` is **not** a possible cause: with the flag off no listener is
spawned at all, so `iam_outbox_listener_notifications_total` is never registered, `increase()`
over the absent series returns an empty vector, and this alert is structurally silent rather than
firing. Since SMA-495 there is a second structural reason: with the flag off the writer never emits a
notification, so `iam_outbox_notifying_enqueues_total` is never registered either, and the alert's
third term is empty as well.

**One deploy-ordering caveat.** `ops/` and the IAM binary ship separately. Until at least one
replica per job runs a binary emitting `iam_outbox_notifying_enqueues_total`, that term is an empty
vector and this alert is silent — correct once the binary lands, but a blind window if the rules go
first. Deploy the binary before these rules, and roll the rules back together with it. (The service
does log an `info` line at boot when the nudge is disabled — that, not this alert, is where a
disabled nudge shows up.)

**If IAM mutations are also failing at commit** with an opaque backend error, suspect a full
async notification queue — a listening session that stopped consuming prevents Postgres from
truncating it. Check `SELECT pg_notification_queue_usage();` (1.0 means full). Setting
`[outbox].wake_on_commit = false` and restarting stops the writer emitting notifications and
restores mutations immediately.

**Preventing that wedge.** A listener whose socket goes half-open leaves the *server* believing
the session is alive and still `LISTEN`ing, so the queue cannot be truncated. Client-side TCP
keepalives do not help — they let the client notice, not the server reap. The lever that works is
the server-side GUC family, set per deployment through the listener's own DSN (all three are
`PGC_USERSET`, so no elevated privilege is needed):

```toml
[outbox]
listen_database_url = "postgres://…?options[tcp_keepalives_idle]=30&options[tcp_keepalives_interval]=10&options[tcp_keepalives_count]=3"
```

This is deliberately not hardcoded: a startup `options` parameter is rejected outright by
PgBouncer and unsupported by RDS Proxy and Supavisor, so baking it in would turn "no nudge behind
this pooler" into "the listener never connects at all".

### `IamPolicySnapshotReloadsStalled` — the policy snapshot has not installed a reload (critical)

**Meaning.** `(sum by (job, instance) (increase(iam_authz_policy_snapshot_reloads_total{outcome="installed"}[10m]))
or (up{job="iam"} == 1) * 0) == 0` for 5m — 15 minutes of total detection (a 10m window that has to
reach zero, plus a 5m debounce) with no `PolicySnapshot` reload **installed** on the target named
in the alert's labels, even though that target is still being scraped. This is the telemetry SMA-470 added
specifically because nothing else in this catalog would have caught the defect it fixed: the
snapshot's TTL backstop (`spawn_reload`'s `ttl_elapsed` branch, `authz.policy_cache_ttl_secs`,
default 30s) is supposed to force an unconditional reload-and-install every TTL **regardless of
whether the Redis-backed `policy_gen` counter visibly moved** — that is precisely the mechanism
that makes a role revocation take effect even during a Redis outage (see "Authz availability
posture" below). If that mechanism regresses — silently reverting to requiring `r#gen` to
strictly advance before installing, say — reloads keep recompiling and discarding forever
(`outcome="rejected"` climbing, `outcome="installed"` flat), and a revoke committed during a Redis
outage is never picked up, with **no other symptom**: decisions keep flowing, latency looks
normal, and `iam_authz_decisions_total{cache="bypass"}` (the one adjacent existing metric) only
reflects the decision-cache's own bypass behavior, not backstop health.

**Why the expression looks like that.** A naive `sum(increase(...{outcome="installed"}[15m])) == 0`
is wrong in three separate ways, and each part of the shipped expression answers one of them.

*The absent-series trap.* If `outcome="installed"` has **never** been emitted at all — the
totally-broken-backstop scenario this alert exists to catch, or simply a replica that just booted —
that label combination has no time series in Prometheus yet, and `increase()`/`sum()` over a
nonexistent series return an **empty** vector, not a 0-valued one; comparing empty `== 0` is also
empty, so the rule would evaluate to nothing and never fire. The `or` branch supplies the missing
zero so the comparison always has something to evaluate.

*The masked-replica trap.* A bare `sum()` drops `job` and `instance`, so one healthy replica's
installs keep the fleet-wide total non-zero while another replica's backstop is wedged — and a
wedged replica is still serving revoked grants. `sum by (job, instance)` makes the alert per
target, which is also why the fallback is `(up{job="iam"} == 1) * 0` rather than `vector(0)`: the
`* 0` drops `__name__` and leaves a 0-valued series carrying exactly `{job, instance}` for every
**live** iam target, matching the left side's label set so `or` composes them per target. A target
that is **down** is deliberately excluded — `TargetDown` already pages for it, and an unlabelled
`vector(0)` fallback would page twice for one fault.

*The detection-time trap.* `increase(...[15m])` cannot reach zero until 15 minutes after the last
install, so pairing it with `for: 15m` pages roughly 30 minutes late — twice what this section
claims. `[10m]` + `for: 5m` is 15 minutes total while keeping a 5m debounce against a scrape gap or
a rolling restart. There is no false-positive risk against normal boot: the backstop installs every
`authz.policy_cache_ttl_secs + authz.refresh_interval_secs` (~31s at the defaults), so 10 minutes
of silence is already ~19 missed cycles.

**Likely causes:** the monotonic-write guard (`install_if_fresher`'s `load_seq` ordering) has
regressed to requiring the Redis-sourced generation to strictly advance, so a same-generation
backstop recompile is rejected every time (`outcome="rejected"` climbing while `installed` stays
flat); every `load_and_compile` call is erroring (`outcome="failed"` climbing) — most likely
Postgres is unreachable (policies/grants live there, not in Redis, so this is NOT the Redis
fail-open case) or a malformed policy/template row is aborting Cedar compilation on every attempt;
or the `spawn_reload` background task itself panicked/exited without bringing down the process
(mirrors `IamOutboxRelayStalled`'s and `IamAuditPartitionMaintenanceStalled`'s failure shape).

**Confirm:**
1. Break down by `outcome` — `sum by (outcome) (rate(iam_authz_policy_snapshot_reloads_total[15m]))`
   — to see whether reloads are happening at all and, if so, which outcome dominates.
2. If `failed` is climbing: check IAM logs for `policy_snapshot: reload failed; keeping the
   last-good snapshot` (the `spawn_reload` loop's own `warn!`), and confirm Postgres connectivity
   (the load reads `PolicyStore::list_all`/`RoleGrantStore::list_all` — a Redis outage alone must
   **not** cause this given SMA-470's fail-open design, so a `failed` outcome during a Redis
   outage points at Postgres specifically, or a genuinely malformed policy row rather than the
   generation counter).
3. If `rejected` dominates and `installed` is flat: this points at the monotonic-write guard
   itself regressing — check `install_if_fresher`'s `seq > state.installed_seq` comparison hasn't
   been reverted to compare `CompiledPolicies::r#gen` instead (the SMA-470 D-B defect this task's
   test suite guards against).
4. Verify the IAM process is actually up (`up{job="iam"} == 1`) — if it's down instead, this is
   really a `TargetDown` situation.

**Remediation:**
- `failed` dominant, Postgres-side: restore Postgres connectivity/health; the last-known-good
  snapshot keeps serving decisions throughout (never poisoned by a transient load error). A failed
  reload makes revocations show late. It does not stop decisions. A hung reload is different.
  Each caller that is already waiting when the reload hangs waits up to 2 s. Each of these
  callers counts one `wait_timed_out`, so a page that sends many decisions at the same time
  counts many. After the first timeout, later stale callers do not wait for that same reload.
  They use the current snapshot at once and count `wait_skipped`, for as long as that reload
  holds the gate. These decisions can miss a recent grant or revoke. A new reload, the TTL
  reload included, gets a new wait. The TTL reload (`reload_now`) waits for the gate with no
  bound. While a reload hangs, the TTL reload cannot refresh the snapshot either. It queues
  behind the hung reload until that reload ends.
- `failed` dominant, malformed-row-side: find and fix/remove the offending policy/template row
  (Cedar compile errors typically name the policy id); until fixed, every reload attempt keeps
  failing and no grant/revoke made after the row was introduced takes effect.
- `rejected` dominant with `installed` flat: this is a code regression of the monotonic-write
  guard, not an operational condition — no config change or restart fixes it; revert/patch the
  guard and redeploy.
- A process restart clears a wedged `spawn_reload` task the same way it clears a wedged outbox
  relay or partition-maintenance task (the snapshot rebuilds fresh via `PolicySnapshot::new` on
  boot).

See "Authz availability posture" below for the full design this alert protects (fail-open on
Redis outage and what it really costs, content-keyed decision invalidation, and the TTL
backstop that is the actual revocation guarantee).

### `IamAuditPartitionMaintenanceStalled` — audit partition maintenance is not ticking (warning)

**Meaning.** `sum without (result) (increase(iam_audit_partition_maintenance_ticks_total[2d])) == 0`
for 1 hour — no successful **or failed** tick in ~2 days from the audit partition-maintenance task
(`PgPartitionMaintainer`, SMA-467), even though the IAM process is up. Each tick does two independent units of work — see
"Audit retention & partitioning" below for the full design — so a stall here means **neither**
create-ahead nor pruning is happening. Unlike `IamOutboxRelayStalled`, this is `warning` rather
than `critical`: a stalled maintenance task never fails or blocks a live audit insert (the
`*_default` partitions backstop writes indefinitely), so the immediate blast radius is slow
index/table bloat and a stuck create-ahead horizon, not an outage.

**NOTE — `audit.retention.enabled = false` makes this alert go SILENT, not fire.** When
`[audit.retention].enabled = false`, IAM does not spawn the maintenance task at all
(`main.rs`), so `iam_audit_partition_maintenance_ticks_total` is never incremented and the
series does not exist. `increase()` over an absent series returns empty, so the alert has
nothing to evaluate and stays silent for as long as the config stays that way. **Disabling
retention is therefore unalerted** — nothing will tell you that create-ahead and pruning have
stopped, and there is **no metric-based fallback signal either**: `iam_audit_default_partition_rows`
is only set inside the same gated task (`pg_partition_maintainer.rs`), so it is equally absent from
`/metrics` when retention is disabled. The only signal is a one-time startup log line —
`audit.retention.enabled = false — no partition create-ahead or pruning will run; the DEFAULT
partitions will fill over time and can block create-ahead until manually reattached (see RUNBOOK)`
(`main.rs:264`). If you rely on retention being on, assert `[audit.retention].enabled` at deploy
time rather than expecting this alert — or any metric — to catch it.

**Likely causes:** the maintenance task
panicked/exited without bringing down the process; the task is stuck on a long-running or
lock-contended DDL statement despite the per-op `lock_timeout` back-off (Postgres itself may be
unhealthy); or the shutdown-watch fired unexpectedly and the loop exited but the process didn't
restart.

**Confirm:**
1. Confirm `[audit.retention].enabled` is true — if it is false this alert cannot be firing at all, so
   you are looking at the wrong alert.
2. Verify the IAM process is actually up (`up{job="iam"} == 1`) — if it's down instead, this is
   really a `TargetDown` situation.
3. Check `iam_audit_default_partition_rows` — nonzero or climbing corroborates that create-ahead
   has fallen behind for real. Note this gauge only refreshes on a *successful* tick, so once the
   task is fully stalled the gauge **freezes rather than climbs** — a flat gauge does not by itself
   rule out a stall; the tick counter (this alert) is the primary signal, the gauge is secondary.
4. IAM logs for a panic, an unhandled error in the maintenance loop, or the task's own `warn`s
   (`audit partition create-ahead failed`, `audit partition prune failed`) around the time ticks
   stopped.

**Remediation:**
- If the task has genuinely wedged, a **process restart** of `paigasus-iam` is the fastest
  recovery — the task re-spawns on boot, runs an awaited startup tick immediately, then resumes its
  normal interval.
- If a Postgres-side lock/hang caused the stall, resolving that may let the existing task recover
  without a restart — check whether ticks resume before restarting the service.
- If a `*_default` partition has accumulated rows while the task was down, restarting the task
  alone does **not** move those rows back into a proper monthly leaf — see "Audit retention &
  partitioning" below for the manual reattach procedure.

### `IamOutboxRetentionStalled` — the outbox retention sweep is not ticking (warning)

**Meaning.** `(sum by (job, instance) (increase(iam_outbox_retention_ticks_total[6h])) or
(up{job="iam"} == 1) * 0) == 0` for 2h — no `PgOutboxMaintainer` sweep tick in ~6 hours on the
named target, even though the IAM process is up. The window is scaled to *this* task's own hourly
default (`[outbox.retention].interval_secs = 3600`) — it is deliberately **not** copied from
`IamAuditPartitionMaintenanceStalled`'s `[2d]` above, which matches the audit maintainer's *daily*
interval; reusing that window here would tolerate ~48 consecutive missed ticks before paging. The
`or (up{job="iam"} == 1) * 0` fallback mirrors the two alerts above it for the same reason: without
it, a replica that spawned the maintainer but never completed a single tick emits no series at
all, `increase()`/`sum()` over that absent series is empty, and `empty == 0` is also empty — the
alert would stay silent exactly when things are worst.

**`for: 2h` exceeds the sweep's own hourly tick interval on purpose — this is not a copy-paste of a
bigger number for safety margin.** `main.rs` runs an awaited startup tick before the maintainer's
first `interval_secs` sleep, so a freshly booted replica's counter gets its first sample at boot
and its second an hour later. `increase()` over a single sample is `0` (there is no earlier point
in the window to diff against), so the condition is already true at `t=0` — a perfectly healthy
replica goes pending the instant it boots, regardless of hold length. A `for: 1h` hold would then
need the second hourly tick to land *and* be scraped before the hold elapses — a photo finish
against a 3600s interval that any tick jitter or scrape delay turns into a page against a healthy
replica, on every restart. `for: 2h` gives the second tick a full extra cycle of slack to clear the
condition well before the hold elapses. Worst-case detection is therefore ~8h (6h window + 2h
hold) — an accepted trade-off for a sweep whose failure mode is slow, unbounded table growth, not
something that needs minute-scale paging.

**Unlike its audit-retention sibling, `[outbox.retention].enabled = false` does NOT silence this
alert — that difference is deliberate and worth internalizing before you page on it.** Setting
`[audit.retention].enabled = false` stops `PgPartitionMaintainer` from being spawned at all, so its
tick counter never exists and `IamAuditPartitionMaintenanceStalled` goes quiet for as long as that
config holds. `PgOutboxMaintainer` does not work that way: it is spawned **unconditionally**
regardless of `[outbox.retention].enabled`, and `enabled = false` only skips the two `DELETE`
steps inside `tick` — the tick itself still runs on `interval_secs`, still refreshes
`iam_outbox_parked_rows` (the dead-letter backlog gauge), and still increments
`iam_outbox_retention_ticks_total` either way. So if this alert fires, `enabled = false` is never
an innocent explanation for it — silence here always means the maintainer task has actually
stopped doing anything at all, ticking included.

**Likely causes:** the maintainer task panicked/exited without bringing down the process; the task
is stuck on a long-running or lock-contended `DELETE` against `event_outbox` (contention with the
*relay* is structurally impossible — the sweep predicates and the relay's poll predicate are
provably disjoint, per the module's own doc comment — but contention from a long-running manual
operator query against the same table is not); or the shutdown-watch fired unexpectedly and the
loop exited but the process didn't restart.

**Confirm:**
1. Verify the IAM process is actually up (`up{job="iam"} == 1`) — if it's down instead, this is
   really a `TargetDown` situation.
2. Check `iam_outbox_parked_rows` — frozen rather than moving corroborates a genuinely stalled
   tick, since that gauge is refreshed as the last step of every tick, successful or not.
3. IAM logs for a panic, an unhandled error, or the tick's own `warn!`s (`outbox published-row
   sweep failed; will retry next tick`, `outbox parked-row sweep failed; will retry next tick`,
   `outbox parked-row gauge query failed`) around the time ticks stopped.
4. Check for long-running/blocked queries against `event_outbox` on the Postgres side
   (`pg_stat_activity`).

**Remediation:**
- If the task has genuinely wedged, a **process restart** of `paigasus-iam` is the fastest
  recovery — the maintainer re-spawns on boot and resumes on its normal `interval_secs` cadence;
  `event_outbox` rows are durable in Postgres, so nothing is lost by restarting.
- If a Postgres-side lock/hang caused the stall, resolving that may let the existing task recover
  without a restart — check whether ticks resume before restarting the service.
- **`DELETE` alone does not shrink `event_outbox`'s on-disk footprint.** Deleting rows only marks
  their space reclaimable; autovacuum reclaims it asynchronously into the table's free space map
  (available for future inserts, not a smaller file on disk). After a long stall, the first sweep
  once ticking resumes may need to retire an unusually large accumulated backlog — bounded per tick
  by `batch_size * max_batches_per_tick`, so a huge backlog drains over several ticks rather than
  in one. If disk pressure is acute, a manual `VACUUM event_outbox;` reclaims space faster than
  waiting on autovacuum's own schedule; `VACUUM FULL event_outbox;` reclaims it fully but takes an
  **exclusive lock**, so run it only in a maintenance window, never casually against a live table.

### `IamOutboxRetentionErroring` — the retention sweep had a recent error (warning)

**Meaning.** `increase(iam_outbox_retention_ticks_total{result="error"}[6h]) > 0` for 2h — at
least one `PgOutboxMaintainer` tick has errored on the named target in the last 6 hours. This is
a **different failure mode from `IamOutboxRetentionStalled` above, and the two are deliberately
separate alerts**: that one sums `result="ok"` and `result="error"` together, so it can only tell
you the maintainer has stopped ticking at all — a sweep that ticks every hour but fails one of
its steps *every single time* looks perfectly healthy to it (the tick count keeps advancing).
Before this alert existed, the only signal for that failure mode was a `warn!` log line nobody
was necessarily watching, while `event_outbox` grew without bound underneath it.

**`enabled = false` does NOT cause this alert — internalize that before you page on it.** Setting
`[outbox.retention].enabled = false` only skips the two `DELETE` steps inside `tick`; the tick
still runs, still refreshes `iam_outbox_parked_rows`, and still reports `result="ok"` (see
`PgOutboxMaintainer::tick`: `errored` is only ever set by an actual failure, never by the
`enabled` flag). So a firing `IamOutboxRetentionErroring` always means a **real** failure in one
of the tick's steps — the published-row sweep, the parked-row sweep, or the parked-row gauge
query — never an operator's intentional pause.

**`for: 2h` is a time-to-page bound, not proof of repeated failure — read this before assuming a
firing alert means "erroring for 2+ hours."** `increase(...[6h]) > 0` cannot distinguish a single
error tick that already recovered from one still recurring: once any error lands in the 6h
window the condition stays true for nearly the whole window regardless of what happens
afterward, so `for: 2h` only delays the page by up to 2 hours relative to the first error — it
does not require a second one. A genuinely one-off, already-resolved blip can still trip this
alert around the 2-hour mark and will self-resolve a few hours later once that sample ages out of
the 6h window; a sweep erroring on every tick (the case this alert exists for) will still be
erroring when you look, and keeps re-firing until it's fixed.

**Likely causes:** a Postgres-side permission or connectivity problem specific to `event_outbox`
(so other queries against other tables keep working while this fails); a lock/statement-timeout
being hit repeatedly on the same `DELETE`/count query (contention from a long-running manual
operator query against `event_outbox`, most plausibly); or a `published_days`/`parked_days` value
large enough to overflow `DateTime`'s representable range (`PgOutboxMaintainer::cutoff` degrades
that to a logged, counted error rather than a panic — see its doc comment).

**Confirm:**
1. IAM logs for the tick's own `warn!`s — `outbox published-row sweep failed; will retry next
   tick`, `outbox parked-row sweep failed; will retry next tick`, `outbox parked-row gauge query
   failed` — which pinpoint which step is failing and (via the logged `error`) why.
2. Check `iam_outbox_parked_rows` — if the gauge query is the failing step, this value goes stale
   rather than merely growing, which narrows the cause.
3. Check for long-running/blocked queries or a permissions change against `event_outbox` on the
   Postgres side (`pg_stat_activity`, recent `GRANT`/`REVOKE` history).
4. Confirm `[outbox.retention].published_days`/`parked_days` are the values you expect — an
   accidental near-`u32::MAX` value degrades to a logged `Overflow` error every tick, which reads
   identically to a Postgres-side failure in this alert alone; the log line names which cutoff
   overflowed.

**Remediation:**
- Fix the underlying Postgres-side issue (restore connectivity/permissions, resolve the blocking
  query); the maintainer needs no restart to recover — the very next tick tries again on its
  normal `interval_secs` cadence.
- If a misconfigured `published_days`/`parked_days` is the cause, correct it in `iam.toml` /
  `IAM_OUTBOX__RETENTION__*` and redeploy.
- Once fixed, expect this alert to keep firing for up to ~6 hours after the last error tick
  (until that sample ages out of the window) even though the sweep is healthy again — that is
  the same window-driven lag `IamOutboxRetentionStalled` has, not a sign the fix didn't take;
  corroborate with `iam_outbox_parked_rows` moving again and a fresh absence of the `warn!` lines
  above.

### `IamOutboxDeadLetterBacklog` — dead letters are awaiting an operator (warning)

**Meaning.** `max by (job) (iam_outbox_parked_rows) > 0` for 1h — at least one `event_outbox` row
has sat parked for over an hour and nobody has replayed or discarded it. This complements
`IamOutboxEventsParked` above: that alert fires the moment something *just* parked (a 15-minute
increase window); this one fires when a parked backlog has gone **unattended** for an hour,
regardless of when the rows originally parked.

**`max by (job)` is required here, not cosmetic — a bare `sum()` panel or alert would be wrong by
a factor of the replica count.** Every IAM replica runs its own `PgOutboxMaintainer`, and every
replica's sweep queries the *same* `event_outbox` table and sets the *same* global parked-row count
on its own gauge — so N replicas emit N **identical** series for one underlying fact, not N
independent counts to add together. `sum()` across them would report N× the real backlog, and a
bare `iam_outbox_parked_rows > 0` with no aggregation at all would page once per replica for a
single condition. The Grafana backlog panel (§3) uses the identical `max by (job)` aggregation for
the same reason — see §2.2's metric-catalog entry too.

**Likely causes:** the same causes as `IamOutboxEventsParked` above, just left unresolved for over
an hour — either a genuine payload/writer bug nobody has triaged yet, or a since-resolved outage
whose parked backlog nobody has bulk-replayed.

**Confirm:** `GET /v1/outbox/dead-letters?limit=200` (Root-only) to list what's actually parked.
`list` has no ordering knob — it is always **newest first** (`ORDER BY id DESC`), keyset-paginated
via `cursor`/`next_cursor`; to find the OLDEST parked rows, page forward with `cursor` until the
response is shorter than `limit` (the last page), or narrow with `parked_from`/`parked_to` and
inspect the tail of that window. Use the break-glass SQL under `IamOutboxEventsParked` above
(`ORDER BY occurred_at`) if the HTTP API itself is unreachable.

**Remediation:** see the full remediation playbook under `IamOutboxEventsParked` above — replay a
single row, bulk-replay a filtered set (`max_rows` required), or discard with a recorded
reconciliation plan. This alert exists purely to make sure a parked backlog doesn't sit forgotten;
it does not introduce a different recovery path from the one documented there.

### `IamGrpcHighErrorRate` — elevated non-OK gRPC status ratio (critical)

**Meaning.** More than 5% of IAM's gRPC responses (over a 5m window, sustained for 10m) carried a
non-`ok` `grpc_status`. This alert exists as a **separate** rule from `IamHighErrorRate` because
gRPC failures are carried in a response **trailer** (`grpc-status`), not the HTTP status line —
every gRPC response is HTTP `200` at the transport level, so `IamHighErrorRate`'s HTTP 5xx ratio
is structurally blind to gRPC failures. `iam_grpc_requests_total{grpc_status!="ok"}` is the only
place this shows up. The gateway's `IntrospectApiKey`/`IsAuthorized` calls into IAM are the
hottest gRPC path in normal operation, so this alert is often the earliest signal of an IAM-side
problem affecting the gateway.

**Likely causes:** a spike in legitimate `permission_denied` (denial volume, not a bug),
`unauthenticated` (bad/expired credentials being presented), `unavailable` (IAM's own
dependencies — Postgres, Redis — degraded), or `internal` (a genuine bug/exception).

**Confirm:** break down by `grpc_status` and `service`/`method` — 
`sum by (grpc_status, service, method) (rate(iam_grpc_requests_total{grpc_status!="ok"}[5m]))` —
to see which status dominates and on which RPC.

**Remediation:** status-dependent — `unavailable` points at IAM's own Postgres/Redis health
(check those services first); `internal` needs IAM log correlation to find the underlying
exception; a `permission_denied`/`unauthenticated` spike may be legitimate (see
`IamDenialAuditDrops` above for the audit-trail angle) or may indicate a misbehaving/compromised
client that should be investigated/revoked.

Before SMA-937, the gateway readiness probe added about 2 `unauthenticated` calls per minute for
each gateway replica to this ratio. That traffic stops now. The gateway calls the gRPC health
service instead.

### `IamGrpcHealthNotServing` — IAM gRPC health is NOT_SERVING (critical)

**Meaning.** Every scraped IAM replica has reported `iam_grpc_health_serving == 0` for at least
2 minutes. The expression is `max by (job) (max_over_time(iam_grpc_health_serving[2m])) == 0`.
The gauge is `0` while IAM migrates. It is also `0` after `health.db_failure_threshold` database
pings fail in a row. A missing series is not `NOT_SERVING`. If a replica is down or not scraped,
this alert does not fire. After a recovery, the alert can take up to 2 minutes to resolve.

**What happens next.** The gateway `/readyz` calls the IAM gRPC health on each poll. It answers
503 when IAM reports `NOT_SERVING`. So every gateway replica can leave the balancer together
while the IAM database is down. `GatewayIamDependencyUnavailable`, `GatewayHighErrorRate` and
`IamGrpcHighErrorRate` stop or resolve when no gateway receives traffic. This alert is the signal
for that case.

**Timing.** IAM reports `NOT_SERVING` 10 s to 15 s after the database fails, plus up to 2 s for
the last ping timeout. The gateway leaves the balancer after `periodSeconds x failureThreshold` of
the operator's probe. For example, 30 s x 3 is up to about 90 s. IAM recovers within 5 s after the
database returns. Then the probe needs `successThreshold` good polls.

**Log lines on IAM** (`adapters/db_health.rs`):

- WARN `database health ping failed`, with the fields `kind` (`timeout` or `error`) and `error`.
  This line shows the first failure only.
- DEBUG `database health ping failed again` for each later failure.
- WARN `gRPC health is NOT_SERVING: the database ping failed`, with the field `failures`.
- INFO `gRPC health is SERVING again: the database ping succeeded`.
- WARN `health.db_monitor_enabled = false: gRPC health does not follow the database`, at boot,
  when the switch is off.

A paused or hung database logs `kind="timeout"`. A DNS lookup that does not answer also logs
`kind="timeout"`. A refused connection or a failed DNS lookup logs `kind="error"`, and the field
`error` shows the cause. The monitor uses its own single connection, not a pool, and does not
retry. If a ping fails or times out, IAM closes that connection, and the next ping opens a new
one. So a stalled connection, for example after a database failover to a new address, does not
block the next pings. Find more detail in the database itself and in the IAM WARN log line
`readiness check failed: database ping error` (field `error`). IAM HTTP `/readyz` answers
`{"status":"unready"}` only.

**Log lines on the gateway:**

- WARN `gateway readiness: not ready, IAM health check failed`, with the field `cause`. The value
  is `not_serving`, `connect`, or the gRPC code name, for example `Unavailable`.
- INFO `gateway readiness: ready again, IAM health is SERVING`.

The gateway writes one line for each change of state, not one line for each poll.

**First checks.**

1. Call IAM HTTP `/readyz`. It pings the database on each call and shows if the ping fails now.
   The cause is in the IAM WARN log line `readiness check failed: database ping error`, field
   `error`.
2. Check the database: is it up, reachable, and not paused or out of connections?
3. Check whether IAM is migrating. A migration also gives `NOT_SERVING`. A boot that fails on NATS
   does too: see "NATS backend: boot hard-fails…" above.
4. Check `iam_grpc_health_serving` for each `instance`.

**Emergency switch.** If the monitor removes every gateway replica for a wrong reason, set
`health.db_monitor_enabled = false` (`IAM_HEALTH__DB_MONITOR_ENABLED=false`) and restart IAM.
gRPC health then stays `SERVING` after the install and does not follow the database. Use the
switch for a short time only. The monitor settings are `health.db_ping_interval_ms` (5000),
`health.db_ping_timeout_ms` (2000) and `health.db_failure_threshold` (3).

### `IamGrpcCertificateReloadFailing` — the gRPC certificate cannot be reloaded (warning)

**Meaning.** `increase(iam_grpc_tls_reload_failures_total[3m]) > 0` for 15 minutes on one replica.
IAM reads `grpc_tls.cert_path` and `grpc_tls.key_path` every 60 s. Each attempt that fails keeps
the old certificate. IAM does not stop. New connections get the old certificate until it expires.
Open connections are not affected. One failed attempt does not fire this alert: a read between the
two halves of an update is that case, and the next attempt repairs it.

**Confirm.** Find the ERROR log line `the gRPC certificate was not replaced`. The field `error` has
the path of the file and the cause:

- the file cannot be read;
- the file holds no certificate or no private key, or it is not valid PEM;
- a certificate cannot be parsed;
- the key does not match the first certificate of the certificate file (the leaf must come first);
- the leaf is not valid now (expired, or not valid yet).

**Remediation.** Repair the source of the files, for example the Secret or the certificate issuer.
No restart is necessary. IAM loads the new pair at the next attempt and writes the INFO line
`loaded a new gRPC certificate` with the new expiry time.

Do not restart IAM to repair this. IAM does not start when it cannot read or parse a file, or when
the key does not match. With a leaf that is not valid now, IAM starts and gives that leaf to
clients, who refuse it.

**Loading the rules.** The Helm chart ships no IAM alert rules and no IAM ServiceMonitor. A chart
operator must load `ops/observability/prometheus/rules/iam.rules.yml` by hand.

### `IamGrpcCertificateExpiringSoon` — the gRPC certificate expires soon (warning)

**Meaning.** The certificate that a replica gives to new gRPC connections expires in less than
24 hours, or it has expired. The expression is
`min by (job, instance) (iam_grpc_tls_certificate_expiry_timestamp_seconds) - time() < 86400`.
After the expiry, the gateway and every other gRPC client refuse the certificate.

**Confirm.** Read the gauge for each `instance`. Then look at `iam_grpc_tls_reload_failures_total`.
If it goes up, the new certificate is on disk but IAM refuses it: see
`IamGrpcCertificateReloadFailing` above. If it is flat, the files did not change: the certificate
issuer did not renew, or the renewed file did not reach the pod.

**Remediation.** Renew the certificate. IAM loads it in at most 60 s after the file changes, with no
restart.

**Limit of the threshold.** 24 hours is a starting point. A certificate that lives 24 hours or less
fires this alert all the time, so set another threshold for a short-lived certificate.

**Loading the rules.** The Helm chart ships no IAM alert rules and no IAM ServiceMonitor. A chart
operator must load `ops/observability/prometheus/rules/iam.rules.yml` by hand.

### `IamAuthzRedisCacheBypassed` — authz is bypassing the Redis decision cache (critical)

**Meaning.** `sum(rate(iam_authz_decisions_total{cache="bypass"}[5m])) > 0` sustained for 10m —
authz has been computing decisions with the decision cache **bypassed entirely**. That label is
emitted on exactly one condition (`cedar_authorizer.rs` step 3): the Redis-backed
entity-generation counter read **errored**, so no cache key could be built.

**Mind the arithmetic before you reason about duration.** `for: 10m` on a `rate(…[5m])`
expression does *not* mean ten straight minutes of bypassing. `rate()` keeps returning `> 0` for
a full 5m after the **last** bypass sample falls inside its window, so a bypass window of only
**~5 minutes** already satisfies `for: 10m`. Read a firing alert as "the Redis backend has been
unhealthy for at least ~5 minutes", not ten. That is still far longer than a single failover
blip, which is all the `for:` clause is there to filter — the 10m value is deliberate and stays.

Decisions throughout remain **correct** — they are computed against the in-memory snapshot
compiled from **Postgres**, which is the authoritative policy set (see "Authz availability
posture" below) — and, since SMA-473 capped the reconnect retry budget, **fast**: ~0.2–0.6 s per
decision and ~0.3–0.8 s per authz-mutating request, up to ~1.2 s for a gated cross-principal
decision, against ~19–28 s, ~28 s and ~38–57 s respectively before the cap. This alert exists
precisely *because* those two facts mean nothing else
will tell you: correct, prompt answers produce no error-rate signal and no client timeouts.

**NOTE — `authz.cache.backend = "memory"` makes this alert go SILENT, not fire.** On the memory
backend the generation counters are in-process and can never fail to be read, so `cache="bypass"`
is never emitted and the series does not exist at all. `rate()`/`sum()` over an absent series
return an **empty** vector, the `> 0` comparison has nothing to evaluate, and the rule stays quiet
forever. Memory is also the **default** backend. This is the same trap as
`audit.retention.enabled = false` for `IamAuditPartitionMaintenanceStalled`: assert the backend at
deploy time rather than expecting the alert to tell you which one you are running.

**Likely causes:** Redis is down or unreachable (process stopped, container gone, network
partition); credentials or TLS were rejected (`authz.cache.redis_url` wrong or rotated); a
proxy/failover in front of Redis is refusing connections; Redis is unresponsive enough to blow the
500 ms `response_timeout` (a fork/save stall, a long-running command, heavy `maxmemory` pressure);
or Redis 7 client eviction (`maxmemory-clients`) dropped IAM's connection.

Note what is *not* in this list: **`maxmemory` rejecting or evicting keys**, neither of which can
fire this alert. The read behind `cache="bypass"` is normally a plain `GET`
(`Generations::read`), which is `readonly fast` and **not** `denyoom` — it keeps succeeding at `maxmemory` even under
`noeviction`, where it is the `INCR` that bumps the counter which gets `OOM command not
allowed`, and a failed bump is swallowed (see "Revocation freshness" below), never bypassed.
**Since SMA-474 there is one exception:** when the read detects a rewind it issues a repairing
`INCRBY`, which *is* `denyoom` — so under `maxmemory` pressure the repair can be rejected. That
does not bypass either: a rejected repair falls back to a process-local generation and is
counted as `iam_authz_generation_rewinds_total{outcome="repair_failed"}`. An *evicted* counter
is likewise a **missing** key, which no longer reads back as a silently wrong `0` — it is
detected and repaired, and `IamAuthzGenerationRewound` fires. Both are real failure modes, just
not this one; see the `maxmemory-policy` mandate below.

**Blast radius while firing.** There is no decision cache and no entity-slice cache, so every
decision pays a raw Postgres entity-slice load; a revoke's `policy_gen` bump is swallowed, so
revocation freshness falls back to the TTL backstop (~31 s at the defaults). If the *same* Redis
also backs `api_keys.introspect_cache`, cross-replica API-key revocation stops being global and
degrades to per-replica TTL; and if it also backs `authn.jwks_cache.backend = "redis"` — which is
fail-closed by design — **every token-authenticated request 503s** for the duration (API-key
authentication fails open onto Postgres and keeps working). That last shape is
the one that *will* also trip `IamHighErrorRate`/`IamGrpcHighErrorRate`. (Each cache has its own
`redis_url`, so a deployment that splits them may see only a subset of this.)

**Confirm:**
1. Verify the IAM process is actually up (`up{job="iam"} == 1`) — if it is down instead, this is
   really a `TargetDown` situation.
2. Compare `sum(rate(iam_authz_decisions_total{cache="bypass"}[5m]))` against
   `{cache="hit"}`/`{cache="miss"}` — an all-bypass mix is a total Redis outage, a partial one
   points at intermittent connectivity or a failover in progress.
3. Check IAM logs for `cedar_authorizer: entity generation counter unreadable` and, if a Redis
   JWKS cache is configured, `redis jwks cache error`.
4. Reach Redis directly from the IAM host to separate "Redis is down" from "IAM cannot reach a
   healthy Redis". Do **not** paste `authz.cache.redis_url` into `redis-cli -u` — that URL
   carries the password, and a `-u` argument lands in shell history and in every `ps` listing
   on the box. Pass the secret out of band and only the non-secret parts on the command line:
   `REDISCLI_AUTH="$REDIS_PASSWORD" redis-cli -h <host> -p <port> PING`.
5. **Check Postgres connection-pool headroom** — this is the failure mode SMA-473 newly
   enables. Every bypassed decision pays a raw entity-slice load against Postgres, and the old
   19–28 s retry stall was also an accidental ~50× throttle on how fast those loads could be
   issued. With the cap in place there is no throttle: during an outage the *uncached* decision
   rate hitting Postgres is your **full** request rate. Nothing here is silent — pool saturation
   surfaces as 5xx and trips `IamHighErrorRate` — but if this alert and `IamHighErrorRate` are
   firing together, suspect the pool before you suspect a second, independent fault. Watch pool
   acquire waits/timeouts and Postgres `pg_stat_activity` counts, and size or shed accordingly
   until Redis is back.

**Remediation:** restore Redis — that is the only fix. There is **no config-only workaround**:
`authz.cache.backend = "memory"` removes the dependency but is **single-replica only** (its caches
and counters are per-process, so two replicas would never invalidate each other), and switching
backends needs a redeploy anyway. If the cause is memory pressure rather than an outage, relieve
it *and* check `maxmemory-policy` per the mandate below — under `allkeys-*` the counters will have
been rewinding, which since SMA-474 shows up as `IamAuthzGenerationRewound` rather than passing
silently. Note that memory pressure also rejects the repairing `INCRBY` itself
(`outcome="repair_failed"`), so a fleet under sustained pressure loses cross-replica cache
sharing until it is relieved. Nothing about the decision path needs manual repair afterwards:
the caches repopulate on their own, the snapshot recovers on generation *inequality*, and a
rewound counter is repaired forward automatically. The one exception is
`iam_authz_generation_rewinds_total{outcome="ceiling"}` — a counter within a factor of two of
`i64::MAX`, which cannot be repaired further.

<a id="ceiling-remediation"></a>
**Ceiling remediation (manual, three steps — all three are required):**

1. Delete every key in the `iam:authz:slice:*` and `iam:authz:dec:*` namespaces. Do this
   **first**: it is what makes step 3 safe, because the fleet comes back at generation `0` into
   an empty key space.

   **`DEL` does not expand globs.** `DEL iam:authz:slice:*` deletes a key *literally named*
   `iam:authz:slice:*`, finds nothing, and reports success — which is worse than failing, because
   step 3's safety argument assumes the namespaces are empty. Iterate with `SCAN` and delete in
   batches with `UNLINK`, which frees the keys on a background thread rather than blocking the
   server:

   **Target the configured Redis explicitly.** A bare `redis-cli` talks to `127.0.0.1:6379`
   db `0`, so on a jump host it will happily sweep — or fail to sweep — the wrong instance while
   reporting success. Bind host, port and database on every command, exactly as the confirm step
   for `IamAuthzRedisCacheBypassed` above does, and note that the `xargs` child needs the same
   flags as the scan:

   ```bash
   # Same host/port/db as the confirm step above. Do NOT paste authz.cache.redis_url into -u.
   RC="redis-cli -h <host> -p <port> -n <db>"
   export REDISCLI_AUTH="$REDIS_PASSWORD"

   $RC --scan --pattern 'iam:authz:slice:*' | xargs -r -n 500 $RC UNLINK
   $RC --scan --pattern 'iam:authz:dec:*'   | xargs -r -n 500 $RC UNLINK
   ```

   Then re-run both `--scan` commands and confirm each returns nothing before moving to step 2.
   Never use `KEYS` for this — it blocks the server for the whole sweep.

   **The sweep does not have to be atomic, and the replicas do not have to be stopped.** `SCAN`
   is not a snapshot, so a live replica can write a cache key between the final scan and step 2 —
   but it cannot write one that matters here. A ceiling-state replica is serving its *own*
   process-local generation (a value near `i64::MAX/2`), so every key it writes during the window
   lands in that key space, never in generation `0`'s. The fleet returns to `0` only after step 3
   restarts it, at which point those stragglers are in a disjoint space and simply age out at
   their TTL. Quiescing the fleet would convert a rare, non-urgent condition into an authz outage
   for no correctness gain, which is the opposite of the posture in "Authz availability" above.
2. `SET iam:authz:policy_gen 0` and `SET iam:authz:entity_gen 0`.

   **Re-check both values once the roll-restart in step 3 is underway.** If any replica was *not*
   yet at the ceiling, its next read sees `0` far below its own mark, takes the repair path, and
   `INCRBY`s the counter straight back off `0`. The end state is then that value rather than `0`,
   and step 1's "comes back at generation `0`" no longer describes it. Re-run step 2 if you want
   the tidier end state.

   The value it lands on is `mark + 1000000`, which is beyond every generation **that replica**
   has observed — but that is a process-local guarantee, not a fleet-wide one. A replica whose
   mark lags the fleet maximum badly enough can in principle land inside a generation another
   replica has live entries under. That residue is the documented limit of a process-local
   high-water mark (design §3.4: the jump reduces the window by roughly six orders of magnitude,
   it does not eliminate it), and any collision it does cause is bounded by the same
   `slice_cache_ttl_secs + decision_cache_ttl_secs` window as an unrepaired rewind. That bound is
   on the *duration*; it is **not** a proof that repairing is always at least as safe as not
   repairing. A badly lagging replica can land on a generation another replica is still using,
   where the un-repaired rewound value might have been a long-dead key space — so for that
   replica, in that window, the repair can be the riskier of the two. What makes the trade worth
   taking is that the lag is sub-second for any replica serving traffic, while an un-repaired
   rewind is hazardous for every replica at once. Eliminating the residue needs a durable
   generation floor, which is SMA-475. During
   *this* procedure the exposure is smaller still, because the fleet is being restarted onto
   fresh marks anyway.
3. **Roll-restart the IAM replicas.** Not optional, and not merely hygiene. The ceiling is a
   property of each process's *own* high-water mark, which lives in memory and is untouched by
   anything you do to Redis — so after step 2 every running replica reads `0`, sees it far below
   its own mark, takes the ceiling arm again, and keeps serving its own process-local generation
   with no cross-replica cache sharing. Only a restart resets the marks to `0`. Skipping this step
   leaves the alert firing and the fleet fragmented, with Redis looking healthy.

### `IamAuthzGenerationRewound` — a Redis authz generation counter rewound (warning)

**Meaning.** `sum by (counter, outcome) (increase(iam_authz_generation_rewinds_total[15m])) > 0`
for 5m — at least one of the two Redis-backed generation counters (`iam:authz:policy_gen` /
`iam:authz:entity_gen`) was read back **below** what this process had already observed
(SMA-474). `Generations` (`adapters/authz/generation.rs`) keeps a process-local high-water mark
per counter; an observation below it is a rewind — the key was evicted (`reason="missing"`,
reading back as Redis's missing-key `0`) or came back at a lower non-zero value from a failover
to a stale replica (`reason="lower"`). This is `warning`, not `critical`, and deliberately so:
the mechanism self-heals (see Blast radius below), and — per Triage below — most of the possible
causes are entirely benign.

**Confirm:**
1. `CONFIG GET maxmemory-policy` — the `maxmemory-policy` mandate below is the single most likely
   explanation for a *repeated* firing; a `volatile-*` policy fixes it at the root.
2. Break down by
   `sum by (counter, outcome, reason) (increase(iam_authz_generation_rewinds_total[15m]))` to see
   which counter rewound, whether the repair succeeded (`repaired`), was rejected
   (`repair_failed`), or hit the ceiling (`ceiling`), and whether the key vanished (`missing`) or
   came back lower (`lower`).

**Triage the benign vs. hazardous split.** A rewind has five possible causes, and the split is
not by cause name — it is by **whether the cache key spaces died with the counter**.

*Benign (cold cache, not stale):* a `FLUSHALL`, a restart without persistence, and a failover to
an **empty** replica. All three are whole-Redis loss, so they also destroy `iam:authz:slice:*`
and `iam:authz:dec:*` — `AppState::new` wires the generations, the slice cache and the decision
cache off the same Redis connection — leaving nothing stale to re-enter.

*Hazardous (caches survive):* selective eviction of just the two generation keys under
`allkeys-*`, **and a failover to a stale but non-empty replica**. The second one is easy to miss
because it does not look like data loss at all: the replica answers normally, returns a *lower*
generation (`reason="lower"`), and still holds cache entries written under the generations it is
reporting — so a repair that lands short of clearing them can re-enter a still-live key space
(§3.4 of the design doc). Note this is the one cause that presents as `lower` rather than
`missing`, which makes the `reason` label the fastest way to spot it.

**So triage on the caches, not the cause.** Check whether `iam:authz:slice:*` and
`iam:authz:dec:*` are also empty. If they are, this was whole-Redis loss — benign. If they
survived, treat it as hazardous regardless of which cause you suspect, and read the blast-radius
paragraph below.

**Blast radius.** All three outcomes land the observing replica `REWIND_JUMP = 1_000_000`
generations past everything **that process** has observed. That is the residue described in the
triage paragraph above and in the `maxmemory-policy` mandate below: the jump reduces the chance of
landing back in a live key space by roughly six orders of magnitude, it does **not** eliminate it
— a replica that has not read the counter in a very long time (a canary held out of the load
balancer, say) can still in principle repair into the live band. Read "disjoint" below as "disjoint
from what this replica has seen", never as a guarantee against the rest of the fleet. Structural
elimination is SMA-475.

- `outcome="repaired"` — self-heals, and it is the only outcome that heals the *fleet*: the jump
  landed in Redis, so every other replica converges on it. No action needed beyond the mandate.
- `outcome="repair_failed"` — Redis rejected the repairing `INCRBY` (most likely `maxmemory`
  OOM), so nothing was written and only this replica moved. It serves a process-local
  generation: disjoint from its own recent key space (subject to the residue above), but it stops
  sharing cache entries with the rest of the fleet until Redis accepts writes again — see the
  `IamAuthzRedisCacheBypassed` remediation above.
- `outcome="ceiling"` — the repair *delta* would overflow Redis's i64 counter (the high-water mark
  is within a factor of two of `i64::MAX`), so no `INCRBY` is even attempted. The replica serves
  the same shape of process-local generation as `repair_failed` — it does **not** replay its own
  high-water mark — but unlike `repair_failed` this cannot self-heal when Redis recovers, because
  nothing about Redis is what is wrong. It needs the three-step
  [ceiling remediation](#ceiling-remediation) above, **including the rolling restart**.

**Remediation:** set `maxmemory-policy` to a `volatile-*` value (the mandate below) — that is
what stops selective eviction of the two generation keys from happening at all. A `repaired` or
`repair_failed` occurrence needs no other action beyond that; a `ceiling` occurrence needs the
[three-step manual remediation](#ceiling-remediation) above.

### `IamJitProvisioningFailures` — IAM refused just-in-time provisioning (warning)

**Meaning.** `sum by (job, defect) (increase(iam_jit_provisioning_failures_total[15m])) > 0`,
`for: 0m` (SMA-706). IAM refused to provision a new identity on its first login (SMA-698). On
HTTP, IAM answered `403 provisioning-failed`. On gRPC, IAM answered `PermissionDenied` with the
reason `provisioning-failed`. One refused request fires the alert at the first rule evaluation
after the next scrape (but see "When the alert is silent" below).
The alert stays active for about 15 minutes after the last refusal. The counter counts refused
requests, not users. One user with a bad token makes several refused requests, because a console
session makes several IAM calls. This is `warning`: a refusal blocks one user's first login, but
IAM itself is healthy.

**Confirm:**
1. Read the IAM log. Find the `warn` line that starts with `just-in-time provisioning failed`.
   It has the fields `defect` and `issuer`. For `missing_email` it also has `email_claim`
   (`absent` or `invalid`). The line never contains the email, the subject or the token.
2. The log rate limit is per replica. Each replica writes at most one line per issuer and defect
   in 10 s. The field `suppressed` gives the number of refusals since the last line. So the line
   count is lower than the counter.
3. Break down the rate:
   `sum by (job, defect) (increase(iam_jit_provisioning_failures_total[15m]))`.

**Likely causes (`missing_email`):**
- The issuer's client does not map the `email` claim into the ACCESS token. IAM reads the access
  token, not the ID token.
- The user has no email at the identity provider.
- The email is not a valid address (`email_claim=invalid`).
- A machine client sends a client-credentials token from an issuer that has JIT enabled. Such a
  token has no email, so every call counts.

**Remediation (`missing_email`):** add an `email` mapper for the access token to the issuer's
client, or set the user's email at the identity provider. A machine client must use an issuer
that has JIT disabled, or it must be provisioned in a different way.

**Likely causes (`email_conflict`):** another IAM user already has this email. IAM does not link
identities by email (the "no auto-link by email" rule, D5). The email match is exact and
case-sensitive (the unique key on `"user".email`; `Email::parse` does not change the letter
case). So two emails that differ only in letter case make a second user, not a conflict. The
causes are:
- The same person signs in through a second issuer.
- A user was made with `POST /v1/users` or gRPC `CreateUser`. Such a user has no external
  identity. JIT does not link by email, so this person's first login fails every time.
- The configured issuer string changed, for example when the identity provider moved to a new
  URL. The stored `(issuer, subject)` pairs in `external_identity` then do not match, so every
  returning user gets `email_conflict` at the same time. A sudden high rate for many users is
  this case.
- The identity provider gave the same person a new `sub`, for example after the user was deleted
  and made again, or after a realm import.
- An email moved from one person to another at the identity provider.

**Remediation (`email_conflict`):**
1. Get the email from the user or from the identity provider's login events. The IAM log does
   not contain it.
2. If the issuer URL changed, IAM accepts only a token whose `iss` equals the configured issuer.
   Restoring the old issuer string alone makes IAM refuse every token, including users with a
   working link. Use one of these two options instead:
   - Make the identity provider issue the old `iss` again, for example with Keycloak's hostname
     or frontend URL setting. Then restore `oidc.issuer` to the old value.
   - Or keep the new issuer, and move the stored keys in one statement:
     `UPDATE external_identity SET issuer = '<new>', updated_at = now() WHERE issuer = '<old>';`.
     Also update any `zones.iam.backend.bootstrapAdmins` entries that name the old issuer.
     Use this option only when the new issuer is the same identity provider realm at a new
     URL. Before you run the statement, confirm that the identity provider keeps the same `sub`
     for every user after the change. A check of some users is not enough proof. If you cannot
     confirm it for every user, or if the new issuer is a different realm or a different
     identity provider, one `subject` value can name a different person. Then the statement
     gives that person the old account. In that case, do not run it. Use step 4 for each user.
3. If the email is wrong at the identity provider, correct it there.
4. Otherwise use the IAM identity-link API (SMA-712). Each call needs `platform_admin`, or an
   explicit grant of its Cedar action: `GetUser` for the find, `LinkExternalIdentity`,
   `UnlinkExternalIdentity` and `ChangeUserEmail` for the writes. Each write needs a `reason`.
   Write a ticket number and what you confirmed. The examples use these variables:

   ```bash
   IAM=https://iam.example.com        # the IAM HTTP base URL
   TOKEN=<an access token of a platform_admin>
   ```

   1. **Find the IAM user.** The call gives the principal and its linked identities. The email
      goes in the body, not the URL.

      ```bash
      curl -sS -X POST "$IAM/v1/users/find-by-email" \
        -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
        --data '{"email": "person@example.com"}'
      ```

      `prn` is `prn:pgs:iam:::principal/<principal-uuid>`. The routes below use the
      `<principal-uuid>` part. A `404 not-found` means that no user has the email.
   2. **Get the new `(issuer, subject)`.** The `issuer` is the configured
      `authn.issuers[].issuer` of the identity provider that the person used. It must be exactly
      equal to it, or the call gives `400 unknown-issuer`. For Keycloak, the `subject` is the
      user ID on the user's page in the admin console. For another identity provider, read its
      documentation for where the `sub` claim value is shown. The identity provider might use a
      pairwise `sub` and not show it. Then the person can read the `sub` claim from a token that
      the identity provider issued to them. Never guess a value.
   3. **Decide the case.** Compare the person at the identity provider with the IAM user from
      step 4.1:
      - C1. The IAM user has no identities, and the person is the one for whom `CreateUser` made
        the user.
      - C2. The IAM user has an identity at another issuer, and both identity-provider accounts
        belong to the same person.
      - C3. The IAM user has an identity at the same issuer with a different `sub`. The identity
        provider confirms that the old account was deleted, or imported again for the same
        person.
      - C4. The identity provider confirms that the email now belongs to a different person than
        the IAM user.
      - If you cannot confirm one of these, stop. Do not make a link.
   4. **Act.**
      - C1, C2: link the identity. A `201` is a new link. A `200` means that the user already
        had this identity (a safe retry).

        ```bash
        curl -sS -X POST "$IAM/v1/users/<principal-uuid>/external-identities" \
          -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
          --data '{"issuer": "https://idp.example.com/realms/main", "subject": "<sub>", "reason": "INC-1234: second issuer, confirmed by phone"}'
        ```

        A `409 external-identity-exists` means that another user holds the identity. There is
        no implicit move: unlink it from that user first, which gives two audit records.
      - C3: link the new `sub` with the call above. Then unlink the old `sub`. The old `sub`
        would give `email_conflict` again if the identity provider ever issued it.

        ```bash
        curl -sS -X POST "$IAM/v1/users/<principal-uuid>/external-identities/<identity-id>/unlink" \
          -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
          --data '{"reason": "INC-1234: realm import gave a new sub, old sub is dead"}'
        ```

        `<identity-id>` is the `id` of the old identity in the step 4.1 result. The call gives
        `204`. A repeated unlink gives `404 not-found`, also when the first call succeeded and
        only its response was lost. You cannot unlink the identity that you used to sign in:
        that gives `409 cannot-unlink-own-identity`.
      - C4: change the email of the old user. If the old person has no new email, use a unique
        address that can never be delivered: `<principal-uuid>@example.invalid`. JIT then makes
        a new user for the new person at the next login. The old user keeps its identities.

        ```bash
        curl -sS -X POST "$IAM/v1/users/<principal-uuid>/email" \
          -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
          --data '{"email": "<principal-uuid>@example.invalid", "reason": "INC-1234: the identity provider moved the email to another person"}'
        ```

        A `409 email-conflict` means that another user has the email. The match is exact and
        case-sensitive, the same as JIT.
   5. **Reverse a wrong link.** Unlink it with the C3 call. Then read the audit log for the user
      to see the time of the link.

      Always set `from` and `to` in these queries. The audit query applies a time window:

      - When you set neither `from` nor `to`, the query reads only the last
        `audit.query_default_window_days` days (default 90). An older link does not show.
      - When you set only one of them, or both, the span is at most
        `audit.query_max_window_days` days (default 366). The query moves a `from` that is
        older than that limit forward, and it does not tell you.

      So for a link that can be older than the window, read the history in steps. Query one
      span, then move `from` and `to` back by one span, and query again.

      ```bash
      curl -sS -G "$IAM/v1/audit" -H "Authorization: Bearer $TOKEN" \
        --data-urlencode "resource=prn:pgs:iam:::principal/<principal-uuid>" \
        --data-urlencode "from=<span start, RFC 3339>" \
        --data-urlencode "to=<span end, RFC 3339>"
      ```

      After the link, both people act as one principal. No row shows which person made a
      change. The audit log holds only committed writes and denials. It does not hold reads.

      To see what the principal did after the link, query by actor. Set `from` to the time of
      the link and `to` to a time at most `audit.query_max_window_days` days later. Then move the
      span forward until `to` is the current time:

      ```bash
      curl -sS -G "$IAM/v1/audit" -H "Authorization: Bearer $TOKEN" \
        --data-urlencode "actor=prn:pgs:iam:::principal/<principal-uuid>" \
        --data-urlencode "from=<link occurred_at>" \
        --data-urlencode "to=<span end, RFC 3339>"
      ```

   `CreateUser` plus a link is also the way to add a user on an issuer that has JIT disabled.

   The issuer URL change case (step 2) keeps its guarded SQL statement. SMA-712 does not cover
   it.

**Warning.** A link can bring back the account-takeover risk that rule D5 prevents. JIT never
links by email. Only an operator call makes a link. For C1 to C3, confirm that the identity is
the same person before you link it. For C4, confirm at the identity provider that the email now
belongs to the new person. For every case, also confirm that the identity provider verifies
emails. Also know these facts:

- `LinkExternalIdentity` is equal to `platform_admin` in power. A holder can link an identity
  that it controls to any `platform_admin` user, or link a `zones.iam.backend.bootstrapAdmins`
  key to itself. Either way it becomes `platform_admin`. Do not grant the action to anyone who
  must not hold `platform_admin`.
- `UnlinkExternalIdentity` alone can lock out any user. An unlink of the last identity of a user
  locks that user out until a new link exists. A repeated unlink gives `404`. An unlinked user
  still counts as an admin of its nodes. This is not true at Root: an unlinked user does not count
  as a platform administrator there. IAM permits the unlink of the last platform administrator.
  Then nobody can sign in as `platform_admin`, except through a `bootstrapAdmins` key. See
  [Replace or contain the last admin of a node](#replace-or-contain-the-last-admin-of-a-node-sma-932).
- An unlink of a `bootstrapAdmins` key does not revoke the `platform_admin` grant that the key
  seeded. A new link of that key gives a second user the grant.
- A caller that signed in with an API key has no identity, so the own-identity guard does not
  apply to it. It can unlink the identity of the last human admin. Recovery then needs SQL.
- The audit log holds the `reason`, the email and the subject of each change. These are
  personal data. `ListAuditLog` restricts who can read them.
- **Orphan user.** When JIT wins a race with a link, or when a second issuer sent a different
  email, JIT makes a duplicate orphan user. No API removes or disables it. It holds its email,
  so that email cannot go to another user until SQL changes it.
- To disable the three write calls without a binary revert, add a static Cedar `forbid`
  policy. It overrides the `platform_admin` permit:

  ```bash
  curl -sS -X POST "$IAM/v1/authz/policies" \
    -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    --data '{"policy_id": "disable-identity-link-writes", "kind": "static", "source": "forbid(principal, action in [Pgs::Iam::Action::\"LinkExternalIdentity\", Pgs::Iam::Action::\"UnlinkExternalIdentity\", Pgs::Iam::Action::\"ChangeUserEmail\"], resource);", "description": "SMA-712: identity-link writes are disabled"}'
  ```

  To enable them again, delete it: `curl -sS -X DELETE "$IAM/v1/authz/policies/disable-identity-link-writes" -H "Authorization: Bearer $TOKEN"`.

**When the alert is silent:**
- **The first refusal of a new series.** IAM primes both series at zero before it serves. But
  Prometheus reads the zero only at its first scrape. If a refusal happens before that scrape,
  and the series is new to Prometheus, the first scraped value is already above zero. Then
  `increase()` uses that value as its baseline, and the alert does not fire for that refusal. A
  later refusal fires it as usual. A series is new after a fresh install, and after each pod start
  with pod-level service discovery. The chart runs IAM with `replicas: 1` and `maxSurge: 0`, so
  every rollout opens this gap for one scrape interval. Only an extra rule branch could close it,
  and that branch fires falsely after a Prometheus data gap. The SMA-706 spec, section 7, has the
  details:
  `docs/superpowers/specs/2026-09-27-sma-706-jit-failure-alert-design.md`.
- **Metrics are off** (`metrics.enabled = false`). `/metrics` is not mounted. If Prometheus still
  scrapes the target, the scrape fails and `TargetDown` fires.
- **A JIT-disabled issuer.** IAM returns `identity-not-provisioned` and does not count it
  (SMA-707). IAM writes an `info` line for the refusal instead. The line starts with
  `request refused: the identity is not provisioned` and names the issuer.
- **An IAM binary older than SMA-698.** The series does not exist.

### Invitations and the invite link (SMA-974)

**Meaning.** An admin invites a person by email. IAM makes a one-time link token and stores only
its hash. The person opens the link, logs in, and accepts. The first login never applies an
invite since IAM `0.8.0`. IAM sends no email, and IAM makes no account at the IdP.

**Log lines.** No line holds an email, a token or a hash.
- IAM writes one `warn` line at boot for each of the settings `accept_invitations` and
  `assume_email_verified` that is set. Both settings are deprecated and have no effect. Remove them
  from the IAM configuration. The chart value `oidc.assumeEmailVerified` sets the second one.

**Audit actions.**
- `CreateInvitation`. The actor is the inviter. The detail has `invitation_id`, `email` and
  `role_key`. A create no longer refuses an email that a user already has.
- `RenewInvitationLink`. The actor is the admin who renews. The old link stops working.
- `CancelInvitation`. The actor is the admin. A cancel that removes no row writes no record.
- `AcceptInvitation`. The actor is the person who accepts. A success writes the outcome `allowed`.
  A refusal writes the outcome `denied`, and the detail has `reason`. The reason is one of the
  `invitation-*` error reasons, such as `invitation-email-mismatch`,
  `invitation-email-not-verified`, `invitation-node-archived`,
  `invitation-inviter-not-permitted` or `invitation-org-membership-required`. A refused accept
  does not change the invite, so the person can try again with the right account. An unknown or
  an expired token writes no record, because no invite exists to point to.
- A successful accept also writes the records of `AttachMembership` and `GrantRole`, as a direct
  call writes them. The actor is the person who accepts. The detail also has `invitation_id`,
  `invited_by` and `source: "invitation"`.
- IAM no longer writes `ApplyInvitation`. A record of this action in the audit log is from IAM
  `0.7.0` or earlier.

**Policy generation.** After the commit, IAM bumps the policy generation and waits for it. So the
next request of the person sees the new role.

**Known limits.**
1. **Rule of the email.** IAM compares the invite email with the `email` claim of the access
   token, or with the stored user email when the claim is absent. IAM accepts an absent
   `email_verified` claim. With an IdP that allows unverified self-registration and sends no
   claim, a person who has the link can register the invited email and accept. See
   `docs/ops/RUNBOOK-chart.md` § 6 for the Zitadel steps that close this.
2. **An inviter who loses a right.** IAM checks the rights of the inviter outside the
   transaction. A right that the admin revokes in that window does not stop the commit. A later
   accept then fails with `invitation-inviter-not-permitted`, and the admin makes a new invite.
3. **A person with no user row.** An issuer with JIT off refuses the login of such a person, so
   the person cannot open the accept page.

### Replace or contain the last admin of a node (SMA-932)

**Meaning.** `RevokeRole` gives `409 last-admin` (gRPC `FAILED_PRECONDITION`) when the grant
belongs to the last active admin of a node. The rule covers `org_admin` at an organization,
`team_admin` at a team and `project_admin` at a project. Nobody can bypass it, also not a
`platform_admin`. A disabled holder, such as an archived service account, does not count. An
admin of a higher node does not count.

**At Root (SMA-1120).** The rule also covers `platform_admin` at Root, with the same code. The text of
the error is "no other active user with a linked identity holds platform_admin; grant it to one
first". The count is stricter there. Another holder counts only when it is a **user**, is active, and
has a linked identity. A service account does not count, also when it holds `platform_admin`. The count
does not read custom policies: a `forbid` policy can take the rights of a holder who counts.

**Rotate a service account that holds `platform_admin`.** If no person holds the role, IAM refuses the
revoke with `last-admin`, also when a second service account holds the role. First grant
`platform_admin` to a user with a linked identity. Then revoke the grant of the service account. Use the
steps of "Replace an admin" below. To stop a compromised service account at once, archive it: IAM
permits the archive, and then also the revoke, because a disabled holder does not count. A rotation of
only the API key needs no revoke.

The first direct `team_admin` or `project_admin` can be replaced, not removed. While that holder
is active, IAM refuses the revoke until another active principal holds the role.

`$IAM` and `$TOKEN` are the variables of the identity-link steps in
[`IamJitProvisioningFailures`](#iamjitprovisioningfailures--iam-refused-just-in-time-provisioning-warning).

**Replace an admin:**
1. List the admins of the node. Note the `id` of the old grant. For a team use `team_admin`, and
   for a project use `project_admin`, here and in step 2. For Root use `platform_admin`, and use the
   Root PRN `prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000` as `<node-prn>`.

   ```bash
   curl -sS -G "$IAM/v1/authz/role-grants" -H "Authorization: Bearer $TOKEN" \
     --data-urlencode "scope_prn=<node-prn>" --data-urlencode "role_key=org_admin" \
     --data-urlencode "limit=200"
   ```
2. Grant the role to the new admin (`GrantRole`).

   ```bash
   curl -sS -X POST "$IAM/v1/authz/role-grants" \
     -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
     --data '{"principal_prn": "<new-admin-prn>", "role_key": "org_admin", "scope_prn": "<node-prn>"}'
   ```
3. Make sure that the new admin can sign in. At Root, IAM checks only that a linked identity exists.
   At a node, IAM does not check this. A user with no linked identity still counts as an admin there. A
   service account with no valid API key also counts there. So IAM can permit the revoke of the last
   admin who can sign in.
4. Revoke the old grant (`RevokeRole`).

   ```bash
   curl -sS -w '%{http_code}\n' -X DELETE "$IAM/v1/authz/role-grants/<grant-id>" \
     -H "Authorization: Bearer $TOKEN"
   ```

   Make sure that the status is `204`. Any other status means that the grant can still exist.

**Contain a compromised platform administrator.** The steps below also apply at Root. Do them in this
order: remove the `bootstrapAdmins` key of the user and restart IAM, unlink its identities, grant
`platform_admin` to another user with a linked identity, then revoke the old grant. IAM refuses the
revoke until the other user holds the role. If the compromised user is the only platform administrator,
do not unlink before a second person can act: after the unlink, nobody can grant the role, and only a
`bootstrapAdmins` key gives it again.

**Contain a compromised last admin.** Stop the access **before** you grant the role to another
principal. Otherwise the compromised admin can revoke the new grant first. Your revoke then gives
`last-admin`.

1. Stop the access.
   - **Service account:** archive it (`ArchiveServiceAccount`). IAM then refuses all its API keys.

     ```bash
     curl -sS -w '%{http_code}\n' -X DELETE "$IAM/v1/service-accounts/<principal-uuid>" \
       -H "Authorization: Bearer $TOKEN"
     ```

     Make sure that the status is `204`. With any other status, do **not** continue: the account
     can still be active. Correct the cause and send the request again. A repeat is safe.

     Then wait for `api_keys.introspect_cache.ttl_secs` (default 30 s). A cached key can work
     until then, for example on another replica with the `memory` cache.
   - **User:** first look for a `zones.iam.backend.bootstrapAdmins` key of this user. If there is
     one, remove it from the configuration and restart IAM **before** you unlink. Otherwise the user
     can sign in with a changed email, and JIT gives the new user a `platform_admin` grant. The
     removal of the key does not revoke a grant.

     Then, as a `platform_admin`, find the user with `POST /v1/users/find-by-email`. Unlink
     every entry of `external_identities` with
     `POST /v1/users/<principal-uuid>/external-identities/<identity-id>/unlink`. The body needs a
     `reason`, as in the C3 example above. Then find the user again, and check that
     `external_identities` is empty.

     IAM reads the identity on each request. So a live access token stops at the next request. A
     request that IAM already accepted can finish.

     IAM refuses a new login while the email is the same. With a different email, JIT can make a
     new user. That user does not have the old grants.
2. Find and remove other access that the compromised admin made. An admin can grant roles to other
   principals, and can issue API keys for service accounts. Step 1 does not remove them.
   - Read the audit log by `actor`, as in "Reverse a wrong link" above. An audit row of `GrantRole`
     does not name the principal that got the role. Only the grant list names it.
   - List the grants of the node and of each node below it, without `role_key`. If the user had a
     `bootstrapAdmins` key, also list the `platform_admin` grants at Root. A list returns 50
     rows when you send no `limit`. Send `limit=200`, the maximum. Then increase `offset` by 200
     until a page has fewer than 200 rows.
   - Stop the access of each unexpected holder as in step 1. Then revoke its grants. Revoke each
     unexpected API key. Do this **before** step 3: such a holder can revoke the new grant too.
   - If IAM refuses one of these revokes with `last-admin`, do step 3 first. Then revoke again.
3. Do steps 2 to 4 of "Replace an admin".
4. Remove the other grants and the memberships of the compromised user in the organization. An
   unlinked user stays active. While it has a membership or a grant there, an agent run for that
   user still passes the principal check at its start.

### A policy that IAM refuses (SMA-1120)

IAM compiles all stored policies together. So `PutPolicy` and `DeletePolicy` refuse a change that would
stop IAM, or that would take away the control from its caller. A refusal changes nothing.

| Code | HTTP and gRPC | Meaning | What to do |
|---|---|---|---|
| `policy-invalid` | `400`, `INVALID_ARGUMENT` | The policy load cannot compile the text. Examples: two statements in one policy, an empty text, a syntax error, or an id of the form `grant:<uuid>`, which IAM keeps for role grants. | Send one statement in each policy. Use a different id. |
| `policy-self-lockout` | `409`, `FAILED_PRECONDITION` | After the change, **you** could not call `PutPolicy` or `DeletePolicy` at Root. Examples: a `forbid` that covers you, or the delete of the only `permit` that gives you the right. | Make the `forbid` narrower, or ask another platform administrator to make the change. |
| `system-immutable` | `409`, `FAILED_PRECONDITION` | The stored policy is a system policy, or `PutPolicy` names an id that IAM keeps for its own policies. | Do not change it. For a new policy, use a different id. `DeletePolicy` can delete a row at such an id when the row has `system = false`. |
| `store-unavailable` | `503`, `UNAVAILABLE`, with a retry time of 5 s | A different transaction holds a lock that the change needs. IAM waits up to 5 s for a different policy change or revoke that runs now. Then it waits only 100 ms for each other lock, for example the row of the policy. At COMMIT it waits up to 5 s again, for example for the notification queue of the database server. `RevokeRole` of `platform_admin` at Root can give it too. | Send the request again. If the error stays, look for a database session with an open transaction. |

The check protects only the caller. A policy can still lock out all **other** platform administrators.
Then the author of the policy is the only one who can delete it.

If two callers create one policy id at the same time, the second call is an update. Before SMA-1120 it
gave `policy-conflict` when the text was different.

**Recover when a `forbid` stops everyone.** A policy of an older version, or a row written with SQL, can
do this. No API call can then delete it.

1. Find the policy. `system = false` leaves out the policies that IAM owns:

   ```sql
   SELECT policy_id, source, updated_at FROM policy WHERE system = false ORDER BY updated_at DESC;
   ```
2. Save the row. Then delete exactly this one: `DELETE FROM policy WHERE policy_id = '<policy-id>';`.
   Commit at once: while your transaction is open, a policy write of the same row fails after 100 ms
   with the retryable error `store-unavailable`. It does not delay a write of a different policy or a
   revoke.
3. Restart IAM. The change with SQL does not tell a running IAM to load the policies again.

#### Before the upgrade to the version with these guards

The new version does not repair a stored row that does not compile. Look for such a row first:

- The log line `policy_snapshot: reload failed; keeping the last-good snapshot` shows one. It can also
  show a database fault, so read its error.
- An IAM process that started with the current rows has no such row, because a failed first load stops
  the start.
- An id of the reserved form is one of the causes:

  ```sql
  SELECT policy_id FROM policy WHERE policy_id LIKE 'grant:%';
  ```

  Such a row stops the load only while the grant with that id exists. Delete the row first. Do not
  revoke the grant first: without the grant, the row is a policy that IAM applies, also a `forbid`.

A `platform_admin` can delete such a row with `DeletePolicy` while IAM still runs with its last-good
snapshot. A second bad row does not stop the delete. After a failed start, delete the row with SQL.

### `IamRedisBreakerOpen` — Redis circuit breaker is not closed (warning)

**Meaning.** `max by (job, role) (iam_redis_breaker_state{role!="jwks"}) != 0` sustained for 2m —
the per-connection Redis circuit breaker (SMA-476) for `role` (`authz`, or `api_keys` when that
cache holds its own connection) has read Open or HalfOpen for at least 2 minutes, not just a
momentary probe. `!= 0`
rather than `== 2` (open) is deliberate: the gauge legitimately reads `1` (half_open) while a probe
is in flight, and comparing on the exact open value with a `for:` clause could reset every time a
scrape happened to land during a probe. `max by (job, role)` because the gauge is **per-replica** —
every replica sets its own copy, so `sum()` would add unrelated replicas' states together.
`role="jwks"` is deliberately excluded — see `IamJwksRedisBreakerOpen` below, paged separately at
critical severity because that path is fail-closed.

**What this means for correctness: nothing.** `authz` and `api_keys` are both fail-open handles —
while their breaker is open, `RedisDecisionCache`/`SliceCache`/`RedisApiKeyCache` calls
short-circuit instantly instead of dialling, and every affected decision or lookup falls through to
Postgres. This is the same underlying condition `IamAuthzRedisCacheBypassed` above surfaces via a
decision-cache label; this alert observes it via the breaker's own state instead, and is the more
direct signal of the two.

**Likely causes — distinguish these, because the fix differs:**
- **Redis is genuinely down or unreachable** (stopped, network partition, connections refused) —
  fix Redis; nothing in IAM resolves this on its own.
- **The backend is intermittently unhealthy (flapping)** rather than cleanly down — see
  `IamRedisBreakerFlapping` below. A single firing of this alert does not distinguish a clean
  outage from a flapping one; only the transitions counter does.
- **The breaker is stuck open** — it has read non-closed for far longer than the ~6 s worst-case
  recovery bound documented above, or every `HalfOpen` probe keeps failing even though Redis itself
  looks reachable. **Check credentials before you check reachability**: redis-rs's
  `reconnect_if_io_error!` only replaces the memoized connection future on an IO-class error, so an
  `AuthenticationFailed` (a rotated password) leaves it stale forever — the breaker's classifier
  still counts that as a failure, so a stuck-open breaker from a bad credential looks identical to
  an outage from the gauge alone.

**Confirm:** `PING` Redis directly from the IAM host (see the credential-handling note under
`IamAuthzRedisCacheBypassed` above — never pass a secret-bearing URL on the command line); check
IAM logs for `redis circuit breaker open` and any authentication errors; compare
`iam_redis_breaker_transitions_total{role="<role>", to="open"}` (substitute the alert's own `role`
label) over the same window — one transition that has not since closed points at stuck-open (check
credentials), several point at flapping.

**Remediation:** restore Redis reachability if that is the cause — the breaker re-probes
automatically once it clears, no IAM-side action needed. If the cause is a rejected credential,
fixing it is **not** sufficient by itself: fix the credential (`authz.cache.redis_url` /
`api_keys.introspect_cache.redis_url`) **and** restart the process — the memoized failed connection
future is never replaced without one, so a credential fix alone leaves the breaker stuck open
indefinitely (see "A blackholed Redis is the residual" above).

### `IamJwksRedisBreakerOpen` — JWKS Redis circuit breaker is not closed, token auth is failing closed (critical)

**Meaning.** `max by (job, role) (iam_redis_breaker_state{role="jwks"}) != 0` sustained for 1m —
the JWKS Redis breaker has read Open or HalfOpen for at least a minute. Unlike the two fail-open
roles above, `RedisJwksCache` fails **closed** (unchanged posture, SMA-476 D9): every Redis error
maps to `AuthnError::Unavailable`, and `JwksProvider::key_for` consults the cache on every token
validation. So while this fires, **every token-authenticated request 503s** — API-key
authentication is unaffected, it fails open onto Postgres — for as long as the breaker stays
non-closed, plus up to the ~6 s recovery bound (see "Authz availability posture" above) after Redis
itself comes back. The short `for: 1m`, versus 2m/10m elsewhere, reflects that this is a total
outage of one auth path, not a graceful degradation: page immediately, do not wait for
corroboration from `IamHighErrorRate`.

**Likely causes, Confirm, and Remediation:** identical triage to `IamRedisBreakerOpen` above —
Redis down, a rejected/rotated credential (check this first if the breaker looks stuck open), or a
flapping backend (`IamRedisBreakerFlapping` below). The only difference is blast radius: this is a
**total token-auth outage**, not a cache bypass. There is no config-only mitigation for the outage
window itself — `authn.jwks_cache.backend = "memory"` removes the dependency entirely but needs a
redeploy and is single-replica-appropriate only, so it is not a live incident response.

### `IamRedisBreakerFlapping` — Redis circuit breaker is flapping (warning)

**Meaning.** `max by (job, role) (increase(iam_redis_breaker_transitions_total{to="open"}[10m])) >
5` — the breaker for `role` opened more than five times in the last 10 minutes. This exists because
neither breaker-state alert above can see a breaker that opens and re-closes **inside one scrape
interval**: `OPEN_DURATION` is 2 s while Prometheus scrapes every 15–30 s, so a breaker opening for
2 s every 30 s — chronically sick, exactly the condition worth catching early — is sampled at `0`
in most scrapes and neither `for:` clause above ever holds. The transitions counter is the only
artifact that survives a sub-scrape-interval open window, which is why this rule watches it instead
of the gauge (`for: 0m` — the `increase()` window already provides the debounce).

**What this means: the backend is intermittently unhealthy, not cleanly down.** Each open costs one
recovery window against whichever caller tripped it (a cache-bypass window for `authz`/`api_keys`,
a 503 window for `jwks`) — five-plus of those in 10 minutes is a materially worse user-facing
experience than one clean outage of the same total duration, because it repeats without settling.

**Likely causes:** a Redis under memory or CPU pressure that intermittently misses its
`response_timeout` (500 ms) or `connection_timeout` (1 s); a flapping network path or a
load-balancer/proxy in front of Redis; Redis client eviction (`maxmemory-clients`) repeatedly
dropping IAM's connection; or ordinary connection churn crossing `FAILURE_THRESHOLD` (3
consecutive) periodically — see `IamRedisBreakerOpen` above for why 3 is a low bar under real
concurrency.

**Confirm:** graph `iam_redis_breaker_transitions_total{role="<role>", to="open"}` (substitute the
alert's own `role` label) as a rate/increase to see the actual cadence; correlate against Redis-side
metrics (memory, CPU, connected-clients) and any proxy/load-balancer health checks in front of it;
rule out a client-eviction loop via Redis's own `CLIENT LIST` output and eviction logs.

**Remediation:** stabilize the backend (relieve memory/CPU pressure, fix the flapping network path,
address client eviction) — this is a Redis-health problem, not something to fix IAM-side. Do not
conflate this with `IamRedisBreakerOpen`/`IamJwksRedisBreakerOpen`'s "Redis is genuinely down" case:
those two triage toward "is Redis reachable at all", this one toward "why does Redis keep becoming
briefly unreachable".

### `IamHighErrorRate` / `GatewayHighErrorRate` — elevated HTTP 5xx ratio (critical)

**Meaning.** More than 5% of HTTP responses on the respective service's main router were `5xx`
over a 5m window, sustained for 10m.

**Confirm:** break down by `route` — `sum by (route) (rate(iam_http_requests_total{status_class="5xx"}[5m]))`
(swap `iam_http_requests_total` for `gateway_http_requests_total`) — to isolate which endpoint is
failing, then correlate with service logs for that route/time window.

**Remediation:** route-dependent; for the gateway specifically, cross-check
`GatewayIamDependencyUnavailable` and `GatewayUpstreamErrors` below first — a gateway 5xx spike
is very often a downstream (IAM or OpenAI) problem surfacing at the gateway's own HTTP layer,
not a gateway bug.

### `GatewayIamDependencyUnavailable` — gateway can't reach IAM (critical)

**Meaning.** `gateway_iam_calls_total{result="unavailable"}` is incrementing — the gateway's auth
middleware (`require_iam_auth` on the chat path, or `require_authenticated` on the SMA-505
capability-discovery path) is getting transport-level failures calling IAM's
`IntrospectApiKey`/`IsAuthorized`/`Introspect` gRPC endpoints, which the gateway maps to a `503`
(retryable) to its own callers, deliberately distinct from `401`/`403` so client SDKs don't treat
it as a fatal auth failure. The vendor key test makes the same calls and `ListModelCredentials`. Its
failures count here too, with the same `503`.

**Confirm:** is IAM up (`up{job="iam"} == 1`)? Is the gateway's `iam.grpc_addr` correct and
network-reachable from wherever the gateway is running? Check IAM's own health
(`IamHighErrorRate`/`IamGrpcHighErrorRate`/`TargetDown`) for a root cause on IAM's side.

**Remediation:** this is fundamentally an availability-coupling issue — **every gateway request
needs IAM** (gateway-m0 design §4.1), so gateway health during an IAM outage is bounded by IAM's
own recovery. Restore IAM connectivity/health; there is no gateway-side fallback in M0 (a
combined introspect-and-authorize RPC and reduced IAM coupling are noted follow-ups, §6).

An IAM that accepts the connection and then does not answer also counts here. The key
`iam.call_timeout_ms` (default 2000, range 100 to 30000) limits the authentication and
authorization calls. A call that exceeds it gives a `503`. The audited check of the decision export
gets 2 s more, because IAM waits up to 2 s for its audit write after the decision. The policy
fetches use `tool_policy.load_timeout_ms`. They take only the TCP connect limit and the TLS
handshake limit from this key. One request can make up to three IAM calls in sequence (the API key
check, the OIDC token check and the authorization). So the total wait of one request can be more
than one limit.

The gateway also counts the gRPC codes `Cancelled` and `Unknown` as `unavailable`. A call gets one
of them when the peer closes the connection during the call.

The IAM channel sends an HTTP/2 keep-alive PING after 10 s without traffic, and it closes the
connection when no answer comes within 5 s. So after a silent connection loss the gateway needs at
most about 15 s to close the dead connection, and the next call opens a new connection. A proxy
between the gateway and IAM must allow one PING in 10 s.

Since SMA-937, the `/readyz` route of the gateway calls the IAM gRPC health service
(`grpc.health.v1.Health/Check`, service `""`). The old `READYZ_PROBE_TOKEN` is gone. The route
answers 503 when IAM reports `NOT_SERVING` and for every error, including `Unauthenticated` and
`PermissionDenied`. IAM reports `NOT_SERVING` 10 s to 15 s (plus up to 2 s) after its database
fails. So the gateway leaves the balancer when the IAM database is down. The removal takes
`periodSeconds x failureThreshold` of the operator's probe, for example 30 s x 3, up to about
90 s. Recovery takes up to 5 s at IAM, then `successThreshold` probes.

When every gateway replica has left the balancer, no traffic reaches the gateway. Then
`GatewayIamDependencyUnavailable`, `GatewayHighErrorRate` and `IamGrpcHighErrorRate` stop or
resolve. The alert `IamGrpcHealthNotServing` covers this case. See its entry above.

### `GatewayUpstreamErrors` — elevated OpenAI upstream 5xx ratio (warning)

**Meaning.** More than 5% of `gateway_upstream_requests_total` carried `status_class="5xx"` over
a 5m window, sustained for 10m — OpenAI itself is returning server errors to a meaningful
fraction of requests. Remember the TTFB caveat (§2.3): this only sees upstream failures that
happen at/before the response head; a mid-stream SSE error is invisible to this metric.

**Confirm/remediate:** check OpenAI's own status page / your account's usage dashboard; this is
typically not actionable on the gateway side beyond confirming it isn't a gateway-side
malformed-request pattern (check `gateway_upstream_requests_total{status_class="4xx"}` isn't
also elevated, which would point at a gateway bug instead).

### `GatewayLimitsRedisBreakerOpen` — the limits Redis breaker is not closed (warning)

**Meaning.** The gateway's limits Redis circuit breaker (`gateway_redis_breaker_state{role="limits"}`)
has been open or half-open for 2m. While it is, every chat request is admitted with no rate
limit and no budget, and its tokens are not charged (fail-open, SMA-677 D10). The exposure is the
rate limit of the upstream, for the whole length of the outage.

**Confirm:** is the limits Redis up and reachable from the gateway? Does `limits.redis_url`
reach the primary? Read `gateway_limit_store_unavailable_total` by `kind`.

**Remediation:** see "Gateway limits: fail-open and Redis requirements" below.

### `GatewayLimitStoreUnavailable` — limit store calls are failing (warning)

**Meaning.** At least one limit-store call failed in the last 10m. It also fires on an outage
shorter than a scrape interval, and on `kind="server"` and `kind="decode"`, which never open the
breaker. `op="check"`: requests were admitted with no limit. `op="charge"`: tokens were not counted.

**Confirm:** the `kind` label. `io` — Redis is down or unreachable (also logged at `warn`).
`server` — Redis answered with an error, for example `OOM` under `noeviction` (the instance is
full) or `READONLY` (the URL reaches a replica); logged at `error`. `decode` — a reply of the
wrong shape; logged at `error`, and a defect. The log lines are rate-limited to one per
(operation, kind) per 10 s and carry the count of suppressed events.

**Remediation:** see the next section.

### `GatewayLimitUnscopedRequests` — a request scope names no organization (warning)

**Meaning.** In the last 10m the gateway received at least one inference request whose scope PRN names
no organization. No org limit and no budget can apply to such a request. With an org rate or a
budget configured, the caller gets `500 internal`. With only a principal rate, the request is
admitted. The expected value of the counter is 0. The counter exists only when the `[limits]` table
sets a limit.

**Confirm:** read the `warn` line `chat request scope names no organization`. It gives the
principal and the scope of the first request in each 10 s window. Use the counter for the number,
because the log line is rate-limited. These are the causes, in the order to check them:

1. An API key with the root scope is used for inference.
2. The scope PRN is one that the gateway cannot parse.
3. An IAM defect.

**Remediation:** give the caller a key with an org, team or project scope. If the scope names an
org, treat it as a defect.

### Gateway limits: fail-open and Redis requirements

**Fail-open (SMA-677 D10).** Fail-open means that the gateway admits a request when the limit
store fails. With `[limits] backend = "redis"`, three Redis states do not stop chat traffic:
- Redis does not answer.
- Redis answers with an error.
- The breaker is open.

In each state the gateway admits the request and charges no tokens.

Readiness (`/readyz`) does not check Redis, on purpose. A Redis check there would take every
replica out of the balancer during a Redis outage. To find the spend that fail-open did not
charge, search the `chat completion metered` lines with `outcome="store_unavailable"`. Their
`org` and `tokens` fields hold it.

**Boot needs Redis (D17).** A gateway with `backend = "redis"` connects at boot. It does not
start while Redis is down, so a wrong URL or password shows at deploy time. During a Redis
outage, a new replica cannot start. A scale-up or a rollout therefore cannot finish.

**An empty `[limits]` table (D11).** A `[limits]` table with no limit value set builds no store
and opens no Redis connection. No limit applies. The gateway writes one `info` line:
`[limits] is set, but no limit is configured`. This is true for `backend = "redis"` also, so
Redis is not needed in this case.

**Redis requirements (D21).** A lost or evicted budget key reads as zero, which silently resets
that org's budget. So:
1. Use a dedicated Redis instance for limits. This is the strongest option. At least use a
   dedicated logical database, for example `redis://host:6379/2`. It separates the keys but
   not the memory pool.
2. Set `maxmemory-policy noeviction`, or keep enough headroom that eviction never runs. Under
   `noeviction` a full instance refuses writes with `OOM`, which shows as `kind="server"`. Under an
   `allkeys-*` or `volatile-*` policy, Redis evicts budget keys silently (every limit key has a TTL).
3. Turn on AOF (`appendonly yes`) if budgets must survive a Redis restart. With no persistence,
   a restart resets every budget and rate count. With RDB only, a restart loses the charges
   since the last snapshot.
4. Replication is asynchronous: a failover can lose the last charges (an under-count).
5. The URL must always reach the primary. Use a single node, or a service address that moves
   on failover. Redis Cluster is not supported. The minimum Redis version is 6.2.

**Other known limits.** Requests that are in flight when the budget runs out still complete.
Their tokens go over the budget (D7). Replicas with different `[[limits.org]]` lists apply
different limits to one shared count.

Clock skew between replicas moves the rate estimate by about the skew divided by 60 s, as a share of one window. A client
that does not send `stream_options.include_usage` is charged an estimate. The exception is a chat
stream of a model with "Ask for usage in chat streams" (`RUNBOOK-model-credentials.md`, section
12.3).

**Latency when Redis is unreachable (D20).** The first three requests that meet an unreachable
Redis each wait about 2.1 s. Then the breaker opens.

### Gateway decision log

The decision log (SMA-755) records one event for each tool-call decision. The gateway writes the
event to a Redis stream. The relay reads the stream and publishes to the JetStream stream
`GATEWAY_DECISIONS`. A failure of the decision log never stops or changes a tool call. The cost is
a gap in the audit trail. The five alerts below cover the gaps.

#### `GatewayDecisionLogDrops` (warning)

**Meaning.** The gateway dropped decision events in the last 15m. The alert does not count
`reason="shutdown"`, because each deploy can drop the events that are still in the queue.

**Confirm:** read `gateway_decision_log_dropped_total` by `reason`. `queue_full`: the writer
is slower than the decisions. `redis_unavailable`, `write_error` and `breaker_open`: Redis is down
or slow. `backlog_full`: the stream holds `stream_max_len` entries, because the relay does not
publish. `publish_rejected` and `redis_deleted`: see the relay logs. The log line
`the relay rejects an event that JetStream cannot take` has a `class` and a `code`.
`class="message_too_large"` (code 10054): the event is above `max-msg-size`. `header_too_large`
(10097) and `stream_sealed` (10109) name their code. `jetstream_rejected`: another JetStream code
that rejects the message; read `code`. `other`: an error with no JetStream code, for example an
invalid subject. A failed `send_publish` with no JetStream code (a closed client, a closed ack
semaphore, or a PubAck that does not parse) is also `other`: the relay deletes those events and
counts them as `publish_rejected`. `permission_violation` and `max_payload_exceeded` name their cause. A full disk or
a JetStream that is not available is not a rejection: the relay keeps those events in Redis.

**Remediation:** make Redis healthy, or make the relay healthy (see `GatewayDecisionLogRelayStalled`).
Most dropped events are lost. A drop is the signal that the audit trail can have a gap.
Some drops are uncertain write outcomes, not confirmed losses. `write_error` counts a batch whose `XADD`
reply failed, for example a reply timeout. Redis can have stored that batch, and the relay then publishes it.
`shutdown` has two parts. Events that were still in the queue when the drain reached the shutdown deadline
never went to Redis: they are lost. A batch that was in flight when the deadline expired has an unknown
result: Redis can have stored it. The metric does not separate the two parts. The export of the decisions
shows the true gaps.

#### `GatewayDecisionLogRedisReset` (warning)

**Meaning.** The relays found that the Redis decision stream lost entries. Since SMA-821 each relay
compares the Redis stream with a generation record in the NATS KV bucket `GATEWAY_DECISIONS_GEN`. The alert
fires for three cases: Redis lost the stream, Redis lost the consumer group, or Redis went back to an older
state (for example a restore from a snapshot). One incident counts once over all relays.
A restore from a snapshot from before a reset is also detected. Its estimate then means less, because the
last stored sample can be older than the loss.

If only the group was removed (for example `XGROUP DESTROY`), the stream still holds its events. The relay
reads them again and publishes them, so nothing is lost, and the lost estimate overcounts.

**Timing.** The reset is counted at the next KV step. The alert fires up to one sample period (15 s) after
the loss. During a NATS outage no KV step runs. The alert then fires when NATS is back. During the rolling
deploy from SMA-755, an old relay and a new relay can both count one incident, so it can count twice. This
ends when the last old relay stops.

A relay makes the group again only when it reads the stream and gets `NOGROUP`. A relay that holds a
carried batch does not read. This occurs during a publish outage while the KV works: a stream that blocks
the decision subjects, a full JetStream disk, or a refused stream create. If every relay holds a carried
batch, no relay makes the group again, and the KV step finds no group and counts nothing. The count then
waits for the end of the whole publish outage. Two resets inside one NATS outage count once, because the
KV step sees only the generation at the end of the outage.

**Redis setting.** The generation key and the epoch key need `maxmemory-policy noeviction`, like the stream.
If somebody deletes only one of the two keys, the relay counts a false reset or a false loss.

**Limits.** The estimate is the last stored sample, with about 15 s of error. See "Limits of the reset
check" below.

**Confirm:** did Redis restart without persistence, run `FLUSHALL`, restore from a snapshot, evict the key,
or did somebody run `XGROUP DESTROY`? Check the Redis log and the Redis `maxmemory-policy`. It must be
`noeviction` for these keys. `XLEN <prefix>:decisions` and `gateway_decision_log_published_total` show that
the relay works again. They do not show that only the group was lost: Redis can also have lost entries that
no relay held. Use the export of the decisions to find the gaps.

**Remediation:** fix the cause. The export of the decisions shows the gaps.

#### `GatewayDecisionLogGenerationCheckFailing` (warning)

**Meaning.** The Redis reset check against the NATS KV bucket `GATEWAY_DECISIONS_GEN` had errors again
and again for 15 minutes: each 15-minute window had at least one failed check. The alert does not mean that
every check failed. **A failed check does not count a Redis reset, so a reset can be missed.** A check that
passes still counts a reset. The expression reads a 15-minute window, so the alert can stay active up to 15
minutes after the checks pass again. Read `gateway_decision_log_generation_check_errors_total` by `kind`:

- `permission`: the publisher creds do not have the KV grants. Run `PUSH=1 ops/nats/provision-decisions.sh`
  again and deploy the new creds to the gateway. Without `PUSH=1` the script does not push the account.
- `no_bucket`: the bucket does not exist. The relay never makes it. Either nobody provisioned the bucket, or
  somebody deleted it. Make it with `PUSH=1 ops/nats/provision-decisions.sh`. The relay finds the bucket at
  its next KV step. Publishes work while the bucket is missing, but reset detection is stopped. Check the limit of 3 streams for the account: the streams
  `GATEWAY_DECISIONS`, `KV_GATEWAY_DECISIONS_GEN` and `GATEWAY_AGENT_CALLS` use all of them.
- `timeout`: a NATS call did not answer in time. Check the NATS health.
- `redis`: the Redis call of the check failed. Check the Redis memory and the Redis ACL.
- `foreign_writer`: another deployment writes the same KV entry. The deployment rule is broken: two
  gateway deployments must not share one NATS account AND one Redis prefix (the default prefix is
  `paigasus:gateway`). This holds also when each deployment has its own Redis: another DB index on the same
  Redis server does not change the rule. Give the second deployment its own NATS account or its own Redis prefix.
  With `foreign_writer` above 0, a `GatewayDecisionLogRedisReset` at a pod restart is probably false: a
  fresh relay reads the generation of the other deployment as a reset and counts it.
- `other`: read the gateway logs.

**Upgrade order.** First run `PUSH=1 ops/nats/provision-decisions.sh` (the new grants, the new creds and
the bucket). Then deploy the new gateway binary with the new creds. This order is now required for reset
detection: the relay does not make the bucket. Without the bucket, the relay reports `no_bucket` and counts
no reset, and publishes still work. A new binary with old creds fails with `permission` and counts no reset.

#### Limits of the reset check

- NATS loses the KV entry (a lost bucket, a new NATS account). The next KV step writes a new entry and
  counts nothing. A Redis loss in the same window is not counted.
- After a bucket deletion, reset detection stops until an operator runs `PUSH=1 ops/nats/provision-decisions.sh`
  again. The first KV step after the deletion uses the cached handle, so it counts `kind="other"`. Later
  steps count `kind="no_bucket"`. The alert `GatewayDecisionLogGenerationCheckFailing` fires.
- A return of Redis to a state that is newer than the last successful KV write is missed. Example: the last
  KV write stored epoch 10, Redis saved a snapshot with epoch 10 later, and Redis restarted from that
  snapshot. In normal operation the window is about 15 s. During a NATS outage the window lasts for the
  whole outage.
- An operator `XSETID` or `RESTORE ... REPLACE` on the stream key alone keeps both keys. It is not detected.
- During the rolling deploy from SMA-755, a loss of the stream key alone can be missed. An old relay that
  makes the group again writes no new generation, so the new relays count nothing. Only an old relay that
  gets `NOGROUP` first counts the loss. This ends when the last old relay stops.
- A relay that made an ambiguous counting write and stops before its next KV get loses that count.
- The deployment rule is only detected, not prevented (`foreign_writer`). While two deployments share one
  KV entry, each pod restart in either deployment adds one false reset.
- A relay that only loses CAS races keeps an old record of its own last write. After a later restore to
  that generation, it can report a false `foreign_writer` error. Another relay still counts the restore.
- A return to an older generation is missed when the relay that wrote the newer generation has stopped and
  no other relay saw a failed KV step. The `foreign_writer` error and its alert still fire.

#### `GatewayDecisionLogRelayStalled` (warning)

**Meaning.** The Redis stream holds a backlog (`gateway_decision_log_backlog` above 0) and the relay
published none in a 5m window, and this lasts 5m. The alert fires about 10m after the last publish. The second
branch (the backlog is above 50000) also waits 5m, because both branches share one `for`. A burst of events and then no traffic still fires it, because the
backlog stays while the relay is stalled. Every replica samples the same shared stream, so the
alert uses `max` over the replicas, not `sum`. The value 50000 is 50 percent of the
default `stream_max_len`. If you change `stream_max_len`, change the threshold in
`ops/observability/prometheus/rules/gateway.rules.yml` too.

**Confirm:** is NATS reachable from the gateway? Does the `PAIGASUS_GATEWAY` account have disk? Does
the stream `GATEWAY_DECISIONS` exist? The relay makes a missing stream again and keeps the events in Redis
until then (a missing stream is not a rejection). A full disk is not a rejection either. On nats-server 2.10.14
a full server JetStream limit gives PubAck code 10023, and a full account limit gives 10002. A failed store
(10077) and a JetStream that is not available are transient too. The relay keeps the events and tries again.
The relay sends `Nats-Expected-Stream: GATEWAY_DECISIONS`. If another stream holds `gateway.decision.>` (for
example after a drift of `GATEWAY_DECISIONS`), the broker refuses each publish with code 10060 and stores
nothing. The relay logs `another JetStream stream holds the decision subject; the relay keeps the event in
Redis` and keeps the events. Repair the subjects of `GATEWAY_DECISIONS` to stop the stall. Read `gateway_decision_log_publish_seconds` and the relay logs.
When the backlog reaches `stream_max_len`, the gateway drops new events (`backlog_full`).

**Remediation:** make NATS or the account healthy. The relay then publishes the backlog.

#### `GatewayDecisionLogRedisBreakerOpen` (warning)

**Meaning.** The decision-log Redis circuit breaker
(`gateway_redis_breaker_state{role="decision_log"}`) has been open or half-open for 2m. The
gateway drops decision events (`reason="breaker_open"`). Tool calls are not affected, and the limits
are not affected. `GatewayLimitsRedisBreakerOpen` does not fire for this role.

**Confirm:** is the Redis of the decision log up and reachable? See the Redis checks for
`GatewayLimitsRedisBreakerOpen`.

**Remediation:** make Redis healthy. The breaker closes by itself.

#### `GatewayDecisionLogTaskRestarts` (warning)

**Meaning.** A decision-log task (`task="writer"` or `task="relay"`) caught a panic in the last
15m and went on. This is a defect. Events can be lost.

**Confirm:** find the panic in the gateway logs for the `task` label.

**Remediation:** report the defect with the log lines. Do not restart the gateway as a fix. The task
already restarted by itself.

#### Replay of the decision trace with Dogwood 1.2

The export CLI prints this warning with every summary. Dogwood 1.2 checks each replayed call
against the signature of its action. The trace has no tool arguments, so every `request` line has
`input: {}`. A tool whose schema declares a required `context.input` attribute then replays as `DENY`
with the error "nonconforming decision event", whatever the policy says. A `Custom` tool has a required
`context.input_text`. It also replays as `DENY` with "nonconforming request". The temporal slot
attributes of the served schema (`p_<id>_<n>__temporal_<j>`) give the same error. No `dogwood replay`
flag changes this, and replay still exits 0.

**Get the input.** Use the `set.cedar_schema` field of
`GET /v1/organizations/{id}/compiled-tool-policies`. You can also use the whole response body. A body
with `"cedar_schema": null` has no compiled version. Then there is nothing to relax.

**Make the relaxed copy.** Use one of these two commands. The first command also exports the trace. It
writes `acme.log.replay.cedarschema` next to `acme.log`.

```sh
paigasus-gateway decisions export ... --out acme.log --policy-schema schema.json
```

The second command makes the copy only. It does not read NATS.

```sh
paigasus-gateway decisions relax-schema --policy-schema schema.json --out acme.replay.cedarschema
```

**Rule.** Validate against your real schema. Use the relaxed copy only for `dogwood replay`. Do not
deploy the copy.

**Residuals.** Replay of a relaxed copy is not a full proof of the gateway decision.

- A line whose action the schema does not declare replays as `DENY`. The export summary counts these lines only when you give `--policy-schema`.
- Replay supplies `context.input` as `{}`. Some attributes are then missing, for example `context.input.q`
  and `context.input_text`. A `forbid` policy whose evaluation reaches a missing attribute gets an
  evaluation error. Cedar skips that policy. Replay can then `ALLOW` a call that the gateway blocked.
  A policy such as `context.input == {}` still evaluates.
- A revision 1 schema has no `max_severity`. Every call then replays as `DENY`.
- A trace line from a gateway older than schema revision 3 has no `context.request.key`. Against
  a revision 3 schema, every call of such a line replays as `DENY`. A revision 2 schema has no
  `key`, so every call of a newer line replays as `DENY` against it. Select the schema by the
  fields of the trace line, not by the IAM revision at the time. A line whose `request` record
  holds `key` needs a revision 3 schema. A line without `key` needs a revision 2 schema. During
  the gateway-first rollout, a new gateway writes `key` while IAM still serves revision 2. A trace
  from that time can hold both kinds of line, so split it and replay each part on its own. Until
  IAM is upgraded, `compiled-tool-policies` serves only revision 2, so no revision 3 schema
  exists yet. Keep the lines with `key` until IAM is upgraded and has compiled the set again.
  Then get the schema again (see "Get the input") and replay those lines against it. Save the
  revision 2 schema before you upgrade IAM, because after the upgrade the endpoint serves only
  revision 3. If you did not save it, make it from the revision 3 schema: remove the attribute
  `key` from the common type `RequestInfo`. Revision 3 only adds that attribute, so the result is
  the revision 2 schema of the same set.
- Replay omits the floor policy set.

**Manual step (fallback).** Make the copy by hand when the command refuses the schema. An example is a context or an `input` that is not an inline record. Make it by hand also when the gateway binary is not on the host. Make every
`context.input` attribute optional (`name?: Type`). Make `context.input_text` optional. Remove every
top-level context attribute with a name that ends in `__temporal_<digits>`. Remove `providers`. The
fixtures `rs/tools/paigasus-policy-compiler/tests/fixtures/decision-trace.strict.cedarschema` and
`rs/tools/paigasus-policy-compiler/tests/fixtures/decision-trace.cedarschema` show the strict and the
relaxed form.

When `relax` refuses the schema, first look at `context` and `context.input` of the action. If the
context is a common-type name, copy that record type inline into the action. If `context.input` is a
common-type name, copy that record type inline into the action also. If `context.input` is not a
record type at all (for example `String`), replace it with an empty record `{}` in the copy. A policy
that uses the original value of `context.input` can then evaluate differently on replay. Some reads
give an evaluation error, and Cedar skips that policy. Other reads give a different result with no
error. For a string input, `context.input == "blocked"` is `false` on `{}`. So a `forbid` policy can
fail to block a call, and no diagnostic shows it.

### Gateway agent call log

The agent call log (SMA-1044) records one record for each call of an external agent. With
`[agents.call_log] enabled = true`, the gateway writes the record to the Redis stream
`<key_prefix>:agent_calls`. The relay publishes it to the JetStream stream `GATEWAY_AGENT_CALLS`. A
failure of the call log never stops or changes a call. The cost is a gap in the audit trail. With the
call log off (the default), these metrics do not exist, and the four alerts below do not fire.

The record is not a guarantee. An absent record does not prove that no call occurred.

**What no alert shows: records that `discard old` removed.** The stream removes its oldest records when
it is at a size limit. No metric counts them, and the drop alert and the stall alert do not fire. The
limit for each subject decreases the harm to other orgs, but it does not isolate them. The sizes are in
[`RUNBOOK-nats.md`, section 11](RUNBOOK-nats.md#11-the-gateway-agent-call-records-account-stream-and-identity-sma-1044).
To check, compare the time of the first message in `nats stream info GATEWAY_AGENT_CALLS` with the maximum
age of 30 days.

#### `GatewayAgentCallLogDrops` (warning)

**Meaning.** The gateway dropped call records in the last 15m. The alert does not count
`reason="shutdown"`, because each deploy can drop the records that are still in the queue.

**Confirm:** read `gateway_agent_call_log_dropped_total` by `reason`. `queue_full`: the writer is slower
than the calls. `closed`: a record came after the queue closed at a shutdown. `redis_unavailable`,
`write_error` and `breaker_open`: Redis is down or slow.
`backlog_full`: the Redis stream holds `agents.call_log.stream_max_len` entries, because the relay does
not publish. `publish_rejected` and `redis_deleted`: see the relay logs.

**An absent publish grant deletes the records.** If the NATS user `gateway-agent-call-publisher` has no
publish grant for `gateway.agent_call.>`, the broker refuses each publish. The relay then deletes each
record from Redis and counts `publish_rejected`. This alert fires, and the stall alert does not. The
deleted records are lost. The log line is `the agent-call-log NATS publisher has no permission to publish`.
Until the grant is repaired, the relay deletes each record.

**Repair a grant.** Run `PUSH=1 ops/nats/provision-decisions.sh` again, deploy the new
`gateway-agent-call-publisher.creds` to the gateway, and then restart the gateway. The script writes the file
to `$OUT_DIR` and does not deliver it. The grants are in the file, and a live connection keeps the old grants
until it connects again. Without `PUSH=1` the script does not push the account.

**Remediation:** make Redis healthy, or repair the relay (see `GatewayAgentCallLogRelayStalled`). Most
dropped records are lost. The line `agent call started` in the gateway log is a second trace of a call.
Some drops are uncertain write outcomes, not confirmed losses: after a `write_error` or a `shutdown`,
Redis can have stored the record.

#### `GatewayAgentCallLogRelayStalled` (warning)

**Meaning.** The Redis stream holds a backlog (`gateway_agent_call_log_backlog` above 0) and the relay
published none in a 5m window, and this lasts 5m. The second branch fires when the backlog is above
50000, which is 50 percent of the default `stream_max_len`. If you change `stream_max_len`, change the
threshold in `ops/observability/prometheus/rules/gateway.rules.yml` too.

**Confirm:** check these causes.

- The stream `GATEWAY_AGENT_CALLS` is absent. The gateway never makes it. Make it with
  `PUSH=1 ops/nats/provision-decisions.sh`, or with the stream tool of the deployment.
- The NATS user has no grant for `$JS.API.STREAM.INFO.GATEWAY_AGENT_CALLS`. The relay then waits,
  although a publish can work.
- The NATS user has no subscribe grant for `_INBOX_GW_CALL.>`, or the grant names another inbox prefix. No
  answer of the broker arrives. The gateway writes no log line that names this grant.
- Another JetStream stream holds `gateway.agent_call.>` (for example after a drift of `GATEWAY_AGENT_CALLS`).
  The broker refuses each publish with code 10060 and stores nothing. The relay logs `another JetStream stream
  holds the agent-call subject; the relay keeps the event in Redis`. Repair the subjects of the streams.
- NATS is not available, or the credentials of the lane are wrong.

When the relay cannot get the stream, it logs `the relay cannot get the agent-call stream; it waits for the
stream`.

The decision log uses its own lane and goes on in each of these cases. With low traffic, this alert is
the only early signal: the drop alert fires only when the Redis backlog is full.

**Remediation:** repair the cause. The relay then publishes the backlog. The records wait in Redis while
the backlog is below `stream_max_len`.

For a missing grant (stream info or inbox), do the steps of "Repair a grant" in
[`GatewayAgentCallLogDrops`](#gatewayagentcalllogdrops-warning).

#### `GatewayAgentCallLogRedisBreakerOpen` (warning)

**Meaning.** The Redis circuit breaker of the call log
(`gateway_redis_breaker_state{role="agent_call_log"}`) has been open or half-open for 2m. The gateway
drops call records (`reason="breaker_open"`). The calls are not affected.

**Confirm:** is the Redis of `agents.call_log.redis_url` up and reachable?

**Remediation:** make Redis healthy. The breaker closes by itself.

#### `GatewayAgentCallLogTaskRestarts` (warning)

**Meaning.** A task of the call log (`task="writer"` or `task="relay"`) caught a panic in the last 15m
and went on. This is a defect. Records can be lost.

**Confirm:** find the panic in the gateway logs for the `task` label.

**Remediation:** report the defect with the log lines. Do not restart the gateway as a fix. The task
already restarted by itself.

### `GatewayMcpAddressRefusals` — the address check refuses MCP upstream requests (warning)

**Meaning.** For 5 minutes, the gateway refused more than 5 MCP upstream requests in each 10-minute
window because the target address is not allowed (SMA-756). The address check refuses private,
loopback and link-local addresses, the addresses of the gateway's own dependencies,
and plain `http` for an org with no private target. A tenant that registered an MCP server on an
internal address causes this. A probe for SSRF causes it too.

**Confirm.** Read `gateway_mcp_upstream_refusals_total{reason="address"}`. The gateway logs each
refusal as `MCP upstream request refused` with the target URL through `redact_url`. The metric has
no org label, so use the log to find the org and the label.

**Remediation.** If the server is valid and private, add an `[[mcp.private_target]]` entry for the
org. If the registration is wrong, ask the tenant to correct it. If the traffic is a probe, find
the caller in the logs and revoke its key.

### `GatewayMcpUpstreamUnavailableHigh` — MCP tool calls fail upstream (warning)

**Meaning.** For 10 minutes, more than 5 % of the MCP `tools/call` requests got the answer
`mcp-upstream-unavailable` (SMA-756). The cause can be a connect failure, a time limit, a 5xx
status, a redirect, a refused address, a malformed answer in mode `off` or `log_only`, or a call
stream that ended before its response. A `tools/call` answer over `max_response_bytes` or
`max_event_bytes` is not a cause: the client gets the notice result, and the gateway does not
count the call as unavailable. The ratio has no value when no `tools/call` arrives, so the alert stays quiet then.

**Confirm.** Read `gateway_mcp_upstream_duration_seconds` by `outcome` (`connect`, `timeout`,
`status`, `redirect`, `address`) and `gateway_mcp_upstream_refusals_total` by `reason`. The
metrics have no server label, so use the `MCP upstream request refused` log lines to find the
server.

**Remediation.** Fix or restart the MCP server. For `timeout`, check `json_timeout_ms` and
`sse_idle_timeout_ms`. A rise of `gateway_mcp_upstream_refusals_total{reason="cap"}` does not
fire this alert, but it shows answers over `max_response_bytes` or `max_event_bytes`.

### `GatewayJudgeFailing` — judge calls are failing (warning)

**Meaning.** For 10 minutes, more than 20 % of the tool calls that the judge saw had a failure
outcome (SMA-857 D18). The failure outcomes are `timeout`, `deadline`, `transport`,
`overloaded`, `status`, `shape`, `refused`, `no_text`, `not_configured`, `too_large` and
`panicked`. The verdict outcomes `block`, `allow`, `cache_block` and `cache_allow` are not failures. Each failed
call gets a `detector_error` finding with detector `judge` and the configured
`judge.failure_severity`. With the default `high` and the starter policy
`detectors-block-high`, each of these calls is blocked. With a lower severity, the calls go
through with no judge verdict. The exception is `not_configured`: its finding is always `high`,
whatever `judge.failure_severity` is. So under `detectors-block-high` these calls are always
blocked.

**Confirm.** Read `gateway_tool_policy_judge_calls_total` by `outcome`:

- `timeout` or `deadline`: the model is too slow for `judge.timeout_ms`. Compare with
  `gateway_tool_policy_detector_seconds{stage="judge"}`.
- `transport`: the gateway cannot reach `judge.base_url` (DNS, TLS, network or proxy).
- `status`: the endpoint answers with a status other than 200. A wrong key, a wrong model id, a rate
  limit or a refused request setting (for example `temperature` or `response_format`) are usual
  causes.
- `shape` or `refused`: the model answers, but not with the schema, or it refuses. Check the model
  and the `response_format` setting.
- `overloaded`: more than `judge.max_in_flight` judge requests were open in one process.
- `no_text`: an opted-in request had no request screen, or the screen failed.
- `not_configured`: a tenant opted in through IAM, but this gateway has no judge table.
- `too_large`: the call arguments were larger than `judge.max_argument_bytes`. The gateway sent
  no request. A tool that sends large arguments, for example a file body, is the usual cause.
- `panicked`: a defect. Report it.

The gateway writes at most one `warn` event `a judge call failed` for each failure member in 60
seconds. The event names the member (`reason`) and holds no text.

**Remediation.** Fix the cause above. For a slow model, increase `judge.timeout_ms` and
`tool_interception.decide_timeout_secs` together, or change the model
(`RUNBOOK-tool-policies.md` section 12). For `not_configured`, add the judge table, or ask the
tenant to opt out. For `too_large`, increase `judge.max_argument_bytes` (at most 1048576), and
plan for the token cost (`RUNBOOK-tool-policies.md` section 12). You can also remove the tool
from `judge.always_tools`. This stops only the calls that `always_tools` alone selects. A call
whose highest earlier finding is in the band (by default `low` to `medium`) still goes to the
judge and can still give `too_large`. For such calls, increase `judge.max_argument_bytes`.

### `GatewayAgentCredentialOpenFailure` — the gateway cannot open the credential of an external agent (warning)

**Meaning.** In the last 10 minutes the gateway could not open the stored credential of an external
agent (SMA-1045). The gateway opens the credential for each call. When this fails, it does not call
the agent, and the caller gets `502 agent-credential-unavailable`. The run has the outcome
`credential_unavailable`. The alert stops after 10 minutes with no failed call. This does not show
that the credential is good again.

**Confirm.** Read the `warn` line `the agent credential could not be opened` of the gateway. It has
`org`, `agent` and `reason`. For `unknown_key_id` it also has `key_id`, the key id of the stored
credential. The label `reason` of the alert is the same word.

**Remediation:**

| Reason | Cause | What to do |
|---|---|---|
| `unknown_key_id` | This gateway does not have the private key. | Do not make a new key while a copy of the missing key exists. Do ["Add a missing private key to a gateway"](./RUNBOOK-model-credentials.md#add-a-missing-private-key-to-a-gateway). It also says when a reseal is necessary, and what to do when no copy of the key exists. |
| `aad_mismatch` | The blob is not for this organization, agent, URL or generation. A normal write cannot cause it: look for a manual change in the database or a wrong restore. | An admin sets the credential again. |
| `format` | The blob or its value is not valid. | An admin sets the credential again. |
| `internal` | The cryptographic library failed. | Call again. If it occurs again, report it. |

To set a credential again, do "To set an agent credential again" in
[`RUNBOOK-model-credentials.md`, step 5](./RUNBOOK-model-credentials.md#step-5-handle-each-credential-that-failed).

### `GatewayUsageStoreDrops` — usage records are lost (warning)

**Meaning.** In the last 15 minutes the gateway lost at least one usage record (SMA-1148). Each
request got its answer. The usage data of the lost records is not in `usage_record`.

**Confirm.** Read the label `reason` of the alert. Read the warning `usage records were dropped` of
the gateway. The table `usage_loss` of the usage database holds the number of losses per
organization and hour. It does not hold the losses of the reason `shutdown`, and it can miss losses
when the process stops before the next good write.

**Remediation:**

| Reason | Cause | What to do |
|---|---|---|
| `queue_full` | The store did not take the records as fast as they arrived. | Read `gateway_usage_store_up`. If it is 0, do `GatewayUsageStoreDown`. If it is 1, the database is too slow: look at its load, disk and connections. |
| `refusal_shed` | A record of a refused request arrived when the queue was at least half full. | The same as `queue_full`. |
| `system_shed` | A record of a judge call arrived when the queue was at least half full. Each request of a user got its answer, and its record is not affected. | The same as `queue_full`. The judge calls can also be the cause of the load, see "Judge calls" in [`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md). |
| `rejected` | The database refused the data of a record. | Read the warning of the gateway with the SQLSTATE. This is a defect of the gateway or a manual change of the tables. Report it. |
| `backend_panic` | The store code panicked. | Report it. The capture goes on with the next batch. |
| `worker_dead` | The task that writes the records ended. | Restart the gateway and report it. |
| `loss_rejected` | The database refused a write into `usage_loss` or `usage_loss_batch`. The gateway dropped the batch of numbers. | Read the warning `a write to the usage store failed` with the SQLSTATE. Look for a constraint or a manual change on these tables, and remove it. The dropped numbers are not in `usage_loss`. Their records are also counted under another reason. |
| `shutdown` | The record was not written in the drain of a shutdown. | This alert does not count it. No action is necessary for a normal restart. |

A lost record cannot be made again. The log line `chat completion metered` still has the tokens per
organization. It is not written for a judge call.

### `GatewayUsageStoreDown` — the usage store is down (warning)

**Meaning.** For 5 minutes at least one replica had `gateway_usage_store_up` 0. The migration is not
done, the last ping failed, or the last write of records failed. Requests are not affected, except
that until the store host name resolved one time after a start, an external agent URL on the store
port or with that host name is refused. The records wait in a queue of 10000 records, and a full
queue loses them.

**Confirm.** Read the warnings of the gateway: `the usage store is not ready` names the cause of the
start, and a failed write logs its SQLSTATE and class. Connect to the database from the network of
the gateway.

**Remediation.** Repair the database or the network path. The gateway connects again by itself, and
no restart is necessary. For the start causes (version, permissions, lock, rows in a default
partition), see [`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md).

### `GatewayUsageReadsFailing` — usage reads fail (warning)

**Meaning.** In the last 30 minutes at least 5 usage reads failed or ended with no answer. They are
more than 20 % of the reads that succeeded or failed. The Usage and Spend pages show an error for
these reads. Chat requests are not affected. The window is long, because the pages have few reads.
So the alert can stay up to 30 minutes after the fault ended.

The rule reads this condition two times, and one of them is sufficient:

- **All replicas of one `job` together.** The connection of the console moves between replicas, so
  the failed reads divide. One replica can then have fewer than 5 of them.
- **One replica alone.** The healthy replicas can keep the share of the job at 20 % or less while
  each read of one replica fails.

The gateway gets one alert, with the label `job` and no label `instance`. Find the replica with the
query in "Confirm".

The alert does not count `denied`, `invalid` and `limited`: a caller can cause them at will, and
reads that wait for the database cause `limited`. It does not count `iam_unavailable`: the alert
`GatewayUsageReadsIamUnavailable` reads it.

**The results.** Each usage read has one `result` in `gateway_usage_reads_total`.

| `result` | When the gateway records it | Alert that counts it as a fault |
|---|---|---|
| `ok` | The read answered. A record that does not exist is also `ok` | None. Both alerts count it as a good read |
| `denied` | No usable credential, the DPoP scheme, no right, or an API key outside its scope | No alert |
| `invalid` | A field of the request is not valid, or the database refused a value, or the model filter is not possible for the range | No alert |
| `limited` | A bound of the calls was full, or the read got no place at the database in 2 s | No alert |
| `iam_unavailable` | An IAM call gave no usable decision (for example it did not answer, or it answered `Internal`), or the IAM steps did not end in 4 s | `GatewayUsageReadsIamUnavailable` |
| `store_unavailable` | The database has no migration yet, no connection in 2 s, a failed statement, or no answer at all 6 s after the read got its connection | `GatewayUsageReadsFailing` |
| `too_slow` | The database stopped a statement (SQLSTATE `57014`). All statements of one read have 5 s together. A database that gives no answer cannot say this | `GatewayUsageReadsFailing` |
| `error` | Stored data that the gateway cannot read, or a defect of the gateway | `GatewayUsageReadsFailing` |
| `cancelled` | The call ended with no answer: the client gave up, the connection closed, or the server ended the call after 14.5 s | `GatewayUsageReadsFailing` |

The usage service also has a limit of 8 s for a read at the database, which gives `too_slow`. The
reader ends each read at its own limits first, so this limit does not occur in practice.

**The sign of a database that gives no answer is `store_unavailable`, together with `limited`.**
Each read that hangs holds one of the 3 places at the database for at most 8 s. Each other read waits
2 s for a place and then gets `limited`. A client that gives up first gives `cancelled`. A database
that answers but is slow, or a locked table, gives `too_slow`.

A client can also end its own calls, and they count as `cancelled`. So look at the other results and
at `gateway_usage_store_up` before you look for a fault in the database.

**Confirm.** Run this query with the `job` of the alert. It shows the results of each replica:

```promql
sum by (instance, result) (increase(gateway_usage_reads_total{job="<job>"}[30m]))
```

Failed reads on one replica only show a fault of that replica. Failed reads on all replicas show a
fault that they share, for example the database. Then look at `gateway_usage_store_up` and at
`gateway_usage_abandoned_reads_total` for each `instance`.

**Remediation.**

- `cancelled`: the client gave up before the answer, the connection closed, or the server ended the
  call after 14.5 s. The console waits 15 s, and one call can take 14 s.
  `gateway_usage_abandoned_reads_total` counts the reads of the database that ended after their
  call: `too_slow` or `store_unavailable` there shows a slow or failed database. A read of the
  database goes on after a cancel, and it keeps its place until it ends. This counter has no alert of its own: each read that it counts belongs to a
  call that counts as `cancelled`, which the alert reads.
- `store_unavailable`: the database does not answer, refuses a connection or a statement, or has no
  migration yet. See `GatewayUsageStoreDown`, and find `a read of the usage store` in the log.
- `too_slow`: the database stopped a statement of a read, usually because the statements of the read
  took more than 5 s. A long time range or a large scope reads many rows. Look at the load and the
  locks of the database, and see "Read times" in
  [`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md).
- `error`: find the `usage read` lines with the result `error` in the gateway log. The warnings of
  the reader near them name the cause. This is a defect or stored data that the gateway cannot read.

### `GatewayUsageReadsIamUnavailable` — usage reads get no IAM decision (warning)

**Meaning.** In the last 30 minutes at least 5 usage reads had the result `iam_unavailable`. They are
more than 20 % of these reads and of the reads that succeeded or failed. The Usage and Spend pages
show an error for these reads. The rule reads the condition for all replicas of one `job` together
and for one replica alone, as `GatewayUsageReadsFailing` does. The alert has the label `job` and no
label `instance`.

**First step.** If `GatewayIamDependencyUnavailable` also fires, work on that alert.

**That alert does not see each fault.** It reads the IAM calls with the result `unavailable`. An IAM
call that answers `Internal` has the result `error` there. An IAM call that the 4 s limit of the IAM
steps ends is not counted there at all. This occurs when `iam.call_timeout_ms` is above 4000, or when
several slow calls of one read use the 4 s together.

**Confirm.** Find the replica, and look at the IAM calls:

```promql
sum by (instance, result) (increase(gateway_usage_reads_total{job="<job>"}[30m]))
sum by (operation, result) (increase(gateway_iam_calls_total{job="<job>"}[30m]))
```

The gateway log has the line `the IAM steps of a usage read did not end within their time limit`
for a read that the 4 s limit ended. For most other IAM faults the gateway writes no line of its own,
so use the metric and the log of IAM.

**Remediation.** Look at the health and the log of IAM, and at the network path from the gateway to
IAM. If IAM is only slow, look at its database and its load.

### `GatewayGrpcCertificateReloadFailing` — the gRPC certificate cannot be reloaded (warning)

**Meaning.** `increase(gateway_grpc_tls_reload_failures_total[3m]) > 0` for 15 minutes on one
replica. The gateway reads `grpc_tls.cert_path` and `grpc_tls.key_path` every 60 s. Each attempt
that fails keeps the old certificate. The listener continues to serve it until it expires.

**Confirm.** Find `the gRPC certificate was not replaced` in the log of that replica. It names the
file and the class of the fault. Look at the two files in the container.

**Do not restart the gateway to repair this.** A gateway with `[grpc_tls]` does not start when it
cannot read or parse a file, or when the key does not match the certificate. The whole gateway does
not start, so chat stops too. The replicas that run continue to serve chat and the old certificate.
A restart that you did not start, for example a node drain, has the same result. Repair the files
soon.

**Remediation.**

1. Find the source of the two files, for example the Secret or the certificate issuer.
2. Make sure that the certificate and the key are a pair. These two commands must print the same
   public key: `openssl x509 -in tls.crt -noout -pubkey` and `openssl pkey -in tls.key -pubout`.
3. Put the pair at the two paths. The next read takes it, and no restart is necessary.

**Make sure that the running process took the pair.** Do these checks for each replica.

- For a new certificate, the log has the INFO line `loaded a new gRPC certificate`. The line has the
  new expiry time.
- `gateway_grpc_tls_certificate_expiry_timestamp_seconds` shows the expiry time of that certificate.
- `gateway_grpc_tls_reload_failures_total` does not increase for some minutes.

If you put the old pair back, the gateway writes no line, because the pair did not change. Then use
the counter.

If a replica must start before you can repair the files, see "A bad `[grpc_tls]` file" in
[RUNBOOK-gateway-usage.md](RUNBOOK-gateway-usage.md#read-usage).

### `GatewayGrpcCertificateExpiringSoon` — the gRPC certificate expires soon (warning)

**Meaning.** The certificate that new connections of the usage listener get expires in less than one
day: `min by (job, instance) (gateway_grpc_tls_certificate_expiry_timestamp_seconds) - time() < 86400`.
After it expires, the console cannot connect, and the Usage and Spend pages show an error.

**Confirm.** Read the gauge for each `instance`. Then look at
`gateway_grpc_tls_reload_failures_total`.

**Remediation.** If the counter goes up, see `GatewayGrpcCertificateReloadFailing` above. If it is
flat, the files did not change: issue a new certificate and put it at the two paths. Do not restart
the gateway to repair this. See the warning in the entry above.

### `GatewayUsageRetentionBlocked` — the usage retention deletes nothing (warning)

**Meaning.** In two or more hourly checks, a gateway replica found that its clock and the clock of
the usage database differ by more than 1 hour. That replica deletes no usage data while this lasts. No request is
affected, and the records are still written. The disk use of the database grows while this lasts.
One blocked tick does not fire this alert.

**Confirm.** Find the warning `the clock of the gateway and the clock of the usage database differ`
in the gateway logs. It has the difference in seconds, and its source is the replica. Compare the
clocks: run `date -u` on the host of that replica, and `SELECT now() AT TIME ZONE 'UTC';` in the
usage database. Compare each with a trusted time source to find the wrong one.

**Remediation.**

1. Repair the time synchronization (NTP) of the wrong host.
2. Wait for the next maintenance tick, at most 1 hour, or restart the gateway to run one at once.
3. At that tick the retention runs again. It deletes each month and row that is older than the
   retention, also the data that stayed during the fault. You cannot get it back.
4. If the database clock was wrong, look at the month partitions. Partitions of months in the
   future can stay. They are empty or hold records with a wrong time.

The counter does not fall, and the alert ends when it did not increase for 150 minutes. A replica
that restarts more often than each hour can hide this state. See also
[`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md).

### `TargetDown` — a scrape target is unreachable (critical)

**Meaning.** `up == 0` for 2 minutes — Prometheus could not scrape `/metrics` on the named
`job`/`instance` at all (process down, network partition, or the service crashed before binding
its listener). This is a coarser signal than the per-service HTTP/gRPC error-rate alerts above;
it fires even before any request-level metric exists to alert on.

**Confirm:** `up{job="iam"}` / `up{job="gateway"}` in Prometheus; is the process actually running
(`ps`/orchestrator status)? Can you reach `/metrics` manually (`curl`) from the Prometheus
container's network vantage point?

**Remediation:** restart/redeploy the affected service; investigate the crash/startup logs if it
isn't coming back up on its own.

---

### Gateway deployment posture (applies across the alerts above)

**Keep a spend cap, even with `[limits]`.** Without a `[limits]` table the gateway has no rate
limit and no budget, so a leaked API key means effectively unbounded OpenAI spend. With
`[limits]` (SMA-677) the gateway enforces a request rate and a token budget. But the budget counts
tokens, not money.

Requests in flight still complete when the budget runs out. A Redis outage is fail-open (see
"Gateway limits: fail-open and Redis requirements"). So run the gateway in **one** of two postures:
1. **Internal/non-production** — not reachable from untrusted networks, or
2. **Behind a hard OpenAI account-level spend cap**, so that cap limits the worst case.

**`/metrics` network-restriction is part of this posture, not separate from it.** `/metrics` is
unauthenticated (D4, §1). For an **internal-only** deployment, same-port `/metrics` (the default,
merged onto `http_addr`) is fine — the whole listener is already network-isolated. For a
**spend-capped-but-otherwise-public** gateway, same-port `/metrics` would be reachable
**unauthenticated by any external caller** that can reach `/v1/chat/completions` — leaking
request volumes, error rates, and IAM/upstream latencies (a reconnaissance-grade disclosure)
behind nothing but fragile L7 path filtering on a shared port. **Set `[metrics].addr` to a
separate, internally-bound address** (e.g. `127.0.0.1:9091` or an address only your scrape
network can reach) for any gateway deployment that isn't fully internal-only — this is a RUNBOOK
mandate, not optional hardening. IAM, being an internal-only service in every deployment
topology described so far, does not need the separate listener, but the RUNBOOK still recommends
network-restricting its port regardless (defense in depth). mTLS on the scrape endpoint is a
further hardening step, not yet implemented (§6).

### Authz availability posture (applies to `IamGrpcHighErrorRate`, authz-related denial patterns)

**Fail-open on Redis outage, never fail-closed.** `CedarAuthorizer::is_authorized` reads a
Redis-backed entity-generation counter (`GenerationsReader::entity_gen`) to build its
decision-cache key. If that read errors, the decision cache is **bypassed entirely** for that
call — no key is built, no lookup, no cache population — and the decision is computed
**directly** against the in-memory compiled policy snapshot, which is compiled from
**Postgres**. Correctness is never compromised: the authoritative policy set never lives in
Redis. The bypass is directly observable as `iam_authz_decisions_total{cache="bypass"}`.

**A fail-closed posture is not offered — by decision, not by omission** (SMA-470 D1). Because
Redis is a pure accelerator here, denying every request during its outage would convert a
degradation into a total authorization outage. The contract is bounded-staleness fail-open, and
the bound below is what makes that defensible. There is no config knob to opt into fail-closed,
and adding one is explicitly out of scope.

**Fail-open is bounded, not free: while Redis is down, budget ~0.2–0.6 s per authz decision,
~0.3–0.8 s per authz-mutating request, and up to ~1.2 s for a gated cross-principal decision
(the table below).** That bound exists only because it was
deliberately imposed. `paigasus_redis::connect` (the `paigasus-redis` lib crate since SMA-726) is the
**single** place this service constructs the shared `ConnectionManager` (enforced by the
`repo:redis-connect-single-site` CI gate), and it caps the reconnect budget at
**`number_of_retries = 1`** — down from redis-rs's stock 6 (SMA-473). A counter read against a
stopped backend therefore fails in **~100–200 ms** instead of burning a full reconnect cycle.
`set_max_delay(500 ms)` is set alongside it as a **guard only**: `backon` applies `max_delay` to
the pre-jitter base delay and never to the *first* step (the first delay is always `min_delay`),
so at one retry it is inert — it exists so that raising the retry count later caps each step at
500 ms rather than at `backon`'s own 60 s default. `min_delay` (100 ms), `exponent_base`,
`connection_timeout` (1 s) and `response_timeout` (500 ms) are all deliberately left at the
redis-rs defaults (SMA-473 D1).

**The cost was the retry schedule, not the per-attempt timeouts** — kept here because it is why
the fix looks the way it does, and because the timeouts remain the wrong knob to reach for. In
pinned redis-rs 1.3.0 the per-attempt timeouts **were already bounded by default**:
`connection_timeout` = **1 s**, which bounds establishing a connection, and `response_timeout` =
**500 ms**, which bounds waiting for a command's response (`client.rs`'s
`DEFAULT_CONNECTION_TIMEOUT`/`DEFAULT_RESPONSE_TIMEOUT`). Both apply under whichever
`ConnectionManager` constructor is used — production's eager `new_with_config` and the tests'
lazy `new_lazy_with_config` alike, since the timeouts live in the shared
`ConnectionManagerConfig` and not in the constructor. (`connection_timeout` wraps the *whole*
connect, DNS resolution included — `client.rs:505-510` puts
`get_multiplexed_async_connection_inner` inside `rt.timeout(…)` and the resolver runs inside
that — so a hung resolver is bounded the same way a blackholed socket is.) Tightening those
would not have moved the latency. What was **not**
bounded was the reconnect **retry count and backoff schedule**: the default config sets
`number_of_retries = 6`, `min_delay = 100 ms`, `exponent_base = 2.0` and leaves `max_delay`
unset (so no per-step cap is applied beyond `backon`'s own inert 60 s default, which this
schedule never reaches), meaning a dead backend is retried on a
`100+200+400+800+1600+3200 ms` schedule — **~6.3 s per reconnect cycle as a floor**. The real delay was higher: redis-rs always enables `backon`'s
jitter, which *adds* `rand(0, delay)` to each step (`delay × 1.0–2.0`), so a cycle ran ~6.3–12.6 s
with an expected ~9.5 s — and a `ConnectionManager` burns a **full cycle per failed command**,
because the failing command only kicks off a background reconnect and the *next* command awaits a
brand-new cycle. **That "full cycle per command" behavior holds only when commands arrive faster
than a dial completes** — true throughout this table, since nothing here introduced any deliberate
gap. Since SMA-476 that is no longer the whole story: the circuit breaker described under "A
blackholed Redis is the residual" below deliberately opens a gap (2 s) far longer than any dial,
specifically so that *not every command* pays a fresh cycle — only the handful that trip the
breaker do. A single request performs several such reads (`policy_gen`, `entity_gen`,
the slice cache's own `entity_gen`, plus a post-commit bump on a mutation), which is how one
decision reached 19–28 s.

Per-path cost against a **stopped or refused** Redis, before and after the cap (spec §3.3; a
"cycle" is one failed read paying the reconnect budget):

| path | cycles | before (6 retries) | after (1 retry) |
|---|---|---|---|
| `POST /v1/authz/is-authorized`, self query, steady state | 2 | ~19 s | **0.2–0.4 s** |
| `POST /v1/authz/is-authorized`, self query, stamp still trusted | 3 | ~28 s | **0.3–0.6 s** |
| `POST /v1/authz/is-authorized`, gated (cross-principal) query | 4–6 | ~38–57 s | **0.4–1.2 s** |
| `DELETE /v1/authz/role-grants/{id}` (+ post-commit bump) | 3–4 | 28.4 s measured | **0.3–0.8 s** |
| API-key authenticated request (cache miss: `get` + `put`) | 2 | ~19 s | **0.2–0.4 s** |
| any token-authenticated request under a Redis JWKS cache (then 503) | 1 | ~6–12 s | **0.1–0.2 s** |

Two rows deserve a note. The 3-cycle row is the *provisional-stamp* distinction: while the policy
snapshot's generation stamp is still trusted, each decision's `reload_if_stale` adds its own
`policy_gen` read; once the stamp goes provisional that read stops (see "Same-replica revocation
immediacy" below), which is why steady state is 2. The **gated** row is the one the SMA-470
measurement never exercised at all: `Authorize::decide_gated`
(`application/authorize.rs`) runs a full **second** `is_authorized` whenever
`req.principal != actor`, and the acceptance test that produced the 19–28 s figures used a *self*
query — so a cross-principal check doubled every "before" number, and still lands under ~1.2 s
after. The one directly measured post-fix number is the Docker-free unit test
`api_keys::cache::tests::redis_cache_fails_open_when_the_backend_is_unreachable`, which went from
**28.403 s to 0.471 s**; it issues three Redis commands, i.e. ~9.5 s → ~0.16 s per failed command.

**A blackholed Redis is the residual, and it is now bounded by a circuit breaker (SMA-476).** Every
number in the table above assumes the TCP connect **fails immediately** — the process is stopped or
the port refuses (`ECONNREFUSED`). If the backend instead swallows SYNs (a `DROP` firewall rule, a
partitioned network, a wedged host, or the accept-and-never-reply shape `docker pause` reproduces —
see "Manual blackhole verification" below), no attempt errors early and each one runs to
`connection_timeout` instead, so one capped cycle costs **~2.15 s** per failed command (two 1 s
attempts plus the ~100–200 ms delay between them) rather than ~100–200 ms. The same 1 s bound
covers a **hung DNS resolver**, not just a dropped SYN: `connection_timeout` wraps the entire
connect including address resolution (`redis-1.3.0/src/client.rs:505-510`).

**That ~2.15 s figure is now measured, not calculated — the single most important correction in
this section.**
`paigasus_redis::tests::a_blackholed_backend_costs_seconds_per_command_until_the_breaker_opens` (in `rs/crates/libs/paigasus-redis`)
drives a real dial against a Docker-free blackholed listener and pins it directly. Three runs of one command against a Closed
breaker: **2.1531 s / 2.1540 s / 2.1523 s** — tight enough to be a floor (two ~1 s
`connection_timeout` attempts plus a jittered retry delay), not an estimate. The same test's
ten-command aggregate — three real dials that trip the breaker, then seven short-circuits — measured
**~6.46 s** (6.4616 / 6.4598 / 6.4583 s across the three runs), against **~21.5 s** for what ten
un-broken commands would cost. Both figures are the authoritative source for this section; "Manual
blackhole verification" below reproduces the *shape* by hand but is not where these numbers come
from.

**Since SMA-476, that ~2.15 s cost applies only to the failures that open the breaker, and to the
request cohort already in flight when the outage starts — not to every command.** A per-connection
circuit breaker (`paigasus_redis::RedisHandle`; one breaker per connection — one instance per
`RedisRole`, i.e. `authz`, `api_keys` when that cache holds its own connection, and `jwks`) now sits in front of
every Redis command:

- **`FAILURE_THRESHOLD = 3`** consecutive connection-class failures open it. Three, not one,
  deliberately — SMA-473 already capped the retry budget at `number_of_retries = 1` specifically to
  tolerate a first attempt landing in a failover gap, and opening on a single failure would defeat
  that. **Stated plainly because it surprises people: three concurrent connection failures is a low
  bar, so a routine Redis failover under load will trip this breaker.** For the fail-open caches
  (`authz`, `api_keys`) that costs one bypass window; for `jwks` — fail-closed — it means every
  token-authenticated request 503s for that window (numbers below).
- **A dropped or cancelled command does not count as a failure unless the breaker is already
  half-open.** A client disconnect means the request observed no result at all — that is not
  evidence about the backend — so counting it while Closed would let three merely-cancelled
  requests trip the breaker against a perfectly healthy Redis. In the HalfOpen state a dropped probe
  *does* count, by design: there the alternative is a wedge that never re-arms.
- **`OPEN_DURATION = 2 s`.** While open, every command short-circuits with a synthetic error in
  microseconds instead of dialling — the measured ~6.46 s-for-ten-commands figure above *is* this in
  action: commands 4–10 each short-circuit without dialling once the breaker trips at command 3
  (asserted by the breaker-open error).
- **`HALF_OPEN_DEADLINE = 5 s`.** After the open window, exactly one probe is admitted; if the
  breaker has sat half-open longer than this (an abandoned probe), another is admitted regardless,
  so it cannot wedge open forever on a dropped future.

**Recovery costs one or two open windows depending on the shape of the outage — not a fixed two.**
An earlier draft of this document claimed recovery always costs two windows; that was wrong and has
been corrected here. `ConnectionManager::reconnect()` **spawns** the replacement dial the instant a
command fails (`redis-1.3.0/src/aio/connection_manager.rs:649`), not when the next probe asks for
one, so which window the recovering probe lands in depends on dial duration versus the 2 s window:

- **Timeout-class outage** (dial time ≳ the window — e.g. a blackholed backend's ~2.15 s dial
  against a 2 s window): the replacement dial spawned when the breaker opened is still in flight
  when the probe arrives, so the probe joins it and pays only the remainder. **Typically one
  window.**
- **Refusal-class outage** (dial time ≪ the window — e.g. a stopped/refused Redis's ~0.2 s dial):
  the replacement dial has long since resolved to a memoized `Err` by the time a probe arrives, so
  that probe consumes the stale `Err` in microseconds without touching the network, and only *then*
  spawns the dial the *next* probe will see recovered. **Typically two windows.**

Production sees both shapes — a blackhole and a refusal are different flavors of the same class of
outage — so **`recovery ≤ 2 × OPEN_DURATION + one connect budget ≈ 6 s` is the number to operate
against either way**, even though the common case is faster.

**One documented exception to that bound: a rotated Redis password can make recovery unbounded.**
redis-rs's `reconnect_if_io_error!` only spawns a replacement dial on an IO-class error
(`connection_manager.rs:402-411`); `ErrorKind::AuthenticationFailed` is not IO-class, so a stale,
failed connection future is never replaced — nothing about the mechanism above reconnects on
anything but an IO-class failure. This is **pre-existing redis-rs behaviour, not a breaker defect**
— but the breaker's classifier (SMA-476 D5) deliberately counts `AuthenticationFailed` as a breaker
failure, because redis-rs itself treats it as connection-fatal. **If you see a breaker that has been
open far longer than the ~6 s bound above, check credentials before you check reachability** — but
fixing the credential is not enough by itself: **both** fixing the credential **and** restarting
the process are required. The memoized `Err` lives in the running process's `ArcSwap`, so fixing
the password alone leaves it exactly where it was — there is no event left to trigger a fresh dial,
so a process left running against a now-correct credential waits forever. Restarting alone without
fixing the credential just reproduces the same stuck breaker after the boot dial (unaffected by the
breaker — SMA-476 D11) also fails. The breaker cannot recover from this on its own either way.

**The JWKS asymmetry, stated with numbers.** `RedisJwksCache` still fails **closed** on every Redis
error — that posture is unchanged — the breaker just makes the failure instant instead of ~2.15 s.
So while the `jwks`-role breaker is open or half-open, **100% of token-authenticated requests
503**, and that continues for up to the ~6 s recovery bound above *even after Redis itself has
recovered*, because the breaker's own window has to run its course. Combined with the failover-trip
note above: a routine failover under load now costs up to a ~6 s token-auth outage on a Redis-backed
JWKS cache, where the `authz`/`api_keys` roles pay only a cache-bypass window of the same length.
API-key authentication is unaffected either way — it fails open onto Postgres.

**Reading the breaker's metrics.** `iam_redis_breaker_state{role}` is a gauge — `0 = closed`,
`1 = half_open`, `2 = open` — set at construction as well as on every transition, so "no data"
always means a scrape or registration problem, never an unset breaker.
`iam_redis_breaker_transitions_total{role, to}` is a counter (`to` ∈ `open|half_open|closed`); it is
**not redundant with the gauge** — a breaker that opens for 2 s every 30 s reads as `0` in most
15–30 s scrapes, so the counter is the only artifact that survives a sub-scrape-interval state. Three
attribution caveats, all worth knowing before reading either metric:
- `role="api_keys"` exists **only** when the API-key cache is Redis-backed
  (`api_keys.introspect_cache.backend = "redis"` — a memory-backed one opens no connection at all,
  so it can never mint this series) **and** holds its own connection. Since SMA-485 the latter
  means `api_keys.introspect_cache.redis_url` differs from `authz.cache.redis_url` as a **string**
  (compared after trimming), or the authz cache is `memory`-backed. Ordinarily the two URLs are
  identical and the API-key cache reuses the `authz` handle, so a missing `api_keys` series does
  not mean the API-key cache is idle — check `role="authz"` instead. The comparison being textual
  cuts the other way too: two spellings of one endpoint (`…:6379` vs `…:6379/0`, a host alias, a
  differing password) produce an `api_keys` series fronting the same physical Redis, which is the
  next caveat's case arrived at by accident rather than by design.
- Two roles may front the **same physical Redis** with independent breakers, so `role="authz"` at 0
  while `role="jwks"` is at 2 does not imply two separate backends — it can be one Redis that one
  handle happened to reconnect to first.
- The gauge is **per-replica**: aggregate with `max by (job, role)`, never `sum` — summing would add
  unrelated replicas' states together into a meaningless number.

Since SMA-476, `IamRedisBreakerOpen` / `IamJwksRedisBreakerOpen` / `IamRedisBreakerFlapping` (see
the alert catalog above) are the most direct signal of everything in this subsection — keyed off the
breaker's own state rather than a decision-cache side effect. Reach for those first; the narrative
below (`IamAuthzRedisCacheBypassed`) remains accurate but is one step removed.

**Boot still fails fast — just ~50× sooner.** `paigasus_redis::connect` is eager
(`ConnectionManager::new_with_config` awaits the initial connection), so a Redis that is down when
IAM starts still fails `AppState::new` and the process exits, rather than coming up with a manager
that only fails on first use. What changed is the tolerance window: ~6–12 s of retries became
~200 ms. A Redis that is merely **slow to start** is therefore no longer absorbed at boot and now
costs one crash-restart. Depend on the orchestrator's restart policy or a readiness/ordering
constraint for that, not on the connect budget (SMA-473 D10).

**A boot failure naming `api_keys.introspect_cache.redis_url`, on a deployment that started fine
yesterday.** Since SMA-485 that URL is actually dialled. It was previously ignored whenever
`authz.cache.backend = "redis"`, so a wrong or unreachable value was harmless — and
`IamConfig::validate` **requires** the field, so a config written under the old behaviour is
exactly the kind likely to carry a stale or placeholder value that has never been dialled. The
process exits with `backend error` and, under "Caused by:", `api_keys.introspect_cache.redis_url
is unreachable (…)`. **Remediation:** fix the endpoint, or — to restore the previous behaviour
exactly — point `api_keys.introspect_cache.redis_url` at `authz.cache.redis_url`. The sharing
predicate compares the two after trimming, so equal-after-trimming is what it actually requires;
byte-identical is simply the version you can verify at a glance, so prefer it.
Note this dial happens *late* in `AppState::new`, after boot reconciliation and the initial
policy-snapshot compile, so each crash-loop attempt pays a full Postgres reconcile and Cedar
compile before failing — which makes the next paragraph's backoff warning sharper, not milder.

**Verify that your orchestrator actually applies restart backoff — do not assume it.** D10's
reasoning rests on restart backoff dominating the recovery time either way, and the cadence it
cites (10 s → 20 s → 40 s …) is **Kubernetes `CrashLoopBackOff`** specifically. This repo ships
**no deployment manifest for IAM**, so nothing here supplies it. Under a supervisor with a fixed
short restart delay — `Restart=always` with a small `RestartSec`, `docker run --restart=always`,
a shell loop — there is no backoff, and during a Redis outage IAM now crash-loops **far faster**
than it did before the cap (~200 ms per attempt instead of ~6–12 s). Either run under something
with exponential backoff, or add a readiness/ordering constraint so IAM does not start before
Redis is accepting connections.

**How a Redis outage announces itself now.** Correct *and* fast is exactly what makes the outage
quiet, so the old expectation is inverted: `IamGrpcHighErrorRate` and client-side timeouts will
**not** fire on the authz path, because every decision still returns the right answer in a
fraction of a second. Note the old signal was weaker than it looked, which strengthens the case
for the new alert rather than weakening it: `IamHighErrorRate` **never** carried the HTTP half of
it even before the cap. `serve_http` applies `TimeoutLayer` *outside* `app_routes`, and
`http_metrics_layer` lives *inside* `app_routes`, so a timed-out HTTP request short-circuits
before the metrics layer records anything — `iam_http_requests_total` never counts it — and the
status it short-circuits with is `408`, i.e. `status_class="4xx"`, which the rule's `5xx` filter
excludes twice over. Neither error-rate rule carried it, for the same structural reason:
`record_grpc` runs inside each RPC body, but tonic's `GrpcTimeout` wraps the routed service —
user layers included — from outside and, on expiry, drops the inner future before the handler
ever reaches it, so a timed-out gRPC call never reaches `record_grpc` either. The pre-cap authz
signal was client-side timeouts only, full stop.
The signal now is **`IamAuthzRedisCacheBypassed`**
(`sum(rate(iam_authz_decisions_total{cache="bypass"}[5m])) > 0` for 10m, critical), whose catalog
entry above carries the confirm/remediate steps and the `authz.cache.backend = "memory"` silence
trap. Still page on it rather than treating it as a background degradation: the blast radius (no
decision cache, no slice cache, revocation freshness on the TTL backstop — plus, for whichever of
`api_keys.introspect_cache` / `authn.jwks_cache` point at the *same* Redis, per-replica API-key
revocation and a fail-closed authentication path) is real even though latency no longer advertises
it. The error-rate alerts do stay relevant for exactly one shape — a Redis-backed JWKS cache,
which is fail-closed (next paragraph).

**Under a Redis JWKS cache, a Redis outage is an authentication outage, not an authz slowdown.**
With `authn.jwks_cache.backend = "redis"`, `RedisJwksCache::get` maps **any** Redis error to
`AuthnError::Unavailable` — deliberately fail-closed (`adapters::oidc::redis_cache`, spec
§4.3/D15: key material is not something to guess at) — and `JwksProvider::key_for` consults the
cache on **every** token validation. So every **token**-authenticated request (the OIDC bearer
path — API-key authentication is the next paragraph, and fails open) `503`s for the duration of
the outage, and *that* is what moves
`IamHighErrorRate`. Not `IamGrpcHighErrorRate`: gRPC bearer enforcement is `AuthEnforce`, a tower
layer that short-circuits via `reject()` (`adapters::grpc::authn::AuthEnforce::call`) without
ever calling the inner service, so a JWKS-driven `Unavailable` never reaches `record_grpc` there
either. SMA-473 makes the failure **fast** (~0.1–0.2 s instead
of ~6–12 s); it does not, and should not, make it succeed.

**Expect brief authentication 503s where you used to see nothing at all.** SMA-473 changed how
*often* this path fails, not only how fast — a consequence worth predicting rather than
discovering at 3am. The old 6-retry schedule made the shared connection future take ~6.3–12.6 s
to resolve, which meant any Redis interruption **shorter than that was absorbed**: the command
succeeded, just slowly, and authentication never noticed. The capped budget absorbs only one
~100–200 ms retry. So a routine event like a **2 s primary failover**, previously invisible here,
now `503`s every OIDC-bearer request for at least those ~2 s of actual disruption — and, since
SMA-476, for longer than that if the failover trips the breaker: three concurrent connection
failures is a low bar under load (see "A blackholed Redis is the residual" above). Two numbers,
two different starting points: the breaker itself contributes up to **~6 s of recovery lag measured
from when it opens** (the headline figure used throughout this section) — and because the breaker
does not open until three failures have accumulated, roughly ~2 s into the failover, the **total
token-auth impact measured from the start of the failover** is up to **~8 s**, not the ~6 s alone.
Use the ~6 s figure to reason about the breaker's own behavior; use ~8 s to size a client timeout or
readiness probe against the failover as a whole. A failover that stays under the breaker's
`FAILURE_THRESHOLD` (3 consecutive failures on that connection) still costs only the original ~2 s.

**None of the three original `for: 10m` rules fire on an isolated blip of that size** —
`IamAuthzRedisCacheBypassed`, `IamHighErrorRate` and `IamGrpcHighErrorRate` all need ten sustained
minutes, and even the ~8 s breaker-inflated case (measured from the start of the failover, per
above) is over in seconds. That much is unchanged from
before SMA-476. What SMA-476 adds is two narrower signals, and it is no longer accurate to say **no**
alert fires: **`IamRedisBreakerFlapping`** (`for: 0m`, counting transitions rather than requiring
sustained duration) fires if this kind of event *repeats* — five-plus breaker trips in 10 minutes,
which a genuinely flapping primary or a string of failovers can produce even though no single trip
lasts anywhere near that long; and **`IamJwksRedisBreakerOpen`**'s much shorter `for: 1m` is the
alert that *could* catch a single event, if its recovery runs long enough to approach a minute (a
slower or blackhole-flavored failover, or a breaker that does not cleanly reclose) — a clean,
isolated ~2 s failover with the typical ~6 s recovery still stays comfortably under that bound and
stays silent, same as before. That is the accepted trade (SMA-473 D6, still standing after
SMA-476): the alternative is a multi-second stall on *every* authenticated request during a real,
unbounded outage. If users report sporadic 503-then-fine authentication, correlate against Redis
failover/restart events before hunting for an IAM bug, and check
`iam_redis_breaker_transitions_total` for the same window to see whether the breaker was involved.

The default backend is `memory`, which
has no such coupling — if you run the Redis one, treat Redis as a hard availability dependency of
authentication itself and size its redundancy accordingly.

**`RedisApiKeyCache` usually shares the same connection, and sits on the hottest path.** Since
SMA-485 it reuses the `redis_conn` handle **only when `api_keys.introspect_cache.redis_url` and
`authz.cache.redis_url` are the same string** (compared textually, after trimming — see the
`iam_redis_breaker_state` caveats above). Otherwise — the two URLs differ, or the authz cache is
on `memory` — it dials its own connection from `api_keys.introspect_cache.redis_url`
(`adapters/http/mod.rs`), with its own breaker, its own reconnect state and its own
`role="api_keys"` metrics. So a single Redis outage need not hit both paths, and in the split
configuration each fails on its own schedule. Before SMA-485 that promise did not hold with authz
on Redis: the API-key URL was ignored, both caches shared one connection and therefore one
breaker, so an authz-Redis outage short-circuited API-key introspection against a Redis that was
perfectly healthy.
The gateway's
`IntrospectApiKey`/`IsAuthorized` pair is the busiest gRPC traffic in normal operation (see
`IamGrpcHighErrorRate` above), and every API-key-authenticated request reads this cache: a miss
costs a `get` **and** a `put`, while `RevokeApiKey`/`ArchiveServiceAccount` add an `evict`. Unlike
the JWKS cache this path fails **open** onto Postgres, so requests keep succeeding — but the
`evict` is what makes a revocation take effect across replicas immediately, so during an outage
cross-replica revocation stops being global and degrades to per-replica TTL
(`api_keys.introspect_cache.ttl_secs`).

**Revocation freshness is TTL-bounded; the generation bump is best-effort.** A grant/revoke bumps
`policy_gen` **after** its Postgres transaction has committed, via an awaited but
**best-effort** `GenerationsPolicyGenBumper::bump` that **logs and swallows** its own error. With
Redis unavailable the revoke therefore commits while its invalidation signal is silently lost —
the bump is an accelerator, never the guarantee.

The guarantee is the policy snapshot's **unconditional TTL backstop**: once
`authz.policy_cache_ttl_secs` (default `30`) has elapsed since the last install, the next
`authz.refresh_interval_secs` poll tick (default `1`) recompiles from Postgres and installs the
result **regardless of whether the generation counter moved**. Worst-case revocation latency is
therefore **`policy_cache_ttl_secs + refresh_interval_secs`** — **31 s at the defaults** — plus
the reload's own duration. **That bound now holds during a Redis outage too.** The retry-cycle
term that used to inflate it is gone: the reload's `policy_gen` read still fails before the
snapshot installs anyway, but since SMA-473 it fails in ~0.1–0.2 s rather than burning a
~6–12 s reconnect cycle, and the same is true of the second read that used to compound it —
until the first backstop install flips the generation stamp to provisional, every poll tick ALSO
runs `reload_if_stale`, whose own `policy_gen` read pays the identical (now sub-second) cost. The
honest worst case used to be `ttl + poll + 2 × retry cycle`, nearer **~55 s** than ~31 s; both
retry terms are now noise against a 30 s TTL. (The tick-side term still disappears entirely once
the stamp goes provisional, at which point `reload_if_stale` returns immediately.)
`IamConfig::validate` only rejects `refresh_interval_secs` **greater** than
`policy_cache_ttl_secs`; **equal is permitted**, so the worst case is a genuine *sum* and an
operator who raises the poll interval to its permitted maximum doubles the bound to
`2 × policy_cache_ttl_secs` (60 s at the default TTL). Neither setting has an upper cap, so
raising `policy_cache_ttl_secs` scales the bound linearly.

All of that assumes **Postgres is reachable**. A persistently failing load — or a malformed
policy row that aborts Cedar compilation — aborts every reload and keeps the last-known-good
snapshot **indefinitely**, with no bound at all. That is what
`IamPolicySnapshotReloadsStalled` and `iam_authz_policy_snapshot_reloads_total{outcome="failed"}`
exist to surface.

It also assumes Postgres is **current**, which nothing enforces: `config.database_url` carries no
primary-read or causal-consistency requirement. Point it at a lagging replica and a reload can
read **pre-revocation** rows, install them, and refresh its TTL clock — the snapshot then reports
itself freshly loaded, `iam_authz_policy_snapshot_reloads_total{outcome="installed"}` keeps
incrementing, and `IamPolicySnapshotReloadsStalled` stays quiet, all while serving stale policy.
**No signal in this catalog detects that**; it is the one way the bound can be silently void with
everything green. Point IAM at the primary, or add replica lag to every number above.

**Same-replica revocation immediacy is degraded during an outage.** Normally
`CedarAuthorizer::is_authorized` calls `PolicySnapshot::reload_if_stale` synchronously, so a
revoke is visible on its own replica on the very next decision. While the generation stamp is
**provisional** (the counter was unreadable at the last load, so the stamp was carried over
rather than observed), request-driven reloads are **suppressed entirely** — comparing a guessed
stamp against a live read would report permanent staleness and trigger a recompile per decision.
During a Redis outage the TTL backstop is therefore the *only* refresh path, and a revoke
committed during the outage becomes visible on its own replica in up to
`policy_cache_ttl_secs + refresh_interval_secs` (~31 s at defaults) plus the reload's own
duration — of which the failed `policy_gen` read is now a sub-second term, see the bound above —
not immediately. The
transition is logged once per state change: `policy_gen unreadable — serving a Postgres-compiled
snapshot on a provisional generation stamp` on the way in, `policy_gen readable again` on the way
out.

**The decision cache does not add to that bound.** Its key's policy component is a **content
hash** of the compiled policy set (SMA-470), not the `policy_gen` counter, so a reload that picks
up a revoke moves every affected request into a disjoint key space immediately — no cached
pre-revoke `Allow` can be re-entered even if the counter stalls or resets to `0`. Note that
decision-cache **`Allow` hits are not re-audited** (cached `Deny`s are, on every call), so any
staleness window is also an **audit gap**: `audit_log` will show no entry for the allowed calls
served from cache during it.

**The content hash covers *stored* inputs only.** It is computed over the policy/template
documents and the role-grant rows — not over the Cedar `schema()` or the `Action`→Cedar-UID
mapping, which are **compile-time constants**. A release that changes evaluation semantics
without touching any stored policy or grant therefore produces the *same* hash on old and new
replicas, and during a rolling deploy both share decision-cache keys. This is not a regression
(the `policy_gen` counter it replaced was equally content-independent), but for a
semantics-changing deploy either flush `iam:authz:dec:*` or accept up to
`authz.decision_cache_ttl_secs` of mixed-semantics cache hits.

**This bound covers policy and role-grant revocation only.** Access changes driven by *tenancy*
state — an organization archived, a membership removed — flow through `entity_gen` and the
entity-slice cache instead. With `authz.cache.backend = "redis"` those are bounded by
`authz.slice_cache_ttl_secs` (default `60`) plus `authz.decision_cache_ttl_secs` (default `30`)
— **90 s at the defaults**, roughly three times the policy-path bound. Both caches exist only on the
Redis backend; the `memory` backend has no slice cache at all and its in-process counters can
never fail to be read.

Since SMA-474 that 90 s figure is the **residual** exposure after rewind repair, not the raw
one. The entity path did **not** get the policy path's content-addressed key, and could not:
`CompiledPolicies::content_hash` works because the compiled policy set is one global object
already in memory when the key is built, whereas an entity slice is per-`(resource, principal)`
and only exists *after* the Postgres load the slice cache exists to avoid — so hashing it to
derive the key would require performing that load on every lookup. See
`docs/superpowers/specs/2026-08-06-sma-474-generation-counter-rewind-design.md` D1. Eliminating
the window structurally rather than bounding it is SMA-475.

**Redis `maxmemory-policy` must be `volatile-*`, never `allkeys-*`.** `iam:authz:policy_gen` and
`iam:authz:entity_gen` are written with a bare `INCR` and **carry no TTL**, so under
`allkeys-lru`/`allkeys-lfu`/`allkeys-random` they are ordinary eviction candidates.
`Generations::read` maps a missing key to `0`, so evicting one rewinds that counter. Since
SMA-474 this is no longer *silent*: each process keeps a high-water mark per counter, a value
below it is repaired forward with an atomic `INCRBY` (persisted, so other replicas converge),
and every occurrence increments `iam_authz_generation_rewinds_total` and fires
`IamAuthzGenerationRewound`. **The mandate still stands** — the repair reduces the exposure by
roughly six orders of magnitude but does not eliminate it (a replica that has not read the
counter in a very long time can still, in principle, repair into a live generation), and an
`allkeys-*` policy turns a routine memory-pressure event into an authz-freshness event for no
benefit. Verify with `CONFIG GET maxmemory-policy`.

### Manual blackhole verification (`docker pause` / `DOCKER-USER`)

The Docker-free automated test cited throughout the section above is the authoritative source for
every number in it. This procedure exists to let an operator confirm the *mechanism* by hand — one
straightforward way to reproduce it, and one plausible-looking way that does not work. Both
descriptions below are corrections: the obvious mental model of each is wrong.

**`docker pause` reproduces the blackhole shape — it does not drop SYNs.** The cgroup freezer
`docker pause` uses stops the **process**, not the network stack: the listening socket stays live
in the kernel, which keeps completing TCP handshakes into the accept backlog (Redis's
`tcp-backlog` defaults to 511) whether or not anything is scheduled to `accept()` them. The result
is exactly the accept-and-never-reply shape this section is about — connect succeeds, the read
hangs — right up until the backlog fills. It is the easiest way to reproduce the shape; it is
simply not a SYN drop. `docker unpause` turns the same setup into a recovery test.

```bash
docker run -d --name sma476-redis -p 6399:6379 redis:7-alpine
docker exec sma476-redis redis-cli ping    # PONG — confirm it answers before pausing
docker pause sma476-redis
# probe against the published port while paused (see below for what to expect)
docker unpause sma476-redis
# probe again to see the recovery
docker rm -f sma476-redis
```

**What was actually run for this RUNBOOK entry, and what was observed.** The host this was written
on had neither a host-installed `redis-cli` nor `iptables` (Docker Desktop on macOS — no Linux
netfilter chains are exposed to the host at all), so the probe step above used a raw TCP client
(`nc`) against the host-published port instead of `redis-cli`, and only the `docker pause` leg
could be exercised end to end. What that showed:

- **Paused:** `printf 'PING\r\n' | nc -w 5 localhost 6399` connected immediately (no
  `ECONNREFUSED`) and received **no reply** for the full 5 s the probe was allowed to wait — it
  timed out idle, not refused. That is the accept-and-never-reply shape, confirmed live.
- **Unpaused:** the identical probe returned `+PONG` in **0.009 s**.

**This does not reproduce the ~2.15 s figure, and that is expected, not a discrepancy.**
`nc`/`redis-cli` have no client-side response timeout analogous to redis-rs's `response_timeout`
(500 ms) or `connection_timeout` (1 s) — left unbounded, a probe against a paused Redis simply
hangs until you give up, the backlog fills, or you unpause it (this was confirmed directly: an
earlier attempt with `redis-cli -t 30` neither returned nor errored inside 40 s and had to be
killed). The ~2.15 s / ~6.46 s figures in this section come **only** from Task 4's hermetic test,
which exercises the actual production client configuration
(`paigasus_redis::connect`'s `ConnectionManagerConfig`), not a generic client against a
manually paused container. Use this procedure to confirm the *mechanism*; use the automated test's
numbers to reason about *duration*.

**`iptables -I INPUT -p tcp --dport 6379 -j DROP` will not catch traffic to a Docker-published
port — this leg was not run here (no Linux netfilter on this host), but the reason is
architectural, not host-specific, and is worth stating plainly so nobody reaches for it during an
incident.** A connection to a `-p 6399:6379`-published port is DNAT'd before routing decides where
it goes, and the post-NAT packet never reaches `INPUT` at all, because the destination is the
container's network namespace, not the host's own stack. A rule dropped into `INPUT` never sees
this traffic.

**Neither does `DOCKER-USER`, for a probe run *from the Docker host itself* — the exact case this
procedure's `nc localhost 6399` above is an example of.** `DOCKER-USER` is a hook on the `filter`
table's `FORWARD` chain, and a packet only takes the `FORWARD` path when it arrives on one
interface and leaves on another — true for traffic reaching the published port from **outside**
the host (`nat PREROUTING` → routing → `FORWARD`/`DOCKER-USER`), but not for traffic a **local**
process originates. A locally-originated packet to a DNAT'd destination stays on the
**`nat OUTPUT` → `filter OUTPUT` → `POSTROUTING`** path — it is never forwarded, so `DOCKER-USER`
never evaluates it either, regardless of the rule's contents. The only mechanism that reliably
black-holes a **host-originated** probe is dropping the traffic inside the **container's own
network namespace** (e.g. `nsenter --net=<container-netns> iptables …`, or an `ip netns` variant),
which acts on the traffic after it has already crossed into the container's stack. `DOCKER-USER` is
the right tool only for traffic arriving from a genuinely external host. On a Linux operator host,
prefer `docker pause` anyway — it needs no `iptables` access, no netns entry, and reproduces the
identical shape regardless of where the probe originates.

### Audit retention & partitioning

`audit_log` is a **two-level partitioned table** (migration `m0008_partition_audit_log`, SMA-467):
`PARTITION BY LIST (outcome)` at the top, with each outcome subtree further `PARTITION BY RANGE
(occurred_at)` monthly. Full design rationale:
`docs/superpowers/specs/2026-07-15-sma-467-audit-log-partitioning-design.md`.

```text
audit_log                         PARTITION BY LIST (outcome)
├─ audit_log_committed            PARTITION BY RANGE (occurred_at)
│   ├─ audit_log_committed_2026_07   FROM ('2026-07-01 00:00:00+00') TO ('2026-08-01 00:00:00+00')
│   ├─ audit_log_committed_2026_08   …
│   └─ audit_log_committed_default    DEFAULT   ← RANGE write-safety backstop
├─ audit_log_denied               PARTITION BY RANGE (occurred_at)
│   ├─ audit_log_denied_2026_07      FROM (…) TO (…)
│   ├─ audit_log_denied_2026_08      …
│   └─ audit_log_denied_default       DEFAULT   ← RANGE write-safety backstop
└─ audit_log_other                DEFAULT (plain leaf)   ← LIST catch-all for a stray `outcome`
```

Retention drops whole aged-out **denied** month leaves; **committed** (compliance) leaves are kept
indefinitely by default — the outcome-aware asymmetry the original M5 design called for. All
partition bounds are fully-qualified UTC `TIMESTAMPTZ` literals (never bare dates), so leaf
boundaries can't drift with a session's `TimeZone` GUC.

**The maintenance task (`PgPartitionMaintainer`).** An in-app background task — no `pg_cron`/
`pg_partman` extension dependency — mirrors the outbox relay's shape: an awaited startup tick, then
a `tokio::select!` loop between an interval sleep and the shutdown-watch. Each tick does two
independent units of work (a create-ahead failure never blocks pruning, or vice versa):
1. **create-ahead** (`ensure_partitions_ahead`) — `CREATE TABLE IF NOT EXISTS` the monthly leaf
   (both outcome subtrees) for every month from now through `ahead_months` ahead.
2. **prune** — enumerates each subtree's actual child leaves from the Postgres catalog
   (`pg_inherits`) and `DROP TABLE IF EXISTS` any whose parsed `YYYY_MM` is older than the
   configured cutoff (never touches a `*_default`).

Every DDL statement runs in its own short transaction that takes
`pg_advisory_xact_lock(AUDIT_PARTITION_LOCK_KEY)` (the same lock key the `m0008` migration itself
uses, so a maintenance tick and a migration swap can never race) plus a bounded `SET LOCAL
lock_timeout = '5s'` — a CREATE/DROP that would block behind a live-insert lock on the parent
**backs off** (errors, logged, retried next tick) instead of queueing and stalling audit writes.

**Config — `[audit.retention]`** (in `iam.toml` / `IAM_AUDIT__RETENTION__*`; every field has a
default, so an absent block is valid config):

| key | default | meaning |
|---|---|---|
| `enabled` | `true` | `false` → the maintenance task is **not spawned at all** — no create-ahead, no pruning. See the recovery-trap caveat below before using this to "pause" retention. |
| `interval_secs` | `86400` (daily) | seconds between ticks; validated `> 0`. |
| `ahead_months` | `1` | months of leaf partitions to pre-create ahead of time; validated `1..=24`. |
| `denied_months` | `3` | drop denied monthly leaves older than this; `0` = never drop denied. |
| `committed_months` | `0` | drop committed monthly leaves older than this; `0` = never auto-drop committed (default — a non-zero value auto-deletes compliance rows and logs a startup `warn` stating the effective window). |

**`enabled = false` is a full off-switch, not a "pause deletes" mode — a recovery trap if used that
way.** Disabling stops create-ahead *and* pruning together. After `ahead_months` of real time
elapses, every new audit row for an uncovered month lands in the RANGE `*_default` instead of a
proper leaf, and a **polluted default then blocks create-ahead from ever creating that month's leaf
again — even after `enabled` is flipped back to `true`** (Postgres refuses to create/attach a range
partition whose bounds overlap rows already sitting in the default; see the manual reattach
procedure below). IAM logs a startup `warn` stating this consequence whenever `enabled = false`. **To
pause only deletions while keeping create-ahead healthy** (the usual intent when someone reaches
for "pause retention"), leave `enabled = true` and set `denied_months = 0` **and**
`committed_months = 0` instead — the task keeps running and creating leaves, it just drops nothing.

**Dropping a partition.** In steady state this is fully automatic — `prune` runs every tick and
issues `DROP TABLE IF EXISTS audit_log_denied_YYYY_MM;` (or `audit_log_committed_YYYY_MM;` if
`committed_months > 0`) for any leaf whose month is older than the configured cutoff. Both
`iam_audit_partitions_dropped_total{outcome="denied"|"committed"}` and IAM's per-tick `info` log
record what was dropped. To drop a specific month **ad hoc** (e.g. an emergency disk-pressure prune
ahead of schedule), the same DDL is safe to run by hand — it's the identical statement the task
itself runs:

```sql
BEGIN;
SET LOCAL lock_timeout = '5s';
SELECT pg_advisory_xact_lock(5580467); -- AUDIT_PARTITION_LOCK_KEY — same key the maintenance task uses
DROP TABLE IF EXISTS audit_log_denied_2026_04;
COMMIT;
```

Wrapping the manual DROP in the same `lock_timeout` + advisory-lock guardrails the automated task
uses avoids waiting indefinitely on a live-insert lock and avoids racing a concurrent maintenance
tick (which takes the same advisory-lock key before its own DDL).

Confirm the target is actually a monthly leaf (never a `_default`) and is genuinely outside the
range you want to keep before running this — there is no undo.

**The `*_default` partitions and `audit_log_other`.** `audit_log_committed_default` /
`audit_log_denied_default` (the RANGE defaults) and `audit_log_other` (the top-level LIST default,
catching any `outcome` other than `committed`/`denied`) exist purely as a write-safety backstop —
**no committed-audit insert may ever fail for lack of a partition**, since that insert runs inside
the triggering mutation's own transaction and a hard failure there rolls back the mutation itself.
In steady state (`ahead_months ≥ 1`, task ticking normally) **all three should stay permanently
empty** — `iam_audit_default_partition_rows` (§2.2) is the metric that verifies this, refreshed once
per successful tick. **Known blind spot:** this gauge freezes (doesn't climb) once the task is
stalled while retention stays enabled — exactly when a default is most likely to be actively
filling — so `iam_audit_partition_maintenance_ticks_total` (the `IamAuditPartitionMaintenanceStalled`
alert above) is the primary "is this even running" signal in that case, and the gauge is the
secondary "has it already fallen behind" signal. When retention is **disabled**, the gauge is not
frozen but **absent** — it is set from the same gated task and is never set in the first place — so
neither metric is a signal there; see the `IamAuditPartitionMaintenanceStalled` NOTE above. Treat a
nonzero gauge as urgent: it means live audit rows are currently landing outside any proper monthly
leaf.

**Manual reattach for a non-empty default.** Auto-remediation is a deliberate non-goal for v1 —
recovering a polluted default is a manual, rare, off-peak operation. Postgres refuses to create or
attach a new leaf whose bounds would overlap rows still sitting in a default, so the rows must be
moved out of the default *before* the proper leaf can exist. Example for a RANGE default holding
rows for July 2026 that never got its own leaf in time (substitute the actual affected year/month
and its follow-on month throughout):

```sql
BEGIN;
SET LOCAL lock_timeout = '5s'; -- back off rather than stall live inserts, same as the automated path.
SELECT pg_advisory_xact_lock(5580467); -- AUDIT_PARTITION_LOCK_KEY (m0008_partition_audit_log.rs) —
                                        -- serializes against a concurrent maintenance tick/migration.

-- 1. Build the leaf as a standalone table (same shape as the partitioned parent).
CREATE TABLE audit_log_denied_2026_07 (LIKE audit_log_denied INCLUDING ALL);

-- 2. Move the qualifying rows out of the default and into it.
WITH moved AS (
  DELETE FROM audit_log_denied_default
  WHERE occurred_at >= TIMESTAMPTZ '2026-07-01 00:00:00+00'
    AND occurred_at <  TIMESTAMPTZ '2026-08-01 00:00:00+00'
  RETURNING *
)
INSERT INTO audit_log_denied_2026_07 SELECT * FROM moved;

-- 3. Attach it as a proper leaf — now safe, since the default no longer holds any row in range.
ALTER TABLE audit_log_denied ATTACH PARTITION audit_log_denied_2026_07
  FOR VALUES FROM (TIMESTAMPTZ '2026-07-01 00:00:00+00')
  TO (TIMESTAMPTZ '2026-08-01 00:00:00+00');
COMMIT;
```

Swap `denied` for `committed` for the committed subtree. A non-empty `audit_log_other` (the LIST
default) is a different, rarer signal — it means a row was written with an `outcome` other than
`committed`/`denied`, which the domain never does deliberately; treat that as a data-integrity bug
to investigate (a writer bypassing `AuditOutcome`), not a create-ahead timing issue, and do not
attempt an automatic reattach without first understanding how the stray value got there.

**Retrieving the bootstrap `platform_admin` grant's audit row (SMA-468).** This row is not
findable the obvious way, so a quick `AuditFilter` guess comes back empty even when the row
exists. It is written as `action="GrantRole"` with `resource_prn` set to the Root PRN and
`actor_prn` **null** — null because operator configuration, not a principal, authorized the
grant. `AuditFilter` has no way to filter for a null `actor_prn` and no filter on `detail` at
all, so the grantee has to be recognized after the fact: it's in `detail.principal_prn`, and
`detail.source = "bootstrap_admins"` is what distinguishes this row from an operator-issued
`GrantRole`. The sharper trap is the lookback window — `PgAuditLog::query` applies a default
window whenever both `from` and `to` are absent, and `audit.query_default_window_days` defaults
to 90, so an unfiltered query against a database more than 90 days old silently returns nothing.
**Always pass an explicit `from`** at or before the deployment date when querying for this row
(`action=GrantRole` + `resource_prn=prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000`,
the literal value of `root_prn()`, `paigasus-iam-core/src/authz/model.rs`). This row is also a **one-shot artifact**, which is easy to
misread: `ensure_platform_admin` itself runs on *every* authenticated HTTP or gRPC request from
a configured identity, and a failed listing or transaction is retried on the next one. What does
not repeat is the *write* — once the grant row exists the existence check short-circuits, so no
second audit row is ever produced. Consequently, if `audit.retention.committed_months` is ever
set to a nonzero value, the row is eventually pruned like any other committed leaf and is **not
reproducible** once gone.

### Starter-policy reconciliation at boot

**What happens.** On every boot, `bootstrap::reconcile_policies` reconciles each starter Cedar
policy row against the code-defined content from `authz::roles::starter_policies()`, and
`reconcile_roles` does the same for the `role` table. Most rows converge, but two documented cases
deliberately do not: a row claiming a `starter_revision` newer than the running binary's is left
untouched (`stale_binary`, or the forged-revision case below), and a row whose convergence errors
is kept for that boot (`failed`). These rows are **code-owned**: the
`PutPolicy` API refuses both a persisted `system = true` row and any policy id in the starter
namespace (`authz::roles::STARTER_POLICY_IDS`), so the database is not a supported place to
customize them. A release refuses only the ids that it knows. An operator policy that an older
release accepted at a later starter id stops boot (`operator_collision`, below).

Each policy emits `iam_starter_policy_reconciles_total{outcome=...}`. System-ROLE reconciliation
shares the same counter but only for the `failed` row below — a role that seeds, converges, or is
already unchanged is not counted at all, and (unlike a policy) neither is an orphaned role row:

| `outcome` | Meaning | Action |
|---|---|---|
| `unchanged` | Content matches and provenance checks out. | None. |
| `seeded` | The row was absent and has been created. | None (expected on a fresh database). |
| `reconciled` | A release changed the policy; the row was converged. | None — this is the routine case that used to warn forever. |
| `adopted` | Both provenance columns were NULL, so the row's provenance was unknowable. That is expected for a row seeded before m0010 — but it is not proof of one; see below. | None on the first boot after upgrading. Afterwards, investigate. Also see below if it changed content. |
| `stale_binary` | The stored row was written by a NEWER release **and its provenance checks out**; this replica left it alone. | Expected briefly during a deploy. Persisting means an old replica is still running — or that the fleet was permanently rolled back, in which case it persists forever until a build with a higher `STARTER_POLICY_REVISION` ships. See below. |
| `externally_modified` | Something other than this service wrote the row. Converged and audited — **except** when the row also claims a newer revision, which is warned about but *not* repaired (see below). | **Investigate.** |
| `operator_collision` | An operator-authored policy uses a starter policy id. An older release accepted the id, because that release did not know it as a starter id. Boot refused to start and did not change the colliding row. The check runs before any starter write, so normally boot writes no policy row. If the check fails, or the row appears after it, the loop finds the row. Then boot still refuses to start, but other starter rows, before and after it, can already be converged. | **Act before the next boot.** Rename the policy. See "An operator policy at a starter policy id" below. |
| `orphaned` | A `system = true` **policy** row whose id is no longer code-defined. An orphaned system **role** row is WARN-logged (`reconcile_roles`) but does NOT increment this counter — a deliberate asymmetry with the policy half. | Retire it with `POST /v1/authz/system-policies/{id}/retire` once the fleet has converged — see "Retiring an orphaned system-owned row (SMA-481)" below. |
| `failed` | Converging one row errored — a starter **policy** row or a system **role** row, both under this same label. A row that already existed is kept for this boot; an absent row that couldn't be seeded is fatal. A starter **policy** row is kept only when a second ownership check proves that it is not an operator policy; a failed check is fatal. So is **any** failure when the pre-loop id snapshot was itself unreadable, because no row can then be proven to exist. | Check the ERROR log line — it names which case this was, and its `policy_id` vs `role_key` field says which half failed (the metric alone can't). Transient at low volume in the survivable case. |

**`externally_modified` — the one that matters.** It logs

```text
a system-owned starter policy was modified outside this service; converging it back to the code-defined content
```

and writes one `audit_log` entry capturing what was overwritten, because converging destroys the
evidence. Retrieve it with `action = "PutPolicy"` and `resource_prn` = the Root PRN, then match
`detail.source = "starter_policy_reconcile"` and `detail.reason = "external_modification"`.
`detail.previous_content.source` and `detail.previous_content.description` hold the overwritten
Cedar source and description — each capped independently at 8 KiB, flagged by its own
`detail.previous_content.truncated` (source) / `detail.previous_content.description_truncated`
(description) — and `detail.previous_content.kind` holds the overwritten `static`/`template`
value, which matters because a template stored as `static` fails to compile and takes boot down.

The one `externally_modified` case that writes **no** audit row is the forged-revision case below,
where nothing was overwritten because nothing was written at all.

**Always pass an explicit `from`.** `PgAuditLog::query` applies a default lookback whenever both
`from` and `to` are absent (`audit.query_default_window_days`, default 90), so an unfiltered
query against an older database silently returns nothing.

**What the warning is and is not.** It detects accidental and naive edits. It is a *provenance
hint*, not tamper evidence: the only actor who can modify a `system = true` row is one with
direct SQL access, and that same access recomputes the fingerprint trivially, at which point the
edit reads as a routine code change. Do not treat a quiet log as proof nothing was touched.

**A hand-patched starter policy is normally reverted on the next replica boot** — with one
exception: a patch that also raises `starter_revision` above the running binary's is *not*
repaired by any running replica, and needs the remediation in the next section. Otherwise there is
effectively no
escape hatch: a forked non-system policy can add a `forbid` but can never remove a code-defined
one, and a forked role *template* is never linked by any grant (a grant resolves its template by
`role_key`). Starter policies can be tightened out-of-band and cannot be loosened. If you need a
different starter policy, change the code.

**A newer revision this binary will not repair.** Reconcile defers unconditionally to a row whose
`starter_revision` exceeds the running binary's `STARTER_POLICY_REVISION` — there is one `policy`
table for the whole fleet, and an older replica rewriting a newer release's row is exactly what
the revision guard exists to prevent. Two situations produce it, and they are told apart by the
row's provenance:

- **Provenance intact** (`system = true` and a fingerprint matching the row's own content, which
  is what a genuine newer release always writes) → `outcome = "stale_binary"`, logged at INFO. A
  mixed-version deploy window. If it persists, an old replica is still running; if it persists
  *after* a deliberate rollback, that is also expected — vN leaves vN+1's policy set in place
  rather than self-healing backwards into a looser one, and the only way forward is a build whose
  `STARTER_POLICY_REVISION` exceeds the stored value.
- **Provenance broken** → `outcome = "externally_modified"`, logged at **WARN**, message
  `a starter policy row claims a revision newer than this binary's but its provenance does not
  check out`. Nothing but a hand edit produces this: a real newer release stamps both columns
  together. The row is **diverged and will not be repaired by any running replica** until a build
  with a higher revision ships. Treat it as an unresolved divergence of the authorization boundary
  — the row state alone does not say whether the stored policy is weaker, stricter, or merely
  differently worded, which is what the first remediation step below establishes.
  **Remediation:** compare the stored `source` against `authz::roles::starter_policies()` for that
  id, then either repair the row directly (restoring `system = true`, setting `starter_revision`
  at or below the running binary's value, and clearing `content_fingerprint` so the next boot
  converges and reports it) or ship a build with a higher `STARTER_POLICY_REVISION`.
  There is deliberately **no audit row** for this case: unlike a converged edit, which is a
  one-off because the next boot finds the row repaired, this recurs on every boot of every replica
  until a human acts, and `audit_log` is append-only — the same reasoning that keeps orphans
  unaudited. The WARN and this metric are the whole signal.

**`adopted` on the first boot after upgrading** is expected: the fingerprint column starts NULL
for every pre-existing row and is stamped on that boot. If the row's content had also drifted, an
audit entry with `reason = "adopted_unfingerprinted"` records what was replaced.

**`adopted` seen after that first post-upgrade boot is not routine.** Only a genuine pre-m0010 row
adopts, and such a row has *both* `content_fingerprint` and `starter_revision` NULL — this service
writes the two together and m0010 back-fills neither. A row that reappears as `adopted` therefore
means somebody cleared both columns by hand. (Clearing only the fingerprint, leaving the revision
stamped, is detected: it classifies `externally_modified` and is converged and audited like any
other edit.)

**An operator policy at a starter policy id (`operator_collision`).** Each release that adds a
starter policy reserves its id from that release on. An older release does not know the id, so
its `PutPolicy` accepts it. Examples are `tool_policy_reader` and `agent_event_writer`. If an
operator created a policy with such an id before the upgrade, boot finds a row with these
properties:

- `system = false`.
- `content_fingerprint` and `starter_revision` are both NULL. `PutPolicy` never writes them.
- The content is not the code-defined content.

Boot does not overwrite this row. An overwrite replaces the operator's policy, and that policy
then stops governing decisions with no other signal. Boot checks every starter id before it
writes any row. If it finds such a row, it writes nothing, logs one ERROR line for each id, and
increments `iam_starter_policy_reconciles_total{outcome="operator_collision"}` once for each id.
Then the replica does not start. The check can fail, or a row can appear after it, for example
from an older replica. Then the reconciliation loop finds the row. The loop does not stop at that
row. It converges the other starter rows, before and after the colliding row, and then boot
refuses to start. These writes are the same writes that a normal boot makes. Boot never changes
the colliding row. If the reconciliation of a row fails, boot checks the row again. If that check
also fails, boot refuses to start, because it cannot prove that the row is not an operator
policy. The error names every colliding id:

```text
operator-authored policies use reserved starter policy ids: agent_event_writer. Boot does not overwrite them. Rename each policy: ...
```

There is no automatic rename. To recover:

1. Roll back to the previous release. That release does not reserve the id.
2. Read the policy (`GetPolicy`). Create it again with `PutPolicy` under a new `policy_id`.
3. Delete the old policy with `DeletePolicy`. The old row is not a system row, so the API accepts
   the delete.
4. Upgrade again. Boot then seeds the starter policy at the free id.

If you cannot roll back, do the same steps in SQL on the `policy` table. Do not set
`system = true` on the operator row. Boot then treats the row as a system row and overwrites it.

A row that keeps ANY sign that this service wrote it is not this case. Examples are a row with a
fingerprint, a row with a revision, or a row with the code-defined content. Such a row is a
system row that drifted. It still converges as `externally_modified`. One hand edit now also
gives `operator_collision`: an edit that clears `system`, `content_fingerprint` and
`starter_revision` and also changes the content. That row has the exact shape of an operator
policy, so boot refuses to start. This is not a bypass, because a refused boot is louder than a
converge. Repair that row by hand, or delete it so that boot seeds it again.

**A pure provenance stamp still bumps `updated_at`** without changing any content and without
bumping `policy_gen`, so an `updated_at` change visible through `ListPolicies` is not by itself
evidence of a policy change.

### Retiring an orphaned system-owned row (SMA-481)

**What this is for.** The `orphaned` outcome above, and the sibling role-half `WARN` (`reconcile_roles`
does not increment a counter for it), name a `policy`/`role` row whose id
`authz::roles`/`authz::roles::starter_policies()` no longer defines. That row still compiles,
still links grants, and `PutPolicy`/`DeletePolicy` refuse to touch it (SMA-481 D3/D7) — it stays
in this half-alive state forever unless an operator acts. `POST
/v1/authz/system-policies/{id}/retire` is the only supported way to remove it: Root-only,
enforced inside `SystemRetirementService::retire` (in practice, the caller needs a
`platform_admin` grant at Root — the same posture as the dead-letter endpoints, §4). Follow the
steps below **in order**: the order is what keeps you from getting stuck, more than any of the
prose around it.

**1. Precondition, before anything else: every replica must be on a binary that no longer defines
the id.** `classify_starter_policy` (`paigasus-iam-core::authz::reconcile`) classifies an absent
row as `Absent` — "seed it" — *before* the revision guard ever runs. So a replica whose code
catalog still defines the retiring id will silently re-seed the policy row (and, for a role id,
its paired `role` row too, via `reconcile_roles`) the moment it next boots or reconciles.
Retiring mid-rollout is not merely risky, it is **silently undone**. `retire` does guard this
in-band (`409 fleet-not-converged`, step 3 below), but that guard only sees rows that still
exist at call time — it cannot stop a replica from re-seeding a row you just successfully
deleted a moment earlier. Confirm the rollout that dropped the id from the code catalog has
reached every replica before calling `retire` at all.

**2. Read the orphan `WARN`, then call the endpoint** as an actor holding a `platform_admin`
grant at Root:
```http
POST /v1/authz/system-policies/{id}/retire
Content-Type: application/json

{"acknowledge_decision_change": false}
```
**The body is optional, but "no body" and "empty body" are not the same request.** Omit the
`Content-Type` header entirely to send no body — that extracts as `None` and means "not
acknowledged". If you *do* send `Content-Type: application/json`, the body must be valid JSON:
`{}` (the field defaults to `false`) or an explicit `{"acknowledge_decision_change": …}`. A
`Content-Type: application/json` header with a genuinely empty body is a malformed request and
returns `400`, not an unacknowledged retirement — so `curl -X POST -H 'Content-Type:
application/json'` with no `--data` fails, while the same `curl` without the header succeeds.

A `200` returns `{"policy_id", "kind", "role_deleted"}` — the operator's only immediate record of
exactly what was destroyed (the durable copy is the `RetireSystemPolicy` audit entry, written in
the same transaction). Anything else below is a refusal, not a partial success — none of them
write anything.

**3. Handle a refusal:**

| response | meaning | what to do |
|---|---|---|
| `409 fleet-not-converged` | Some remaining **starter policy** row — one whose id the running binary still defines — was last written by a binary older than this one's `STARTER_POLICY_REVISION`, carries no revision at all (pre-m0010), or no starter row exists yet. Step 1's precondition, checked in-band. The orphan's own revision is deliberately not consulted: it is always older by construction, so counting it would refuse every genuine orphan. | Wait for the rollout to finish, then retry. There is no override. |
| `409 grants-survive` | The role still has live grants (the body lists `grants[]`, `total_surviving`, `truncated`). | Revoke each listed grant — `DELETE /v1/authz/role-grants/{id}` — then retry `retire`. **If a revoke 403s because its scope node is archived** (`RevokeRole` is a write action, and `forbid-archived-writes` blocks it even for `platform_admin`): restore the node (`POST /v1/{organizations\|projects\|teams}/{id}/restore`, matching the node's kind), revoke the grant, then re-archive it (`POST .../archive`). Skip this detour and there is no way to ever revoke a grant at an archived scope — the operator loops on `grants-survive` forever. |
| `409 decision-change-unacknowledged` | The id is a **static** policy — evaluated on every request rather than through a grant — so removing it changes decisions fleet-wide the instant it commits. The body's `source`/`description`/`kind` is exactly the content that would be destroyed; the refusal IS the preview. | Read `source`, decide whether the change is really wanted, then re-send with `{"acknowledge_decision_change": true}`. The flag is a harmless no-op if the id turns out to be a template instead. |
| `409 system-immutable` | The id is still code-defined — this was never an orphan. | Nothing to retire; a live starter row is governed by `PutPolicy`/`DeletePolicy`, not this endpoint. |
| `404` | No row exists at that id. | **Retirement is deliberately not idempotent** — a second retirement of an id already retired also 404s. Treat an unexpected `404` as "the operator's model of the system is wrong," not as a no-op repeat: re-`GET`/list the row before assuming this was a retry. |

**4. Confirm, and know what a returning `WARN` means.** After a `200`, confirm the orphan `WARN`
is gone on the next boot of every replica. **If it comes back, the fleet had not actually
converged when `retire` was called** — some replica's code catalog still defined the id and
re-seeded the row per step 1 — and the fix is simply to repeat the retirement once convergence is
confirmed. **Nothing is corrupted**; the row was re-seeded, not left half-deleted.

**5. Watch the metric.** `iam_system_rows_retired_total{outcome="retired"}` increments once the
deletes, the `PolicyDeleted` event, and the audit entry all commit (see `names.rs`'s doc comment,
§2.2, for exactly which outcomes do — and, just as importantly, do NOT — touch this counter).
`outcome="blocked"`/`outcome="refused"` exist too, but watching only `retired` misses a
retirement that keeps getting blocked or refused without ever succeeding.

**6. What this endpoint cannot reach.** A hand-inserted `role` row whose `template_id != key`.
Every row this service itself ever wrote satisfies `policy_id == role.key == role.template_id`
(`authz::roles` module doc), and the endpoint keys off that one shared id — `lock_policy_in`/
`lock_role_in` both look it up directly, with no separate lookup for a mismatched
`template_id`. A `role` row with a mismatched `template_id` can only have been written by hand,
outside this service, and is unreachable through `retire`; it needs direct database work instead
(remove the row and whatever grants now reference it in FK order — grants, then role, then
policy — since `fk_role_grant_role` and `fk_role_template` are both restrict). **That is the
order the foreign keys force on you by hand; it is not the order the service follows.** `retire`
never deletes a grant at all: it refuses (`409 grants-survive`) while any survive and makes you
revoke them through the audited `RevokeRole` path first (design D4), so its own delete order is
only role → policy. Deleting grants by hand here bypasses that audit trail and the
`policy_gen` bump — it is the unsupported path, which is exactly why it is the last resort.

---

## 5. Cardinality & privacy

**Never a metric label:** `model` (caller-supplied, unbounded — a single malicious or buggy
client could mint unlimited series), any PRN (principal/resource/tenant identifiers), API key
id, raw request path, or any free-form error string. This preserves the same privacy bar the
gateway already applies to its structured logs (never log/label prompt bodies or credentials) and
prevents Prometheus cardinality blow-ups / OOM.

**Only bounded, closed-enum or template labels are allowed:**
- `route` — the axum `MatchedPath` **template** (e.g. `/v1/chat/completions`), never the raw
  incoming path.
- `method` — the fixed HTTP verb set.
- `status_class` — `2xx`/`4xx`/`5xx` (never the raw numeric status).
- `grpc_status` — the canonical tonic status-code name (a fixed enum), never derived from
  `:path`.
- `decision` — `allow`/`deny`.
- `cache` — `hit`/`miss`/`bypass`.
- `outcome` — `committed`/`denied`.
- `operation` — `introspect`/`authorize`.
- `result` — `ok`/`denied`/`unavailable`/`error`.
- `role` — the closed `RedisRole` enum (SMA-476): `authz`/`api_keys`/`jwks`. Bounded by the type
  system at the call site, not derived from anything caller-supplied.
- `to` — the breaker's target state on a transition (SMA-476): `open`/`half_open`/`closed`.
- `counter` — which authz generation counter rewound (SMA-474): `policy_gen`/`entity_gen`.
  Derived from a Rust enum (`Which`), never from anything caller-supplied.
- `reason` — how a rewind presented (SMA-474): `missing` (the key was gone) / `lower` (it came
  back at a smaller value). Two literals chosen at the emit site.
- `defect` — why just-in-time provisioning failed (SMA-698): `missing_email`/`email_conflict`.
  One function with an exhaustive `match` on `ProvisioningDefect` makes the value. It never
  comes from a token claim.
- gRPC `service`/`method` — **compile-time string literals** supplied at each `record_grpc` call
  site (e.g. `"Authorization"`/`"IsAuthorized"`), never derived from the request `:path` — a
  scanning client hitting an arbitrary RPC path cannot mint new label values, unlike an HTTP
  `MatchedPath`, which is why gRPC needed no additional guard beyond "use literals."

**How to add a new metric safely** (so it doesn't silently rot or blow up cardinality):
1. Add the metric name as a `const` in `paigasus_observability::names` (snake_case,
   service-prefixed, `_total` suffix for counters, base-unit `_seconds` for latency histograms),
   and add it to the `names::ALL` slice.
2. Instrument the call site using only the bounded label set above (or extend that set
   deliberately, with the same never-unbounded discipline — get a second pair of eyes on any new
   label).
3. Reference the metric from a Grafana dashboard panel and/or an alert rule as needed.
4. Run the drift test (`paigasus-observability`'s `tests/drift.rs`, part of the normal CI gate) —
   it extracts every `iam_`/`gateway_`-prefixed identifier from the committed dashboard JSON and
   rule YAML `expr` fields (a prefix-anchored scan, so label keys like `status_class`, PromQL
   function/keyword tokens like `rate`/`sum`/`by`, and template vars like `$__rate_interval`
   never match and need no separate allowlist), strips a trailing histogram/summary suffix
   (`_bucket`/`_sum`/`_count`), and asserts every remaining identifier is in `names::ALL`.
   **A metric emitted by code but never added to `names::ALL` — or referenced in a dashboard/rule
   but never in `names::ALL` — fails this test.** This is what keeps the ops artifacts from
   silently rotting relative to the code.
5. Run `promtool check config`, `promtool check rules`, and `promtool test rules` (also part of
   CI) to validate the PromQL/YAML itself and confirm any new alert actually fires against a
   synthetic series.

---

## 6. Future

Not implemented in this cycle; tracked as explicit follow-ups:

- **OpenTelemetry (OTLP) trace/metric export**, to correlate metrics with the existing structured
  JSON `tracing` logs. Today metrics are Prometheus-pull-only.
- **mTLS on the `/metrics` scrape endpoint** — the separate-listener bind (`[metrics].addr`) is
  in-scope today; mutual TLS on top of it is the next hardening step.
- **Full tower-layer gRPC metrics** (a trailer-classifying body-wrapper layer), if a
  non-handler-scoped instrumentation approach is ever wanted instead of the current
  per-handler-boundary `record_grpc` calls.
- **Hosted Prometheus + Grafana deployment**, long-term metrics storage, and alert **routing**
  (Alertmanager → PagerDuty/Opsgenie or similar) — this RUNBOOK's alert rules define *what* fires,
  not *where it pages*; routing is deployment-specific and not yet configured anywhere.
- **Bulk discard**, if `[outbox.retention].parked_days` proves insufficient in practice for
  retiring a mass-parked backlog. There is deliberately no bulk-discard endpoint today (SMA-469);
  the supported bulk-retirement path is the retention sweep — see `IamOutboxEventsParked`'s
  remediation (§4) for the `parked_days` procedure.
- **`DETACH … CONCURRENTLY` partition drops** (PG14+) instead of a `lock_timeout`'d
  `DROP TABLE IF EXISTS`, and **auto-remediating a non-empty `DEFAULT` partition** (moving leaked
  rows into a freshly created leaf automatically instead of the manual §4 reattach procedure) —
  both explicit SMA-467 non-goals for v1, which favored simplicity + observability over auto-repair
  machinery.
- **Gateway M5** observability: provider-routing, cost/budget, and response-cache metrics, and a
  corresponding dashboard extension — those surfaces (multi-provider routing, caching, budgets)
  don't exist yet; this cycle scoped gateway metrics to the M0 auth+proxy surface only.
- **A combined IAM introspect-and-authorize RPC**, which would also reduce the gateway's
  per-request round-trip count and the surface area of `GatewayIamDependencyUnavailable`.
- **A Redis circuit breaker shipped in SMA-476** — every Redis command now runs behind a
  per-connection breaker (`paigasus_redis::RedisHandle`) that stops attempting a known-down
  backend, capping the recovery lag added on top of any Redis outage at ~6 s instead of paying
  ~2.15 s **per failed command** for the outage's entire duration. Degradation (cache bypass, or
  503s on the fail-closed JWKS path) still lasts as long as the breaker itself stays non-closed,
  plus that ~6 s recovery lag once Redis is back — it is not a flat "6 s and done". See §4 "Authz
  availability posture" for the full mechanism, the measured numbers, and the three alerts. What
  remains genuinely open:
  - **`connection_timeout` stays at redis-rs's 1 s default** (SMA-476 D2) — a remote/managed Redis
    (higher baseline RTT, a proxy hop in front of it) makes a global tightening a false-trip risk
    against connections that are merely slow, not down, so it was deliberately left alone rather
    than tuned down alongside the breaker.
  - **SMA-473 D10's boot-tolerance residual.** `paigasus_redis::connect` is still eager and
    breaker-independent at boot (SMA-476 D11: a single boot dial has nothing to break on, so the
    breaker starts Closed and wraps commands only), so a Redis that is down or slow to start at
    boot still fails `AppState::new` and costs a crash-restart, exactly as before this cycle. If a
    deferred retry-loop-at-boot ever ships to close that gap, it must be revisited **together with**
    D11's decision: a boot that retries is a boot that *can* accumulate failures, and whether those
    should seed the breaker is a real question this cycle deliberately left open rather than
    answered.
- **Postgres-backed generation counters**, so a grant/revoke and its invalidation bump commit in
  one transaction. That removes §4's revocation-staleness window entirely rather than bounding
  it, and removes the `maxmemory-policy` mandate; it needs an ADR and a migration (SMA-470 D3).
