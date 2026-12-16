# SMA-937: IAM gRPC health follows the database, and the gateway's `/readyz` uses it

Linear: SMA-937. Related: SMA-571 (boot slot), PR 622 (gateway `/readyz` error mapping).

## 1. Intent

The gateway's `/readyz` can answer 200 while the IAM database is down. During that time real
gateway requests get a 503. Each request introspects a credential against IAM, and IAM reads its
database for that. IAM caches API-key introspection in memory for 30 s by default
(`api_keys.introspect_cache.ttl_secs`), so a cached key can still pass for up to 30 s. After that,
the gateway cannot serve a useful request. Detection (section 6.3) takes longer than 30 s, so the
cache does not change the decisions below.

Two checks miss a database outage that starts after boot:

- The gateway's `/readyz` sends the invalid probe token `READYZ_PROBE_TOKEN` to
  `IntrospectApiKey`. IAM rejects the token before it reads the database. The gateway reads that
  rejection as "IAM is ready".
- IAM's gRPC health (`grpc.health.v1.Health`, service `""`) changes to `SERVING` in
  `BootSlot::install` and then stays `SERVING`, whatever happens to the database.

IAM's HTTP `/readyz` is correct today. It pings Postgres for each call and answers 503 when the
ping fails. The gateway talks to IAM through gRPC only, and does not use that route.

## 2. Goals

- G1. IAM's gRPC health for the service `""` reports `NOT_SERVING` when the database ping fails
  N times in sequence, and `SERVING` again after one good ping.
- G2. The gateway's `/readyz` answers 503 while IAM's gRPC health is not `SERVING`, and answers
  200 again after IAM recovers. The gateway needs no restart.
- G3. The gateway's `/readyz` still answers 503 when IAM is unreachable, does not answer within
  `iam.call_timeout_ms`, or migrates its schema.
- G4. A short database problem does not change the gRPC health. With the defaults, an outage
  shorter than (N-1) x interval = 10 s never changes it. An outage of 10 s to 15 s can change it,
  depending on where the pings fall. An outage of 15 s or more always changes it.
- G5. An operator gets an alert that keeps firing for the whole outage, also when every gateway
  replica has left the balancer.

## 3. Non-goals

- IAM's HTTP `/readyz` does not change. It keeps its ping for each call and its Kubernetes
  failure threshold.
- No new IAM config in the Helm chart. The new keys have defaults, and the chart does not set
  them. The only chart edit is a comment (section 8).
- No change to the gateway's upstream checks (config presence only, as today).
- No status for a named gRPC service. Only the service `""` follows the database.
- No `NOT_SERVING` on IAM shutdown. That is a different change.
- The gateway's health call is not counted in `gateway_iam_calls_total`. That counter measures
  request traffic, and the request alerts read it.

## 4. Decisions

Made with Sven on 2026-12-15:

- D1. **The gateway becomes not ready while the IAM database is down.** All gateway replicas
  then leave the endpoint list together. Clients get an error from the load balancer, not the
  gateway's own JSON 503 body. A gateway rollout cannot finish during the outage. This already
  happens when IAM is unreachable. It is acceptable because the gateway cannot serve a useful
  request in this state. Note: this is different from Redis, where `/readyz` does not check
  Redis on purpose (`RUNBOOK-observability.md`). The gateway fails open on Redis and still serves.
- D2. **IAM uses a background monitor (approach 1 below).** The monitor pings the database at an
  interval and sets the gRPC health status. It uses a failure threshold in sequence. The defaults
  are an interval of 5 s, a ping limit of 2 s and a threshold of 3. They are config keys.
- D3. **The gateway's `/readyz` calls `grpc.health.v1.Health/Check`** for the service `""` on its
  current IAM channel. It does not send the probe token any more.
- D4. **No fallback for an older IAM.** An older IAM already serves gRPC health (`NOT_SERVING`
  during the migration, `SERVING` after it). A new gateway with an older IAM therefore behaves as
  today, without the database check. This needs no code.

Calls made by the coordinator after the review (Sven can change them):

- D5. **The monitor pings through its own pool** (Sven chose this on 2026-12-15). See section 6.1.2.
- D6. **A new IAM gauge and alert** replace the request alerts that stop under D1 (section 6.1.5).
- D7. **`install` returns the only handle that can change the health status** (section 6.1.4).
- D8. **A switch `health.db_monitor_enabled`** (default `true`) turns the monitor off. With
  `false`, IAM behaves as before this change: `SERVING` after `install`, for good. This is the
  emergency control if the monitor removes every gateway replica for a wrong reason.
