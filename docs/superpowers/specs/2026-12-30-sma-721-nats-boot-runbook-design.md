# SMA-721: correct the NATS boot section of the runbooks

- Issue: SMA-721 (Bug, Low, `area:docs`, `area:observability`)
- Base: `origin/main` `e19abdbf1`
- Size: a small change. Documentation only.

## 1. Problem

SMA-571 changed the IAM boot order. IAM now binds its listeners first, then migrates, then dials
NATS. The runbooks still describe the old order. An operator who reads them during an incident
looks for the wrong symptoms.

These sentences are false today:

| # | Place | False claim |
|---|---|---|
| F1 | `docs/ops/RUNBOOK-observability.md:681-687` | `connect` runs before any listener is spawned; no port is bound; no `/readyz` failure; no Prometheus series |
| F2 | `docs/ops/RUNBOOK-observability.md:691-692` | IAM fails "before anything binds" |
| F3 | `docs/ops/RUNBOOK-observability.md:700-704` | the final log line is the error with its full cause chain |
| F4 | `docs/ops/RUNBOOK-observability.md:729-731` | no metrics exist for a pod that did not finish its boot |
| F5 | `docs/ops/RUNBOOK-nats.md:94-97` | the process exits before any listener binds; no metrics scrape |
| F6 | `docs/ops/RUNBOOK-nats.md:118` | "no-listener failure" |

The issue names F1 and F2. F3 to F6 are the same defect, or are next to it in the same text.

## 2. Facts

### 2.1 Source (`rs/crates/services/paigasus-iam/src/main.rs`)

| Step | Lines |
|---|---|
| Connect to Postgres | 141 |
| Bind HTTP, gRPC and the optional metrics listener | 158-173 |
| Log `paigasus-iam listeners bound; migrating` | 283 |
| `boot_deferred` runs `migrate_under_lock` | 460 |
| `boot_deferred` calls `NatsEventPublisher::connect` | 563-565 |
| Spawn the outbox relay | 645-669 |
| Install the boot slot, so that `/readyz` can answer 200 | 799 |
| On `Err`: log `boot failed after the listeners were bound; draining`, drain, return the error | 313-326 |
| The drain limit, `DRAIN_TIMEOUT` = 10 s | 428 |

### 2.2 Measurement (2026-12-30)

A debug `paigasus-iam` ran against Postgres 16 with `backend = "nats"`. The binary came from another
worktree at `f7ef68b8f`. `main.rs`, `boot.rs`, `adapters/events` and `paigasus-logging` have no
difference between that commit and the base of this branch.

| Case | Exit code | Time to exit | While it ran |
|---|---|---|---|
| Broker port closed, empty database | 1 | 0.8 s | `/healthz` 200, `/readyz` 503 `{"status":"migrating"}`, `/metrics` 200 |
| The same, second start | 1 | 0.6 s | the same |
| Broker accepts TCP and sends nothing | 1 | 5.6 s | the same |

More results:

- `/metrics` had `iam_grpc_health_serving 0` and `iam_outbox_relay_publish_failures_total 0`. It had
  no `iam_nats_connected` sample, because the sampler starts only after `connect` succeeds.
- The first start applied 27 migrations before the NATS dial failed. They stayed applied. The second
  start applied 0.
- The JSON `ERROR` line has `"error":"nats connect failed"` only. It does not have the cause.
- The cause is on stderr, after the JSON lines: `Error: nats connect failed`, then `Caused by:` with
  `IO error: Connection refused (os error 61)` or `timed out`.

## 3. Goals and non-goals

Goals:

- Correct F1 to F6.
- State the SMA-571 boot order and cite the current `main.rs` lines.
- Keep the `CrashLoopBackOff` symptom.
- Tell the operator that a scrape of this window is possible but not certain.

Non-goals:

- No code change, no alert change, no new gate.
- No change to the heading. `RUNBOOK-nats.md:15` links to its anchor.
- No change to the stream-drift remediation, or to the dated specs and plans.
- No new alert for a crash loop.

## 4. Approaches

- **A. Correct the claims in both runbooks (chosen).** It removes every known copy of the defect.
- **B. Correct only the section that the issue names.** It meets the acceptance criteria, but
  `RUNBOOK-nats.md` then contradicts the section that it links to.
- **C. Replace the section with a link to `RUNBOOK-containers.md`.** That file has the probe
  behaviour, but not the NATS failure. The operator would have to join two texts in an incident.

## 5. The new text

