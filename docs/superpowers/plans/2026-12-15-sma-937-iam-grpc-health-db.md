# IAM gRPC health follows the database Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** IAM's gRPC health for the service `""` follows a background database ping, and the gateway's `/readyz` reads that health instead of the probe token.

**Architecture:** In IAM, a `DbHealthMonitor` adapter pings Postgres through its own one-connection pool and sets the health status through a `HealthHandle`. Only `BootSlot::install` returns that handle. A gauge `iam_grpc_health_serving` and an alert follow the status. In the gateway, the `Iam` port gets a `health()` method on the existing channel, and `/readyz` maps its answer to 200 or 503.

**Tech Stack:** Rust (tokio, tonic 0.14.9, tonic-health 0.14.9, sea-orm 2.0.4, axum, figment, metrics), Prometheus rules with `promtool`, testcontainers 0.27.3.

**Spec:** `docs/superpowers/specs/2026-12-15-sma-937-iam-grpc-health-db-design.md`

## Global Constraints

- Config keys, defaults and ranges: `health.db_monitor_enabled` `true`; `health.db_ping_interval_ms` 5000, `1000..=60000`; `health.db_ping_timeout_ms` 2000, `100..=10000` and `< db_ping_interval_ms`; `health.db_failure_threshold` 3, `1..=100`. Env form `IAM_HEALTH__<KEY>`.
- The monitor's first ping is one interval after the start (`interval_at(Instant::now() + period, period)`, `MissedTickBehavior::Delay`). The start state is `Serving`.
- `NotServing` after N failures in sequence; `Serving` after one good ping. The sink is called only on a state change.
- A ping is bounded by `db_ping_timeout_ms`. A timeout counts as a failure. `stop` ends `run` also while a ping hangs.
- The monitor pings through its own pool: `max_connections = 1`, `min_connections = 0`, opened from the same `database_url` (D5).
- No log line carries the database URL.
- Only the service `""` follows the database. IAM's HTTP `/readyz` does not change.
- Gauge `iam_grpc_health_serving`, no labels: `1` for `SERVING`, `0` for `NOT_SERVING`. `0` before the migration, `1` in `install`.
- Gateway `/readyz`: `Ok(Serving)` gives `200 {"status":"ready"}`. `Ok(NotServing)` and every `Err` give `503 {"status":"not_ready","dependency":"iam"}`.
- The gateway health call is not counted in `gateway_iam_calls_total` and carries no correlation id (D10).
- The `Iam` trait method has no default body. Each double states its own answer.
- No new IAM config in the Helm chart. The only chart edit is a comment.
- Rust edition 2024. Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`. The workspace sets `warnings = "deny"`.
- Prefix every command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Work only in this worktree. Do not install host software. Do not amend or reset commits.
- Docker-backed suites: a filtered run needs `PAIGASUS_REQUIRE_DOCKER=1`, or a skip reads as a pass.
- Commits: conventional, with a scope and the key, for example `feat(rs): ... (SMA-937)`. The body ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `#NNN` line in a body.

## Review Focus

1. Two `/readyz` probes arrive at the same time on a change: the gateway writes one line, not two. (Task 8)
2. `db_ping_timeout_ms` equal to `db_ping_interval_ms`: the boot fails. A timeout one less than the interval passes. (Task 1)
3. A database error from a URL with a password: no monitor line and no error text contains the password or `postgres://`. (Task 3)
4. The gauge reads `0` on `/metrics` of the real binary while IAM migrates, and `1` after `install`. A rollout must not leave it unset. (Task 5)
5. A health response with a status value outside the enum (for example `99`): the gateway reads `NotServing`. (Task 7)

---

### Task 1: The `[health]` config table

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/config.rs` (struct `IamConfig`, struct `Defaults` and its `Default`, `validate`, tests)
- Modify: `rs/crates/services/paigasus-iam/iam.toml.example` (new commented `[health]` table after `[metrics]`)

**Interfaces:**
- Produces:

```rust
/// `[health]` (SMA-937). Every field has a default. The `DpopConfig` pattern.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct HealthConfig {
    pub db_monitor_enabled: bool,
    pub db_ping_interval_ms: u64,
    pub db_ping_timeout_ms: u64,
    pub db_failure_threshold: u32,
}
impl Default for HealthConfig { /* true, 5000, 2000, 3 */ }
impl HealthConfig {
    pub fn db_ping_interval(&self) -> std::time::Duration;
    pub fn db_ping_timeout(&self) -> std::time::Duration;
}
```

`IamConfig` gets `#[serde(default)] pub health: HealthConfig`, and `Defaults` gets `health: HealthConfig` (set to `HealthConfig::default()`).

- [ ] **Step 1: Write the failing tests** in the `config.rs` test module. Use the existing helpers `load_minimal_config`, `minimal_issuer_toml` and `valid_pepper_b64`.

| Test | Assertion |
|---|---|
| `health_defaults_land_when_the_table_is_absent` | `cfg.health == HealthConfig { db_monitor_enabled: true, db_ping_interval_ms: 5000, db_ping_timeout_ms: 2000, db_failure_threshold: 3 }`; `validate()` is `Ok` |
| `a_partial_health_table_keeps_the_other_defaults` | `[health]\ndb_failure_threshold = 5` gives threshold 5 and the three other defaults |
| `a_single_health_env_var_reaches_the_table` | `IAM_HEALTH__DB_PING_INTERVAL_MS=10000` gives 10000; the others stay at their defaults |
| `the_health_switch_reads_false` | `IAM_HEALTH__DB_MONITOR_ENABLED=false` gives `db_monitor_enabled == false`; `validate()` is `Ok` |
| `validate_refuses_each_bad_health_value_and_names_the_key` | table below; each `validate()` error contains the named key |
| `validate_accepts_the_health_boundaries` | interval 1000 and 60000; timeout 100 and 9999 (with interval 10000); threshold 1 and 100 |

