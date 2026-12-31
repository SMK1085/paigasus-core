# Gateway usage: Postgres store (SMA-1148) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `[usage] enabled = true` with `[usage.store] kind = "postgres"` writes each usage record, its hourly rollup and the losses into a Postgres database of the gateway. A database fault never changes an answer of the gateway.

**Architecture:** The capture on main sends records to `UsageFanout`, and its worker calls the port `UsageBackend`. This plan adds a Postgres adapter behind that port (`src/adapters/usage_store/`). One statement inserts the records and adds only the inserted rows to the rollup. A background task migrates, makes and drops monthly partitions, and measures the health of the store. The gateway boots and serves without the database.

**Tech Stack:** Rust 2024, tokio, SeaORM 2, sea-orm-migration 2, sqlx 0.9 (aws-lc-rs), Postgres 15+, testcontainers through `paigasus-test-docker`, Prometheus rules with promtool.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, sections 5, 6 and 8, "Tests", and row 5 of the delivery table. ADR draft: `docs/superpowers/specs/2026-12-29-adr-0036-gateway-usage-record-draft.md`.

**Base:** this plan names the code of `origin/main` at `d47c923bf`. If a named item is different on your base, use the code and report the difference.

**Paths:** a path that starts with `src/` or `tests/` is below `rs/crates/services/paigasus-gateway/`.

---

## Global Constraints

Process:

- Use only the key `SMA-1148` in branch names, commits and PR text. Do not write the key of the parent issue there. Do not write the file name of the design in PR text, because that name holds the parent key.
- Branch: `feature/sma-1148-gateway-usage-postgres-store`, from `main`.
- Each source file starts with its SPDX header: `// SPDX-License-Identifier: Apache-2.0`.
- Do not change the version of a service or a console. release-plz owns it.
- Add no waiver to `rs/deny.toml` or to another audit configuration. If a gate asks for one, stop and report.
- Do not edit generated files by hand. Cargo writes `rs/Cargo.lock`. This plan changes nothing in `contracts/` and nothing in `charts/`.
- Take each number from the code: the migration number, the metric count, the test count.
- Do not install host software. Do not use `git stash`. Do not use `--no-verify`.

Behaviour (values from the design):

- A store fault never fails and never delays a gateway call. `/readyz` does not read the store. There is one exception: see R9.
- Configuration: `kind = "postgres"`, `database_url`, `record_retention_months = 3`, `rollup_retention_months = 25`, `migration_lock_wait_secs = 120`. A retention of `0` means "keep". The losses follow the rollup retention.
- The secret variable is `GATEWAY_USAGE__STORE__DATABASE_URL`. No log line, no error and no dump holds the URL, the user or the password.
- `enabled = true` with no store stops the boot. An unknown `kind` stops the boot. A database that is down does not stop the boot.
- Queue: capacity 10 000, batch 500, flush 1 s, retry delay up to 30 s, drain at most 5 s. They are `UsageQueueSettings::default()` and `USAGE_DRAIN_BUDGET` on main. They are not configuration keys.
- Postgres 15 or newer (`NULLS NOT DISTINCT`). The database belongs to the gateway only. A shared database with a separate schema is not supported.
- Connections: at most 6 for each replica. This plan uses at most 2. Four are for the reads of a later issue.
- No metric has a label for an organization, a principal, a key or a model name.
- `usage_record.cost_usd` is `numeric(30,12)`, and prices are `numeric(18,6)`.
- All partition limits are UTC.

Not in this issue: `grpc_addr`, `UsageReader`, `UsageService`, the read connections, the `gateway.usage` capability, `[usage.organization_exports]`, `usage_export_status`, judge records, the "ask for usage" switch, Helm values.

---

## Rulings

The design leaves these points open, or the code on main needs a decision. Follow them. Each one names the cost if it is wrong.

| # | Ruling | Cost if wrong |
|---|---|---|
| R1 | `UsageBackend` gets a second required method, `write_losses`. There is no default body, so a new backend must decide what it does with losses. | A second port trait later, and an edit of each backend. |
| R2 | The fan-out keeps lost records per (organization, UTC hour of `occurred_at`, reason). It holds at most 1 000 organizations and 10 000 entries. Above a limit only the metric counts. | A long outage with very many organizations shows a loss number that is too low. The metric stays correct. |
| R3 | Changed after the second review. Each loss batch has an id. `write_losses` stores the id in `usage_loss_batch` in the same transaction as the numbers, and adds the numbers only when the id is new. The worker keeps a batch unchanged until the backend took it. The maintainer removes ids that are older than 30 days. | One more table. A batch whose answer was lost, and that the database could not get again for more than 30 days, can count two times. |
| R4 | `usage_record` and `usage_hourly` have a `_default` partition. A missing month never rejects a record. The maintainer moves the rows when it makes the month. | One more table in each set, and a row move after a long maintainer fault. |
| R5 | The migration makes the parent tables and the default partitions only. The maintainer makes each month. Changed after the review of the whole pull request: the first tick does not hold the writer. The store counts as migrated after the check of the tables, and the default partitions take the rows until the tick made the months. | A tick that moves many rows still locks the default partition for up to 60 seconds for each change, and the writes wait for that time. A reader of the migration must also read the maintainer. |
| R6 | Token sums in the rollup are `numeric(38,0)`, not `bigint`. Two vendor numbers near the `bigint` limit overflow a `bigint` sum, and the rollup row then rejects each later record. | 5 to 10 bytes more for each sum, and a cast in the read issue. |
| R7 | Token numbers above `i64::MAX` are stored as `i64::MAX`. | A nonsense number of a vendor is stored as a different nonsense number. |
| R8 | The writer owns one raw `PgConnection`, not a pool (the reason is in `paigasus-iam/src/adapters/persistence/db_ping.rs`). The background task uses one connection at a time. | A pool can hold a dead socket until TCP gives up. |
| R9 | **Built as the third option, owner decision 2026-12-31.** The store address goes into the refused addresses of the model, MCP and external agent clients. The external agent client does not wait for the store name (`DenyName.wait = false`). While the name is not resolved, the agent client refuses a target on the store port, and a target with the store host name (`DenyList::holds_back`). | Until the name resolves, this does not protect another port of the database server, or an IP literal or a DNS alias of that server on another port. An agent on the store port of another server is refused in that time. |
| R10 | A database on loopback refuses the whole loopback range for organization targets. That is what `DenyList` does today. The operator's own upstreams stay allowed. | A development setup with an organization model on loopback needs a different database address. |
| R11 | SQLSTATE classes 22, 23 and 54 are `Rejected`. Class 28, `42501` and `3D000` are `Refused`. Each other error is `Retry`. | A data error in another class blocks the queue until an operator acts. The alert shows it. |
| R12 | `gateway_usage_store_up` is 1 only when the migration is done, the last ping was good, and the last write did not fail. A ping alone shows 1 while each write fails. | The alert can fire for a write fault while the server answers. That is intended. |
| R13 | `[usage.store]` is validated also with `enabled = false`. | An operator with a wrong table and usage off gets a boot error. The alternative hides the error until the switch. |
| R14 | `usage_loss.reason` has no CHECK, because a later export adds reasons. `usage_loss.sink` has one (`store`, `langfuse`). | A wrong reason text is not caught by the database. |
| R15 | The rollup has a column `priced_requests`. The design text does not name it, but `UsageTotals` in `contracts/proto/paigasus/gateway/v1/usage.proto` needs it. | One unused column. Without it, a backfill later. |
| R16 | The `kind` CHECK also allows the reserved values `mcp` and `agent`. | None. |
| R17 | The configuration refuses a rollup retention that is shorter than the record retention (`0` is "keep"). The design does not say this. | An operator who wants long records and a short rollup gets a boot error. |
| R18 | Added after the third review. A tick takes its time from the database, for the months and for the retention. It deletes nothing (months, rows of the default partitions, losses, loss batch ids) when the replica clock differs from the database clock by more than 1 hour. It logs a warning and counts `gateway_usage_retention_blocked_total`. The alert `GatewayUsageRetentionBlocked` (owner decision 2026-12-31) fires when the state lasts 3 hours. | A clock difference that is not repaired keeps data longer than the retention, and uses more disk. Two clocks that are wrong by the same amount, for example on one host, still delete data that cannot come back. A replica with a slow record clock can still write records that a healthy replica deletes. |
| R19 | Added before the merge. `m0001` also makes `usage_record_org_team_time (org_id, team_id, occurred_at DESC, id DESC)`, for the record list of a team in the read API. It goes into `m0001` because a second migration stops an older binary after a rollback: sea-orm 2.0.4 refuses to migrate a database that holds a version that the binary does not have. The index costs 138 bytes for each record (1291 in total, was 1153). | A deployment that never reads a team pays the write time and the disk for nothing. |

