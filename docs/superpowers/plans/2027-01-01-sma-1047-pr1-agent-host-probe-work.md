<!-- moon-diagnosis:ok -->

# SMA-1047 PR 1: Agent Host Probe Work Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The agent host gives probe work to a gateway, stores the reported observations behind a fence, and shows the two observation fields in its answers.

**Architecture:** The gateway claims due rows of `agent_observation` with `ClaimAgentProbes` and reports results with `ReportAgentObservations`. The Postgres adapter owns the claim, the fence and the resets. The application service `AgentRoutes` owns the right, the limits and the metrics. No other component calls the two RPCs in this pull request.

**Tech Stack:** Rust (edition 2024, tonic, sea-orm on Postgres 16), protobuf with buf, generated code for Rust, Python and TypeScript, Moon, cargo-nextest.

**Spec:** `docs/superpowers/specs/2027-01-01-sma-1047-agent-health-probe-design.md`, sections 3, 4, 5, 9, 11 ("Pull request 1") and the agent host parts of section 12.

## Global Constraints

- Work on the branch `feature/sma-1047-agent-health-probe`, in its worktree. Provision the worktree first: `proto install`, `pnpm -C ts install`, `uv sync` in `py/`, `cargo fetch` in `rs/`.
- Before each command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Each commit compiles and passes `cargo clippy --locked --workspace --all-targets -- -D warnings` in `rs/`. Do not add a private function or constant that only a later task uses.
- Each commit message ends with the line `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Do not use `--no-verify`.
- Do not change `paigasus-gateway/src/application/agent_run.rs` or any other file of the gateway call path. The gateway domain does not get `credential_result` in this pull request.
- No new IAM action and no new role. `ReportAgentObservations` exists, and `agent_gateway` holds it at Root.
- The claim and the two reports write only `agent_observation`.
- No log line and no metric label holds a URL, a health path, an organization or an agent, except the agent id in a warning log.
- Values from the spec: a claim has at most 50 rows, a report has at most 100 entries, `health_period_secs = 60`, `claim_secs = 60`, the jitter is 10 %, the smallest setting value is 10.
- To prove a test, make the named mutation, run the test, see it fail, then undo the mutation by an edit. Do not use `git checkout --` to undo it: that also removes work that has no commit. A mutation must compile.

## Review Focus

| # | Failure mode | Test | Task |
|---|---|---|---|
| 1 | The check of `route_generation` is in the statement that waits for the lock. A late "refused" then applies to a new credential. | `a_refused_report_that_waits_for_a_new_credential_is_ignored` | 8 |
| 2 | A change of the health path does not increase `route_generation`. Without a new sequence value, a late result for the old path applies to the new path. | `a_late_result_for_the_old_health_path_changes_nothing` | 7 |
| 3 | The due time and the open claim hide each other in a test. One of the two conditions can then be absent, and the test still passes. | `an_open_claim_and_a_future_due_time_each_keep_a_row_out` | 6 |
| 4 | A report with an old `route_generation` makes an archived agent due again. | `a_report_for_an_archived_agent_changes_nothing` | 7 |
| 5 | One reset path is forgotten: an update with a credential and no new URL, a removal, or the sequence step. | `each_admin_write_resets_what_the_spec_names` | 4 |

## Docker and Postgres in the tests

Each test file with the suffix `_pg`, and `external_agents_grpc.rs`, `external_agents_http.rs` and `boot_pg.rs`, needs Docker. The helper `support::inbox::migrated_postgres()` starts one Postgres 16 container for the test run through `paigasus-test-docker`, and it gives each test its own migrated database. When Docker is not available and `PAIGASUS_REQUIRE_DOCKER=1` is not set, the tests return early and pass, and only `docker_preflight` fails. So read the result of `docker_preflight` before you trust a green run. The IAM test `agent_gateway_authz.rs` also needs Docker. The config tests, the unit tests, `docker_inventory` and `server_wide_sql` need no Docker.

Short form in this plan: **`T <file> [filter]`** means `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test <file> [filter]`. Use `--lib` in place of `--test <file>` for a unit test.

## Contract that PR 2 relies on

The final text for `contracts/proto/paigasus/agents/v1/agents.proto`. The field numbers are fixed here.

```proto
// The result of the last real call, for the credential. A probe never writes it.
enum AgentCredentialResult {
  // An answer of an older agent host. Read it as NOT_KNOWN.
  AGENT_CREDENTIAL_RESULT_UNSPECIFIED = 0;
  // No call gave a result since the registration or since the last change of the URL or of the
  // credential.
  AGENT_CREDENTIAL_RESULT_NOT_KNOWN = 1;
  // The agent accepted the call, with or without a credential.
  AGENT_CREDENTIAL_RESULT_ACCEPTED = 2;
  AGENT_CREDENTIAL_RESULT_REFUSED = 3;
}

// In ExternalAgentObservation, after last_success_time = 4:
  AgentCredentialResult credential_result = 5;
  // Not set before the first report of a call.
  google.protobuf.Timestamp credential_check_time = 6;

// In AgentRoute, after sealed_credential = 10:
  // A change of it does not change `route_generation`.
  AgentCredentialResult credential_result = 11;

// In service AgentRouteService, after ListAgentRoutes:
  // Claims agents that are due for a probe, over all organizations, also disabled agents. The
  // caller needs the IAM action `ReportAgentObservations` at the Root node. Error: `forbidden`.
  rpc ClaimAgentProbes(ClaimAgentProbesRequest) returns (ClaimAgentProbesResponse);
  // Stores what the gateway observed. It needs the same action. An entry that is late or not valid
  // is counted as ignored, and it is not an error. Errors: `forbidden` and `invalid-agent-field`
  // (the field `reports`: more than 100 entries).
  rpc ReportAgentObservations(ReportAgentObservationsRequest) returns (ReportAgentObservationsResponse);

enum AgentProbeKind {
  AGENT_PROBE_KIND_UNSPECIFIED = 0;
  AGENT_PROBE_KIND_HEALTH = 1;
}

// Why a health probe did not reach the agent.
enum AgentProbeFailure {
  AGENT_PROBE_FAILURE_UNSPECIFIED = 0;
  AGENT_PROBE_FAILURE_ADDRESS_REFUSED = 1;
  AGENT_PROBE_FAILURE_DNS = 2;
  AGENT_PROBE_FAILURE_CONNECT = 3;
  AGENT_PROBE_FAILURE_TLS = 4;
  AGENT_PROBE_FAILURE_TIMEOUT = 5;
  AGENT_PROBE_FAILURE_REDIRECT = 6;
  // `http_status` holds the status.
  AGENT_PROBE_FAILURE_HTTP_STATUS = 7;
}

message ClaimAgentProbesRequest {
  // The most probes that the caller can start now. The host uses at most 50. 0 claims nothing.
  uint32 max = 1;
  // The probe kinds that the caller can run. An empty list means HEALTH only. The host ignores a
  // value that it does not know.
  repeated AgentProbeKind kinds = 2;
}

// One probe to run. It holds no credential and no label.
message AgentProbe {
  string agent_prn = 1;
  string org_prn = 2;
  AgentProbeKind kind = 3;
  // The full endpoint of the protocol.
  string url = 4;
  // Empty when there is none.
  string health_path = 5;
  ExternalAgentProtocol protocol = 6;
  string protocol_version = 7;
  int64 route_generation = 8;
  // Only the agent host reads this text. Send it back with no change.
  string claim_id = 9;
}

message ClaimAgentProbesResponse {
  // The order has no meaning.
  repeated AgentProbe probes = 1;
  // The length of the claim in seconds. Count it from the moment when you sent the request.
  uint32 claim_secs = 2;
}

message AgentHealthObservation {
  string claim_id = 1;
  bool reachable = 2;
  // Ignored when `reachable` is true. Else a value other than UNSPECIFIED is necessary.
  AgentProbeFailure failure = 3;
  // 100 to 599 with HTTP_STATUS. Else ignored.
  uint32 http_status = 4;
}

message AgentCredentialObservation {
  // ACCEPTED or REFUSED.
  AgentCredentialResult result = 1;
}

message AgentObservationReport {
  string agent_prn = 1;
  // The generation of the probe or of the route that the gateway used.
  int64 route_generation = 2;
  oneof observation {
    AgentHealthObservation health = 3;
    AgentCredentialObservation credential = 4;
  }
}

message ReportAgentObservationsRequest {
  // At most 100. The host applies them in this order.
  repeated AgentObservationReport reports = 1;
}