Refused values (all other fields at default): interval 999 and 60001 (`health.db_ping_interval_ms`); timeout 99 and 10001 with interval 60000 (`health.db_ping_timeout_ms`); timeout 5000 with interval 5000, and timeout 4000 with interval 3000 (`health.db_ping_timeout_ms`, and the text says `less than health.db_ping_interval_ms`); threshold 0 and 101 (`health.db_failure_threshold`).

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-iam --lib config::tests::health config::tests::validate_refuses_each_bad_health config::tests::validate_accepts_the_health config::tests::a_partial_health config::tests::a_single_health config::tests::the_health_switch`
Expected: compile error, no type `HealthConfig`.

- [ ] **Step 3: Add `HealthConfig`, the `Defaults` entry and the four rules in `validate`**

Error text: `health.db_ping_interval_ms must be between 1000 and 60000 (got {v})`, `health.db_ping_timeout_ms must be between 100 and 10000 (got {v})`, `health.db_ping_timeout_ms ({t}) must be less than health.db_ping_interval_ms ({i})`, `health.db_failure_threshold must be between 1 and 100 (got {v})`. Add one sentence about `[health]` to the doc of `validate`.

Add the table to `iam.toml.example`, commented, with the four defaults. Say in a comment: `db_monitor_enabled = false` is the emergency switch; IAM then reports `SERVING` after the boot for good.

- [ ] **Step 4: Run the tests**

Run the Step 2 command, then `cargo nextest run --locked -p paigasus-iam --lib config`. Expected: all pass.

- [ ] **Step 5: Commit** — `feat(rs): add the IAM [health] config table (SMA-937)`

---

### Task 2: The monitor and its two ports

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/db_health.rs`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/mod.rs` (`pub mod db_health;`)

**Interfaces:**
- Consumes: `HealthConfig::{db_ping_interval, db_ping_timeout}` and `db_failure_threshold` (Task 1).
- Produces (all in `paigasus_iam::adapters::db_health`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbHealth { Serving, NotServing }

/// Why one ping failed. The port returns only `Error`; the monitor makes `Timeout`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingFailure { Timeout, Error(String) }

#[async_trait::async_trait]
pub trait DatabasePing: Send + Sync {
    async fn ping(&self) -> Result<(), PingFailure>;
}

#[async_trait::async_trait]
pub trait HealthStatusSink: Send + Sync {
    async fn set(&self, status: DbHealth);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbHealthSettings { pub interval: Duration, pub ping_timeout: Duration, pub failure_threshold: u32 }
impl From<&crate::config::HealthConfig> for DbHealthSettings { .. }

pub struct DbHealthMonitor { /* Arc<dyn DatabasePing>, Arc<dyn HealthStatusSink>, DbHealthSettings */ }
impl DbHealthMonitor {
    pub fn new(ping: Arc<dyn DatabasePing>, sink: Arc<dyn HealthStatusSink>, settings: DbHealthSettings) -> Self;
    pub async fn run(self, stop: impl std::future::Future<Output = ()> + Send);
}
```

- [ ] **Step 1: Write the failing unit tests** in `db_health.rs`, all `#[tokio::test(start_paused = true)]`.

Fakes: `ScriptedPing` holds a `Mutex<VecDeque<Step>>` with `Step::{Ok, Err, Hang}` (after the script ends, it answers `Ok`), an `AtomicUsize` call count, and an `AtomicBool` that a drop guard inside the `Hang` future sets. `RecordingSink` holds a `Mutex<Vec<DbHealth>>`. Settings: interval 5 s, timeout 2 s, threshold 3, unless a test says otherwise. Each test spawns `run` with a `tokio::sync::oneshot` receiver as `stop`, and moves time with `tokio::time::advance` plus `tokio::task::yield_now`.

| Test | Assertion |
|---|---|
| `no_ping_happens_before_one_interval` | after 4999 ms, calls == 0; after 1 ms more, calls == 1 |
| `the_threshold_gives_exactly_one_not_serving` | script `Err, Err, Err, Err, Err`; after 5 ticks the sink holds `[NotServing]` |
| `fewer_failures_than_the_threshold_change_nothing` | script `Err, Err`, then `Ok`; after 5 ticks the sink is empty |
| `a_success_between_failures_resets_the_count` | script `Err, Err, Ok, Err, Err`; after 5 ticks the sink is empty |
| `recovery_gives_exactly_one_serving` | script `Err, Err, Err, Ok, Ok`; after 5 ticks the sink holds `[NotServing, Serving]` |
| `a_ping_over_the_timeout_counts_as_a_failure` | threshold 1, script `Hang`; after 5 s + 2 s the sink holds `[NotServing]` |
| `stop_ends_run_while_a_ping_hangs` | script `Hang`; at 5.5 s send `stop`; after `yield_now` the join handle is finished, the hang future was dropped, and the sink is empty |

Log tests, with `paigasus_logging::test_support::capture_logs` (a `DefaultGuard`, so keep the runtime current-thread):