---

## Differences between the design and the code on main

1. `UsageBackend::write` has no way to write losses, and `Losses::drop_records` gets only a reason and a number. Task 4 changes both.
2. Main has the drop reasons `backend_panic` and `worker_dead`, which the design does not list. Main does not have the export reasons. This plan keeps the seven reasons of main.
3. The model name rule on main is the registry rule (at most 128 ASCII bytes, else `(invalid name)`). The design says 256 characters. This plan stores what main gives.
4. `gateway_usage_store_up` does not exist on main. Task 6 adds it.
5. A `DenyList` exists on main only with `[agents] enabled = true`. Task 7 makes one also without agents.
6. `url_host_port` in `src/config.rs` knows no default port for `postgres://`. Use `PgConnectOptions` to read host and port.
7. `UsageConfig` derives `PartialEq, Eq`. `SecretString` has neither, so Task 1 removes them.
8. Section 5 of the design lists `usage_export_status`, and section 8 lists `grpc_addr` and `[usage.organization_exports]`. They belong to later delivery rows, not to row 5.

---

## Task map

| Task | Subject | Needs |
|---|---|---|
| 1 | Configuration | – |
| 2 | Dependencies, migration, lock, tables | 1 |
| 3 | Writer, rollup, names | 2 |
| 4 | Losses | 2 (the SQL half uses the connection of 3) |
| 5 | Partition maintainer | 2 |
| 6 | Store task and health metric | 3, 5 |
| 7 | Refused addresses | 1 |
| 8 | Wiring | 4, 6, 7 |
| 9 | Outage tests | 8 |
| 10 | Alerts | 6 |
| 11 | Runbook, measurement, full check | all |

Tasks 5 and 7 can run in parallel with 3 and 4, in separate worktrees. Tasks 1, 7 and 8 edit `src/runtime.rs` or `src/config.rs`, so do not run these at the same time.

---

## Review Focus

These five inputs and failure modes are the most likely causes of a fault. A reviewer checks each one against its test.

1. **The same batch arrives again after an unclear commit.** Records and rollup must count one time. Test: `the_same_batch_two_times_counts_once` (Task 3).
2. **The database is down at boot, goes away during traffic, or holds the socket open and never answers.** Answers and `/readyz` stay the same, and losses appear later. Tests: `tests/usage_store_outage_pg.rs` (Task 9) and `a_socket_that_never_answers_gives_retry` (Task 3).
3. **One bad record in a batch, and very large numbers.** Only the bad record is lost. The rollup row stays usable. Tests: `one_bad_record_does_not_lose_the_batch` and `two_huge_token_numbers_do_not_block_the_rollup` (Task 3).
4. **The month changes, a month has no partition, and the retention limit.** All in UTC. Tests: `rows_in_the_default_partition_move_into_the_new_month` and `retention_drops_only_older_months` (Task 5).
5. **Two replicas at the same time**, in the migration and on the same rollup rows, with `NULL` group keys. No deadlock and no lost sum. Tests: `two_replicas_migrate_once` (Task 2) and `two_writers_on_the_same_rollup_rows` (Task 3).

---

### Task 1: The configuration of the store

**Files:**
- Modify and test: `src/config.rs`
- Modify: `Cargo.toml` of the gateway, `rs/Cargo.lock` (through cargo), `gateway.toml.example`, `src/service_info.rs` (only if its `UsageConfig` literal does not compile)

**Interfaces:**
- Consumes: `UsageConfig { enabled }`, `GatewayConfig::validate() -> Result<Vec<String>, String>` (the vector holds warnings), `DependencyHost { host, port, origin }`.
- Produces:

```rust
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsageConfig { pub enabled: bool, pub store: Option<UsageStoreConfig> }

/// The `kind` selects the backend. A new backend is a new variant.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum UsageStoreConfig { Postgres(PostgresUsageStoreConfig) }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostgresUsageStoreConfig {
    #[serde(default, skip_serializing)]
    pub database_url: Option<SecretString>,   // the `limits.redis_url` pattern
    pub record_retention_months: u32,         // default 3
    pub rollup_retention_months: u32,         // default 25
    pub migration_lock_wait_secs: u64,        // default 120
}

impl PostgresUsageStoreConfig {
    /// The parsed URL. The error is a fixed text and never holds a part of the URL.
    pub fn connect_options(&self) -> Result<sea_orm::sqlx::postgres::PgConnectOptions, String>;
}
impl UsageConfig {
    /// The address of the store for the refused addresses. `None` with usage off, and for a Unix socket.
    pub fn store_dependency(&self) -> Option<DependencyHost>; // origin: "usage.store.database_url"
}
```

`connect_options` needs `sea-orm`. Add the `sea-orm` and `sqlx` lines and the machete entry of Task 2 in this task, so that each commit compiles.

Decisions:
- `database_url` is an `Option`, so that a missing secret gives a clear text and not a serde error.
- `validate` refuses: `enabled = true` with no store; a missing or blank URL; a URL that does not parse; `migration_lock_wait_secs` outside `1..=3600`; a retention above `1200`; a rollup retention that is not 0 and is less than the record retention; a record retention of 0 with a rollup retention that is not 0. The last two stop a rollup that is shorter than its records (R17).
- Check the scheme (`postgres` or `postgresql`) yourself. The URL parser of sqlx 0.9.1 does not check it.
- `get_host()` keeps the brackets of an IPv6 address (`[::1]`). Remove them before the loopback check and in `store_dependency`, because `DenyName.host` holds no brackets.
- sqlx writes the name and the value of an unknown URL parameter to the log at `warn`. So refuse an unknown parameter before you call the parser, and give a fixed text in the error. (Changed after the code review: with an unescaped `?` in the password, the key holds a part of the password and the host.) The known keys are in `sqlx-postgres-0.9.1/src/options/parse.rs`.
- The warning of the design comes from `validate`: the host is not loopback, and `sslmode` is not `verify-full`. Loopback is `localhost`, a loopback address, or a Unix socket (`get_socket()` is some, or the host starts with `/`). Read the mode with `get_ssl_mode()`, because `PGSSLMODE` can also set it.

- [ ] **Step 1: Write the failing tests.** Replace `usage_is_off_by_default_and_on_stops_the_boot`. Change the environment test and the example test as needed.