### 5.1 `RUNBOOK-observability.md`: "What happens"

> **What happens.** IAM boots in this order (SMA-571; the line numbers are for
> `rs/crates/services/paigasus-iam/src/main.rs`):
>
> 1. Bind the HTTP and gRPC listeners, and the metrics listener if `metrics.addr` is set
>    (`:158-173`). The log line is `paigasus-iam listeners bound; migrating` (`:283`).
> 2. Migrate the database (`boot_deferred`, `:460`).
> 3. With `[outbox.publisher].backend = "nats"`, call `NatsEventPublisher::connect` (D7,
>    `:563-565`).
> 4. Start the outbox relay (`:645-669`), then install the application routes (`:799`). Only then
>    can `/readyz` answer `200`.
>
> If step 3 fails, IAM logs `boot failed after the listeners were bound; draining`, drains the
> listeners for at most 10 s, and exits nonzero (`:313-326`). Under an orchestrator this presents as
> **`CrashLoopBackOff`**, not a degraded-but-serving pod.
>
> **What you see before the exit.** The ports are bound, but the replica never becomes ready:
>
> - `/healthz` answers `200`. `/readyz` answers `503 {"status":"migrating"}`, also after the
>   migration is complete. So `migrating` here does not prove that the migration is the problem.
> - `/metrics` is live if metrics are enabled. `iam_grpc_health_serving` is `0`. There is no
>   `iam_nats_connected` series, because its sampler starts only after `connect` succeeds.
> - The window is short: less than 1 s for a refused connection, and about 5 s for a broker that
>   does not answer (measured with an already migrated database). A scrape can miss it. Do not
>   use a missing series as evidence.
> - The migrations of step 2 stay applied. A crash loop on NATS does not roll back the schema.

### 5.2 `RUNBOOK-observability.md`: "Why boot-time"

Keep the first sentence and the reference to the spec. Replace "Failing fast, before anything binds,
is the deliberate trade" with:

> Failing the boot before the replica becomes ready is the deliberate trade. The listeners are bound
> at that time, but `/readyz` answers `503`, so the replica gets no traffic from a balancer that
> obeys readiness.

### 5.3 `RUNBOOK-observability.md`: the first cause

Replace the sentence about the final log line with:

> The `boot failed after the listeners were bound; draining` line has only the outer message in its
> `error` field, e.g. `nats connect failed`. The cause follows on **stderr** when the process exits:
> `Error: nats connect failed`, then a `Caused by:` list, e.g. `IO error: Connection refused` or
> `timed out`.

The note about the duplicated innermost text stays, because the `Caused by:` list also repeats it.

### 5.4 `RUNBOOK-observability.md`: "Confirm which case you're in"

> **Confirm which case you're in** from the log, not from metrics. A scrape of the short boot window
> can show that the replica is not ready, but no series names the cause. Read
> `kubectl logs --previous` (or the platform-equivalent) on the crash-looping pod, and include
> stderr.

### 5.5 `RUNBOOK-nats.md` section 3, "Symptom"

> **Symptom.** The process exits nonzero at boot, after its listeners bind and before it becomes
> ready: `/readyz` answers `503` for a short time, then `CrashLoopBackOff` under an orchestrator (see
> `RUNBOOK-observability.md`'s "NATS backend: boot hard-fails…" section for the general shape of
> this). The log line `boot failed after the listeners were bound; draining` names the stream in its
> `error` field: `jetstream stream IAM_EVENTS could not be ensured` (`NatsPublisherError::Ensure`).

### 5.6 `RUNBOOK-nats.md` section 4, "Symptom"

Replace "Same boot-time, no-listener failure as §3" with "Same boot-time failure as §3".

## 6. Verification

1. A search for `before any listener`, `no port bound`, `no-listener`, `before anything binds` and
   `no metrics exist` in `docs/ops/` finds nothing.
2. Each cited `main.rs` line holds the named code at the commit that ships.
3. The heading and its anchor do not change.
4. `repo:observability-drift` passes. It reads `docs/ops/RUNBOOK-*.md`.

## 7. Residual risk

- **The line numbers go out of date.** The issue asks for them. The text also names the functions
  and the log lines, so a reader can still find the code. No gate checks the numbers.
- **`RUNBOOK-containers.md:204` says that `migrating` means "the schema is not yet applied".** That is
  not exact between the migration and the slot install. This change does not touch that file. Section
  5.1 gives the exact meaning for the NATS case.