| Test | Assertion |
|---|---|
| `the_first_failure_warns_and_names_the_kind` | script `Err("boom")`: one `WARN` line with `database health ping failed`, `kind="error"` and `boom` |
| `a_timeout_warns_with_the_timeout_kind` | script `Hang`: one `WARN` line with `kind="timeout"` |
| `later_failures_in_a_sequence_are_debug` | script `Err, Err` with threshold 3: one `WARN` and one `DEBUG` `database health ping failed again` line |
| `the_change_to_not_serving_warns_once_with_the_count` | threshold 2, script `Err, Err`: one `WARN` line `gRPC health is NOT_SERVING: the database ping failed` with `failures=2` and `kind="error"` |
| `recovery_writes_one_info_line` | threshold 1, script `Err, Ok`: one `INFO` line `gRPC health is SERVING again: the database ping succeeded` |

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-iam --lib adapters::db_health`
Expected: compile error, no module `db_health`.

- [ ] **Step 3: Implement the module**

The tick loop is the one part the tests do not fully fix:

```rust
let mut stop = std::pin::pin!(stop);
let mut ticks = tokio::time::interval_at(Instant::now() + s.interval, s.interval);
ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
let (mut state, mut failures) = (DbHealth::Serving, 0u32);
loop {
    tokio::select! { biased; () = &mut stop => return, _ = ticks.tick() => {} }
    let outcome = tokio::select! {
        biased;
        () = &mut stop => return,
        r = tokio::time::timeout(s.ping_timeout, self.ping.ping()) => r.unwrap_or(Err(PingFailure::Timeout)),
    };
    // Ok: failures = 0; NotServing -> sink.set(Serving) + info line.
    // Err: failures += 1; warn on 1, debug after; at threshold while Serving -> sink.set(NotServing) + warn line.
}
```

Log fields: `kind` is `"timeout"` or `"error"`; `error` holds the `PingFailure::Error` text only. The module doc says why the first ping waits one interval and why the sink is called only on a change (`tonic-health` 0.14.9 sends every `set_service_status` to `Watch` clients, `server.rs:103-111`).

- [ ] **Step 4: Run the tests**

Run the Step 2 command. Expected: all pass. Then `cargo clippy --locked -p paigasus-iam --all-targets -- -D warnings`. Expected: no warning.

- [ ] **Step 5: Commit** — `feat(rs): add the IAM database health monitor (SMA-937)`

---

### Task 3: The shared ping and the own-pool adapter

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/db_ping.rs`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/mod.rs` (`pub mod db_ping;` and `pub use db_ping::{PgDatabasePing, ping_database};`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/mod.rs:1167-1175` (`ping_readiness` calls `ping_database`)
- Create: `rs/crates/services/paigasus-iam/tests/db_ping_pg.rs`

**Interfaces:**
- Consumes: `DatabasePing`, `PingFailure` (Task 2).
- Produces:

```rust
/// The one `SELECT 1` of IAM. `ping_readiness` and the monitor both send it.
pub async fn ping_database(db: &sea_orm::DatabaseConnection) -> Result<(), sea_orm::DbErr>;

/// The monitor's own pool (D5). The only constructor takes a URL, so no caller can hand it the request pool.
pub struct PgDatabasePing { /* DatabaseConnection */ }
impl PgDatabasePing {
    pub async fn connect_lazy(database_url: &str, ping_timeout: Duration) -> Result<Self, sea_orm::DbErr>;
}
impl DatabasePing for PgDatabasePing { .. } // DbErr -> PingFailure::Error(err.to_string())
```

`connect_lazy` builds `ConnectOptions::new(url)` with `max_connections(1)`, `min_connections(0)`, `acquire_timeout(ping_timeout)` and `connect_lazy(true)`.

- [ ] **Step 1: Write the failing tests**

In `db_ping.rs` (no Docker; nothing listens on port 1):

```rust
#[tokio::test]
async fn an_unreachable_database_gives_an_error_without_the_credentials() {
    let ping = PgDatabasePing::connect_lazy("postgres://probe:hunter2@127.0.0.1:1/db", Duration::from_millis(500)).await.expect("lazy");
    let Err(PingFailure::Error(text)) = ping.ping().await else { panic!("expected an error") };
    assert!(!text.contains("hunter2") && !text.contains("postgres://"), "{text}");
}
```

Also `the_monitor_logs_no_credentials_for_a_real_failing_ping`: run `DbHealthMonitor` with this `PgDatabasePing`, threshold 1, interval 1 s, a `RecordingSink`-like local fake, under `capture_logs`; wait for the change; assert the captured text contains `gRPC health is NOT_SERVING` and contains neither `hunter2` nor `postgres://`. Use real time here, with a 10 s limit.

In `tests/db_ping_pg.rs` (Docker, `support::start_migrated_postgres`):

| Test | Assertion |
|---|---|
| `the_own_pool_pings_a_live_database` | `PgDatabasePing::connect_lazy(&support::connection_url(&node).await, 2 s)` then `ping()` is `Ok` |
| `the_own_pool_ignores_a_full_request_pool` | open a request pool with `max_connections(1)`, hold its connection in an open transaction, then `PgDatabasePing::ping()` is `Ok` within 2 s |
| `ping_database_is_the_readiness_statement` | `ping_database(&db)` is `Ok` on the live database |

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-iam --lib adapters::persistence::db_ping` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test db_ping_pg`
Expected: compile error, no module `db_ping`.