message ReportAgentObservationsResponse {
  uint32 applied = 1;
  uint32 ignored = 2;
}
```

Decisions where the spec leaves the choice to the builder:

- **`claim_id`** is the decimal text of `health_claim_seq`. A text that is not an `i64` makes the entry ignored.
- **Entries that cannot be read** (a bad `agent_prn`, no `observation`, a bad `claim_id`, a bad failure or status, a result other than ACCEPTED or REFUSED) are ignored, one by one. They do not stop the other entries.
- **The stored codes** are `address-refused`, `dns-failed`, `connect-failed`, `tls-failed`, `timeout`, `redirect` and `http-<status>`.
- **A store error** in one entry ends the call with `UNAVAILABLE`. The entries before it stay applied.
- **A second report with the same claim id** applies again, until a new claim or a reset changes the sequence. The spec has no rule against it.
- **A claim can return fewer rows than it locked**, when a row has a protocol that this binary does not know. The gateway then sees a claim that is not full, and it waits for the next tick.
- **The ranges of the two settings** are 10 to 3600.
- **`agent_host_agent_probe_lag_seconds`** is a gauge with no label. It exists after the first claim that gets a row.

## File map

| File | Change | Task |
|---|---|---|
| `contracts/proto/paigasus/agents/v1/agents.proto` | The contract above | 1 |
| `rs/crates/libs/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`, `ts/packages/paigasus-proto/src/generated/**` | Generated, never by hand | 1 |
| `ts/packages/paigasus-sdk/src/agents.ts` | Export `AgentCredentialResult` | 1 |
| `rs/crates/services/paigasus-gateway/tests/support/agent_host.rs`, `src/adapters/agent_host/source.rs` (test module only) | Compile with the new contract | 1 |
| `rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/m0018_add_agent_probe_work.rs` (new), `mod.rs` | The migration | 2 |
| `rs/crates/libs/paigasus-egress-core/src/control.rs`, `paigasus-egress-proxy/README.md`, `paigasus-egress-proxy/egress-proxy.toml.example` | The name of the last migration | 2 |
| `paigasus-agent-host/README.md`, `docs/ops/RUNBOOK-agent-host.md` | Rollback, upgrade order, settings, RPCs, metrics | 2, 5, 9, 10 |
| `paigasus-agent-host/tests/{schema_pg,memory_pg,outbox_schema_pg}.rs` | The `down` counts, m0018 tests | 2 |
| `rs/crates/libs/paigasus-agent-host-core/src/{external_agent,ports}.rs` | Core types and port methods | 3, 5, 6, 7, 8 |
| `paigasus-agent-host/src/adapters/persistence/external_agents.rs` | Read, resets, claim, reports | 3, 4, 6, 7, 8 |
| `paigasus-agent-host/src/adapters/grpc/external_agent_service.rs` | Messages and the two handlers | 1, 3, 9 |
| `paigasus-agent-host/src/adapters/http/external_agents/dto.rs` | The two REST fields | 3 |
| `paigasus-agent-host/src/config.rs`, `agent-host.toml.example` | The two settings | 5 |
| `paigasus-agent-host/src/application/external_agents/probes.rs` (new), `mod.rs`, `src/application/auth.rs`, `src/main.rs` | The application service and the wiring | 9, 10 |
| `rs/crates/libs/paigasus-observability/src/names.rs` | The metric names | 10 |
| `paigasus-agent-host/tests/agent_probes_pg.rs` (new), `rs/.config/nextest.toml` | The claim and report tests | 6, 7, 8 |
| `paigasus-agent-host/tests/{external_agents_pg,external_agents_grpc,external_agents_http,agent_kind_pg,boot_pg}.rs` | Tests | 1, 3, 4, 6 to 10 |
| `rs/crates/services/paigasus-iam/tests/agent_gateway_authz.rs` | One more assertion | 11 |

In the tasks, a path that starts with `src/` or `tests/` is below `rs/crates/services/paigasus-agent-host/`.

**The chart needs no change.** The operator writes `[external_agents]` settings in `agentHost.configToml`, which is free TOML text. `agentHost.externalAgents` exists only to mount a Secret. The two new settings have defaults and hold no secret, so they need no value, no projection and no golden file.

**`CHANGELOG.md` of the agent host needs no change.** A maintainer writes it in the release commit.

---

### Task 1: The contract and the generated code

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto` (`ExternalAgentObservation` near 1279, `AgentRouteService` near 1497, `AgentRoute` near 1507)
- Modify: `ts/packages/paigasus-sdk/src/agents.ts:12-31`
- Modify: `src/adapters/grpc/external_agent_service.rs` (`agent_message`, `route_message`, `impl AgentRouteService`)
- Modify: `rs/crates/services/paigasus-gateway/tests/support/agent_host.rs`, `rs/crates/services/paigasus-gateway/src/adapters/agent_host/source.rs` (`row()` in the test module)
- Test: `tests/external_agents_grpc.rs:556` and `:631`

**Interfaces:**
- Produces: the messages of "Contract that PR 2 relies on", and the trait methods `claim_agent_probes` and `report_agent_observations` of `AgentRouteService`.

- [ ] **Step 1: Write the failing test.** In `a_route_has_no_field_for_the_instructions_the_model_or_the_framework`, add to the pattern:

```rust
        // SMA-1047: the last call result. It is no health state: the reachability is not here.
        credential_result: _,
```

- [ ] **Step 2: See it fail.** `T external_agents_grpc a_route_has_no_field`. Expected: a compile error, `AgentRoute` does not have a field named `credential_result`.
- [ ] **Step 3: Write the contract.** Use the text above. Put the new enums next to `AgentReachability`, and the new messages after `ListAgentRoutesResponse`. Run `buf format -w` in `contracts/`, then `moon run contracts:lint` and `moon run contracts:generate --force`. Do not run `buf generate` by hand: it deletes `google/rpc/error_details_pb.ts`.
- [ ] **Step 4: Make the workspace compile.**
  - In `agent_message`: `credential_result: 0, credential_check_time: None`. In `route_message`, in the literal at `tests/external_agents_grpc.rs:556`, in `route()` of the fake and in `row()` of `source.rs`: `credential_result: 0`. Task 3 replaces the two values of the agent host.
  - In the agent host handler and in the fake of the gateway, the two methods answer `Err(Status::unimplemented("not part of this release"))` and `Err(Status::unimplemented("not part of this test"))`. Task 9 replaces the first one. The fake keeps its answer until pull request 2.
  - The other literals of `pb::AgentRoute` in the gateway tests use `..route_to(...)`, so they need no change. The TypeScript double `fake-external-agents.ts` also needs no change: a new field of an init object is optional.
  - Add `AgentCredentialResult` to the export list in `agents.ts`, before `AgentEntryPath`.
- [ ] **Step 5: See it pass.** `T external_agents_grpc a_route_has_no_field`, then `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo nextest run --locked -p paigasus-gateway --lib agent_host`, and `moon run paigasus-proto-ts:typecheck paigasus-sdk-ts:typecheck paigasus-console-core-ts:typecheck paigasus-proto-py:test`.
- [ ] **Step 6: Check that the change breaks no reader.** In a worktree, `.git` is a file, so the Moon task `contracts:breaking` cannot read it. Run in `contracts/`: `buf breaking --against "$(git rev-parse --path-format=absolute --git-common-dir)#branch=main,subdir=contracts"`. Expected: no output, exit 0.
- [ ] **Step 7: Commit.** `feat(contracts): add the probe work and the observation report of external agents (SMA-1047)`. Commit the generated files too.

---

### Task 2: Migration m0018

**Files:**
- Create: `src/adapters/persistence/migration/m0018_add_agent_probe_work.rs`
- Modify: `src/adapters/persistence/migration/mod.rs:21,49`
- Modify: `rs/crates/libs/paigasus-egress-core/src/control.rs:25,357`
- Modify: `README.md:1017` (new block before it), `:1019-1030`, `:1064`, `:1103`, `:2427`; `rs/crates/services/paigasus-egress-proxy/README.md:11`; `rs/crates/services/paigasus-egress-proxy/egress-proxy.toml.example:6`; `docs/ops/RUNBOOK-agent-host.md:1217`, `:1237-1254`, `:1456`, `:1700-1705`
- Test: `tests/schema_pg.rs`, `tests/memory_pg.rs:399`, `tests/outbox_schema_pg.rs:151`

**Interfaces:**
- Produces: the columns `credential_result`, `credential_checked_at`, `health_due_at`, `health_claim_expires_at` and `health_claim_seq` of `agent_observation`; `REQUIRED_MIGRATION = "m0018_add_agent_probe_work"`.

- [ ] **Step 1: Write the failing tests** in `schema_pg.rs`:

```rust
/// SMA-1047 spec 5.1. An existing active agent is due at once. An archived one is never due.
#[tokio::test]
async fn m0018_makes_each_active_agent_due_and_no_archived_one() {
    // the Docker guard, as in the other tests
    Migrator::down(&db, Some(1)).await.expect("down of m0018");
    for (agent, name) in [(12, "ext"), (13, "old")] {
        db.execute_unprepared(&raw_external_sql(id(100), id(agent), name)).await.expect("an external agent");
        // plus its agent_external row and its agent_observation row, as raw SQL
    }
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", id(13))).await.expect("archive");
    Migrator::up(&db, None).await.expect("up to m0018");
    let row = |agent: u128, due: &str| format!(
        "SELECT credential_result = 'not_known' AND credential_checked_at IS NULL AND health_claim_expires_at IS NULL \
         AND health_claim_seq = 0 AND {due} AS v FROM agent_observation WHERE agent_id = '{}'", id(agent));
    assert!(support::scalar_bool(&db, &row(12, "health_due_at <= now()")).await);
    assert!(support::scalar_bool(&db, &row(13, "health_due_at = 'infinity'")).await);
    let err = db.execute_unprepared("UPDATE agent_observation SET credential_result = 'other'").await.expect_err("an unknown word");
    assert!(err.to_string().contains("agent_observation_credential_result_words"), "{err}");
    let index = "SELECT count(*) AS n FROM pg_indexes WHERE indexname = 'agent_observation_health_due'";
    assert_eq!(support::scalar_i64(&db, index).await, 1);
}
```

  `the_manual_rollback_of_m0018_in_the_readme_works` copies the form of `the_manual_rollback_of_m0017_in_the_readme_works`. It runs the block of `#### m0018: the probe work of the external agents`. Then it asserts: the m0018 row is gone (0), the five columns are gone (0), the `agent_external` row stays (1), and after `Migrator::up` the row is 1 and the columns are 5.

- [ ] **Step 2: See them fail.** `T schema_pg m0018`. Expected: the column `credential_result` does not exist, and "the m0018 section" panics.
- [ ] **Step 3: Write the migration.** The module text says what it adds, what `down` loses, and that the sidecar waits for it.

```rust
/// The statements of `up`, in order. `now()` is stable, so the defaults need no rewrite of a row.
const UP: [&str; 3] = [
    "ALTER TABLE agent_observation
        ADD COLUMN credential_result text NOT NULL DEFAULT 'not_known' CONSTRAINT agent_observation_credential_result_words CHECK (credential_result IN ('not_known', 'accepted', 'refused')),
        ADD COLUMN credential_checked_at timestamptz,
        ADD COLUMN health_due_at timestamptz NOT NULL DEFAULT now(),
        ADD COLUMN health_claim_expires_at timestamptz,
        ADD COLUMN health_claim_seq bigint NOT NULL DEFAULT 0",
    "UPDATE agent_observation o SET health_due_at = 'infinity' FROM agent a WHERE a.org_id = o.org_id AND a.id = o.agent_id AND a.kind = 'external' AND a.archived_at IS NOT NULL",
    "CREATE INDEX agent_observation_health_due ON agent_observation (health_due_at)",
];

const DOWN: &str = "ALTER TABLE agent_observation DROP COLUMN credential_result, DROP COLUMN credential_checked_at, \
    DROP COLUMN health_due_at, DROP COLUMN health_claim_expires_at, DROP COLUMN health_claim_seq";
```

  The drop of `health_due_at` also drops the index.

- [ ] **Step 4: Change each place that names the last migration.**
  - `mod.rs` (the module and the list) and the two places in `control.rs`.
  - Each `Migrator::down` count goes up by one, and its `expect` text names m0018 first. `schema_pg.rs`: line 168 (15 to 16), 323 (14 to 15), 361 (13 to 14), 443 (12 to 13), 524 (11 to 12), 609 (10 to 11), 775 (7 to 8), 793 (6 to 7), 1288, 1383 and 1403 (3 to 4), 1345 (13 to 14), 1524 (2 to 3), 1713 (1 to 2). `outbox_schema_pg.rs:151` (9 to 10). `memory_pg.rs:399` (16 to 17). The `Migrator::up(&db, Some(n))` counts do not change.
  - The `expect` texts at `schema_pg.rs:1404`, `:1509`, `:1529` and `:1656`.
  - The stand-in `m0018_unknown` becomes `m0019_unknown` (`schema_pg.rs:633-648`).
  - `the_manual_rollback_of_m0016_in_the_readme_works` and the m0017 test run the m0018 block first, because the README says so. Without this, the m0018 row stays, and a later `up` does not add the columns to the new `agent_observation` table.
- [ ] **Step 5: Write the README block** `#### m0018: the probe work of the external agents`, before `#### m0017`. It says: the five columns, that the block loses the credential results and the probe schedule and no admin value, and that the sidecar of the m0017 release starts after the block. The m0017, m0016 and m0015 sections now say: if m0018 is applied, run its block first.

```sql
BEGIN;
ALTER TABLE agent_observation DROP COLUMN credential_result, DROP COLUMN credential_checked_at, DROP COLUMN health_due_at, DROP COLUMN health_claim_expires_at, DROP COLUMN health_claim_seq;
DELETE FROM agent_host_migrations WHERE version = 'm0018_add_agent_probe_work';
COMMIT;
```

- [ ] **Step 6: Change the runbook.** Add `#### Upgrade order for migration m0018` after the m0017 section: deploy the host first, then the sidecar; replace ALL replicas before a gateway that probes, because an old replica does not reset the new columns. The sentences at 1217, 1237-1239, 1456 and 1700-1705 name m0018 as the last migration. The phrases "the three sections after it" (runbook near 1697, README near 2428) become "the four sections after it".
- [ ] **Step 7: See it pass.** `T schema_pg`, `T memory_pg`, `T outbox_schema_pg`, `T migration_isolation_pg`, `cargo nextest run --locked -p paigasus-agent-host --features test-model --lib migration`, and `cargo nextest run --locked -p paigasus-egress-core -p paigasus-egress-proxy`. Then search for `m0017` outside `paigasus-iam`, `CHANGELOG.md` and `docs/superpowers`. Each hit that is left must be about m0017 itself. **Mutation:** remove the `UPDATE` of `UP`. The first new test fails on the archived agent.
- [ ] **Step 8: Commit.** `feat(rs): add migration m0018 for the probe work of external agents (SMA-1047)`

---

### Task 3: The credential result in the answers

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/external_agent.rs:213-250`
- Modify: `src/adapters/persistence/external_agents.rs` (`external_select!`, `row_to_record`), `src/adapters/grpc/external_agent_service.rs`, `src/adapters/http/external_agents/dto.rs` (`agent_json`), `src/application/external_agents/mod.rs:376` (test literal)
- Test: `tests/external_agents_grpc.rs`, `tests/external_agents_http.rs`, the unit test `each_word_reads_back`

**Interfaces:**
- Produces:

```rust
/// What the agent did with the credential at the last real call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialResult { NotKnown, Accepted, Refused }   // "not_known", "accepted", "refused"
impl CredentialResult {
    pub const fn as_str(self) -> &'static str;
    pub fn parse(raw: &str) -> Option<Self>;
}
// Observation gets:
    pub credential_result: CredentialResult,
    pub credential_checked_at: Option<Timestamp>,
```

- [ ] **Step 1: Write the failing tests.**
  - `each_word_reads_back`: add the three values.
  - gRPC, `an_answer_holds_the_credential_result`: register one agent with `register_external`, then run `UPDATE agent_observation SET credential_result = 'refused', credential_checked_at = 'epoch'::timestamptz + interval '1000 seconds'`. `GetExternalAgent` gives `credential_result == Refused` and `credential_check_time.seconds == 1000`. `ListAgentRoutes` gives `credential_result == Refused` and `route_generation == 1`. A second agent with no update gives `NotKnown` and no time.
  - HTTP, in `the_routes_manage_an_agent`: a new agent has `observation.credential_result == "not_known"` and `observation.credential_checked_at == null`.
- [ ] **Step 2: See them fail.** `T external_agents_grpc an_answer_holds` gives 0 (`UNSPECIFIED`) where 3 is expected.
- [ ] **Step 3: Implement.** Add `o.credential_result` and `(EXTRACT(EPOCH FROM o.credential_checked_at) * 1000000)::bigint AS credential_checked_us` to `external_select!`. Read the word with `word(row, "credential_result", CredentialResult::parse)`. One function `credential_result_number(CredentialResult) -> i32` serves both messages. The literal at `external_agents_grpc.rs:556` expects `pb::AgentCredentialResult::NotKnown.into()`.
- [ ] **Step 4: See it pass.** `T external_agents_grpc`, `T external_agents_http`, `T external_agents_pg`, and `cargo nextest run --locked -p paigasus-agent-host-core`. **Mutation:** set `credential_result: 0` in `route_message`. The new gRPC test fails.
- [ ] **Step 5: Commit.** `feat(rs): show the credential result of an external agent (SMA-1047)`

---

### Task 4: The resets of an admin write

**Files:**
- Modify: `src/adapters/persistence/external_agents.rs` (`RESET_OBSERVATION_SQL` at 94, `change_credential`, `update` near 467, `archive`), `rs/crates/libs/paigasus-agent-host-core/src/ports.rs:311-325` (the method texts), `README.md:917`
- Test: `tests/external_agents_pg.rs`, `tests/external_agents_grpc.rs:1710`

**Interfaces:**
- Consumes: the columns of Task 2, `CredentialResult` of Task 3.

- [ ] **Step 1: Write the failing test** `each_admin_write_resets_what_the_spec_names` in `external_agents_pg.rs`. For each row of the table, register a new agent, put the seed in, make the write, and compare the whole state. Put `observation_state(db, agent) -> String`, which runs `STATE`, into `tests/support/external.rs`, because Task 7 and Task 8 use it too. It needs the same `#[allow(dead_code, reason = ...)]` as its neighbours.

```rust
/// The state after a probe and a refused call, with an open claim.
const SEED: &str = "UPDATE agent_observation SET reachability = 'reachable', reachability_reason = '', last_check_at = now(), last_success_at = now(), \
    credential_result = 'refused', credential_checked_at = now(), health_due_at = now() + interval '1 hour', \
    health_claim_expires_at = now() + interval '1 hour', health_claim_seq = 7";
/// (reachability, credential result, a check time is set, due now, due never, a claim is open, the sequence)
const STATE: &str = "SELECT reachability || ' ' || credential_result || ' ' || (credential_checked_at IS NOT NULL) || ' ' || (health_due_at <= now()) \
    || ' ' || (health_due_at = 'infinity') || ' ' || (health_claim_expires_at IS NOT NULL) || ' ' || health_claim_seq AS v FROM agent_observation WHERE agent_id = ";
```

| Write | Credential stored | Expected state |
|---|---|---|
| A new URL | no | `not_checked not_known false true false false 8` |
| A new URL with a new credential | yes | `not_checked not_known false true false false 8` |
| A new health path only | no | `not_checked refused true true false false 8` |
| `set_credential` | no | `reachable not_known false false false true 7` |
| `clear_credential` | yes | `reachable not_known false false false true 7` |
| `update` with the same URL and `CredentialChange::Set` | yes | `reachable not_known false false false true 7` |
| `update` with the same URL and `CredentialChange::Remove` | yes | `reachable not_known false false false true 7` |
| A new description, and `enabled = false` | no | `reachable refused true false false true 7` |
| `archive` | yes | `reachable refused true false true false 7` |

  Also extend the SQL of `a_reseal_changes_only_the_blob_and_its_generation` with `credential_result = 'refused', credential_checked_at = now()`. That test compares the full record, so it proves that a reseal keeps the result.

- [ ] **Step 2: See it fail.** `T external_agents_pg each_admin_write`. Expected: the first row keeps `refused` and the sequence 7.
- [ ] **Step 3: Implement.** Replace the one reset statement with two, and add the archive statement:

```rust
/// A new URL or a new health path is a new place. The step of the sequence ends an open claim, so a
/// late result for the old place does not apply. The health path is no route value, so
/// `route_generation` alone does not stop that result.
const RESET_PROBE_SQL: &str = "UPDATE agent_observation SET reachability = 'not_checked', reachability_reason = '', last_check_at = NULL, last_success_at = NULL, \
     health_due_at = now(), health_claim_expires_at = NULL, health_claim_seq = health_claim_seq + 1 WHERE org_id = $1 AND agent_id = $2";

/// A new URL, a new credential and a removed credential: the last call says nothing about them.
const RESET_CREDENTIAL_RESULT_SQL: &str = "UPDATE agent_observation SET credential_result = 'not_known', credential_checked_at = NULL WHERE org_id = $1 AND agent_id = $2";

/// An archived agent is never due.
const STOP_PROBES_SQL: &str = "UPDATE agent_observation SET health_due_at = 'infinity', health_claim_expires_at = NULL WHERE org_id = $1 AND agent_id = $2";
```

  - `update`: `RESET_PROBE_SQL` when the URL or the health path changes. `RESET_CREDENTIAL_RESULT_SQL` when the URL changes or `new_blob.is_some()`.
  - `change_credential`: `RESET_CREDENTIAL_RESULT_SQL`. Do not put it into `write_credential`, because the reseal and the archive call that function.
  - `archive`: `STOP_PROBES_SQL`.
  - Each reset runs after the write of `agent_external` and before `read_locked`. So the order of the locks stays `agent`, `agent_external`, `agent_observation`, and the returned record is current.
  - In `ports.rs`, the text "The observation stays" of the two credential methods becomes "The credential result goes back to not known. The reachability stays."
- [ ] **Step 4: See it pass.** `T external_agents_pg`, `T external_agents_grpc`. **Mutations,** one at a time, each one fails the new test: remove the sequence step; remove `new_blob.is_some()`; remove the reset in `change_credential`; remove `STOP_PROBES_SQL`. Then move the credential reset into `write_credential`: the reseal test fails.
- [ ] **Step 5: Commit.** `feat(rs): reset the observation of an external agent on an admin change (SMA-1047)`

---

### Task 5: The two settings

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/external_agent.rs`, `src/config.rs:184-205` and `:2018-2030`, `agent-host.toml.example:73-77`, `README.md:41`
- Test: `src/config.rs` (`each_range_is_enforced_at_both_ends`, and a new test)

**Interfaces:**
- Produces:

```rust
/// The times of a probe kind. The config permits only 10 s and more. A test can use each value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeTiming {
    /// The time from a claim to the next due time, before the jitter.
    pub period: Duration,
    /// The length of a claim.
    pub claim: Duration,
}
impl ExternalAgentsConfig { pub fn probe_timing(&self) -> ProbeTiming; }
// ExternalAgentsConfig gets: pub health_period_secs: u64 (60), pub claim_secs: u64 (60)
```

- [ ] **Step 1: Write the failing tests.** Add two rows to the range table: the keys `external_agents.health_period_secs` and `external_agents.claim_secs`, min 10, max 3600, the error `ConfigError::ValueOutOfRange`. New test `the_probe_times_of_the_external_agents`: the defaults give `ProbeTiming { period: 60 s, claim: 60 s }`, and `AGENT_HOST_EXTERNAL_AGENTS__HEALTH_PERIOD_SECS=30` with `AGENT_HOST_EXTERNAL_AGENTS__CLAIM_SECS=20` gives 30 s and 20 s.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-agent-host --features test-model --lib config`. Expected: a compile error, no field `health_period_secs`.
- [ ] **Step 3: Implement.** Put the two values into the list of range checks at `config.rs:2018`. Write the two lines in the example file and the two rows in the settings table of the README.
- [ ] **Step 4: See it pass.** The same command. **Mutation:** swap the two values in `probe_timing`. The new test fails.
- [ ] **Step 5: Commit.** `feat(rs): add the probe times to the agent host config (SMA-1047)`

---

### Task 6: The claim

**Files:**
- Modify: `external_agent.rs` and `ports.rs` of the core crate, `src/adapters/persistence/external_agents.rs`, `tests/external_agents_grpc.rs:800` (`SpyRegistry` passes the new method on), `tests/agent_kind_pg.rs`
- Create: `tests/agent_probes_pg.rs`
- Modify: `rs/.config/nextest.toml` (the filter at 286 and its comment; a new block before it)

**Interfaces:**
- Consumes: `ProbeTiming`.
- Produces:

```rust
pub struct ClaimedProbe {
    pub agent: AgentId, pub url: String, pub health_path: Option<String>,
    pub protocol: ExternalAgentProtocol, pub protocol_version: String,
    pub route_generation: u64,
    /// The claim. A report must name it.
    pub claim_seq: i64,
}
pub struct ProbeClaim {
    pub probes: Vec<ClaimedProbe>,
    /// The age of the oldest due time of the locked rows. `None` when no row was due.
    pub oldest_due_age: Option<Duration>,
}
// ExternalAgentRegistry:
async fn claim_health_probes(&self, max: u32, timing: ProbeTiming) -> Result<ProbeClaim, RegistryError>;
```

- [ ] **Step 1: Write the failing tests** in `agent_probes_pg.rs`. Helpers: `timing(period, claim)` in seconds, `due_us(db, agent)` (`health_due_at` in epoch microseconds), and:

```rust
/// Wait until `n` sessions of this database wait for a lock. It panics after 5 s.
async fn wait_for_lock_waits(db: &DatabaseConnection, n: i64);
// "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()"
```

  The filter on `current_database()` is necessary: `server_wide_sql` fails without it.

  - `a_claim_returns_the_values_of_the_agent`: the URL, the health path, the protocol, `route_generation = 1`, `claim_seq = 1`, for two agents of two organizations. `max = 1` returns one row, the one with the older `health_due_at`.
  - `a_disabled_agent_is_claimed_and_an_archived_one_is_not`. Put `health_due_at = now()` on the archived row with SQL before the claim. An old replica that archives an agent leaves such a row.
  - `the_next_due_time_counts_from_the_claim` **(AC 1 and 2, agent host half)**: 20 agents, period 60 s. Read `clock_timestamp()` in microseconds before (`t0`) and after (`t1`) the claim. For each agent: `due >= t0 + 54_000_000` and `due <= t1 + 66_000_000`. The 20 values are not all equal.
  - `an_open_claim_and_a_future_due_time_each_keep_a_row_out`:

```rust
    let first = claim().await;                                     // claim_seq 1
    set("health_due_at = now() - interval '1 second'").await;      // due, and the claim is open
    assert!(claim().await.is_empty());
    set("health_claim_expires_at = now() - interval '1 second', health_due_at = now() + interval '1 hour'").await;
    assert!(claim().await.is_empty());                             // the claim ended, and the row is not due
    set("health_due_at = now() - interval '1 second'").await;
    assert_eq!(claim().await[0].claim_seq, 2);
```

  - `a_second_claim_does_not_wait_for_an_open_claim` **(AC 8)**, the exact steps:
    1. Register three agents.
    2. The holder opens a transaction and runs `LOCK TABLE agent_external IN ACCESS EXCLUSIVE MODE`.
    3. Spawn claim A with `max = 10`. It locks and updates the three rows, and then it waits for the read of `agent_external`. Its transaction stays open.
    4. `wait_for_lock_waits(&db, 1)`.
    5. Run claim B with `max = 10` in `tokio::time::timeout(5 s)`. It returns no row, with no wait.
    6. The holder commits. Claim A returns three rows.
    7. Claim C returns no row.
  - `a_claim_during_a_change_of_the_health_path_gets_the_new_path`, the exact steps:
    1. Register an agent with the health path `/old`.
    2. The holder opens a transaction and runs `LOCK TABLE agent_change IN SHARE MODE`.
    3. Spawn `update` with the health path `/new`. It makes its writes and then waits at the insert into `agent_change`.
    4. `wait_for_lock_waits(&db, 1)`.
    5. A claim in `timeout(5 s)` returns no row.
    6. The holder commits, and the update is `Ok`.
    7. A claim returns `/new` with `claim_seq = 2` (one step for the reset, one for the claim).
  - In `agent_kind_pg.rs`, `the_claim_of_probes_does_not_take_a_hosted_agent` with `hosted_with_side_rows()`. Run `LOCK_DUE_SQL` and `READ_CLAIMED_SQL` alone, because each filter hides the other. Each one returns only the external agent.
- [ ] **Step 2: See them fail.** `T agent_probes_pg`. Expected: a compile error, no method `claim_health_probes`.
- [ ] **Step 3: Implement** one transaction with three statements. The two `SELECT` statements are `pub` for the kind test.

```rust
/// `$1` = limit. It locks only `agent_observation`, and it never waits. The filter on `archived_at`
/// is for a row that an older replica archived: that replica does not stop the probes.
pub const LOCK_DUE_SQL: &str = "SELECT o.org_id, o.agent_id, EXTRACT(EPOCH FROM (now() - o.health_due_at))::float8 AS due_age \
     FROM agent_observation o JOIN agent a ON a.org_id = o.org_id AND a.id = o.agent_id \
     WHERE a.kind = 'external' AND a.archived_at IS NULL AND o.health_due_at <= now() \
     AND (o.health_claim_expires_at IS NULL OR o.health_claim_expires_at <= now()) \
     ORDER BY o.health_due_at, o.agent_id LIMIT $1 FOR UPDATE OF o SKIP LOCKED";

/// `$1` = orgs, `$2` = agents, `$3` = claim in seconds, `$4` = period in seconds. `random()` runs
/// for each row. The claim sets the next due time, so a slow probe does not make the period longer.
const CLAIM_SQL: &str = "UPDATE agent_observation o SET health_claim_expires_at = clock_timestamp() + make_interval(secs => $3), \
     health_claim_seq = o.health_claim_seq + 1, health_due_at = now() + make_interval(secs => $4 * (0.9 + 0.2 * random())) \
     FROM unnest($1::uuid[], $2::uuid[]) AS k(org_id, agent_id) WHERE o.org_id = k.org_id AND o.agent_id = k.agent_id";

/// `$1` = orgs, `$2` = agents. A new statement on purpose: it sees each admin write that committed
/// before the lock. An admin write that commits later waits for the lock and then ends this claim.
pub const READ_CLAIMED_SQL: &str = "SELECT a.org_id, a.id, o.health_claim_seq, x.url, x.health_path, x.protocol, x.protocol_version, x.route_generation \
     FROM unnest($1::uuid[], $2::uuid[]) AS k(org_id, agent_id) \
     JOIN agent_observation o ON o.org_id = k.org_id AND o.agent_id = k.agent_id \
     JOIN agent_external x ON x.org_id = k.org_id AND x.agent_id = k.agent_id \
     JOIN agent a ON a.org_id = k.org_id AND a.id = k.agent_id WHERE a.kind = 'external' AND a.archived_at IS NULL";
```

  - Bind `$3` and `$4` as `f64` (`as_secs_f64`).
  - When step 1 returns no row, return at once. Claim B of the AC 8 test needs this.
  - `RowError::UnknownWord` leaves the row out, with a warning that holds the agent id. It does not stop the claim, as in `routes`.
- [ ] **Step 4: Register the test file** in `nextest.toml`. Add `binary(agent_probes_pg)` to the filter at line 286. Before that block, add a block for this binary with `retries = 0` and a comment: the file has race tests, and a retry would hide a failure.
- [ ] **Step 5: See it pass.** `T agent_probes_pg`, `T agent_kind_pg`, `T docker_inventory`, `T server_wide_sql`. **Mutations:**
  - AC 8: remove `SKIP LOCKED`. Claim B runs into its time limit.
  - AC 8: remove the condition on `health_claim_expires_at`, and then, alone, the condition on `health_due_at`. `an_open_claim_...` fails each time.
  - AC 1 and 2: remove the assignment of `health_due_at` in `CLAIM_SQL`. The due time test fails.
  - Replace `random()` with the constant `0.5`. The "not all equal" assertion fails.
  - Add `AND x.enabled` to `READ_CLAIMED_SQL`. The disabled agent test fails.
- [ ] **Step 6: Commit.** `feat(rs): claim due health probes of external agents (SMA-1047)`

---

### Task 7: The health report

**Files:**
- Modify: the core crate (`external_agent.rs`, `ports.rs`), `src/adapters/persistence/external_agents.rs`, `SpyRegistry`, `tests/agent_kind_pg.rs`
- Test: `tests/agent_probes_pg.rs`, unit tests in `external_agent.rs`

**Interfaces:**
- Consumes: `claim_health_probes`.
- Produces:

```rust
/// Why a probe did not reach the agent. The list is closed, so no caller can store free text.
pub enum ProbeFailure { AddressRefused, Dns, Connect, Tls, Timeout, Redirect, HttpStatus(u16) }
impl ProbeFailure {
    /// `None` outside 100 to 599.
    pub fn http(status: u32) -> Option<Self>;
    /// The stored code.
    pub fn code(self) -> String;
}
pub enum HealthResult { Reachable, NotReachable(ProbeFailure) }
pub struct HealthReport { pub agent: AgentId, pub route_generation: i64, pub claim_seq: i64, pub result: HealthResult }
// ExternalAgentRegistry. `false` means that the fence refused the report.
async fn report_health(&self, report: &HealthReport) -> Result<bool, RegistryError>;
```

- [ ] **Step 1: Write the failing tests.**
  - Unit, `each_failure_has_its_code`: the seven codes of the contract section, with `http(503)` as `http-503`. `http` gives `None` for 0, 99, 600 and 65636, and `Some` for 100 and 599. The value 65636 finds a cast that cuts the number.
  - `a_health_result_is_stored`: `Reachable` gives `reachable`, an empty reason, both times set, and no open claim. After a second claim, `NotReachable(Timeout)` gives `not_reachable`, `timeout`, a newer `last_check_at` and the old `last_success_at`. Before the two reports, set `credential_result = 'refused'`. It stays **(AC 3, agent host half)**. `due_us` is equal before and after each report **(AC 1 and 2)**.
  - `a_report_with_an_old_claim_or_generation_changes_nothing`. The answer of `observation_state` is the same before and after, and the answer is `false`, for: the claim seq 0, the claim seq 2, and an agent of a different organization with the same id.
  - `an_ended_claim_applies_until_a_second_claim`: set the end of the claim to the past. The report answers `true`. Make a second claim. The report with the first sequence answers `false`.
  - `a_report_after_a_route_change_makes_the_agent_due`: claim (sequence 1, generation 1), disable the agent, report with generation 1. The answer is `false`, the reachability is `not_checked`, and the next claim returns the agent at once, with the sequence 2 and the generation 2.
  - `a_report_for_an_archived_agent_changes_nothing`: claim, archive, report with the right generation and then with the generation 99. Both answers are `false`, and `health_due_at = 'infinity'` stays.
  - `a_late_result_for_the_old_health_path_changes_nothing`, the exact steps:
    1. Register with `/old`, and claim (sequence 1).
    2. The holder runs `LOCK TABLE agent_change IN SHARE MODE` in a transaction.
    3. Spawn `update` to `/new`. `wait_for_lock_waits(&db, 1)`.
    4. Spawn the report `Reachable` with the sequence 1 and the generation 1. `wait_for_lock_waits(&db, 2)`: the report waits for the observation row.
    5. The holder commits. The update is `Ok`, and the report is `Ok(false)`.
    6. The reachability is `not_checked`. A claim returns `/new` with the sequence 3.
  - `a_health_report_that_waits_for_a_new_credential_is_not_stored`: the same steps, with `set_credential` as the admin write. The report has the right sequence and the old generation 1. The answer is `false`, the reachability is `not_checked`, and the agent is due at once.
  - `a_report_changes_no_value_of_the_registry` **(AC 4 and 13, agent host half)**. Read before and after a claim and a report: `to_jsonb` of the `agent` row and of the `agent_external` row, and the number of `agent_change` rows. They are equal. Task 8 adds the credential report to this test.
  - `agent_kind_pg.rs`, `a_report_does_not_change_a_hosted_agent`: run `APPLY_HEALTH_SQL` and `REQUEUE_SQL` alone on the hosted row and on the external row. The number of changed rows is 0 and 1.
- [ ] **Step 2: See them fail.** `T agent_probes_pg`: no method `report_health`.
- [ ] **Step 3: Implement.** One transaction: lock, apply, and only when the apply changed no row, requeue. Commit in each case. When the lock finds no row, the answer is `false`.

```rust
/// `$1` = org, `$2` = agent. The lock of a report. The checks are in the next statement, because a
/// statement that waits here reads the other tables as they were before the wait.
const LOCK_OBSERVATION_SQL: &str = "SELECT 1 AS locked FROM agent_observation WHERE org_id = $1 AND agent_id = $2 FOR UPDATE";

/// The side tables of a report, for an external agent that is not archived.
macro_rules! of_active_external {
    () => {
        " FROM agent_external x JOIN agent a ON a.org_id = x.org_id AND a.id = x.agent_id \
         WHERE o.org_id = $1 AND o.agent_id = $2 AND x.org_id = o.org_id AND x.agent_id = o.agent_id AND a.kind = 'external' AND a.archived_at IS NULL "
    };
}

/// `$3` = generation, `$4` = claim, `$5` = reachability, `$6` = reason.
pub const APPLY_HEALTH_SQL: &str = concat!(
    "UPDATE agent_observation o SET reachability = $5::text, reachability_reason = $6, last_check_at = now(), \
     last_success_at = CASE WHEN $5::text = 'reachable' THEN now() ELSE o.last_success_at END, health_claim_expires_at = NULL",
    of_active_external!(),
    "AND x.route_generation = $3 AND o.health_claim_seq = $4"
);

/// `$3` = generation, `$4` = claim. The claim is right and the route changed: probe again at once.
pub const REQUEUE_SQL: &str = concat!(
    "UPDATE agent_observation o SET health_claim_expires_at = NULL, health_due_at = now()",
    of_active_external!(),
    "AND x.route_generation <> $3 AND o.health_claim_seq = $4"
);
```

- [ ] **Step 4: See it pass.** `T agent_probes_pg`, `T agent_kind_pg`, the core unit tests. **Mutations:**
  - AC 4 and 13: run `BUMP_VERSION_SQL` in the transaction of the report. `a_report_changes_no_value_of_the_registry` fails.
  - AC 3: add `credential_result = 'not_known'` to `APPLY_HEALTH_SQL`. `a_health_result_is_stored` fails.
  - AC 1 and 2: add `health_due_at = now() + interval '60 seconds'` to `APPLY_HEALTH_SQL`. The same test fails.
  - Remove the call of `LOCK_OBSERVATION_SQL`. `a_health_report_that_waits_for_a_new_credential_...` fails, because the update then reads the generation from before the wait.
  - Remove the sequence step in `RESET_PROBE_SQL`. The health path race test fails.
  - Remove the `REQUEUE_SQL` call. The route change test fails.
  - Remove `a.archived_at IS NULL`. The archived agent test fails.
- [ ] **Step 5: Commit.** `feat(rs): store the health report of an external agent behind a fence (SMA-1047)`

---

### Task 8: The credential report

**Files:**
- Modify: the core crate (`external_agent.rs`, `ports.rs`), `src/adapters/persistence/external_agents.rs`, `SpyRegistry`, `tests/agent_kind_pg.rs`
- Test: `tests/agent_probes_pg.rs`

**Interfaces:**
- Consumes: `LOCK_OBSERVATION_SQL`, `of_active_external!`.
- Produces:

```rust
pub struct CredentialReport { pub agent: AgentId, pub route_generation: i64, pub accepted: bool }
async fn report_credential(&self, report: &CredentialReport) -> Result<bool, RegistryError>;
```

  `accepted` is a `bool`, so no caller can report "not known".

- [ ] **Step 1: Write the failing tests.**
  - `a_credential_result_is_stored_and_changes_only_itself` **(AC 3)**: the seed has `reachability = 'reachable'` and an open claim. A refused report gives `refused` and a time. The reachability, its times, the due time, the claim and the sequence stay. An accepted report then gives `accepted`.
  - `a_credential_report_with_an_old_generation_changes_nothing`: the generations 0 and 2 (stored: 1), and an archived agent. The answer is `false`.
  - `a_refused_report_that_waits_for_a_new_credential_is_ignored`, the exact steps:
    1. Register an agent with a credential. Its `route_generation` is 1.
    2. The holder runs `LOCK TABLE agent_change IN SHARE MODE` in a transaction.
    3. Spawn `set_credential` with the version 1. It makes its writes and waits at the insert into `agent_change`. `wait_for_lock_waits(&db, 1)`.
    4. Spawn `report_credential` with the generation 1 and `accepted: false`. `wait_for_lock_waits(&db, 2)`.
    5. The holder commits. The set is `Ok` with the generation 2. The report is `Ok(false)`.
    6. `credential_result` is `not_known`, and `credential_checked_at` is null.
  - Add a credential report to `a_report_changes_no_value_of_the_registry` **(AC 4 and 13)**, and `APPLY_CREDENTIAL_SQL` to the kind test.
- [ ] **Step 2: See them fail.** `T agent_probes_pg credential`: no method `report_credential`.
- [ ] **Step 3: Implement.** Lock with `LOCK_OBSERVATION_SQL`, then:

```rust
/// `$3` = generation, `$4` = result. This report has no claim, so the generation is its only fence.
pub const APPLY_CREDENTIAL_SQL: &str = concat!(
    "UPDATE agent_observation o SET credential_result = $4, credential_checked_at = now()",
    of_active_external!(),
    "AND x.route_generation = $3"
);
```

- [ ] **Step 4: See it pass.** `T agent_probes_pg`, `T agent_kind_pg`. **Mutations:** remove the call of `LOCK_OBSERVATION_SQL` (the race test stores `refused`); remove the condition on `route_generation` (the race test and the old generation test fail); add `reachability = 'not_reachable'` to the update (AC 3 fails).
- [ ] **Step 5: Commit.** `feat(rs): store the credential result of a real call (SMA-1047)`

---

### Task 9: The two RPCs

**Files:**
- Create: `src/application/external_agents/probes.rs`
- Modify: `src/application/external_agents/mod.rs` (`AgentRoutes`), `src/application/auth.rs:49`, `src/adapters/grpc/external_agent_service.rs`, `src/main.rs:1053`, `README.md:935-947`
- Test: `tests/external_agents_grpc.rs` (`serve_registry` at 85, and new tests)

**Interfaces:**
- Consumes: the three port methods, `ExternalAgentsConfig::probe_timing`, `authorize_root`.
- Produces:

```rust
// auth.rs
pub(crate) const REPORT_AGENT_OBSERVATIONS_ACTION: &str = "ReportAgentObservations";
// mod.rs
impl AgentRoutes { pub fn new(registry: Arc<dyn ExternalAgentRegistry>, iam: Arc<dyn Iam>, timing: ProbeTiming) -> Self; }
// probes.rs
pub const MAX_CLAIM: u32 = 50;
pub const MAX_REPORTS: usize = 100;
/// One entry of a report. `None` is an entry that the transport cannot read.
pub enum ObservationReport { Health(Option<HealthReport>), Credential(Option<CredentialReport>), Unknown }
pub struct ReportCounts { pub applied: u32, pub ignored: u32 }
impl AgentRoutes {
    /// `health` is false when the caller names only other probe kinds. Then nothing is claimed.
    pub async fn claim_probes(&self, caller: &Caller, max: u32, health: bool) -> Result<Vec<ClaimedProbe>, AdminError>;
    /// The length of a claim in full seconds.
    pub fn claim_secs(&self) -> u32;
    pub async fn report_observations(&self, caller: &Caller, reports: Vec<ObservationReport>) -> Result<ReportCounts, AdminError>;
}
```

- [ ] **Step 1: Write the failing tests** in `external_agents_grpc.rs`. `const GATEWAY: &[&str] = &["ReadAgentRoutes", "ReportAgentObservations"];`. The gateway caller is `StubIam::api_key(u(0x20)).granting_at_root(GATEWAY).with_key_scope(&org_prn(org()))`. `serve_registry` passes `ProbeTiming { period: 60 s, claim: 60 s }`.
  - `the_probe_calls_ask_only_at_root` **(AC 5)**: two agents in two organizations. A claim returns both, and a report applies. Each self-query is `("ReportAgentObservations", ROOT_PRN)`.
  - `the_probe_calls_need_their_own_right` **(AC 5)**: `key(MANAGE)`, `key(&["ReportAgentObservations"])` (a grant on an organization only) and a Root grant of only `ReadAgentRoutes`. Each of the two calls gives `PermissionDenied` with `forbidden`, and `health_claim_seq` stays 0.
  - `a_gateway_key_cannot_change_an_agent` **(AC 5)**: the gateway caller gets `PermissionDenied` for `UpdateExternalAgent` and `SetExternalAgentEnabled`, and the record is equal before and after.
  - `a_marked_probe_call_is_refused_before_iam`: as `a_marked_reseal_call_is_refused_before_iam`.
  - `a_claim_holds_the_probe`: each field of `AgentProbe`, with `kind == Health`, `claim_id == "1"`, an empty `health_path` for an agent with none, and `claim_secs == 60`.
  - `a_claim_has_at_most_50_rows`: 51 agents (use `register_external`, its limit is 500). `max = 0` gives 0 rows, `max = 1000` gives 50, and the next claim gives 1.
  - `a_claim_returns_only_the_kinds_that_the_caller_names`: `[99]` and `[UNSPECIFIED]` give no row, and the next claim with `[]` still gives the agent. Set the due time and the end of the claim to the past with SQL. `[HEALTH, 99]` then gives the agent too.
  - `a_report_applies_its_entries_in_order_and_ignores_a_bad_one`. First claim the agent. Then one call with: accepted, refused (both with the right generation), a bad `agent_prn`, no `observation`, `claim_id = "x"`, `reachable = false` with the failures 0 and 99, `HTTP_STATUS` with 99 and with 600, a credential `result` of 0 and of `NOT_KNOWN`, and last a health entry with `HTTP_STATUS` and 503. The answer is `applied = 3, ignored = 9`. The stored values are `refused` and `http-503`.
  - `a_report_has_at_most_100_entries`: 101 entries give `InvalidArgument` with the field `reports`, and nothing is stored. 100 credential entries with the right generation give `applied = 100`.
- [ ] **Step 2: See them fail.** `T external_agents_grpc probe`. Expected: `Unimplemented`.
- [ ] **Step 3: Implement.**
  - Each of the two application methods calls `authorize_root` first. The size check and the claim come after it.
  - `report_observations` returns `AdminError::InvalidField("reports")` above 100 entries. It calls the port one time for each entry that is readable, in order, and it returns at the first store error.
  - The handler maps the messages. `AgentId::parse` reads the PRN. `claim_id.parse::<i64>()` reads the claim. A match on `pb::AgentProbeFailure::try_from` makes the failure, and only `HTTP_STATUS` reads `http_status`, through `ProbeFailure::http`.
  - Do not add the two methods to `AGENT_EGRESS_ALLOWED_METHODS`.
  - `main.rs` passes `config.external_agents.probe_timing()`.
  - The text of `AgentRoutes` says why the two calls do not use the key scope: no API key has the Root scope, so the grant at Root is the control.
  - In the README, "Routes for the gateway" gets a paragraph for the two calls: the right, the limits, the fence, and that they have no REST route. It also says that nothing calls them before a gateway that probes, so each status stays `not_checked`.
- [ ] **Step 4: See it pass.** `T external_agents_grpc`, `T boot_pg`. **Mutations:**
  - AC 5: replace `authorize_root` in `claim_probes` with `self_query` on an organization. The Root test fails. Remove the check in `report_observations`. The right test fails.
  - Remove `.min(MAX_CLAIM)`. The 50 rows test fails.
  - Ignore `kinds`. The kinds test fails.
  - Apply the entries in reverse. The order test fails.
- [ ] **Step 5: Commit.** `feat(rs): serve the probe work and the observation reports (SMA-1047)`

---

### Task 10: The metrics

**Files:**
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (near 273, `ALL` near 1122, the tests near 1336), `src/application/external_agents/probes.rs`, `src/main.rs:249-256` and near 1302, `docs/ops/RUNBOOK-agent-host.md` section 2.15
- Test: `names.rs`, `tests/external_agents_grpc.rs`, `tests/boot_pg.rs:233`

**Interfaces:**
- Consumes: `ProbeClaim::oldest_due_age`, `ObservationReport`.
- Produces: `AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL = "agent_host_agent_observation_reports_total"`, `AGENT_HOST_AGENT_PROBE_LAG_SECONDS = "agent_host_agent_probe_lag_seconds"`, and `pub fn prime_agent_observation_metrics()` in `probes.rs`.

- [ ] **Step 1: Write the failing tests.**
  - `names.rs`: the two names are in `ALL`.
  - gRPC, `the_reports_and_the_lag_have_metrics`, with a local `DebuggingRecorder` as in `a_route_with_a_credential_needs_the_flag`. Set one due time to `now() - interval '90 seconds'` and a second one to `now() - interval '5 seconds'`. After the claim, the gauge is at least 90.0 and below 120.0. A claim that returns no row does not set the gauge again. One report call with an applied health entry, an ignored health entry, a health entry that cannot be read, an applied credential entry and an entry with no `observation` gives: `health`/`applied` 1, `health`/`ignored` 2, `credential`/`applied` 1. The entry with no `observation` has no kind, so no series counts it. The answer counts it as ignored.
  - `boot_pg.rs`, in `a_booted_host_renders_the_primed_alert_counters_at_zero`: each of the four series is 0. Use `sample_value`, which reads the number. A search for the name also finds the `# TYPE` line and proves nothing.
- [ ] **Step 2: See them fail.** `T external_agents_grpc the_reports_and_the_lag`: a compile error, the names do not exist.
- [ ] **Step 3: Implement.** The labels are `kind` (`health`, `credential`) and `result` (`applied`, `ignored`). Count each entry after its transaction. Describe both families in `describe_agent_host_metrics`, and call the prime function next to the others. In the runbook, the section title becomes "2.15 The external agents". Add the two rows, and say: a lag above one period for some minutes means that the gateways fall behind, so use a larger `max_parallel` or one more gateway replica. Say also that each replica reports the lag of its own last claim, so a dashboard uses `max()`, and that the value stays when no gateway claims.
- [ ] **Step 4: See it pass.** The same tests, then `cargo nextest run --locked -p paigasus-observability`. **Mutations:** remove the prime call (the boot test fails); use the youngest due time for the gauge (the lag test fails).
- [ ] **Step 5: Commit.** `feat(rs): count the observation reports and show the probe lag (SMA-1047)`

---

### Task 11: The IAM decision for the gateway role

**Files:**
- Test: `rs/crates/services/paigasus-iam/tests/agent_gateway_authz.rs` (`a_key_of_one_org_with_agent_gateway_at_root_reads_the_routes_of_a_second_org`)

The test exists. It proves that `ReportAgentObservations` at Root is refused without the role and permitted with it, and that the role gives no `ManageExternalAgents` on a second organization. The part that is missing is the organization of the key itself and the Root node.

- [ ] **Step 1: Add the assertions** after the line for `ManageExternalAgents` on `second`:

```rust
    // SMA-1047, criterion 5: a gateway key cannot update or disable an agent of any organization.
    assert!(!allowed(&ch, &key, &sa_prn, "ManageExternalAgents", &scope).await, "the org of the key");
    assert!(!allowed(&ch, &key, &sa_prn, "ManageExternalAgents", &root).await, "the Root node");
```

- [ ] **Step 2: Run it.** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test agent_gateway_authz`. It passes at once, because the role is already right. So the mutation is the only proof: add `ManageExternalAgents` to the actions of `agent_gateway` in `paigasus-iam-core/src/authz/roles.rs` (near 352), see the test fail, and undo the change.
- [ ] **Step 3: Commit.** `test(rs): pin that the gateway role cannot change an external agent (SMA-1047)`

---

### Task 12: The gate run before the push

- [ ] **Step 1: The focused commands** in `rs/`: `cargo fmt --check`; `cargo clippy --locked --workspace --all-targets -- -D warnings`; `cargo nextest run --locked -p paigasus-agent-host --features test-model`; `cargo nextest run --locked -p paigasus-gateway -p paigasus-egress-core -p paigasus-egress-proxy -p paigasus-observability -p paigasus-agent-host-core -p paigasus-iam`. Check that `docker_preflight` ran and passed.
- [ ] **Step 2: The codegen drift.** `moon run contracts:generate --force`, then `git status --short`. Expected: no change below the three `generated` directories. Run the `buf breaking` command of Task 1, step 6, again.
- [ ] **Step 3: The TypeScript format.** `moon run ts:fmt`.
- [ ] **Step 4: The full graph.** Run `git fetch origin main`. Then run the command between the ci-targets markers of the root `CLAUDE.md`. In a worktree, `:breaking` fails because `.git` is a file. Use the result of step 2 for it, and write that in the pull request.
- [ ] **Step 5: The gates that need a different bash on the development Mac.** No single bash runs each gate. Run them directly and read these results in place of the `moon ci` result:
  - `/bin/bash ci/affected-graph/run.sh` (bash 3.2)
  - `/opt/homebrew/bin/bash` with `ci/ruff/run.sh`, `ci/next-public/run.sh`, `ci/publish-metadata/run.sh`, `ci/version-lockstep/run.sh` and `ops/nats/check-subjects.sh`, then the nextest half of `repo:nats-permissions`, as the root `CLAUDE.md` gives it
  - `/opt/homebrew/bin/bash ci/actionlint/run.sh`. Read its pipe preflight line first. With a small pipe, there is no local result.
- [ ] **Step 6: Diagnose a failure** with the procedure of the root `CLAUDE.md`: copy `.moon/cache/ciReport.json` and the state directory of the task before a second run.
- [ ] **Step 7: Check the scope.** `git diff --stat origin/main...HEAD` shows no file of `paigasus-gateway/src/application/`, no file below `charts/`, and no file of a console. The pull request text lists each gate that has no local result.

---

## Acceptance criteria and mutations

| Criterion (the agent host part) | Test | Mutation that must fail it | Task |
|---|---|---|---|
| 1, 2 | `the_next_due_time_counts_from_the_claim`, `a_health_result_is_stored` | Set the due time in the report and not in the claim | 6, 7 |
| 3 | `a_credential_result_is_stored_and_changes_only_itself`, `a_health_result_is_stored` | One report also writes the field of the other | 7, 8 |
| 4, 13 | `a_report_changes_no_value_of_the_registry` | Run `BUMP_VERSION_SQL` in a report | 7, 8 |
| 5 | `the_probe_calls_need_their_own_right`, `a_gateway_key_cannot_change_an_agent`, and the IAM test | Remove `authorize_root`; give the role `ManageExternalAgents` | 9, 11 |
| 8 | `a_second_claim_does_not_wait_for_an_open_claim`, `an_open_claim_and_a_future_due_time_each_keep_a_row_out` | Remove `SKIP LOCKED`; remove one of the two conditions | 6 |

| More tests of section 12 | Test | Mutation | Task |
|---|---|---|---|
| An old claim id or generation, for the two kinds | `a_report_with_an_old_claim_or_generation_changes_nothing`, `a_credential_report_with_an_old_generation_changes_nothing` | Remove the condition on the sequence or on the generation | 7, 8 |
| A late result after a change of the health path | `a_late_result_for_the_old_health_path_changes_nothing` | Remove the sequence step of the reset | 7 |
| The resets of a URL, a set and a removal | `each_admin_write_resets_what_the_spec_names` | Remove one reset | 4 |
| Disabled and archived agents | `a_disabled_agent_is_claimed_and_an_archived_one_is_not` | Filter on `enabled`; remove the filter on `archived_at` in the two statements | 6 |
| An unknown failure or a bad status | `a_report_applies_its_entries_in_order_and_ignores_a_bad_one`, `each_failure_has_its_code` | Map an unknown failure to `timeout`; cast the status to `u16` | 7, 9 |
| The race of a new credential and a "refused" report | `a_refused_report_that_waits_for_a_new_credential_is_ignored` | Remove the lock statement | 8 |
| The race of a claim and a change of the health path | `a_claim_during_a_change_of_the_health_path_gets_the_new_path` | Remove `SKIP LOCKED` | 6 |
| The right claim id and an old generation | `a_report_after_a_route_change_makes_the_agent_due` | Remove the requeue | 7 |
| The kinds of a claim | `a_claim_returns_only_the_kinds_that_the_caller_names` | Ignore `kinds` | 9 |

## Spec deviations

1. **Section 11 does not name each place of the last migration.** `docs/ops/RUNBOOK-agent-host.md` also names m0017 as the last migration, at 1217, 1237-1239, 1456 and 1700-1705. Task 2 changes them.
2. **The README tests of the m0016 and m0017 rollback must run the m0018 block first.** The spec asks only for a test of the m0018 block. Without this step, the m0016 test leaves the m0018 row, and a later `up` gives a table with no new columns. Task 2 does it.
3. **Most of the IAM test exists.** Section 11 asks for "tests of the IAM decision for the two RPCs". SMA-1063 added them to `agent_gateway_authz.rs`. Task 11 adds only the two assertions that are missing.
4. **Section 5.1 says that archived rows are not at the start of the index.** This is not true for a row that an older replica archives after the migration. The claim filters on `archived_at`, so the result is right. The runbook says to replace all replicas.
5. **Section 5.4, step 3, has no rule for a stored protocol that the binary does not know.** The plan leaves the row out of the answer and writes a warning, as `ListAgentRoutes` does.
6. **Section 5.8 does not give a type for the lag, or a kind for an entry with no observation.** The plan uses a gauge, and it counts such an entry only in the answer.
7. **Section 13 leaves the chart open.** The chart needs no change. See the file map.