```rust
const STORE: &str = "[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\n";

#[test]
fn usage_on_needs_a_store() {
    let cfg = tp_load(valid_toml()).expect("no [usage] table");
    assert!(!cfg.usage.enabled && cfg.usage.store.is_none());
    let cfg = tp_load(&format!("{}\n[usage]\nenabled = true\n", valid_toml())).unwrap();
    assert_eq!(cfg.validate().unwrap_err(), "usage.enabled = true requires [usage.store]");
}

#[test]
fn the_store_has_the_defaults_of_the_design() {
    let cfg = tp_load(&format!("{}\n{STORE}database_url = \"postgres://u:p@127.0.0.1/usage\"\n", valid_toml())).unwrap();
    assert!(cfg.validate().unwrap().iter().all(|w| !w.contains("usage.store")));
    let Some(UsageStoreConfig::Postgres(pg)) = &cfg.usage.store else { panic!("a store") };
    assert_eq!((pg.record_retention_months, pg.rollup_retention_months, pg.migration_lock_wait_secs), (3, 25, 120));
    let host = cfg.usage.store_dependency().unwrap();
    assert_eq!((host.host.as_str(), host.port, host.origin.as_str()), ("127.0.0.1", 5432, "usage.store.database_url"));
}

#[test]
fn a_wrong_store_stops_the_boot_and_no_text_holds_the_secret() {
    let ok = "database_url = \"postgres://u:canary-pw@db.example.test/usage\"\n";
    for (lines, want) in [
        ("", "GATEWAY_USAGE__STORE__DATABASE_URL"),
        ("database_url = \" \"\n", "GATEWAY_USAGE__STORE__DATABASE_URL"),
        ("database_url = \"mysql://u:canary-pw@db/usage\"\n", "usage.store.database_url is not a Postgres URL"),
        ("database_url = \"postgres://u:p@db/usage?pasword=canary-pw\"\n", "has an unknown parameter"),
        (&*format!("{ok}migration_lock_wait_secs = 0\n"), "migration_lock_wait_secs"),
        (&*format!("{ok}record_retention_months = 26\n"), "rollup_retention_months"),
        (&*format!("{ok}record_retention_months = 0\n"), "rollup_retention_months"),
    ] {
        let err = tp_load(&format!("{}\n{STORE}{lines}", valid_toml())).unwrap().validate().unwrap_err();
        assert!(err.contains(want) && !err.contains("canary-pw"), "{lines}: {err}");
    }
    for bad in ["[usage.store]\nkind = \"mysql\"\n", "[usage.store]\nkind = \"postgres\"\ndatabase = \"x\"\n"] {
        assert!(tp_load(&format!("{}\n{bad}", valid_toml())).is_err(), "{bad}");
    }
    let cfg = tp_load(&format!("{}\n{STORE}{ok}", valid_toml())).unwrap();
    for text in [format!("{cfg:?}"), serde_json::to_string(&cfg).unwrap()] {
        assert!(!text.contains("canary-pw") && !text.contains("db.example.test"), "{text}");
    }
}

#[test]
fn a_remote_store_without_verify_full_gives_a_warning() {
    for (url, warns) in [
        ("postgres://u:p@db.example.test/usage", true),
        ("postgres://u:p@db.example.test/usage?sslmode=require", true),
        ("postgres://u:p@db.example.test/usage?sslmode=verify-full", false),
        ("postgres://u:p@localhost/usage", false),
        ("postgres://u:p@[::1]/usage", false),
    ] {
        let warnings = tp_load(&format!("{}\n{STORE}database_url = \"{url}\"\n", valid_toml())).unwrap().validate().unwrap();
        assert_eq!(warnings.iter().any(|w| w.contains("usage.store.database_url") && w.contains("verify-full")), warns, "{url}");
        assert!(warnings.iter().all(|w| !w.contains("db.example.test")), "{url}");
    }
}
```

  Also add a `figment::Jail` test: `GATEWAY_USAGE__STORE__DATABASE_URL` sets the URL while `gateway.toml` holds only the `kind`.

- [ ] **Step 2: Run.** `(cd rs && cargo nextest run -p paigasus-gateway --lib config::)`. Expected: a compile error, `UsageStoreConfig` not found.
- [ ] **Step 3: Implement.** `gateway.toml.example`: keep `[usage]` and `enabled = false` as the first two lines, because the example test reads them. Add `[usage.store]` as comments below, with each key and its default. State that the URL belongs in the environment variable.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): configure a postgres store for the gateway usage (SMA-1148)`

---

### Task 2: Dependencies, migration lock and tables

**Files:**
- Modify: `Cargo.toml` of the gateway, `rs/Cargo.lock` (through cargo), `src/adapters/mod.rs`
- Create: `src/adapters/usage_store/mod.rs`, `src/adapters/usage_store/migration_lock.rs`, `src/adapters/usage_store/migration/mod.rs`, `src/adapters/usage_store/migration/m0001_create_usage.rs`
- Test: `tests/support/usage_pg.rs`, `tests/usage_store_schema_pg.rs`, `tests/server_wide_sql.rs`
- Modify: `tests/docker_preflight.rs`, `rs/.config/nextest.toml`, `rs/CLAUDE.md`

**Interfaces:**
- Consumes: the pattern of `rs/crates/services/paigasus-agent-host/src/adapters/persistence/{migration/mod.rs, migration_lock.rs}`, and `paigasus_test_docker::postgres::Suite`.
- Produces:

```rust
pub const MIGRATION_TABLE: &str = "gateway_usage_migrations";
pub struct Migrator;                                   // sea_orm_migration::MigratorTrait
pub const MIGRATION_LOCK_KEY: i64 = 5_581_148;
pub const PARTITION_LOCK_KEY: i64 = 5_581_149;         // used by Task 5
pub async fn migrate_under_lock(db: &DatabaseConnection, wait: Duration) -> Result<MigrationLockOutcome, MigrationLockError>;

// tests/support/usage_pg.rs
pub async fn migrated_postgres() -> Option<(TestPostgres, String, DatabaseConnection)>;
pub async fn empty_postgres() -> Option<(TestPostgres, String)>;
pub async fn scalar_i64(db: &DatabaseConnection, sql: &str) -> i64;
pub async fn scalar_text(db: &DatabaseConnection, sql: &str) -> Option<String>;
```

Cargo lines (the same form as the agent host):

```toml
[package.metadata.cargo-machete]
ignored = ["sqlx"]
[dependencies]
sea-orm = { workspace = true }
sea-orm-migration = { workspace = true }
sqlx = { version = "0.9", default-features = false, features = ["tls-rustls-aws-lc-rs"] }
[dev-dependencies]
sqlx-core = { version = "0.9", default-features = false }
# and the feature "postgres" on the existing paigasus-test-docker line
```

Decisions:
- Copy `migration_lock.rs`. The design accepts the copy. Change the table, the key, the comments, and the runbook name in the `Contended` text.
- The advisory keys in use on main are 5_580_467, 5_580_559, 5_580_781, 5_580_786 and 5_580_851. Run `git grep -nE 'LOCK_KEY: i64' -- 'rs/**/*.rs'` again before you select the two new keys.
- Migrations are additive only: an old gateway version must run on the new tables.
- No new in-tree crate arrives, so no Moon edge changes.

**The tables.** All timestamps are `timestamptz`. `usage_record`:

| Columns | Type |
|---|---|
| `id`, `occurred_at` | `uuid`, `timestamptz`, both NOT NULL; primary key `(id, occurred_at)` |
| `kind` | text NOT NULL, CHECK `model`, `judge`, `mcp`, `agent` |
| `parent_id`, `team_id`, `project_id`, `api_key_id`, `model_id`, `model_credential_id`, `request_id`, `correlation_id` | uuid |
| `org_id` | uuid NOT NULL |
| `principal_prn`, `provider`, `vendor_model`, `error_code` | text |
| `endpoint` | text NOT NULL, CHECK `chat_completions`, `responses`, `messages` |
| `stream`, `usage_asked` | boolean NOT NULL |
| `model_name` | text NOT NULL |
| `credential_generation` | bigint |
| `outcome` | text NOT NULL, CHECK `succeeded`, `upstream_error`, `gateway_error`, `cancelled`, `refused` |
| `http_status` | smallint |
| `usage_source` | text NOT NULL, CHECK `reported`, `estimated`, `none` |
| `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens` | bigint |
| `price_input`, `price_output`, `price_cache_read`, `price_cache_write` | numeric(18,6) |
| `cost_usd` | numeric(30,12) |
| `cost_status` | text NOT NULL, CHECK `priced`, `no_price`, `no_tokens` |
| `duration_ms` | bigint NOT NULL |
| `first_byte_ms` | bigint |

Partition: `RANGE (occurred_at)`, with `usage_record_default`. Indexes on the parent table:
`(org_id, occurred_at DESC, id DESC)`, `(org_id, project_id, occurred_at DESC, id DESC)`,
`(org_id, api_key_id, occurred_at DESC, id DESC)`, `(org_id, principal_prn, occurred_at DESC, id DESC)`, `(org_id, request_id)`.

`usage_hourly`, partition `RANGE (hour)`, with `usage_hourly_default`:
- Keys: `hour`, `kind`, `org_id`, `model_name` NOT NULL; `team_id`, `project_id`, `principal_prn`, `api_key_id`, `model_id`, `provider` can be NULL.
- `CONSTRAINT usage_hourly_key UNIQUE NULLS NOT DISTINCT (hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider)`.
- `bigint NOT NULL`: `requests`, `succeeded`, `upstream_error`, `gateway_error`, `cancelled`, `refused`, `estimated_requests`, `priced_requests`, `no_price_requests`.
- `numeric(38,0) NOT NULL`: the four token sums. `numeric(38,12) NOT NULL`: `cost_usd`, `estimated_cost_usd`.
- Index `(org_id, hour)`.

`usage_label (org_id uuid, kind text, id text, name text NOT NULL, seen_at timestamptz NOT NULL)`, primary key `(org_id, kind, id)`, CHECK `kind` in `team`, `project`, `service_account`, `api_key`.

`usage_loss (org_id uuid, hour timestamptz, sink text, reason text, records bigint NOT NULL)`, primary key `(org_id, hour, sink, reason)`, CHECK `sink` in `store`, `langfuse`.

- [ ] **Step 1: Write the failing tests.** In `src/adapters/usage_store/mod.rs`, the guard test of the agent host: `assert!(sqlx_core::net::tls::available())`, with the name `sqlx_is_built_with_tls`. In `tests/usage_store_schema_pg.rs`:

```rust
#[tokio::test]
async fn two_replicas_migrate_once() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (a, b) = (connect(&url).await, connect(&url).await);
    let wait = Duration::from_secs(120);
    let (ra, rb) = tokio::time::timeout(Duration::from_secs(300), async { tokio::join!(migrate_under_lock(&a, wait), migrate_under_lock(&b, wait)) })
        .await
        .expect("a deadlock");
    let (oa, ob) = (ra.unwrap(), rb.unwrap());
    let total = Migrator::migrations().len() as u64;
    assert_eq!(oa.migrations_applied + ob.migrations_applied, total);
    assert!(oa.migrations_applied == 0 || ob.migrations_applied == 0);
    assert_eq!(scalar_i64(&a, "SELECT count(*)::bigint AS n FROM gateway_usage_migrations").await, total as i64);
}