- [ ] **Step 3: Implement `ping_database` and `PgDatabasePing`; change `ping_readiness`**

`ping_readiness` keeps its response bodies and its `warn` line; only the statement moves.

- [ ] **Step 4: Run the tests**

Run the Step 2 commands, then `cargo nextest run --locked -p paigasus-iam --test health --test metrics`. Expected: all pass.

- [ ] **Step 5: Commit** — `feat(rs): share the IAM database ping and add the monitor's own pool (SMA-937)`

---

### Task 4: `install` returns the health handle, and the gauge

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/boot.rs` (`HealthHandle`, `install`, docs at 106-116 and 230-233, 252-256, 276-280, tests)
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (const and `ALL`)
- Modify: `rs/crates/services/paigasus-iam/src/main.rs` (`describe_iam_metrics`: one `describe_gauge!`; doc count 39 to 40)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/mod.rs:51-56` and `:72-78` (the "static SERVING" comments)

**Interfaces:**
- Consumes: `DbHealth`, `HealthStatusSink` (Task 2).
- Produces:

```rust
// paigasus_observability::names
/// 1 for SERVING, 0 for NOT_SERVING (SMA-937). Per-replica. `0` before the migration, `1` at install.
pub const IAM_GRPC_HEALTH_SERVING: &str = "iam_grpc_health_serving";

// paigasus_iam::adapters::boot
/// The only handle that can change gRPC health after the boot (D7). No public constructor.
#[derive(Clone)]
pub struct HealthHandle { reporter: HealthReporter }
impl HealthStatusSink for HealthHandle { .. } // sets the service "" AND the gauge
pub async fn install(&self, serving: Serving) -> Result<HealthHandle, AlreadyInstalled>;
fn health_handle(&self) -> HealthHandle; // private; `install` builds its handle through it
```

`install` keeps the order slot first, then `handle.set(DbHealth::Serving)` (which sets the gauge to `1`), then returns the handle. `BootSlot` still exposes no reporter.

- [ ] **Step 1: Write the failing tests**

In `boot.rs` tests (no Docker):

```rust
#[tokio::test]
async fn the_handle_drives_the_health_service_of_the_boot_routes() {
    let (reporter, health) = crate::adapters::grpc::health_service().await;
    let slot = BootSlot::new(reporter);
    // serve boot_grpc_routes(slot.clone(), health) on 127.0.0.1:0 (as tests/grpc_health.rs does)
    let handle = slot.health_handle();
    handle.set(DbHealth::NotServing).await;
    // HealthClient check "" == ServingStatus::NotServing
    handle.set(DbHealth::Serving).await;
    // HealthClient check "" == ServingStatus::Serving
}
```

`the_handle_sets_the_gauge` (a plain `#[test]`): a `metrics_util::debugging::DebuggingRecorder`, and `metrics::with_local_recorder(&recorder, || rt.block_on(fut))` on a current-thread runtime, as `adapters/authz/policy_snapshot.rs:1607` does. `fut` calls `set(NotServing)`; the snapshot value of `iam_grpc_health_serving` is `0.0`. Then the same for `set(Serving)` and `1.0`.

In `paigasus-observability` `names.rs` tests: `the_iam_grpc_health_family_is_registered` asserts `ALL.contains(&IAM_GRPC_HEALTH_SERVING)`.

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-iam --lib adapters::boot && cargo nextest run --locked -p paigasus-observability --lib names`
Expected: compile errors (`health_handle`, `IAM_GRPC_HEALTH_SERVING`).

- [ ] **Step 3: Implement**

Describe text: `"1 when IAM's gRPC health for the service \"\" is SERVING, 0 when it is NOT_SERVING (before and during the migration, or after health.db_failure_threshold failed database pings). Per-replica: use min or max by (job), never sum."`

New `install` doc: `install` is the only thing that raises the health the first time; only the handle it returns can change it after. Remove "The ONLY way to become ready". The `boot_grpc_routes` and `deferred_grpc_fallback` comments say that the gateway reads gRPC health now (SMA-937), and that `Unavailable` stays not ready. The `grpc/mod.rs` comments say: the reporter of `routes()` stays static `SERVING` and only the test router uses it; production health lives on `boot_grpc_routes`.

- [ ] **Step 4: Run the tests**

Run the Step 2 commands, then `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test boot_install_pg --test boot_deferred --test grpc_health` and `cargo nextest run --locked -p paigasus-observability --test drift`. Expected: all pass. The `boot_install_pg` calls `.expect("install")` and need no change.

- [ ] **Step 5: Commit** — `feat(rs): make BootSlot::install return the only health handle (SMA-937)`

---

### Task 5: Wire the monitor in `main.rs`, prove it end to end, and run the two mutants

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/main.rs:127-133` (gauge to `0` next to `NotServing`; the comment at 128-132), and `boot_deferred` after `slot.install(..)` (about line 726)
- Modify: `rs/crates/services/paigasus-iam/tests/boot_lifecycle_pg.rs`

**Interfaces:**
- Consumes: `HealthConfig` (Task 1), `DbHealthMonitor`, `DbHealthSettings` (Task 2), `PgDatabasePing::connect_lazy` (Task 3), `HealthHandle` from `install` (Task 4).
- Produces: nothing new for later tasks.

The wiring in `boot_deferred`:

```rust
let health = slot.install(boot::Serving::new(state, request_timeout).await).await?;
tracing::info!("boot slot installed; serving");
if config.health.db_monitor_enabled {
    let ping = PgDatabasePing::connect_lazy(config.database_url.as_str(), config.health.db_ping_timeout()).await?;
    let monitor = DbHealthMonitor::new(Arc::new(ping), Arc::new(health), DbHealthSettings::from(&config.health));
    let mut rx = rx.clone();
    servers.spawn(async move {
        monitor.run(async move { let _ = rx.changed().await; }).await;
        Ok(())
    });
} else {
    tracing::warn!("health.db_monitor_enabled = false: gRPC health does not follow the database");
}
```

`run` returns only after `stop`, so the task ends only on shutdown. The `connect_lazy` call opens no connection, so it cannot fail on a database outage at this point.

- [ ] **Step 1: Write the failing tests** in `boot_lifecycle_pg.rs`. Add a helper `async fn wait_for_health(client: &mut HealthClient<Channel>, want: ServingStatus, budget: Duration) -> bool` that polls `check("")` every 200 ms. Set the env `IAM_HEALTH__DB_PING_INTERVAL_MS=1000`, `IAM_HEALTH__DB_PING_TIMEOUT_MS=500`, `IAM_HEALTH__DB_FAILURE_THRESHOLD=2` through `spawn_iam_with`. Cut the database with `node.pause()` and restore it with `node.unpause()` (testcontainers 0.27.3 `ContainerAsync::{pause, unpause}`; do not stop the container, because the mapped port can change). If pause proves unreliable, change to a TCP forwarder in the test and record why.

| Test | Assertion |
|---|---|
| extend `a_lock_blocked_replica_is_bound_and_reports_migrating` | while migrating, `sample_value(&metrics, "iam_grpc_health_serving") == Some("0")`; after the lock is released and health is `SERVING`, it is `Some("1")` |
| `a_database_outage_sets_grpc_health_not_serving_and_recovery_sets_serving` | `SERVING` within 60 s of the spawn; after `pause`, `NOT_SERVING` within 20 s and the gauge `Some("0")`; after `unpause`, `SERVING` within 20 s and the gauge `Some("1")`; `child.tail()` contains `gRPC health is NOT_SERVING` and `gRPC health is SERVING again`, and does not contain `postgres://` |
| `the_switch_off_keeps_grpc_health_serving_through_an_outage` | add `IAM_HEALTH__DB_MONITOR_ENABLED=false`; `SERVING`; `child.tail()` contains `health.db_monitor_enabled = false`; after `pause` and 6 s, `check("")` is still `SERVING` and the gauge is `Some("1")`; then `unpause` |

The health client and `/metrics` do not read the database, so both answer while it is paused.

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test boot_lifecycle_pg`
Expected: the gauge assertion fails (`None`), and the outage test fails at its `NOT_SERVING` wait.

- [ ] **Step 3: Implement the wiring** (above) and the gauge line before the migration: `metrics::gauge!(names::IAM_GRPC_HEALTH_SERVING).set(0.0);` next to the `NotServing` call. Change the comment at 128-132: `install` raises the health the first time, and only its handle changes it after.

- [ ] **Step 4: Run the tests**

Run the Step 2 command. Expected: all pass.

- [ ] **Step 5: Mutant 1 — the monitor is not spawned**

Change the spawned task body to `let _ = monitor; let _ = rx.changed().await; Ok(())`. This compiles under `warnings = "deny"`. Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-fail-fast -p paigasus-iam --test boot_lifecycle_pg`
Expected: FAIL in `a_database_outage_sets_grpc_health_not_serving_and_recovery_sets_serving`, at the `NOT_SERVING` wait. Restore the line by hand (do not use `git checkout --`, which also removes the fix). Run the command again: all pass.

- [ ] **Step 6: Mutant 2 — the switch is ignored**

Change `if config.health.db_monitor_enabled {` to `if true {`. Run the Step 5 command.
Expected: FAIL in `the_switch_off_keeps_grpc_health_serving_through_an_outage` (health goes `NOT_SERVING`, or the warn line is absent). Restore the line by hand and run again: all pass. Record both failure messages in the task report.

- [ ] **Step 7: Run the crate gates**

Run: `cd rs && cargo fmt --check && cargo clippy --locked -p paigasus-iam --all-targets -- -D warnings`, then `moon run paigasus-iam-rs:test`. Expected: all pass.

- [ ] **Step 8: Commit** — `feat(rs): make IAM gRPC health follow the database (SMA-937)`

---

### Task 6: The alert and its `promtool` test

**Files:**
- Modify: `ops/observability/prometheus/rules/iam.rules.yml` (new rule after `IamGrpcHighErrorRate`)
- Modify: `ops/observability/prometheus/rules/tests/iam.test.yml`

**Interfaces:**
- Consumes: the gauge name `iam_grpc_health_serving` in `names::ALL` (Task 4), so `repo:observability-drift` knows it.

The rule. A comment above it says: `max_over_time` ignores a dip shorter than the window; `max by (job)` fires only when every scraped replica reports `NOT_SERVING` (G5, D1); the rule reads no request traffic, so it keeps firing after every gateway left the balancer; a migration longer than about 4 minutes also fires it, which is correct.

```yaml
      - alert: IamGrpcHealthNotServing
        expr: max by (job) (max_over_time(iam_grpc_health_serving[2m])) == 0
        for: 2m
        labels: { severity: critical }
        annotations: { summary: "IAM gRPC health is NOT_SERVING", description: "Every scraped IAM replica of {{ $labels.job }} has reported gRPC health NOT_SERVING for at least 2 minutes. The IAM database ping fails, or IAM is migrating. The gateway /readyz answers 503 in this state, so every gateway replica can leave the balancer. See RUNBOOK-observability section 4, IamGrpcHealthNotServing." }
```

