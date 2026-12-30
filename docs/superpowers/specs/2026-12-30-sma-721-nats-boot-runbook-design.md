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
| F6 | `docs/ops/RUNBOOK-nats.md:115` | "no-listener failure" |
| F7 | `docs/ops/RUNBOOK-observability.md:137` | the section explains an `iam_nats_connected` reading of `0` on a crash-looping new pod; such a pod has no series, and the section has no such text |
| F8 | `docs/ops/RUNBOOK-observability.md:697-704` | "two distinct causes"; there are five boot errors, and a rejected credential is `Connect`, not `Credentials` |
| F9 | `docs/ops/RUNBOOK-containers.md:204-205` | `migrating` means that the schema is not yet applied; the status also covers the later boot steps |

The issue names F1 and F2. The others are the same defect, or are in text that the section needs.

## 2. Facts

### 2.1 Source (`rs/crates/services/paigasus-iam/src/main.rs`)

| Step | Lines |
|---|---|
| Connect to Postgres | 141 |
| Bind HTTP, gRPC and the optional metrics listener (metrics enabled and `metrics.addr` set) | 158-173 |
| Log `paigasus-iam listeners bound; migrating` | 283 |
| `boot_deferred` runs `migrate_under_lock` | 460 |
| `boot_deferred` calls `AppState::new` (fails if a configured Redis is unreachable) | 478 |
| `boot_deferred` calls `NatsEventPublisher::connect` | 563-565 |
| Spawn the outbox relay | 645-669 |
| Install the boot slot, so that `/readyz` can answer 200 | 799 |
| On `Err`: log `boot failed after the listeners were bound; draining`, drain, return the error | 313-326 |
| The drain limit, `DRAIN_TIMEOUT` = 10 s | 428 |
| `main()` writes `Error: {error:?}` to stderr and returns the failure exit code | 33-41 |

### 2.2 Measurement (2026-12-30)

A debug `paigasus-iam` ran against Postgres 16 with `backend = "nats"`. The binary came from another
worktree at `f7ef68b8f`. `main.rs`, `boot.rs`, `adapters/events` and `paigasus-logging` have no
difference between that commit and the base of this branch.

| Case | Exit code | Time to exit | While it ran |
|---|---|---|---|
| Broker port closed, empty database | 1 | 0.8 s | `/healthz` 200, `/readyz` 503 `{"status":"migrating"}`, `/metrics` 200 |
| The same, second start | 1 | 0.6 s | the same |
| Broker accepts TCP and sends nothing | 1 | 5.6 s | the same |
| `credentials_file` absent, empty database | 1 | 1.9 s | the same |
| `credentials_file` is not a credential | 1 | 1.4 s | the same |

More results:

- `/metrics` had `iam_grpc_health_serving 0` and `iam_outbox_relay_publish_failures_total 0`. It had
  no `iam_nats_connected` sample, because the sampler starts only after `connect` succeeds.
- The first start applied 27 migrations before the NATS dial failed. They stayed applied. The second
  start applied 0.
- The JSON `ERROR` line has `"error":"nats connect failed"` only. It does not have the cause.
- The cause is on stderr, after the JSON lines: `Error: nats connect failed`, then `Caused by:` with
  `IO error: Connection refused (os error 61)` or `timed out`.
- For the two credentials cases, the `error` field names the file path.
- `StreamConfigDrift` was not measured. Its text comes from `nats_publisher.rs`.
- Four more cases were measured during the code review, against nats-server 2.15.3. A rejected
  connection gives `nats connect failed` and `authorization violation`. A missing `STREAM.INFO` grant
  and a wrong inbox prefix both give `could not be ensured` and `jetstream request timed out` after
  2.7 to 2.9 s. A server without JetStream gives `could not be ensured` and `jetstream unavailable`.
- The 5 s limit is the `async-nats` default. It applies to each resolved address in turn
  (`connector.rs`, `try_connect_to_server`).

## 3. Goals and non-goals

Goals:

- Correct F1 to F9.
- State the SMA-571 boot order and cite the current `main.rs` lines.
- Keep the `CrashLoopBackOff` symptom.
- Tell the operator that a scrape of this window is possible but not certain.

Non-goals:

- No code change, no alert change, no new gate.
- No change to the heading. `RUNBOOK-nats.md:15` links to its anchor.
- No change to the stream-drift remediation, or to the dated specs and plans.
- No new alert for a crash loop.

## 4. Approaches

- **A. Correct the claims in all the runbooks that have them (chosen).** It removes every known copy
  of the defect.
- **B. Correct only the section that the issue names.** It meets the acceptance criteria, but
  `RUNBOOK-nats.md` then contradicts the section that it links to.
- **C. Replace the section with a link to `RUNBOOK-containers.md`.** That file has the probe
  behaviour, but not the NATS failure. The operator would have to join two texts in an incident.

## 5. The new text