/// The CHECK lists and the enums of the domain are the same sets.
#[tokio::test]
async fn each_domain_value_passes_its_check_and_another_one_fails() { /* see the decision below */ }

#[tokio::test]
async fn two_null_keys_are_the_same_rollup_row() {
    // Insert the same (hour, 'model', org) with NULL in each optional key two times with plain SQL.
    // The second INSERT fails with SQLSTATE 23505.
}
```

  For the CHECK test, insert one row for each value of `UsageKind::ALL`, `UsageOutcome`, `UsageSource` and `CostStatus`, and each endpoint name. Then insert `'other'` in each column and assert SQLSTATE `23514`. If an enum has no list of all values, write a `match` with no `_` arm in the test, so that a new value breaks the build.

- [ ] **Step 2: Run.** `(cd rs && cargo nextest run -p paigasus-gateway -E 'binary(usage_store_schema_pg)')`. Expected: a compile error, `usage_store` not found.
- [ ] **Step 3: Implement** the lock module and the migration.
- [ ] **Step 4: Connect the test infrastructure.**
  - `tests/support/usage_pg.rs`: `Suite { name: "gateway", migrate: … }`. Take the two forms (shared, own container) from `paigasus-agent-host/tests/support/{mod.rs, inbox.rs}`.
  - `tests/server_wide_sql.rs`: copy the agent host file. `scan(…, &[]).assert_clean(0)`. Set the floor to the real number at the end of Task 9.
  - `rs/.config/nextest.toml`: add `binary(usage_store_schema_pg)` to the Docker filter of the gateway. Tasks 3, 5, 6 and 9 add their own binaries to the same filter.
  - `tests/docker_preflight.rs`: change the text to "this crate's Docker-backed test binaries (the list is in `rs/.config/nextest.toml`)". The old text names three binaries and is not correct now.
  - `rs/CLAUDE.md`: add `paigasus-gateway` to the list of crates that share one Postgres server.
- [ ] **Step 5: Run again, and the dependency gates.** Expected: PASS.

```bash
(cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway -E 'binary(usage_store_schema_pg) or binary(server_wide_sql) or test(sqlx_is_built_with_tls)')
moon run repo:deny repo:osv repo:machete
```

- [ ] **Step 6: Commit.** `feat(rs): add the usage tables of the gateway (SMA-1148)`

---

### Task 3: The writer, the rollup and the names

**Files:**
- Create: `src/adapters/usage_store/writer.rs`, `src/adapters/usage_store/sql_error.rs`, `src/adapters/usage_store/health.rs`
- Test: unit tests in these files, and `tests/usage_store_writer_pg.rs`
- Modify: `rs/.config/nextest.toml`

**Interfaces:**
- Consumes: `UsageBackend`, `UsageBackendError { Retry, Rejected, Refused }`, `UsageRecord`, `PgConnectOptions` from Task 1.
- Produces:

```rust
/// What the writer and the background task know about the store.
pub struct StoreHealth { /* migrated, ping_ok, write_ok: AtomicBool */ }
impl StoreHealth {
    pub fn new() -> Arc<Self>;          // migrated = false, ping_ok = false, write_ok = true
    pub fn set_migrated(&self);
    pub fn migrated(&self) -> bool;
    pub fn set_ping(&self, ok: bool);
    pub fn set_write(&self, ok: bool);
    pub fn up(&self) -> bool;           // all three
}

pub struct PgUsageWriter { /* options, slot: Mutex<Option<PgConnection>>, health, limit */ }
impl PgUsageWriter {
    pub fn new(options: PgConnectOptions, health: Arc<StoreHealth>) -> Self;                 // WRITE_LIMIT
    pub fn with_limit(options: PgConnectOptions, health: Arc<StoreHealth>, limit: Duration) -> Self;
}

pub const WRITE_LIMIT: Duration = Duration::from_secs(30);
pub(crate) fn classify(err: &sea_orm::sqlx::Error) -> UsageBackendError;
```

Decisions:
- **Connection.** Take the connection out of the slot. Put it back only after a good commit or a clean rollback. Each other end drops it. Open a new one in the same call when the slot is empty.
- **Limits.** After the connect, run `SET TIME ZONE 'UTC'; SET statement_timeout = '25s'; SET lock_timeout = '10s'`. Put the complete call, with the connect, below `tokio::time::timeout(limit, …)`. A timeout is `Retry`. The server limit is shorter than the client limit, so the server ends the statement first.
- **Before the migration.** While `health.migrated()` is false, return `Retry` and open no connection.
- **Health.** `Ok` and `Rejected` set `write_ok = true`. `Retry` and `Refused` after the migration set `false`.
- **No values in logs.** Log an error with its SQLSTATE and its class only. A Postgres message and its `DETAIL` can hold record data. Disable the statement log of sqlx (`disable_statement_logging`).
- **One parameter.** Send the batch as one JSON text. Make it from a `#[derive(Serialize)]` row struct with the column names as field names. Send `occurred_at` as RFC 3339 with milliseconds. Send cost and prices as strings (`CostUsd: Display`, `Decimal::as_str`), so that no float occurs. `cost_usd` is null when the record has none.
- **Row by row.** The worker of the fan-out already repeats a `Rejected` batch record by record. Do not write that loop again.

The statement (this shape was run on Postgres 16 for this plan; complete the column lists):

```sql
WITH input AS (
  SELECT * FROM jsonb_to_recordset($1::jsonb) AS r(id uuid, occurred_at timestamptz, /* … */ cost_usd numeric)
), ins AS (
  INSERT INTO usage_record (/* columns */) SELECT /* columns */ FROM input
  ON CONFLICT DO NOTHING RETURNING *
), agg AS (
  SELECT date_trunc('hour', occurred_at, 'UTC') AS hour, kind, org_id, team_id, project_id, principal_prn, api_key_id,
         CASE WHEN model_id IS NULL AND kind <> 'judge' THEN '' ELSE model_name END AS model_name, model_id, provider,
         count(*) AS requests,
         count(*) FILTER (WHERE outcome = 'succeeded') AS succeeded, /* the other four outcomes */
         count(*) FILTER (WHERE usage_source = 'estimated') AS estimated_requests,
         count(*) FILTER (WHERE cost_status = 'priced') AS priced_requests,
         count(*) FILTER (WHERE cost_status = 'no_price') AS no_price_requests,
         coalesce(sum(input_tokens), 0) AS input_tokens, /* the other three */
         coalesce(sum(cost_usd), 0) AS cost_usd,
         coalesce(sum(cost_usd) FILTER (WHERE usage_source = 'estimated'), 0) AS estimated_cost_usd
  FROM ins GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10
)
INSERT INTO usage_hourly (/* columns */) SELECT /* columns */ FROM agg
ORDER BY hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider
ON CONFLICT (hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider)
DO UPDATE SET requests = usage_hourly.requests + EXCLUDED.requests /* , each sum */
```

`GROUP BY 8` groups by the changed model name. The `ORDER BY` gives each replica the same lock order. Keep it.

The names go in the same transaction, after the rollup. Collect them in Rust in a `BTreeMap<(org, kind, id), (name, occurred_at)>` with the newest name, so that they are sorted:

```sql
INSERT INTO usage_label (org_id, kind, id, name, seen_at) SELECT … ORDER BY org_id, kind, id
ON CONFLICT (org_id, kind, id) DO UPDATE SET name = EXCLUDED.name, seen_at = EXCLUDED.seen_at
WHERE usage_label.seen_at < EXCLUDED.seen_at
  AND (usage_label.name <> EXCLUDED.name OR usage_label.seen_at < EXCLUDED.seen_at - interval '1 hour')
```

The last condition prevents one row update for each batch. The sources are `team_name`, `project_name`, `principal_name` with the id `principal_prn` (kind `service_account`), and `key_prefix` with the id `api_key_id`. No name means no row.

- [ ] **Step 1: Write the failing unit tests.** `classify`, with the `Coded(&'static str)` test error of `paigasus-iam/src/adapters/persistence/pg_platform_access.rs`:

```rust
#[test]
fn each_sqlstate_has_its_class() {
    for (code, want) in [
        ("22003", UsageBackendError::Rejected), ("22P05", UsageBackendError::Rejected),
        ("23514", UsageBackendError::Rejected), ("54000", UsageBackendError::Rejected),
        ("28P01", UsageBackendError::Refused), ("42501", UsageBackendError::Refused), ("3D000", UsageBackendError::Refused),
        ("40P01", UsageBackendError::Retry), ("55P03", UsageBackendError::Retry), ("57014", UsageBackendError::Retry),
        ("57P01", UsageBackendError::Retry), ("53300", UsageBackendError::Retry), ("42P01", UsageBackendError::Retry),
        ("25006", UsageBackendError::Retry), ("XX000", UsageBackendError::Retry),
    ] {
        assert_eq!(std::mem::discriminant(&classify(&coded(code))), std::mem::discriminant(&want), "{code}");
    }
    assert!(matches!(classify(&sea_orm::sqlx::Error::PoolTimedOut), UsageBackendError::Retry));
}
```

  Add `up_needs_all_three` for `StoreHealth`. Add a test that `u64::MAX` tokens become `i64::MAX` in the JSON row.

- [ ] **Step 2: Write the failing Docker tests** in `tests/usage_store_writer_pg.rs`. Make a local `record(n: u128) -> UsageRecord` with public constructors. Its `occurred_at` is in December 2026. Use literal expected values.

| Test | Input | Exact assertion |
|---|---|---|
| `a_record_arrives_with_each_field` | one record with each field set, cost `0.005875` | each column is equal to a literal; `cost_usd::text = '0.005875000000'` |
| `the_same_batch_two_times_counts_once` | a batch of 3, written two times; then the same 3 and 1 new | rows 3, `sum(requests)` 3; then 4 and 4 |
| `a_record_two_times_in_one_batch_counts_once` | `[a, a]` | 1 and 1 |
| `the_rollup_is_the_sum_of_the_records` | 200 records over 3 hours, 2 organizations, NULL and set keys, each outcome, source and cost status | the query below gives 0 rows |
| `two_writers_on_the_same_rollup_rows` | 2 writers, 50 batches each of 20 records, the same 10 groups, opposite order | below `timeout(60 s)`; each write is `Ok`; `sum(requests)` is 2000 |
| `one_bad_record_does_not_lose_the_batch` | 3 records, the second with `cost_usd` 10^18 (`CostUsd` units 10^30), through `UsageFanout` | rows 2; the counter `rejected` is 1 |
| `two_huge_token_numbers_do_not_block_the_rollup` | 2 records with `input: Some(u64::MAX)`, then 1 with 5 | `input_tokens::text = '18446744073709551619'`, `requests` 3 |
| `a_refused_name_is_not_in_the_rollup` | 2 records with `model_id: None` and the names `x1`, `x2`; 1 judge record with the name `j` | rollup names are `''` (requests 2) and `j` |
| `an_older_name_does_not_replace_a_newer_one` | name `new` at 12:00, then `old` at 11:00 | the name is `new` |
| `the_hour_is_utc` | `ALTER DATABASE` is not allowed here; connect with `options=-c TimeZone=Asia/Kolkata`; a record at 10:59:59.999Z | `hour = '2026-12-31 10:00:00+00'` |
| `no_write_before_the_migration` | `StoreHealth::new()`, an address that a listener counts | `Retry`; 0 connections |
| `a_socket_that_never_answers_gives_retry` | a `TcpListener` that accepts and sends nothing; limit 300 ms | `Retry` in less than 5 s; `up()` is false; the next call opens a new connection |
| `no_log_holds_a_value` | a refused password, and the bad record above | the captured log at `trace` holds no `canary-pw`, no model name, no organization |

  The rollup check, with the complete column list:

```sql
WITH want AS (SELECT date_trunc('hour', occurred_at, 'UTC') AS hour, /* keys */, count(*) AS requests /* , each sum */
              FROM usage_record GROUP BY /* keys */),
     have AS (SELECT hour, /* keys */, requests /* , each sum */ FROM usage_hourly)
(SELECT * FROM want EXCEPT SELECT * FROM have) UNION ALL (SELECT * FROM have EXCEPT SELECT * FROM want)
```

  Write this query by hand in the test. Do not build it from the constant of the writer, because a shared error then hides.

- [ ] **Step 3: Run.** `(cd rs && cargo nextest run -p paigasus-gateway -E 'binary(usage_store_writer_pg)')`. Expected: a compile error, `PgUsageWriter` not found.
- [ ] **Step 4: Implement**, with a temporary `write_losses` only if Task 4 is already merged into the branch.
- [ ] **Step 5: Run again.** Expected: PASS. Then remove `RETURNING *` from the rollup source (read `FROM input`) and run again. Expected: `the_same_batch_two_times_counts_once` fails. Put the code back by hand.
- [ ] **Step 6: Commit.** `feat(rs): write usage records and their hourly rollup to postgres (SMA-1148)`

---

### Task 4: The losses

**Files:**
- Modify and test: `src/domain/usage.rs`, `src/application/usage_fanout.rs`
- Modify: `src/adapters/usage_store/writer.rs`
- Modify (each `UsageBackend` of a test gets the new method): `src/runtime.rs` (`CountingBackend`), `tests/usage_isolation.rs`, `tests/usage_metrics_prime.rs`. Find them all with `git grep -n 'impl UsageBackend for'`.
- Test: `tests/usage_store_writer_pg.rs`

**Interfaces:**
- Consumes: `Lost`, `Losses`, `Worker` of `usage_fanout.rs`; `PgUsageWriter`.
- Produces:

```rust
/// Lost records of one organization in one UTC hour. The backend knows its own sink name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLoss { pub org_id: Uuid, pub hour: SystemTime, pub reason: &'static str, pub count: u64 }

#[async_trait]
pub trait UsageBackend: Send + Sync {
    async fn write(&self, batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError>;
    /// Adds `losses` to the stored numbers. The caller gives them again after an error.
    async fn write_losses(&self, losses: &[UsageLoss]) -> Result<(), UsageBackendError>;
}
```

Decisions:
- `Losses` gets `tally: std::sync::Mutex<Tally>`. `Tally` is a map from `(Uuid, hour, reason)` to a number, with the two limits of R2. The lock is never held over an `await`.
- `Losses::lose(&self, reason: Lost, records: &[Arc<UsageRecord>])` counts the metric and the tally. The request path uses it for `queue_full`, `refusal_shed`, `system_shed` and `worker_dead`. The worker uses it for `rejected` and `backend_panic`. `TrySendError` gives the record back, so no clone is necessary.
- `drop_records(reason, count)` stays for `UsageTasks::drain`. Nothing writes the tally after the drain, so those numbers are in the metric only. The design says that nobody can count them.
- After each `Wrote::Done`, the worker takes the tally and calls `write_losses` one time. On an error or a panic it puts the numbers back, with the limits. It does not wait and does not repeat, because the next good batch tries again. (Changed after the code review: the worker also writes the losses on a timer, each `max_retry_delay`.)
- At the end of `Worker::run`, after the queue is empty, the worker tries the tally one more time. The drain budget bounds it.
- SQL: `INSERT INTO usage_loss … ORDER BY org_id, hour, reason ON CONFLICT (org_id, hour, sink, reason) DO UPDATE SET records = usage_loss.records + EXCLUDED.records`, with the sink `store`. It uses the same connection slot, limit and `classify`.