- [ ] **Step 1: Write the failing rule test** in `iam.test.yml`. `interval: 15s`, the repo scrape interval.

| Series | Values | Meaning |
|---|---|---|
| `iam_grpc_health_serving{job="iam-down", instance="a:8080"}` | `1x3 0x40` | control: down from 1m; MUST fire |
| `iam_grpc_health_serving{job="iam-dip", instance="a:8080"}` | `1x8 0x3 1x40` | a 1-minute dip; must never fire |
| `iam_grpc_health_serving{job="iam-up", instance="a:8080"}` | `1x50` | healthy; must never fire |
| `iam_grpc_health_serving{job="iam-split", instance="a:8080"}` and `{..., instance="b:8080"}` | `0x50` and `1x50` | one replica serves; must never fire |

`alert_rule_test`: at `eval_time: 4m`, `exp_alerts: []` (the hold is still pending). At `eval_time: 6m` and `10m`, exactly one alert with `exp_labels: { severity: critical, job: iam-down }` and both annotations, with `{{ $labels.job }}` rendered as `iam-down`.

- [ ] **Step 2: Run it and see it fail**

Run: `moon run repo:promtool`
Expected: FAIL, no alert `IamGrpcHealthNotServing` at 6m.

- [ ] **Step 3: Add the rule** (above).

- [ ] **Step 4: Run the gates**

Run: `moon run repo:promtool repo:observability-drift`. Expected: both pass. Check by hand: change the hold to `for: 0m` and the test fails at 4m; change it back.

- [ ] **Step 5: Commit** — `feat(ops): alert when IAM gRPC health is NOT_SERVING (SMA-937)`

---

### Task 7: The gateway `Iam::health` port and the real adapter

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/Cargo.toml` (`tonic-health = { workspace = true }` under `[dependencies]`, with a comment)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/iam/client.rs` (trait, `IamClient`, `connect` doc, tests)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/iam/mod.rs` (re-export `IamHealth`)
- Modify: every test double (25), each with its own `health()` answer:

| File | Double(s) | `health()` |
|---|---|---|
| `src/adapters/http/mod.rs` | `UnusedIam`, `ProbeIam` | `UnusedIam`: `unreachable!`; `ProbeIam`: Task 8 |
| `src/adapters/http/anthropic_passthrough.rs` | `UnusedIam` | `unreachable!` |
| `src/adapters/http/auth.rs` | `FakeIam` | `unreachable!` |
| `tests/agent_decisions_http.rs` | `FakeIam` | `unreachable!` |
| `tests/agent_decisions_nats.rs` | `AllowIam` | `unreachable!` |
| `tests/agent_decisions_service.rs` | `FakeIam` | `unreachable!` |
| `tests/agent_screen_contract.rs` | `FakeIam` | `unreachable!` |
| `tests/agent_screen_http.rs` | `FakeIam` | `unreachable!` |
| `tests/chat_proxy.rs` | `FakeIam`, `DpopIam` | `unreachable!` |
| `tests/decision_trace_http.rs` | `FakeIam` | `unreachable!` |
| `tests/decision_trace_service.rs` | `FakeIam`, `HangingIam` | `unreachable!` |
| `tests/mcp_credential.rs` | `TwoOrgs` | `unreachable!` |
| `tests/mcp_export.rs` | `McpIam` | `unreachable!` |
| `tests/mcp_interop.rs` | `OneCaller` | `unreachable!` |
| `tests/mcp_policy.rs` | `TwoCallers` | `unreachable!` |
| `tests/mcp_proxy.rs` | `McpIam` | `unreachable!` |
| `tests/messages_proxy.rs` | `RecordingIam` | `unreachable!` |
| `tests/metrics.rs` | `UnusedIam`, `AllowedIam`, `UserIam` | `unreachable!` |
| `tests/service_info.rs` | `FakeIam` | `unreachable!` |
| `tests/support/limits.rs` | `ScopedIam` | `unreachable!` |

Use the text `unreachable!("this test never probes readiness")`. Only the tests in `src/adapters/http/mod.rs` call `/readyz` today (checked with `grep -rn readyz`). The agent host has its own `Iam` trait and does not change.

**Interfaces:**
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IamHealth { Serving, NotServing }

// in `trait Iam`, no default body:
/// IAM's gRPC health for the service "" (SMA-937). Bearer-exempt; carries no correlation id.
async fn health(&self) -> Result<IamHealth, IamError>;

/// SERVING -> Serving; every other value, unknown values included -> NotServing.
pub(crate) fn iam_health_from_status(status: i32) -> IamHealth;
```

`IamClient` gets a field `health: tonic_health::pb::health_client::HealthClient<Channel>`, built in `connect` from the same `channel` as the two other clients. The call is `bounded(self.call_timeout, Duration::ZERO, health.check(HealthCheckRequest { service: String::new() }))`. Build the request with `Request::new`, NOT through `with_correlation` (`client.rs:209`): the health call is not part of a request (D10).

- [ ] **Step 1: Write the failing tests** in the `client.rs` test module.