### 5.1 `RUNBOOK-observability.md`: "What happens"

> **What happens.** IAM boots in this order (SMA-571; the line numbers are for
> `rs/crates/services/paigasus-iam/src/main.rs`):
>
> 1. Validate the config, load the gRPC certificate and connect to Postgres (`:71`, `:133-141`).
> 2. Bind the HTTP and gRPC listeners, and the metrics listener if metrics are enabled and
>    `metrics.addr` is set (`:158-173`). The log line is `paigasus-iam listeners bound; migrating`
>    (`:283`).
> 3. Migrate the database (`boot_deferred`, `:460`) and build the application state (`:478`).
> 4. With `[outbox.publisher].backend = "nats"`, call `NatsEventPublisher::connect` (D7,
>    `:563-565`).
> 5. Start the outbox relay (`:645-669`), then install the application routes (`:799`). Only then
>    can `/readyz` answer `200`.
>
> If step 4 fails, IAM logs `boot failed after the listeners were bound; draining`, drains the
> listeners for at most 10 s (`:313-326`), and exits nonzero (`:33-41`). Under an orchestrator this
> presents as **`CrashLoopBackOff`**, not a degraded-but-serving pod. Every failure in steps 3 to 5
> writes the same log line, so read its `error` field. If the log has no `listeners bound; migrating`
> line, the failure is in step 1 or 2, before NATS.
>
> **What you see before the exit.** The ports are bound, but the replica never becomes ready:
>
> - `/healthz` answers `200`. `/readyz` answers `503 {"status":"migrating"}`, also after the
>   migration is complete. So `migrating` here does not prove that the migration is the problem.
> - `/metrics` is live if metrics are enabled, and `iam_grpc_health_serving` is `0`. The pod has no
>   `iam_nats_connected` series, because its sampler starts only after `connect` succeeds. Read that
>   gauge on the replicas that already run. `0` there also points to a shared cause: the broker, or a
>   bad credential or CA rotation (`RUNBOOK-nats.md` §5 and §6). `1` there makes the config, the
>   credentials or the network path of the new pod more likely, but it shows only the connection. It
>   does not rule out stream drift or a JetStream fault on the broker.
> - The window is short. After the migration it is usually less than 2 s, plus about 5 s for each
>   broker address that does not answer, plus `publish_timeout_secs` (default 2 s) if a JetStream
>   request gets no answer. A scrape can miss it, so do not use a missing series as evidence.
> - `TargetDown` can fire, because the port is closed between the restarts. If scrapes do hit the
>   window and no other replica serves, `IamGrpcHealthNotServing` can fire. The cause is then NATS,
>   not the database.
> - The migrations of step 3 stay applied. A crash loop on NATS does not roll back the schema.

### 5.2 `RUNBOOK-observability.md`: "Why boot-time"