- [ ] **Step 1: Write the failing tests** in `usage_fanout.rs`, with `MemoryBackend` and paused time. `MemoryBackend` gets `losses: Mutex<Vec<UsageLoss>>` and a script for the answers of `write_losses`.
  - `drops_arrive_after_the_next_good_batch`: capacity 2, batch 1, the backend answers `Retry`. Send 6 records of `ORG_A` at 10:59 and 1 of `ORG_B` at 11:00. Then the backend answers `Ok`. The sum of the losses is equal to the `queue_full` counter. The hours are 10:00 and 11:00. There is no loss before the first good batch.
  - `losses_stay_after_a_failed_write`: `write_losses` answers `Retry` one time, then `Ok`. The backend gets the same number in the second call, and no loss occurs two times in the accepted calls.
  - `the_tally_has_a_limit`: 1 001 organizations with one drop each. The tally holds 1 000. The counter shows 1 001. A second drop of a known organization still counts.
  - `a_panic_in_write_losses_does_not_stop_the_worker`: the next batch is written.
  - `the_drain_writes_the_last_losses`: a drop, then `drain(5 s)` with a good backend. The loss arrives.
  - `the_losses_of_a_rejected_record_have_its_hour_and_org`.
- [ ] **Step 2: Write the failing Docker test** `losses_add_up`: write `[(ORG_A, 10:00, "queue_full", 3)]` two times and `[(ORG_A, 10:00, "rejected", 1)]`. Expected rows: `store/queue_full/6`, `store/rejected/1`.
- [ ] **Step 3: Run.** `(cd rs && cargo nextest run -p paigasus-gateway -E 'test(usage_fanout) or binary(usage_store_writer_pg)')`. Expected: a compile error, `UsageLoss` not found.
- [ ] **Step 4: Implement.**
- [ ] **Step 5: Run again**, and also `binary(usage_isolation) or binary(usage_metrics_prime) or binary(usage_capture)`. Expected: PASS.
- [ ] **Step 6: Commit.** `feat(rs): keep the lost usage records per organization and hour (SMA-1148)`

---

### Task 5: The partition maintainer

**Files:**
- Create and unit test: `src/adapters/usage_store/maintainer.rs`
- Test: `tests/usage_store_partitions_pg.rs`; modify `rs/.config/nextest.toml`

**Interfaces:**
- Consumes: `PARTITION_LOCK_KEY`, the tables of Task 2, the pattern of `paigasus-iam/src/adapters/persistence/pg_partition_maintainer.rs`.
- Produces:

```rust
#[derive(Debug, Clone, Copy)]
pub struct UsageRetention { pub record_months: u32, pub rollup_months: u32 }   // 0 = keep

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport { pub created: u64, pub dropped: u64, pub moved: u64, pub failed: bool }

pub async fn tick(db: &DatabaseConnection, now: DateTime<Utc>, retention: UsageRetention) -> TickReport;
```

Decisions:
- Names: `usage_record_2026_12`, `usage_hourly_2026_12`. The month has two digits. Only a name with exactly this form is a month. `_default` never is.
- A tick makes the current month and the next month of both tables. Then it applies the retention.
- Each change is one transaction: `SET LOCAL TimeZone = 'UTC'`, `SET LOCAL lock_timeout = '5s'`, `SET LOCAL statement_timeout = '60s'`, `pg_advisory_xact_lock(PARTITION_LOCK_KEY)`, then `to_regclass` again below the lock.
- **Making a month.** Postgres refuses a new partition when the default partition holds a row of that month (`23514`; measured for this plan). So use this order, which was run on Postgres 16:

```sql
LOCK TABLE usage_record_default IN ACCESS EXCLUSIVE MODE;
CREATE TABLE usage_record_2027_02 (LIKE usage_record INCLUDING DEFAULTS INCLUDING CONSTRAINTS);
WITH moved AS (DELETE FROM usage_record_default WHERE occurred_at >= $from AND occurred_at < $to RETURNING *)
  INSERT INTO usage_record_2027_02 SELECT * FROM moved;
ALTER TABLE usage_record ATTACH PARTITION usage_record_2027_02
  FOR VALUES FROM (TIMESTAMPTZ '2027-02-01 00:00:00+00') TO (TIMESTAMPTZ '2027-03-01 00:00:00+00');
```

  `ATTACH` makes the primary key and the indexes. DDL takes no parameters, so format the limits from the numbers of the month only.
- **Retention.** Drop a month when it is before (current month − N). So `N = 3` in December keeps September, October, November and December. Delete rows before the same limit from the default partition. Delete `usage_loss` rows with the rollup limit. With `0`, do nothing.
- One failed step does not stop the other steps. Log a warning with the table, the month and the SQLSTATE. Set `failed`.

- [ ] **Step 1: Write the failing unit tests:** the name of a month and its reverse (`usage_record_2026_12`, not `usage_record_default`, `usage_record_2026_1`, `usage_record_2026_13`); December + 1 is January of the next year; January 2027 − 3 is October 2026.
- [ ] **Step 2: Write the failing Docker tests:**

```rust
#[tokio::test]
async fn a_tick_makes_this_month_and_the_next_one() {
    // now = 2026-12-31T23:59:59Z → usage_{record,hourly}_{2026_12,2027_01}; created == 4.
    // A second tick: TickReport::default().
    // The index usage_record_2027_01_pkey exists.
}
#[tokio::test]
async fn retention_drops_only_older_months() {
    // Ticks with "now" in 2026-08 .. 2026-12 and one record in each month from August.
    // Retention 3/25, now = 2026-12-15: usage_record_2026_08 is gone, 2026_09 stays. Each usage_hourly month stays.
    // A default row of 2026-08-31T23:59:59.999Z is gone. A default row of 2026-09-01T00:00:00Z stays.
    // usage_loss: 2024-10 is gone and 2024-11 stays. Retention 0/0 drops nothing.
}
#[tokio::test]
async fn rows_in_the_default_partition_move_into_the_new_month() {
    // 3 rows of 2027-02 and 2 of 2027-05 in the default. Tick at 2027-01-10: moved == 3.
    // count(usage_record_2027_02) == 3, count(usage_record_default) == 2, count(usage_record) == 5.
}
#[tokio::test]
async fn two_ticks_at_the_same_time_make_each_month_once() { /* both reports have failed == false; created sum == 4 */ }
#[tokio::test]
async fn a_tick_that_waits_for_a_lock_fails_and_the_next_one_works() {
    // Another transaction holds usage_record_default in ACCESS SHARE. Tick: failed == true below 30 s.
    // usage_hourly months exist. Release, tick again: failed == false.
}
```

  Write the bodies with the values in the comments.
- [ ] **Step 3: Run.** `(cd rs && cargo nextest run -p paigasus-gateway -E 'binary(usage_store_partitions_pg) or test(usage_store::maintainer)')`. Expected: a compile error, `tick` not found.
- [ ] **Step 4: Implement.**
- [ ] **Step 5: Run again.** Expected: PASS.
- [ ] **Step 6: Commit.** `feat(rs): make and drop the monthly usage partitions (SMA-1148)`

---

### Task 6: The background task and the health metric

**Files:**
- Create: `src/adapters/usage_store/task.rs`
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (the constant and `ALL`), `src/main.rs` (`describe_gateway_metrics`, with the count in its comment), `docs/ops/RUNBOOK-observability.md` (the catalog row)
- Test: `tests/usage_store_task_pg.rs`; modify `rs/.config/nextest.toml`

**Interfaces:**
- Consumes: `migrate_under_lock`, `tick`, `StoreHealth`.
- Produces:

```rust
pub const GATEWAY_USAGE_STORE_UP: &str = "gateway_usage_store_up";   // names.rs, gauge, no label

#[derive(Debug, Clone, Copy)]
pub struct StoreTaskTimes { pub ping: Duration, pub ping_limit: Duration, pub tick: Duration, pub retry: Duration }
impl Default for StoreTaskTimes { /* 15 s, 5 s, 1 h, 60 s */ }

pub struct UsageStoreTask { /* options, retention, lock_wait, health, times */ }
impl UsageStoreTask {
    pub fn new(options: PgConnectOptions, retention: UsageRetention, lock_wait: Duration, health: Arc<StoreHealth>, times: StoreTaskTimes) -> Self;
    /// Returns only after the shutdown signal. No database error and no panic ends it.
    pub async fn run(self, shutdown: watch::Receiver<()>);
}
```