| Test | Assertion |
|---|---|
| `the_health_status_maps_only_serving_to_serving` | `iam_health_from_status` gives `Serving` for `ServingStatus::Serving as i32`; `NotServing` for `NotServing`, `Unknown`, `ServiceUnknown` and `99` |
| `the_health_call_reads_a_real_health_server` | start `tonic_health::server::health_reporter()` on `127.0.0.1:0` with `tonic::transport::Server` (as `paigasus-iam/tests/grpc_health.rs` does); `IamClient::connect` with `IamTlsConfig::LoopbackInsecure` and `call_timeout_ms: 1000`; after `set_service_status("", Serving)`, `health()` is `Ok(Serving)`; after `NotServing`, `Ok(NotServing)` |
| `a_hung_health_call_ends_at_the_call_timeout` | `headers_then_stall_server()`, `call_timeout_ms: 200`; within 10 s, `health()` is `Err(IamError::Rpc(s))` with `s.code() == Code::DeadlineExceeded` |

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway --lib adapters::iam`
Expected: compile error, no `IamHealth`.

- [ ] **Step 3: Implement the port, the adapter and the 25 double answers**

In `ProbeIam` (Task 8 replaces it), add a temporary `health()` that returns `Ok(IamHealth::Serving)`, so the crate compiles at this commit. Update the `IamClient::connect` doc: `/readyz` reads IAM's gRPC health, not reachability only.

- [ ] **Step 4: Run the tests and the dependency gates**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway --no-tests=pass`, then `moon run repo:deny repo:machete`. Expected: all pass. `tonic-health` 0.14.9 is already in `rs/Cargo.lock`, so the lock gains only an edge.

- [ ] **Step 5: Commit** — `feat(rs): add an IAM health call to the gateway Iam port (SMA-937)`

---