> **Why boot-time rather than a background retry.** A NATS-backed deployment that started serving
> HTTP/gRPC traffic with no working delivery sink would look healthy on every existing check while
> silently accumulating an outbox backlog with no bound (D7's rationale). Failing the boot before the
> replica becomes ready is the deliberate trade: the listeners are bound at that time, but `/readyz`
> answers `503`, so the replica stays out of the Service's endpoints. See spec §3.3 and §7 for why
> `/readyz` does *not* also gate on NATS health post-boot (a broker outage on an already-running
> replica does not take it out of rotation; `IamOutboxPublishFailures` above,
> `IamOutboxBacklogAgeHigh`, and `iam_nats_connected` are that signal instead).

### 5.3 `RUNBOOK-observability.md`: the causes

The intro line and the first bullet become:

> **The causes, all fatal at boot, told apart by the error text.** The `boot failed…` log line has
> only the outer message in its `error` field, e.g. `nats connect failed`. The cause follows on
> stderr when the process exits, as plain text: `Error: nats connect failed`, then a `Caused by:`
> list.
>
> - **Broker unreachable or credentials rejected.** `NatsPublisherError::Connect`, `nats connect
>   failed`. The `Caused by:` list tells them apart, e.g. `IO error: Connection refused`, `timed out`
>   or `authorization violation`. (Upstream `async-nats` renders the cause in both its own `Display`
>   and `source()`, so the innermost text can appear twice — that duplication is upstream's
>   rendering, not a bug here.) **Remediation:** restore broker reachability (network, DNS, the
>   `nats-server` process itself) or fix the `url`/`credentials_file` config, then let the
>   orchestrator restart the pod (or restart it manually).

The stream-drift bullet does not change. After it, add:

> - **Credentials file or stream setup.** `nats credentials file <path> could not be loaded` or `could
>   not be parsed`: see [`RUNBOOK-nats.md`](./RUNBOOK-nats.md) §4. `jetstream stream IAM_EVENTS could
>   not be ensured` (a missing grant, a wrong `inbox_prefix`, or no JetStream): see its §3.

### 5.4 `RUNBOOK-observability.md`: "Confirm which case you're in"

> **Confirm which case you're in** from the log, not from metrics: no series names the cause. Read
> `kubectl logs --previous` (or the platform-equivalent) on the crash-looping pod. Do not filter for
> JSON, because the `Error:` and `Caused by:` lines are plain text.

In the note after this paragraph, limit "a denied publish … never crash-loops" to an event publish
after the boot, because a missing stream grant does fail the boot (found in the final review).

### 5.5 `RUNBOOK-observability.md`: two references

- `:137` (F7): "for what a `0` reading alongside a crash-looping *new* pod means versus a `0` on an
  already-running one" becomes "for how to read this gauge on the running replicas while a *new* pod
  crash-loops (the new pod has no series)".
- `:1247`, the first checks of `IamGrpcHealthNotServing`: after "A migration also gives
  `NOT_SERVING`." add "A boot that fails on NATS does too: see "NATS backend: boot hard-fails…"
  above."

### 5.6 `RUNBOOK-nats.md` section 3, "Symptom"

> **Symptom.** The process exits nonzero at boot, after its listeners bind and before it becomes
> ready: `/readyz` answers `503` for a short time, then `CrashLoopBackOff` under an orchestrator (see
> `RUNBOOK-observability.md`'s "NATS backend: boot hard-fails…" section for the general shape of
> this). The log line `boot failed after the listeners were bound; draining` names the stream in its
> `error` field: `jetstream stream IAM_EVENTS could not be ensured` (`NatsPublisherError::Ensure`).

After the "Cause" paragraph, add a table that tells the causes of this error apart: a missing grant, a
wrong `inbox_prefix`, a broker that does not answer, and no JetStream. At the end of section 2, say
that the inbox mismatch fails the boot (found in code review round 1).

Code review round 2 found that section 2 then contradicts the new table: it says that the log has no
line for an inbox mismatch. A measurement on a running IAM showed the line `nats server error: …
Permissions Violation for Subscription to "_INBOX.…"`, once, when the broker refused the
subscription. Correct section 2, and add the sign to `ops/nats/permissions.md` section 7.

Code review round 3 found two more points. The `iam_nats_connected` advice in 5.1 now names a bad
rotation, and says that `1` does not rule out a JetStream fault. The table has a row for errors that
the broker names. Measured: an account without JetStream gives `JetStream not enabled for account`,
and an account with zero storage gives `insufficient storage resources available`.

### 5.7 `RUNBOOK-nats.md` section 4, "Symptom"

Replace "Same boot-time, no-listener failure as §3" with "Same boot-time failure as §3".

### 5.8 `RUNBOOK-containers.md:204-205`

"`migrating` means the schema is not yet applied" becomes "`migrating` means the boot is not
complete (the migration, or a later step such as the NATS connection)".

## 6. Verification

1. This search matches F1 to F6, F8 and F9 before the edit (measured). After the edit it matches only
   `RUNBOOK-nats.md:157`, which is about another subject. It is multiline, because F2 breaks across
   two lines:
   `rg -U 'before\s+anything\s+binds|before\s+any\s+listener|no\s+port\s+bound|no-listener|no\s+metrics\s+(exist|scrape)|final\s+line|Two\s+distinct\s+causes|schema\s+is\s+not\s+yet\s+applied' docs/ops`.
   For F7, read row `:137`.
2. Each cited `main.rs` line holds the named code at the commit that ships.
3. The heading and its anchor do not change.
4. `repo:observability-drift` passes. It reads `docs/ops/RUNBOOK-*.md`.

## 7. Residual risk

- **The line numbers go out of date.** The issue asks for them. The text also names the functions
  and the log lines, so a reader can still find the code. No gate checks the numbers.
- **The times come from a debug build on one development Mac.** The text says "usually" and "about".

## 8. Challenge record

The `spec-challenger` verdict was "approve with changes": no BLOCKER, 4 MAJOR, 8 MINOR, 2 QUESTION.
All findings are accepted.

| Finding | Change |
|---|---|
| M1: row `:137` points to text that does not exist | F7, 5.1, 5.5 |
| M2: "two distinct causes" is false | F8, 5.3 |
| M3: the search passed before the edit for F2 | section 6 |
| M4: no alert is named | 5.1, 5.5 |
| m1: wrong line for F6 | section 1 |
| m2: 5 s is for each address | 2.2, 5.1 |
| m3: missing boot steps; the log line is not only for NATS | 2.1, 5.1 |
| m4: the metrics listener condition | 2.1, 5.1 |
| m5: "include stderr" is not an action | 5.4 |
| m6: two replacements did not join | 5.2, 5.3 |
| m7: `RUNBOOK-containers.md` kept a wrong sentence | F9, 5.8 |
| m8: the exit code citation | 2.1, 5.1 |
| Questions: unmeasured cases | 2.2: all cases measured except stream drift; 5.6 gives no time |