- D9. **Multi-replica IAM: the gateway follows one IAM replica.** The gateway's HTTP/2
  connection stays on one IAM replica, because kube-proxy does not move an open connection and
  IAM sets no `max_connection_age`. So the gateway's readiness follows that replica's database
  view only. The gateway's requests use the same connection, so readiness and requests agree.
  The chart runs one IAM replica. The runbook states this.
- D10. **The health call carries no correlation id.** It is not part of a request.

## 5. Approaches considered

1. **Background monitor in IAM (chosen).** A task pings Postgres at an interval. It sets
   `NOT_SERVING` after N failures in sequence and `SERVING` after one good ping. Advantages:
   `Watch` clients see the change too, and IAM ignores short problems. Disadvantage: the answer
   can be up to one interval old.
2. **A ping for each health call.** IAM replaces the `tonic-health` service with its own `Check`.
   Rejected: `Watch` does not follow the database, IAM has no tolerance for short problems (only
   the gateway's probe gives that), and we replace a library service with our own code.
3. **One shared monitor for gRPC health and IAM's HTTP `/readyz`.** Rejected: it changes the
   HTTP `/readyz`, which is correct today and has its own Kubernetes failure threshold.

## 6. Design

### 6.1 IAM

#### 6.1.1 Config

A new optional table `[health]` in `IamConfig`, with a `HealthConfig` struct. Every field has a
default, so an absent table and a partial table are both valid. Use a container-level
`#[serde(default)]` (as on `DpopConfig`) and add a `health` entry to the `Defaults` struct in
`config.rs`.

| Key | Env | Default | Validation |
|---|---|---|---|
| `health.db_monitor_enabled` | `IAM_HEALTH__DB_MONITOR_ENABLED` | `true` | - |
| `health.db_ping_interval_ms` | `IAM_HEALTH__DB_PING_INTERVAL_MS` | 5000 | `1000..=60000` |
| `health.db_ping_timeout_ms` | `IAM_HEALTH__DB_PING_TIMEOUT_MS` | 2000 | `100..=10000`, and `< db_ping_interval_ms` |
| `health.db_failure_threshold` | `IAM_HEALTH__DB_FAILURE_THRESHOLD` | 3 | `1..=100` |

A value outside its range fails the boot with a config error, like the other validated keys.
The floor of 100 ms on the timeout stops a typo (for example `1`) from a permanent
`NOT_SERVING`. The ceiling of 10 s keeps one ping well inside the 30 s `SHUTDOWN_TIMEOUT`.
`iam.toml.example` gets the table, commented, with the defaults.

#### 6.1.2 The database ping

Extract the `SELECT 1` statement of `ping_readiness` (`adapters/http/mod.rs`) into one shared
function in `adapters/persistence/`, for example
`ping_database(&DatabaseConnection) -> Result<(), DbErr>`. `ping_readiness` calls it and keeps its
own response and log line. The monitor calls it through a port (6.1.3). So both checks send the
same statement.

**D5 (decided: own pool).** The two options were:

- **Own pool (chosen).** At boot, IAM opens a second `DatabaseConnection` from the
  same `database_url`, with `max_connections = 1` and `min_connections = 0`. Only the monitor
  uses it. A full request pool then does not read as "database down". Without this, long
  transactions that hold every request connection for 3 ticks set `NOT_SERVING` while the
  database is up. D1 then removes every gateway replica, which also removes the load, so the
  state can switch back and forth. Cost: one more database connection for each IAM replica.
  The monitor then cannot see a stuck request pool. Other signals cover that.
- **Shared pool (rejected).** No extra connection. A saturated pool reads as an outage. The `warn` line
  then must say whether the ping timed out or failed with an error.

The monitor wraps each ping in `tokio::time::timeout(db_ping_timeout)`. A timeout counts as a
failure. Reason: a hung connection can wait much longer than the interval.

#### 6.1.3 The monitor

A new module in IAM's adapters, for example `adapters/db_health.rs`. Hexagonal shape with
dependency injection:

- A port `DatabasePing` (async, returns `Ok` or a small error type that tells a timeout from a
  database error). The real adapter wraps a `DatabaseConnection` and `ping_database`.
- A port `HealthStatusSink` (async, `set(Serving | NotServing)`). The only real implementation is
  built from the handle that `install` returns (6.1.4). It sets the service `""` and the gauge
  (6.1.5).
- `DbHealthMonitor` holds the two ports, the interval, the timeout and the threshold. Its
  `run(stop)` method loops until `stop` resolves.

Behaviour of `run`:

- The start state is `Serving`, because `install` set `SERVING` just before.
- The first ping is one interval after the start. Use
  `tokio::time::interval_at(Instant::now() + period, period)`, because `tokio::time::interval`
  completes its first tick at once. Use `MissedTickBehavior::Delay`, so a slow ping does not
  cause a burst of pings after it.
- Each tick: one ping, bounded by the timeout. Race the tick and the ping against `stop`, so a
  shutdown does not wait for a running ping.
  - Success: set the failure count to 0. If the state is `NotServing`, set `Serving`.
  - Failure: add 1 to the failure count. If the count reaches the threshold and the state is
    `Serving`, set `NotServing`.
- The sink is called only on a state change. In `tonic-health` 0.14.9, `set_service_status` sends
  each call to `Watch` clients without an equality check (`server.rs:103-111`), so a call on each
  tick gives them repeated equal updates.
- Log lines. No log line carries the database URL.
  - The first failure of a sequence: one `warn` line, with the kind (`timeout` or `error`) and,
    for `error`, the `DbErr` text.
  - Further failures in the same sequence: `debug`.
  - The change to `NotServing`: one `warn` line with the failure count and the last kind.
  - The recovery: one `info` line.

#### 6.1.4 Wiring and the type guard (D7)

`BootSlot::install` changes from `Result<(), AlreadyInstalled>` to
`Result<HealthHandle, AlreadyInstalled>`. `HealthHandle` wraps the reporter clone and is the only
way to build the real `HealthStatusSink`. `BootSlot` does not expose the reporter. So no code can
start the monitor before `install`, and a migrating IAM cannot report `SERVING` because of the
monitor. Update the comments that say `install` is "the ONLY way to become ready"
(`boot.rs:106`) and "the ONLY thing that raises it again" (`main.rs:128-132`): `install` is the
only thing that raises it the first time, and only its handle can change it after.

In `main.rs`, after `install` succeeds and when `health.db_monitor_enabled` is `true`, spawn the
monitor in the `servers` `JoinSet` with a stop future on the shutdown watch `rx`, like the outbox
retention task. The task returns `Ok(())` only after the stop, because `main` stops when any
`servers` task ends. When the switch is `false`, log one `warn` line at boot that gRPC health
does not follow the database.

`grpc::routes(state)` also mounts a health service with its own reporter. Production never
reaches it (see the comment in `boot_grpc_routes`). The integration test router `grpc::router`
uses it. This design does not change it.

#### 6.1.5 The gauge and the alert (D6)

- A gauge `iam_grpc_health_serving` (no labels): `1` for `SERVING`, `0` for `NOT_SERVING`. The
  sink sets it with the status. Set it to `0` before the migration (with the existing
  `NotServing` in `main.rs`) and to `1` in `install`. Register its `# HELP` and `# TYPE` text with
  the other IAM metric families. `repo:observability-drift` must stay green.
- An alert `IamGrpcHealthNotServing` in `ops/observability/prometheus/rules/iam.rules.yml`:
  `max_over_time(iam_grpc_health_serving[2m]) == 0` for 2 m, severity critical. It fires while
  every replica that Prometheus scrapes reports `NOT_SERVING`. It does not depend on request
  traffic, so it keeps firing when every gateway has left the balancer.
- A `promtool` rule test for the alert (fires on `0`, does not fire on `1`, does not fire on a
  short dip), with a control series as the memory "promtool gate semantics" requires. Prime the
  gauge at boot, so Prometheus has a value from the first scrape.
- The builder checks the exact expression against the other IAM rules and against the migration
  window (a migration longer than the `for` time also fires it, which is correct: IAM does not
  serve then).

### 6.2 Gateway

#### 6.2.1 Port

Add one method to the `Iam` trait (`adapters/iam/client.rs`):
`async fn health(&self) -> Result<IamHealth, IamError>`, with a small gateway enum
`IamHealth { Serving, NotServing }`. `SERVING` maps to `Serving`. `NOT_SERVING`, `UNKNOWN` and
`SERVICE_UNKNOWN` map to `NotServing`. (`Check` for an unknown service gives the gRPC error
`NotFound`, not `SERVICE_UNKNOWN`, so that case arrives as an `Err`.)

The real adapter holds a `HealthClient<Channel>` from `tonic-health` on the SAME channel as the
two existing clients, so it uses the same TLS, keep-alive and connect settings. The call is
`Check { service: "" }`, bounded by `bounded(self.call_timeout, Duration::ZERO, ...)`. The health
route is exempt from IAM's bearer check, so the request needs no credential.

The trait method has no default implementation. Each of the about 26 test doubles states its own
answer. Reason: a default `Serving` would hide a double that must model an unreachable IAM.

`tonic-health` (workspace version 0.14) becomes a dependency of `paigasus-gateway`. Check that
`repo:deny` and `repo:machete` stay green.

#### 6.2.2 `/readyz`

```text
match state.iam.health().await {
    Ok(IamHealth::Serving)    => 200 {"status":"ready"}
    Ok(IamHealth::NotServing) => 503 {"status":"not_ready","dependency":"iam"}
    Err(_)                    => 503 {"status":"not_ready","dependency":"iam"}
}
```

Every error is not ready. Today `auth::introspect_error` decides, and it treats
`Unauthenticated`, `PermissionDenied` and the DPoP `ResourceExhausted` as "IAM answered". Those
codes are verdicts about one caller. A health call has no caller, so such a code from the health
route means that something between the gateway and IAM is wrong. Transport errors and timeouts
stay 503, as the issue requires. The 503 body does not change.

The gateway logs one line when the readiness result changes: `warn` on the change to not ready,
with the cause (`not_serving`, or the gRPC code, or `connect`), and `info` on the change back.
Keep the last result in an atomic in `AppState`. Do not log on each probe.

`READYZ_PROBE_TOKEN` and its doc text are removed. The doc comment of `readyz` describes the new
check, D1, D4 and D9.

#### 6.2.3 The network path to IAM (rollout risk)

IAM serves plain gRPC. The gateway refuses plain gRPC to a host that is not loopback. So every
gateway-to-IAM link that is not loopback goes through a TLS proxy that the operator owns. Today
the probe calls `/paigasus.iam.v1.AuthnService/IntrospectApiKey`, which every working proxy
routes. The new probe calls `/grpc.health.v1.Health/Check`.

- A proxy that routes by service or by method (a `GRPCRoute`, or an nginx
  `location /paigasus.iam.v1.`) can answer `Unimplemented` or 404 for health. The new gateway
  then never becomes ready, and its rollout stops.
- A proxy that answers health itself always answers `SERVING`, and D1 does not happen.

The runbook gets a rollout section: before you deploy the new gateway, call
`/grpc.health.v1.Health/Check` through the same proxy as the gateway uses (`grpcurl` or
`grpc_health_probe`), and expect `SERVING` from IAM itself. Rollback: deploy the previous
gateway image. IAM needs no rollback, because an older gateway does not call health.

### 6.3 Timing (defaults)

- Database down at time 0. IAM sets `NOT_SERVING` after 3 failed pings: between about 10 s and
  15 s, plus up to 2 s for a ping that times out.
- The gateway's probe is the operator's, because the chart does not deploy the gateway. The time
  to removal is `periodSeconds x failureThreshold` of that probe. Example: 30 s x 3 gives up to
  about 90 s.
- Recovery: IAM sets `SERVING` after the next good ping (at most 5 s). The gateway returns after
  `successThreshold` good probes (Kubernetes default 1).

## 7. Tests

IAM:

- Unit tests of `DbHealthMonitor` with fake ports and paused tokio time:
  - no ping before one interval;
  - the threshold reached gives exactly one `NotServing`;
  - fewer failures than the threshold give no change;
  - a success between failures sets the count to 0;
  - recovery gives exactly one `Serving`;
  - a ping that exceeds the timeout counts as a failure;
  - the stop future ends `run`, also while a ping hangs.
- Log tests with `paigasus_logging::test_support`: the levels and the text of section 6.1.3, the
  `timeout` and `error` kinds, and no database URL in any line.
- A test without Docker: build the real sink from the handle that `install` returns, change the
  status, and read it through the health service of `boot_grpc_routes`. This catches a sink that
  writes to the wrong reporter.
- A Docker-backed integration test (extend `tests/boot_lifecycle_pg.rs`, which runs the real
  binary, or add a new binary). Boot IAM with a short interval and threshold, check `SERVING`,
  cut the database, wait for `NOT_SERVING` and the gauge `0` through a real gRPC health client
  and `/metrics`, restore the database, wait for `SERVING` and `1`. Do NOT stop and start the
  container: testcontainers maps a dynamic host port, and a restart can change it. Use
  `docker pause` and `unpause`, or a small TCP forwarder in the test that it can cut. The builder
  picks the one that is reliable. Use `paigasus-test-docker`, like the other suites.
- Config tests: defaults when the table is absent, a partial `[health]` table, a single
  `IAM_HEALTH__*` env var, each validation bound, and `db_monitor_enabled = false`.
- Prove the wiring with mutants that COMPILE (the workspace sets `warnings = "deny"`, so an
  unused binding fails the build and proves nothing). Mutant 1: do not spawn the monitor. The
  integration test must fail on its `NOT_SERVING` assertion. Mutant 2: ignore
  `db_monitor_enabled`. The config-switch test must fail.

Gateway:

- `/readyz` unit tests in `adapters/http/mod.rs`. The test doubles for these tests make
  `introspect_api_key` panic, so a return to the old probe fails the test.
  - `Serving` gives 200.
  - `NotServing` gives 503 with the body.
  - Each error gives 503: connect, `Unavailable`, `DeadlineExceeded`, `Unauthenticated`,
    `PermissionDenied`, the DPoP-quota `ResourceExhausted`, `NotFound` and `Unimplemented`.
- Remove or reverse `readyz_is_200_when_iam_is_reachable` and
  `readyz_is_200_for_an_iam_verdict_about_one_caller`. Their meaning changes.
- Keep `a_hung_iam_gives_503_on_readyz`. It uses the real `IamClient` and `bounded`.
- An adapter test against a real `tonic-health` server on a local port: `SERVING` and
  `NOT_SERVING` map correctly, and a server that does not answer within `call_timeout` gives an
  error.
- A log test for the readiness change lines of 6.2.2: one line on each change, none on a repeated
  result.
- The existing "`/healthz` never touches IAM" test stays.

Observability:

- The `promtool` rule test of 6.1.5. `repo:promtool` and `repo:observability-drift` stay green.

## 8. Docs

- `docs/ops/RUNBOOK-containers.md`:
  - Replace the entry "gRPC health is not equivalent to `/readyz` after startup". gRPC health
    now follows the database with the threshold and the interval. It is still not identical to
    HTTP `/readyz`: HTTP pings for each call, gRPC answers from the monitor.
  - Update the probe table, and lines 270-275 and 281-283 (the gateway's classification).
  - Add the rollout section and the proxy routing rule of 6.2.3.
  - Add D9 (multi-replica IAM).
  - Add the switch `health.db_monitor_enabled` (D8) as the emergency control.
- `docs/ops/RUNBOOK-observability.md`:
  - Replace the paragraph that says the gateway's `/readyz` can give 200 while the IAM database
    is down. Add D1 and the timing of 6.3.
  - Say that the request alerts (`GatewayIamDependencyUnavailable`, `GatewayHighErrorRate`,
    `IamGrpcHighErrorRate`) stop or resolve when every gateway has left the balancer, and that
    `IamGrpcHealthNotServing` is the alert for this case.
  - Add the new gauge, the new alert and the log lines of 6.1.3 and 6.2.2.
  - Note on `IamGrpcHighErrorRate`: the old probe added about 2 `unauthenticated` calls per
    minute for each gateway replica. That traffic stops now.
- Code comments: the doc comment of the gateway's `readyz`, the `IamClient::connect` doc (G8's
  `/readyz` probes reachability), `grpc/mod.rs:51-56` and :78 ("static SERVING"),
  `boot.rs:106-116` and :276-280, and `main.rs:128-132`.
- `charts/paigasus/templates/backend-deployment.yaml:223-225`: the comment says that `/readyz`
  issues a real gRPC introspect call. Correct it. That branch is never rendered, so no golden file
  changes.
- `iam.toml.example`: the `[health]` table.
- The PR body states the behaviour change for operators: `Unauthenticated` and
  `PermissionDenied` from IAM now give 503 on the gateway's `/readyz`, and all gateway replicas
  can leave the balancer together.

## 9. Left to the builder

- The module and type names in 6.1.3, 6.1.4 and 6.2.1.
- The error type of the `DatabasePing` port (it must tell a timeout from an error).
- `docker pause` or a TCP forwarder in the integration test, whichever is reliable.
- The exact alert expression and `for` time in 6.1.5, within the stated intent.