### Task 8: The gateway `/readyz` reads IAM health

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/mod.rs` (remove `READYZ_PROBE_TOKEN`; `router`, `readyz`, module doc line 3, `ProbeIam`, the readiness tests)

**Interfaces:**
- Consumes: `Iam::health`, `IamHealth`, `IamError` (Task 7).
- Produces: nothing for later tasks.

**Decision (deviation from spec 6.2.2, see the report):** the last result lives in a `ReadinessLog` that `router()` makes once and moves into the `/readyz` handler, not in a new `AppState` field. A field would need an edit at 36 `AppState { .. }` literals in 25 files. One router serves the process, so the effect is the same.

```rust
/// The last readiness result, for the change log lines (SMA-937). `true` = last answer not ready.
#[derive(Clone, Default)]
struct ReadinessLog(Arc<AtomicBool>);
impl ReadinessLog {
    /// Logs only when `swap` returns a different value, so two probes on one change write one line.
    fn record(&self, outcome: &Result<(), &'static str>);
}
async fn readyz(state: AppState, log: ReadinessLog) -> Response;
```

The start value is "ready", so a healthy start writes no line. The cause values are `not_serving`, `connect`, or the `tonic::Code` in Debug form (for example `Unavailable`). Lines: `warn!(cause, "gateway readiness: not ready, IAM health check failed")` and `info!("gateway readiness: ready again, IAM health is SERVING")`.

- [ ] **Step 1: Rewrite the readiness doubles and tests**

`ProbeIam` keeps an outcome enum, now for `health()`: `Serving`, `NotServing`, `Connect`, `Unavailable`, `DeadlineExceeded`, `Unauthenticated`, `PermissionDenied`, `DpopQuota` (the existing `ResourceExhausted` with the quota reason), `NotFound`, `Unimplemented`. Its `introspect_api_key` becomes `unreachable!("readiness must not introspect")`, so a return to the old probe fails the tests. Add a `SequenceIam` whose `health()` pops answers from a `Mutex<VecDeque<Result<IamHealth, IamError>>>`.

| Test | Assertion |
|---|---|
| `readyz_is_200_when_iam_health_is_serving` | 200 and body `{"status":"ready"}` |
| `readyz_is_503_when_iam_health_is_not_serving` | 503 and body `{"status":"not_ready","dependency":"iam"}` |
| `readyz_is_503_for_every_iam_error` | each of the eight error outcomes gives 503 with the same body |
| `readyz_logs_one_line_on_each_change_and_none_on_a_repeat` | `SequenceIam` `Serving, NotServing, NotServing, Err(Unavailable), Serving, Serving` on one router (`app.clone()`), under `capture_logs`: exactly one `not ready` WARN line with `cause="not_serving"`, exactly one `ready again` INFO line |
| `two_probes_on_one_change_log_one_line` | `ProbeIam(NotServing)`; two `/readyz` requests joined with `tokio::join!` on one router: exactly one WARN line |
| `readyz_names_the_grpc_code_as_the_cause` | `ProbeIam(Unavailable)`: the WARN line has `cause="Unavailable"`; `ProbeIam(Connect)`: `cause="connect"` |

Delete `readyz_is_200_when_iam_is_reachable`, `readyz_is_503_when_iam_is_unreachable` and `readyz_is_200_for_an_iam_verdict_about_one_caller`; the table above replaces them. Keep `a_hung_iam_gives_503_on_readyz`, `healthz_returns_200_with_status_ok_body_and_no_iam_dependency`, `healthz_stays_200_even_when_iam_is_unreachable` and `healthz_and_readyz_carry_ids_too` (change its double to `ProbeIam(Serving)`).

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway --lib adapters::http::tests`
Expected: FAIL — `introspect_api_key` panics (`readiness must not introspect`), and the `Unauthenticated` case gives 200.

- [ ] **Step 3: Implement `readyz` and `ReadinessLog`; remove `READYZ_PROBE_TOKEN`**

The `readyz` doc comment says: the check calls `grpc.health.v1.Health/Check` for `""` on the IAM channel; every error is not ready, because a verdict about one caller has no meaning for a health call; D1 (all replicas leave together while the IAM database is down); D4 (an older IAM serves health without the database check); D9 (the gateway follows the one IAM replica its connection is on). Keep the upstream paragraph.

- [ ] **Step 4: Run the tests**

Run: `cd rs && cargo nextest run --locked -p paigasus-gateway --no-tests=pass && cargo fmt --check && cargo clippy --locked -p paigasus-gateway --all-targets -- -D warnings`, then `moon run paigasus-gateway-rs:test`. Expected: all pass.

- [ ] **Step 5: Commit** — `feat(rs): make the gateway /readyz read IAM gRPC health (SMA-937)`

---

### Task 9: Docs, the chart comment, and the full graph

**Files:**
- Modify: `docs/ops/RUNBOOK-containers.md` (probe table line 146; lines 270-275; lines 276-287; the entry at 288-293; a new rollout entry)
- Modify: `docs/ops/RUNBOOK-observability.md` (§2.2 table; §4 `IamGrpcHighErrorRate` at 1151; `GatewayIamDependencyUnavailable` at 1856-1893; a new §4 entry `IamGrpcHealthNotServing`)
- Modify: `charts/paigasus/templates/backend-deployment.yaml:223-225` (comment only)

- [ ] **Step 1: `RUNBOOK-containers.md`**

- Probe table: the gateway's readiness calls IAM's gRPC health.
- Lines 270-275: `/readyz` calls `grpc.health.v1.Health/Check` on every poll; the 30 s floor and the metrics-layer note stay.
- Lines 276-287: the gateway now reads `NOT_SERVING` and every error as not ready.
- Replace "gRPC health is not equivalent to `/readyz` after startup": gRPC health now follows the database, with `health.db_failure_threshold` x `health.db_ping_interval_ms` (defaults 3 and 5 s, so 10 s to 15 s plus up to 2 s). It is still not identical to HTTP `/readyz`: HTTP pings on each call, gRPC answers from the monitor. The monitor uses one extra database connection per replica (D5).
- New entry "Before you deploy the new gateway" (6.2.3): call `/grpc.health.v1.Health/Check` through the same proxy the gateway uses (`grpcurl` or `grpc_health_probe`) and expect `SERVING` from IAM itself. A proxy that routes by service or method must route `/grpc.health.v1.Health/`. A proxy that answers health itself hides D1. Rollback: deploy the previous gateway image; IAM needs no rollback.
- D9: with more than one IAM replica, the gateway follows the replica its HTTP/2 connection is on. The chart runs one IAM replica.
- D8: `health.db_monitor_enabled = false` (`IAM_HEALTH__DB_MONITOR_ENABLED=false`) is the emergency switch if the monitor removes every gateway replica for a wrong reason.

- [ ] **Step 2: `RUNBOOK-observability.md`**

- §2.2: a row for `iam_grpc_health_serving` (gauge, no labels, per-replica, `0` before the migration).
- Replace lines 1891-1893 with D1 and the timing of 6.3: IAM `NOT_SERVING` after 10 s to 15 s (plus up to 2 s); removal after `periodSeconds x failureThreshold` of the operator's gateway probe (for example 30 s x 3, up to about 90 s); recovery within 5 s at IAM, then `successThreshold` probes.
- Say that `GatewayIamDependencyUnavailable`, `GatewayHighErrorRate` and `IamGrpcHighErrorRate` stop or resolve when every gateway has left the balancer, and that `IamGrpcHealthNotServing` is the alert for that case.
- New §4 entry `### \`IamGrpcHealthNotServing\` — IAM gRPC health is NOT_SERVING (critical)`: what fires it, the monitor log lines of Task 2, the gateway log lines of Task 8, the first checks (IAM HTTP `/readyz`, the database), and the switch D8.
- At `IamGrpcHighErrorRate`: the old probe added about 2 `unauthenticated` calls per minute for each gateway replica. That traffic stops now.

- [ ] **Step 3: The chart comment**

Change lines 223-225: the gateway's `/readyz` calls IAM's gRPC health on every poll, and its health routes sit inside its metrics and correlation layers. No golden file changes, because that branch is never rendered.

- [ ] **Step 4: Run the doc and chart gates**

Run: `moon run repo:observability-drift repo:helm-render repo:promtool`. Expected: all pass.

- [ ] **Step 5: Commit** — `docs(ops): describe IAM gRPC health that follows the database (SMA-937)`

- [ ] **Step 6: The full graph**

Run the `ci-targets` command from the root `CLAUDE.md` (`moon ci :build :test ... --base origin/main --include-relations`) under one bash. Then re-run directly each gate that needs the other bash, per the root `CLAUDE.md` rule (`repo:affected-smoke` needs `/bin/bash` 3.2; `repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions` and `repo:version-lockstep` need bash 4+; `repo:actionlint` needs bash 5 and a healthy pipe). Expected: every target passes. If one fails, follow Step 0 of the root `CLAUDE.md` diagnosis procedure before a re-run.

- [ ] **Step 7: Note for the PR body** (the coordinator opens the PR): state the behaviour change for operators. `Unauthenticated` and `PermissionDenied` from IAM now give 503 on the gateway's `/readyz`, and all gateway replicas can leave the balancer together while the IAM database is down.