Decisions:
- Phase 1, repeated until it works, with a delay of 1 s that doubles up to 30 s: connect, check the server version, migrate, tick one time, `set_migrated()`. A failed tick does not hold the writer, because the default partitions exist.
- `SHOW server_version_num` below 150000 gives the error `the usage store needs Postgres 15 or newer`, with the version number. The task tries again, because an operator can move the database.
- Phase 2: a ping each 15 s, a tick each hour, and a tick again after 60 s when the last one failed.
- For the migration and for each tick, open one `DatabaseConnection` with `max_connections(1)` and close it after use. The ping keeps one raw `PgConnection` (the `db_ping.rs` pattern). Drop it before a tick. So the task has one connection at a time.
- Bound each step: the migration with `lock_wait + 120 s`, a tick with 600 s, a ping with `ping_limit`.
- Set the gauge from `health.up()` at the start (0) and after each step. Also set it in the writer after each `set_write`. Put the gauge call in `StoreHealth`, so that there is one place.
- Catch a panic of a phase with `catch_unwind`, log a fixed text, wait 1 s, and go on. Do not use `run_supervised` of the decision log: it counts a metric of the decision log.
- One log line for each change of `up`, not one for each attempt.

- [ ] **Step 1: Write the failing tests** in `tests/usage_store_task_pg.rs`:
  - `the_task_migrates_and_then_the_store_is_up`: an empty database. Below 60 s, `health.up()` is true and `usage_record` has the partition of the current month.
  - `a_wrong_address_does_not_end_the_task`: a closed port, `retry` 50 ms. After 1 s the task runs and `up()` is false. Send the shutdown. The task ends below 5 s.
  - `the_shutdown_ends_a_wait_for_the_lock`: another transaction holds `pg_advisory_xact_lock(5581148)`. Shutdown. The task ends below 5 s.
  - `an_old_server_is_not_accepted`: a unit test of the pure check: `140010` is an error with `15` in its text, `150000` is good.
  - `up_goes_to_0_when_the_server_goes_away`: through `TcpGate` of `tests/support/tcp_gate.rs`. Make that helper here:

```rust
/// A TCP forwarder with a fixed local address. The test selects what happens to connections.
pub enum GateMode { Forward, /** accept and close at once; cut open ones */ Closed, /** accept and send nothing */ Silent }
pub struct TcpGate { pub addr: SocketAddr, /* mode: watch::Sender<GateMode> */ }
impl TcpGate { pub async fn new(target: SocketAddr, mode: GateMode) -> Self; pub fn set(&self, mode: GateMode); }
```

- [ ] **Step 2: Run.** Expected: a compile error, `UsageStoreTask` not found.
- [ ] **Step 3: Implement**, with the metric name, the description and the catalog row: `gateway_usage_store_up`, gauge, no label, "1 when the migration is done, the last ping was good and the last write did not fail. Each replica sets its own value. It exists only when usage is on."
- [ ] **Step 4: Run again**, and `(cd rs && cargo nextest run -p paigasus-observability)`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): run the usage store in the background and show its health (SMA-1148)`

---

### Task 7: The refused addresses

**Files:**
- Modify and test: `src/adapters/deny_list.rs`, `src/runtime.rs`
- Test: `tests/agent_ag_ui.rs` (only if a literal of `DenyName` breaks)

**Interfaces:**
- Consumes: `UsageConfig::store_dependency()` from Task 1, `DenyList`, `agent_deny_lists`.
- Produces:

```rust
pub struct DenyName { pub host: String, pub port: u16, pub origin: String,
    /// `ready()` waits for this name. False for a name whose fault must not stop calls.
    pub wait: bool }

/// The refused addresses of the model and MCP clients when no agent runtime exists.
/// `None` with usage off, with agents on, and for a Unix socket.
pub fn build_usage_deny_list(config: &GatewayConfig, lookup: Arc<dyn Lookup>) -> Option<Arc<DenyList>>;
```

Decisions:
- `agent_deny_lists` adds the store to `denied` and to `host_denied`, with `wait: false`. Each other name has `wait: true`.
- `update_ready` ignores names with `wait == false`.
- Do not add the store to `dependency_hosts`, `model_dependency_hosts` or `agent_dependency_hosts`. A name of these lists that does not resolve stops the boot or stops calls.
- With usage off, a store in the configuration adds nothing.

- [ ] **Step 1: Write the failing tests.** In `deny_list.rs`: `a_name_with_no_wait_does_not_hold_ready` (names `a` with wait and `b` without; only `a` resolves: `ready()` is true, `denies(b)` is false; then `b` resolves and `denies(b)` is true). In `runtime.rs`, with the store host `db.example.test`:
  - usage on, agents off: the list denies the address after a pass;
  - usage on, agents on: `denied` and `host_denied` both deny it, `denied.ready()` is true while only the store name does not resolve, and `build_usage_deny_list` is `None`;
  - usage off: `build_usage_deny_list` is `None`;
  - for all three, `config.model_dependency_hosts()` does not hold `db.example.test`.
- [ ] **Step 2: Run.** `(cd rs && cargo nextest run -p paigasus-gateway --lib -E 'test(deny_list) or test(runtime)')`. Expected: a compile error, no field `wait`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again**, and `-E 'binary(agent_ag_ui) or binary(agent_routes) or binary(mcp_ssrf)'`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): refuse the address of the usage store as a call target (SMA-1148)`

---

### Task 8: The wiring

**Files:**
- Modify: `src/runtime.rs`, `src/main.rs`, and the "No database" comment of `src/config.rs`

**Interfaces:**
- Consumes: Tasks 1 to 7, `UsageFanout::start`, `UsageCapture { sink, clock, entropy }`, `supervise(…, usage: Option<UsageTasks>)`.
- Produces:

```rust
pub struct UsageRuntime { pub capture: Arc<UsageCapture>, pub tasks: UsageTasks, pub store: UsageStoreTask }

/// `None` with usage off. It opens no connection.
pub fn build_usage(config: &GatewayConfig, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>,
    queue: UsageQueueSettings, times: StoreTaskTimes) -> anyhow::Result<Option<UsageRuntime>>;
```

Decisions:
- `build_usage` has one `match` on `UsageStoreConfig`. A new backend is a new arm there.
- Call it after the metrics recorder starts, because `UsageFanout::start` primes the series.
- In `main`: `let client_denied = agents…host_denied` or `build_usage_deny_list(…)`. Give it to `build_model_clients` and `build_mcp`. Rename `agent_host_denied`.
- Spawn the store task and the run loop of the separate deny list in `servers`. Both return `Ok(())` only after the shutdown signal, because the end of a task in `servers` stops the gateway.
- `AppState.usage` gets the capture. The last argument of `supervise` gets the tasks. The writer has its own connection, so it still drains after the store task ends.
- Update the module comment of `main.rs` ("no DB"). Log one line: usage is on, with the backend kind and the two retention values.

- [ ] **Step 1: Write the failing tests** in `runtime.rs`: `usage_off_builds_nothing` and `usage_on_builds_with_no_database` (a closed port; `build_usage` returns `Some` below 1 s; `drain(100 ms)` ends).
- [ ] **Step 2: Run.** Expected: a compile error, `build_usage` not found.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again**, and the complete lib tests. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): switch on the gateway usage records with a store (SMA-1148)`

---

### Task 9: The outage tests

**Files:**
- Create: `tests/usage_store_outage_pg.rs`, `tests/usage_store_boot_pg.rs`, `tests/support/gateway_process.rs`
- Modify: `tests/agent_routes.rs` (its `Gateway`, `toml`, `fake_iam` and `upstream` move to the support file, with an argument for more TOML), `rs/.config/nextest.toml`, `tests/server_wide_sql.rs` (the floor)

**Interfaces:**
- Consumes: `build_usage`, `TcpGate`, `support::limits::{send, NON_STREAM_BODY, USAGE_BODY, ScopedIam}`, `MockOpenAi`.
- Produces: tests only.

The gate stands between the gateway and the shared test server. So a test can cut the connection and does not stop a server that other tests use.

- [ ] **Step 1: Write the in-process tests** in `usage_store_outage_pg.rs`, with the router of `tests/usage_isolation.rs`. Queue: capacity 4, batch 1, flush 10 ms, `max_retry_delay` 50 ms. During the drain, the retry delay on main is a constant of 1 s. Give each wait a budget of 60 s.

```rust
/// The database is not there when the gateway starts.
#[tokio::test]
async fn down_at_boot_then_up() {
    // Gate Closed, an empty database. 10 requests: each 200, and the body is the same as with usage off.
    // GET /readyz: 200. gateway_usage_store_up: 0.
    // gateway_usage_dropped_total{reason="queue_full"} = D, with D >= 1.
    // Gate Forward. Wait until: count(usage_record) == 10 - D, sum(usage_hourly.requests) == 10 - D,
    // gateway_usage_store_up == 1. Send 1 more request. Wait until sum(usage_loss.records) == D.
}

#[tokio::test]
async fn cut_during_traffic() { /* 3 records arrive; Closed; 10 requests, each 200; Forward; the same sums, with 3 more */ }

#[tokio::test]
async fn a_silent_database_delays_no_request() {
    // Gate Silent. 10 requests: each 200 and below 2 s. /readyz: 200 and below 2 s.
    // drain(500 ms) ends below 5 s. The rest counts as reason="shutdown".
}
```

  Write the bodies with the values in the comments. Assert `records == written + dropped` at the end of each test.

- [ ] **Step 2: Write the process test** in `usage_store_boot_pg.rs`:
  - `the_binary_serves_without_its_database`: usage on, a closed port, `[metrics] enabled = true`. `/readyz` is 200 below 30 s, `chat()` is 200, and `/metrics` holds `gateway_usage_store_up 0`. The log holds no `canary-pw`.
  - `the_binary_writes_and_drains`: a real empty database. `chat()` is 200. Send SIGTERM. The process ends with code 0. `usage_record` has 1 row.
  - `a_wrong_kind_stops_the_binary`: `kind = "mysql"`. The exit code is not 0, and the log names `usage`.
- [ ] **Step 3: Run.** `(cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway -E 'binary(usage_store_outage_pg) or binary(usage_store_boot_pg) or binary(agent_routes) or binary(server_wide_sql)')`. The code exists already, so these tests can pass at once. Prove that they can fail: return `Ok(())` from `write_losses` with no SQL, run, and see `down_at_boot_then_up` fail at `usage_loss`. Put the code back by hand.
- [ ] **Step 4: Run three times.** A failure in one run is a defect. Find its cause. Do not raise a time limit first.
- [ ] **Step 5: Commit.** `test(rs): prove that a usage store outage changes no answer (SMA-1148)`

---

### Task 10: The alerts

**Files:**
- Modify: `ops/observability/prometheus/rules/gateway.rules.yml`, `ops/observability/prometheus/rules/tests/gateway.test.yml`, `docs/ops/RUNBOOK-observability.md`

**Interfaces:**
- Consumes: `gateway_usage_dropped_total{sink,reason}`, `gateway_usage_store_up`.
- Produces: two alerts, each with `severity: warning`:

| Alert | Expression | `for` |
|---|---|---|
| `GatewayUsageStoreDrops` | `sum by (job, reason) (increase(gateway_usage_dropped_total{sink="store",reason!="shutdown"}[15m])) > 0` | `0m` |
| `GatewayUsageStoreDown` | `min by (job) (gateway_usage_store_up) == 0` | `5m` |

Decisions:
- `min by (job)`, because each replica sets its own gauge. One replica that cannot write is a fault.
- `shutdown` stays out, because a normal deployment can cause it.
- Each `runbook_url` points to a heading of the runbook. The drift test compares the anchor with the slug of the heading.
- The chart holds only the rules of the agent host, so nothing changes there.

- [ ] **Step 1: Write the failing promtool tests.** Drops: `'0 0 0 1 1 1 1'` with `reason="queue_full"` is quiet at 2m and fires at 4m. `reason="shutdown"` with `'0 0 0 5 5 5 5'` stays quiet. Down: replica 1 is `'1x10'` and replica 2 is `'1 1 0x8'`; quiet at 4m, fires at 8m. A value of 0 for 3 minutes and then 1 stays quiet. With no series at all (usage off), both alerts stay quiet. Write each expected annotation in full.
- [ ] **Step 2: Run.** `moon run repo:promtool`. Expected: FAIL, the alerts do not exist.
- [ ] **Step 3: Write the rules, two rows in the table of section 4, and two sections** with Meaning, Confirm and Remediation. Name each drop reason and what to do.
- [ ] **Step 4: Run.** `moon run repo:promtool repo:observability-drift`, and `(cd rs && cargo nextest run -p paigasus-observability)`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(repo): alert on lost usage records and a store that is down (SMA-1148)`

---

### Task 11: The runbook, the measurement and the full check

**Files:**
- Create: `docs/ops/RUNBOOK-gateway-usage.md`
- Modify: `docs/ops/RUNBOOK-observability.md` (the part "The usage capture (SMA-1122)"), `rs/CLAUDE.md` (the Docker suites of the gateway)

- [ ] **Step 1: Write the runbook.** Contents:
  - How to turn usage on: each key, the environment variable, and what stops the boot.
  - The database: Postgres 15 or newer, its own database, a role that owns the tables (the gateway makes and drops tables), a direct connection or a pooler in session mode, at most 6 connections for each replica.
  - TLS: `sslmode=verify-full&sslrootcert=…`, and the warning at boot.
  - Size: 20 to 30 GB each month at 10 requests each second. Add the measured number of Step 2. (Measured with the index of R19: about 33 GB.)
  - What the gateway does when the database is down. Which losses nobody can count: the queue after a hard stop, and drops that were not written before a stop.
  - Retention: the meaning of 0, and that a shorter value deletes data at the next tick.
  - The refused address: a store on loopback refuses loopback targets of organizations.
  - Wrong version, lock wait, and rows in a default partition: how to see each one and what to do.
  - **Erase one organization:** one transaction that deletes from `usage_record`, `usage_hourly`, `usage_label` and `usage_loss` by `org_id`.
  - **Erase one principal:** delete from `usage_record` and `usage_hourly` by `org_id` and `principal_prn`, and from `usage_label` with the kind `service_account`. First select the `api_key_id` values of the principal, and delete their `api_key` labels. State that records in the queue can arrive later, and that this SQL cannot remove records that were exported.
  - Run both SQL parts one time in a local Postgres with test rows, and compare the counts of another organization before and after.
  - In `RUNBOOK-observability.md`, remove "This version has no usage store" and link the new runbook.
- [ ] **Step 2: Measure.** Use a Postgres 16 container and the migration of this branch.
  1. Generate 3 million records over 3 months with `generate_series`: 20 organizations, 200 projects, 2 000 principals, 50 models. Run `ANALYZE`.
  2. Run `EXPLAIN (ANALYZE, BUFFERS)` for: the newest 50 records of one organization; the same with one project, one key and one principal; one `request_id`; the rollup of one organization over 30 days by day, and by model.
  3. Measure the time of one 500 record batch with the writer: median and p99 of 200 batches.
  4. Read `pg_total_relation_size` for the table and each index, and calculate the bytes for each record.
  - Decision rule: each list query must use an index and read only the partitions of its time range. A 500 record batch must stay below 1 s, because the flush time is 1 s. Remove an index that no query uses. Change an index only with a number, and change it in `m0001`, because no release has it yet.
  - The numbers go into the PR text. Do not commit the generator.
- [ ] **Step 3: Full check.**

```bash
(cd rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings)
(cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway -p paigasus-observability)
moon run repo:deny repo:osv repo:machete repo:promtool repo:observability-drift repo:error-code-single-site repo:redis-connect-single-site
/bin/bash ci/affected-graph/run.sh
git diff --stat origin/main -- contracts charts rs/deny.toml   # empty
git log origin/main..HEAD --format=%B | grep -oE 'SMA-[0-9]+' | sort -u   # only SMA-1148
```

  Then run the full `moon ci` command of the root `CLAUDE.md`. On this development Mac, `ci/affected-graph/run.sh` needs the system bash 3.2.
- [ ] **Step 4: Commit.** `docs(repo): describe the usage store of the gateway (SMA-1148)`

---

## Coverage of delivery row 5

| Item of the design | Task |
|---|---|
| `[usage.store]` configuration, TLS warning, secret handling | 1 |
| Migrations, two replicas, Postgres 15, TLS guard | 2, 6 |
| Writer, retry and refusal, resent batch | 3 |
| Rollup, sorted groups, empty model name, names table | 3 |
| Losses per organization and hour | 4, 9 |
| Maintainer, new partition, retention | 5 |
| Store metric | 6 |
| Deny list entry | 7 |
| Boot and traffic without a database, drain | 8, 9 |
| Alerts | 10 |
| Runbook with erasure SQL, measurement | 11 |
