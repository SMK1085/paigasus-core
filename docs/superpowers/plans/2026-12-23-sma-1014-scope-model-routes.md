# Scope model routes (SMA-1014) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway reads the model routes of one caller scope, so the size of the answer has a known bound.

**Architecture:** IAM gets a scoped repository read, runs the shared `resolve()`, and serves the result through the RPC `GetScopeModelRoutes` and an HTTP twin. The gateway caches by scope, no longer runs `resolve()`, and limits its parallel loads. `GetModelRoutes` stays, marked deprecated.

**Tech Stack:** Rust 2024 (tonic, prost, sea-orm, axum, tokio), protobuf with buf, PostgreSQL, TypeScript (e2e fake only).

**Spec:** `docs/superpowers/specs/2026-12-23-sma-1014-scope-model-routes-design.md`

## Global Constraints

- Work only in `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1014-model-route-bound`, on the branch `feature/sma-1014-model-route-bound`.
- Start each shell with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- Every source file starts with an SPDX header (`Apache-2.0`).
- The workspace denies warnings. Dead code does not compile.
- `resolve()` in `paigasus-iam-core` stays the only implementation of the grant and shadowing rules.
- No log, error text or `Debug` output contains a sealed blob or a clear key.
- Authorization of the new read: `Action::ReadModelRoutes` on the org PRN. No policy change.
- Decode limit: 64 MiB. Test budget: 48 MiB. Load limit: 8 for each gateway, at most 4 for the refresh pass.
- Do not change the `[models]` defaults or ceilings, or the cache timings.
- Commits: conventional, with a scope, for example `feat(rs): …`. No `#NNN` in a body. No body line over 100 characters. End with the `Co-Authored-By` line of the session.
- Do not install host software. Do not use `git reset` or `git stash`. Write comments and documents in Simplified Technical English.
- Docker tests skip without Docker. A skipped test is not a pass: check that Docker runs.

## Review Focus

- A project moves to another team, or its team is archived, between two loads: the next load uses the new parent, and an archived parent gives an empty answer (Task 2).
- An org model has the same name as a project model and the project model is disabled: the caller gets 404, not the org model (Tasks 2 and 5).
- A scope whose models all go away: the next load gives an empty set, and its opened keys leave memory (Task 5).
- A flush arrives while loads wait for a permit: no waiter gets an answer that is stored as fresh for the new generation (Task 6).
- A caller stops waiting while its load is in the queue: the load still runs and releases its permit (Task 6).

---

### Task 1: `resolve()` with indexes

**Files:**
- Modify and test: `rs/crates/libs/paigasus-iam-core/src/model_registry/resolve.rs`

**Interfaces:**
- Produces: `resolve(set: &RouteSet, caller: CallerScope) -> BTreeMap<&str, Resolved<'_>>`, unchanged signature.

- [ ] **Step 1: Write the test** `a_large_set_resolves_without_a_scan_for_each_model`. Build one org with 15000 org models, 3000 org credentials and one grant for each model to project `p`. Assert that `resolve(&set, CallerScope::Project(p)).len() == 15000`, and that each model has the credential of its `credential_id`. Do not assert a time.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core resolve`. It passes, slowly. Write down the time.
- [ ] **Step 3: Change `resolve()`**: build one `HashSet<Uuid>` of the model ids that are granted to the caller, and one `HashMap<Uuid, &RouteCredential>`. On a duplicate credential id, keep the first, as `find` does today. Remove `granted()`.
- [ ] **Step 4: Run the same command.** All existing tests pass. The new test is faster than in step 2.
- [ ] **Step 5: Commit** `perf(rs): index the grants and credentials in the model resolver (SMA-1014)`.

---

### Task 2: the scoped repository read

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/model_registry/{ports.rs,mod.rs}`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_model_registry.rs`
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0025_model_grant_grantee_idx.rs` (register it in `migration/mod.rs`)
- Modify: `rs/crates/services/paigasus-iam/src/application/fakes.rs`, `src/application/models/{grants.rs,models.rs,routes.rs}`
- Test: `rs/crates/services/paigasus-iam/tests/model_registry_pg.rs`

**Interfaces:**
- Produces, in `paigasus_iam_core::model_registry`:

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SealedBlobs { Include, Omit }

// ModelRegistryRepository
async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs)
    -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError>;
```

- [ ] **Step 1: Write the fixture** `seed_scopes(db, repo)` in `model_registry_pg.rs`, with the existing helpers:
  - teams `0x31` and `0x32`; projects `0x41` and `0x43` in team `0x31`, `0x42` in team `0x32`;
  - one active credential for each owner, and one more disabled org credential;
  - an org model granted to team `0x31` and project `0x41`; an org model with no grant; an org model on the disabled credential, granted to `0x41`;
  - a model of team `0x31` granted to `0x41`; a model of team `0x31` with no grant; a model of team `0x32` granted to `0x41` (another team, so it must not appear);
  - a disabled model of `0x41` with the same name as the granted org model; one model for each of `0x42` and `0x43`;
  - one credential of `0x41` that no model uses.
- [ ] **Step 2: Write the raw output test** `scope_route_set_reads_only_the_rows_of_the_caller`. For each caller (org, two teams, three projects), compare the sorted ids of models, grants, credentials and blobs, and `project_teams`, with literal expected values. The unused credential must not appear. The disabled credential appears with no blob. `project_teams` is `{0x41: 0x31}` for `0x41`, and empty for an org or a team.
- [ ] **Step 3: Write the equality test** `scope_route_set_resolves_as_the_full_route_set`. For the same callers, compare `(name, model id, credential id, model state, credential state)` of `resolve()` on both sets, and the blobs of the resolved credentials.
- [ ] **Step 4: Write the empty cases** `scope_route_set_is_empty_for_a_scope_that_is_not_live`: a missing team, a missing project, `0x41` with another org id, an archived project, an archived parent team, an archived org. Before each archive step, assert that the same caller has a set that is not empty.
- [ ] **Step 5: Write** `scope_route_set_follows_a_project_to_its_new_team` (update `team_id` of `0x41` to `0x32`: the team `0x32` model appears, the team `0x31` model goes away) and `scope_route_set_omits_blobs_on_request`.
- [ ] **Step 6: Run** `cd rs && cargo nextest run -p paigasus-iam --test model_registry_pg`. It fails to compile: no `scope_route_set`.
- [ ] **Step 7: Implement the read.** One transaction, `RepeatableRead` and `ReadOnly`, as in `route_set`:
  1. Read the caller row with its org (and the parent team for a project), filtered on `org_id = $1` and on no archived status. No row: return an empty `RouteSet`.
  2. Read the models by owner, as the table in spec section 5.2 states, `ORDER BY r.name, r.id`. Use `EXISTS` on `model_grant` for the granted models.
  3. Read the grants to the caller for the models of step 2.
  4. Read the credentials that these models name, with `org_id = $1`. With `Omit`, select `NULL` for the blob column. Keep the rule that only an active credential has a blob.

  Share the row mapping with `route_set`. Do not copy it.
- [ ] **Step 8: Add `m0025`**: `CREATE INDEX model_grant_team_idx ON model_grant (team_id) WHERE team_id IS NOT NULL` and `CREATE INDEX model_grant_project_idx ON model_grant (project_id) WHERE project_id IS NOT NULL`. `down` drops both. Follow `m0024` for the form.
- [ ] **Step 9: Implement the in-memory version and the two test wrappers.** The in-memory version filters by caller with the same rules, and returns only used credentials.
- [ ] **Step 10: Use it in `list_available`** with `SealedBlobs::Omit`. This also makes the method live code.
- [ ] **Step 11: Run** `cargo nextest run -p paigasus-iam -p paigasus-iam-core`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check`. All pass.
- [ ] **Step 12: Prove the raw output test.** Temporarily remove the owner filter of the model query. `scope_route_set_reads_only_the_rows_of_the_caller` must fail, and the equality test must pass. Restore the filter by a reverse edit and run the tests again.
- [ ] **Step 13: Commit** `feat(rs): read the model routes of one caller scope in IAM (SMA-1014)`.

---

### Task 3: the RPC and the HTTP twin in IAM

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/models.proto`; regenerate the Rust, Python and TypeScript outputs
- Modify: `rs/crates/services/paigasus-iam/src/application/models/routes.rs`, `src/adapters/grpc/models.rs`, `src/adapters/http/models.rs`
- Modify the `ModelService` fakes: `rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs`, `rs/crates/services/paigasus-agent-host/src/adapters/iam/client.rs`, `rs/crates/services/paigasus-gateway/tests/support/model_iam.rs`
- Create: `rs/crates/libs/paigasus-iam-core/src/model_registry/testdata/scope_model_routes.hex`
- Test: `rs/crates/services/paigasus-iam/tests/{grpc_models.rs,http_models.rs}`

**Interfaces:**
- Consumes: `scope_route_set`, `SealedBlobs` (Task 2).
- Produces: the messages of spec section 5.1, and

```rust
// application/models/routes.rs
pub struct ScopeModelRoutes {
    pub org: Uuid,
    pub models: Vec<RouteModel>,           // sorted by name
    pub credentials: Vec<RouteCredential>, // distinct, sorted by id
    pub blobs: HashMap<Uuid, Vec<u8>>,
}
pub async fn scope_model_routes(&self, actor: &Prn, scope: &Prn) -> Result<ScopeModelRoutes, TenancyError>;

// adapters/grpc/models.rs
pub(crate) fn scope_routes_to_pb(routes: ScopeModelRoutes) -> pb::GetScopeModelRoutesResponse;
```

- [ ] **Step 1: Change the proto** as in spec section 5.1. Correct the header comment, which names `GetModelRoutes` and the agent host. Run `buf format -w` in `contracts/`, then `moon run contracts:generate contracts:lint contracts:fmt contracts:breaking`. If a generated file disappears, restore it with `git checkout` and run the task again (BSR rate limit).
- [ ] **Step 2: Check the generated Rust** for `#[deprecated]` on `get_model_routes`. If it is there, add `#[allow(deprecated)]` with a reason at each call that stays.
- [ ] **Step 3: Write the use case tests** in `routes.rs`:
  - the org admin gets `Forbidden`, and the check is `(ReadModelRoutes, <org PRN>)` also for a team and a project scope;
  - a project scope returns the resolved models, only the used credentials, and no grant data;
  - a disabled model is in the result; a disabled credential is in the result with no blob;
  - an unknown team gives an empty result.
- [ ] **Step 4: Write the gRPC tests**: the gateway key can call it for the three levels; `invalid-prn` for a root PRN, a user PRN and a team PRN with no org slot; the org admin gets `PERMISSION_DENIED`. In `no_model_service_response_can_carry_a_clear_secret`, change 12 to 13 and permit a sealed blob for exactly the two route RPCs.
- [ ] **Step 5: Write the HTTP tests** for `GET /v1/{level}/{id}/scope-model-routes`: each level gives the same models, credentials and blobs as gRPC; the org admin gets 403; an unknown team and an unknown project get 404; the keys of the answer are exactly `credentials` and `models`; the path is in the `capability-disabled` list.
- [ ] **Step 6: Write the size test** `the_routes_of_one_project_caller_fit_the_gateway_decode_limit`. Use three owner scopes at the ceilings with all fields at the longest size, distinct names, and each credential used by a model. Print the size. Assert `size <= ROUTES_BUDGET` and `size > 35_000_000`, so a fixture that is too small fails.
- [ ] **Step 7: Run the IAM tests.** They fail.
- [ ] **Step 8: Implement** the use case, the gRPC handler (with `record_grpc("Model", "GetScopeModelRoutes", …)`), `scope_routes_to_pb` and the HTTP route in `level_routes`. Share the JSON and pb mapping of a credential and a model with the existing answer.
- [ ] **Step 9: Add the shared fixture.** A test `the_encoded_scope_routes_match_the_shared_fixture` in `grpc/models.rs` encodes a fixed `ScopeModelRoutes` of a project scope and compares it with the hex file. Use fixed ids, times and blob bytes. Models: `hit` (active), `off` (disabled), `cred-off` (disabled credential), `shadowed` (owned by the project). The gateway decodes this file in Task 5.
- [ ] **Step 10: Add the method to the other fakes.** They answer `UNIMPLEMENTED` for now.
- [ ] **Step 11: Run** `cargo nextest run -p paigasus-iam -p paigasus-agent-host`, clippy, fmt, and `moon run contracts:breaking`. All pass.
- [ ] **Step 12: Commit** `feat(contracts): add GetScopeModelRoutes and its HTTP twin (SMA-1014)`.

---

### Task 4: the load time measurement (a stop point)

**Files:**
- Create: `rs/crates/services/paigasus-iam/tests/scope_routes_load_time.rs`
- Modify: spec section 6 (the numbers)

**Interfaces:**
- Consumes: the RPC of Task 3.

- [ ] **Step 1: Write one `#[ignore]` test** `measure_scope_route_loads`. Use real PostgreSQL, the IAM gRPC server with TLS on loopback (see the existing `rcgen` TLS tests of this crate), and a `ModelServiceClient` with a 64 MiB decode limit. Insert the rows with SQL. Seal one longest secret and use its blob for all rows, because no test opens it.
- [ ] **Step 2: Print the median and the maximum of 10 runs** for: one load at the defaults; one load at the ceilings; 8 parallel loads of each. Then 500 loads of different scopes at the defaults with 8 in parallel: print the total time. The defaults are 50 credentials and 200 models for each of three scopes. The ceilings are 1000 and 5000.
- [ ] **Step 3: Run** `cargo nextest run --release -p paigasus-iam --test scope_routes_load_time --run-ignored all --no-capture`.
- [ ] **Step 4: Write the numbers, the host and the date into spec section 6.**
- [ ] **Step 5: Check the stop rule.** STOP and report to the coordinator if one load at the ceilings takes more than 500 ms, or 500 loads at the defaults take more than 1000 ms. Do not change a limit or a timeout.
- [ ] **Step 6: Commit** `test(rs): measure the load time of scope model routes (SMA-1014)`.

---

### Task 5: the gateway reads and caches by scope

This change is one unit, because the port type is in every file.

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/domain/model_routes.rs`, `src/adapters/model_source/iam.rs`, `src/application/model_routes/{mod.rs,cache.rs,secrets.rs,select.rs}`, `src/adapters/http/{pipeline.rs,models_list.rs,mod.rs}`, `src/main.rs`, `src/runtime.rs`
- Modify: `tests/support/model_iam.rs`, and the tests that use it (`byok_routing.rs`, `chat_proxy.rs`, `models_list.rs`, `model_routes_nats.rs`, `model_source_iam.rs`, `responses_proxy.rs`, `anthropic_passthrough.rs`)

**Interfaces:**
- Consumes: `GetScopeModelRoutes` and `scope_model_routes.hex` (Task 3).
- Produces:

```rust
// domain/model_routes.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ScopeKey { pub org: Uuid, pub caller: CallerScope }
impl ScopeKey {
    pub fn prn(&self) -> String;   // the scope PRN of the request
    pub fn label(&self) -> String; // "org", "team/<id>" or "project/<id>"
}
#[derive(Clone, Debug)]
pub struct ResolvedRoute { pub model: RouteModel, pub credential: Arc<RouteCredential> }
#[derive(Clone, Debug, Default)]
pub struct ScopeRoutes { pub models: BTreeMap<String, ResolvedRoute>, pub sealed: HashMap<Uuid, SealedSecret> }
#[async_trait] pub trait ModelRouteSource: Send + Sync {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError>;
}
pub fn caller_scope_of(scope_prn: &str) -> Option<ScopeKey>;

// application/model_routes
pub trait ModelRouteObserver { fn loaded(&self, key: ScopeKey, routes: &ScopeRoutes); fn evicted(&self, key: ScopeKey); }
impl ModelRouteCache { pub async fn scope(&self, key: ScopeKey) -> Result<Arc<ScopeRoutes>, RegistryUnavailable>; }
#[async_trait] pub trait SecretResolver {
    async fn resolve(&self, key: ScopeKey, route: &ResolvedRoute, sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError>;
    fn retain(&self, key: ScopeKey, routes: &ScopeRoutes);
}
```

- [ ] **Step 1: Write the adapter tests** in `iam.rs` and `model_source_iam.rs`:
  - the request carries the scope PRN of each level;
  - one `Decode` test for each rule of spec section 5.5: another org; a team owner for an org caller; another team for a team caller; two different teams for a project caller; another project; a duplicate name; a duplicate credential id;
  - a model with a missing credential, and one with a credential of another owner, is left out alone, and the other models stay;
  - an answer larger than 4 MiB decodes.
- [ ] **Step 2: Write the contract test** `the_shared_iam_fixture_selects_as_before` in `select.rs`. Decode `scope_model_routes.hex` with the adapter and call `select_route`: `hit` gives a route with its blob; `off` gives `ModelNotConfigured` and the outcome `disabled`; `cred-off` gives `ModelCredentialDisabled`; `shadowed` gives the model of the project.
- [ ] **Step 3: Write the cache tests**: `two_scopes_of_one_org_have_separate_entries_and_loads`; `a_cached_scope_serves_during_an_outage_and_a_new_scope_does_not`; `a_flush_marks_every_scope_stale`. Change the existing tests to a `ScopeKey`. Remove `for_caller_is_memoised`. In the gated tests, the marker is a model name, `load-<n>`.
- [ ] **Step 4: Write the key store tests** in `secrets.rs`: a load and an eviction of scope X keep the opened key of scope Y; a cleanup of X during an open for Y does not stop the caching for Y, and a cleanup of Y does; a load with no models drops the keys of its scope.
- [ ] **Step 5: Implement.** The store of `SealedResolver` is `Mutex<HashMap<ScopeKey, ScopeKeys>>` with `struct ScopeKeys { epoch: u64, opened: HashMap<(Uuid, i64), Opened> }`. `resolve` creates the entry of its scope before the open and remembers the epoch. `retain` advances the epoch of its scope. `forget` removes the entry. A new entry takes its epoch from one global counter, so it never repeats an old value. After the open, the key goes into the cache only when the entry exists with the same epoch. The retained credentials are the active credentials of `routes.models`.
- [ ] **Step 6: Change the fakes.** `RoutesBuilder` and `StaticRoutes` hold a `RouteSet` and blobs. `get_scope_model_routes` calls the real `paigasus_iam_core::model_registry::resolve` for the requested scope, and returns the used credentials. `get_model_routes` of the fake answers `UNIMPLEMENTED`, so a use of the old RPC fails a test. `RoutesCall` holds `scope_prn`.
- [ ] **Step 7: Correct the comment on `MODEL_ROUTES_DECODE_LIMIT`**: three owner scopes, the measured size from Task 3, and no SMA-1014 promise.
- [ ] **Step 8: Run** `cargo nextest run -p paigasus-gateway`, clippy and fmt. All pass. Run `grep -rnE "OrgRoutes|OrgView|for_caller|get_model_routes" rs/crates/services/paigasus-gateway`: only the fake method stays.
- [ ] **Step 9: Prove the flush tests.** Temporarily replace the generation check in `run_load` with `true`. `a_lookup_after_a_flush_does_not_join_an_older_load` or `a_refresh_that_a_flush_overtook_stores_nothing` must fail. Restore it by a reverse edit and run the tests again.
- [ ] **Step 10: Commit** `feat(rs): load and cache the model routes by scope in the gateway (SMA-1014)`.

---

### Task 6: the load limit and the `unsupported` kind

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/application/model_routes/cache.rs`, `src/domain/model_routes.rs`, `src/adapters/model_source/iam.rs`

**Interfaces:**
- Consumes: `ScopeKey::label` (Task 5).
- Produces: `SourceError::Unsupported`; `const MAX_LOADS: usize = 8; const REFRESH_CONCURRENCY: usize = 4;`.

- [ ] **Step 1: Write the limit tests** with a gated fake that counts its running calls:
  - `at_most_eight_loads_run_at_the_same_time`: 500 scopes in the cache, one flush, one lookup of each. The maximum is exactly 8, and all scopes load after the release.
  - `a_refresh_pass_leaves_four_permits_for_requests`: a hanging refresh pass over 20 scopes runs exactly 4 loads, and a lookup of a new scope reaches the source.
  - `the_load_timeout_starts_with_the_permit` (paused time): a load that waits 900 ms for a permit and then takes 500 ms stores its entry.
  - `a_waiter_that_leaves_does_not_hold_a_permit`: drop the lookup while its load is in the queue. The load runs, and all 8 permits are free after it.
  - `a_flush_during_the_queue_does_not_store_an_old_generation`: a load queued before a flush stores nothing, and a lookup after the flush starts its own load.
- [ ] **Step 2: Write the kind test** `an_old_iam_logs_unsupported`: `UNIMPLEMENTED` from the fake IAM gives `SourceError::Unsupported`. The log line has `kind="unsupported"`, `org` and `scope="project/<id>"`.
- [ ] **Step 3: Run the tests.** They fail.
- [ ] **Step 4: Implement.** `Inner` gets a `tokio::sync::Semaphore` with `MAX_LOADS` permits. `run_load` gets the permit before it starts `load_timeout`, and holds it until the source answers. Set `REFRESH_CONCURRENCY` to 4. Map `Code::Unimplemented` to `Unsupported`. Add the log fields.
- [ ] **Step 5: Run** `cargo nextest run -p paigasus-gateway`, clippy and fmt. All pass.
- [ ] **Step 6: Commit** `feat(rs): limit the parallel model route loads of the gateway (SMA-1014)`.

---

### Task 7: the e2e fake and the documents

**Files:**
- Modify: `ts/apps/gateway-console/tests/e2e/support/model-routes.ts`, the comment in `ts/packages/paigasus-console-core/testing/fake-iam.ts`
- Modify: the documents of spec section 8

- [ ] **Step 1: Change the e2e handler** to `'models.getScopeModelRoutes'`, with no `grants` and no `projectParents`. Correct the comments. Run `moon run gateway-console-ts:typecheck gateway-console-ts:test ts:lint ts:fmt`. If a project id is wrong, find it with `moon query projects`.
- [ ] **Step 2: Run the playground e2e tests** of the gateway-console through its `test-e2e` Moon target.
- [ ] **Step 3: Change the documents of spec section 8.** The runbook states: one load for each active scope; the definition of an active scope; the 503 for a scope that is not in the cache during an IAM outage; deploy IAM first, roll back the gateway first; the field `scope`; the kind `unsupported`; the measured bound; the target of 300 active scopes for each gateway, and the risk of parallel loads at the ceilings (spec section 6). The changelogs of `paigasus-iam` and `paigasus-gateway` get entries under `[Unreleased]`. Do not change released entries.
- [ ] **Step 4: Run** `grep -rn "SMA-1014" rs docs/ops contracts`. No line promises a later bound. Run `grep -rn "GetModelRoutes" rs docs/ops contracts/proto`. Each line is about the deprecated RPC or a released changelog entry.
- [ ] **Step 5: Commit** `docs(repo): describe the scope model routes and their bound (SMA-1014)`.

---

### Task 9: one stored credential for the key test (runs before the documents of Task 7)

**Files:**
- Modify: `models.proto` and the generated files; the IAM port, `pg_model_registry.rs`, `application/models/routes.rs`, the fakes, `adapters/grpc/models.rs`, `adapters/http/models.rs`; the gateway `adapters/model_source/iam.rs`, `domain/model_routes.rs`, `tests/support/model_iam.rs`; the other `ModelService` fakes; the e2e fake `model-routes.ts`

**Interfaces:**
- Consumes: `CredentialSource`, `StoredCredential` (merge), `route_credential_to_pb` (Task 3).
- Produces: `GetRouteCredential` of spec section 5.7;
  `ModelRegistryRepository::route_credential(&self, org: Uuid, owner: OwnerScope, id: Uuid) -> Result<Option<(RouteCredential, Option<Vec<u8>>)>, RepositoryError>`;
  `ModelRegistryService::route_credential(&self, actor: &Prn, scope: &Prn, id: Uuid) -> Result<StoredRouteCredential, TenancyError>` with `StoredRouteCredential { org, credential, blob }` and a `Debug` that shows no blob.

- [ ] **Step 1: Write the repository tests** on PostgreSQL: each owner level finds its own credential; one with no model is found; another owner of the same org, another org and an unknown id give None; each archived scope and an archived parent team give None; a disabled credential has no blob.
- [ ] **Step 2: Write the use case, gRPC and HTTP tests**: the check of `ReadModelRoutes` on the org PRN comes before the read; the gateway role can call it and an org admin gets a denial; bad PRNs and a bad id are refused; HTTP equals gRPC at three levels; the 404 order; capability off; the A1 test for response types permits a sealed blob in this response too; the size of the longest credential is below 16 KiB.
- [ ] **Step 3: Implement** the RPC, the HTTP twin and the repository read. Run `buf breaking`.
- [ ] **Step 4: Change the gateway adapter** to the new RPC. The fake IAM answers it from its rows, and `get_model_routes` of the fake always answers `UNIMPLEMENTED`. No gateway source calls `get_model_routes`.
- [ ] **Step 5: Change the e2e fake**: add `models.getRouteCredential` and remove `models.getModelRoutes`.
- [ ] **Step 6: Commit** `feat(contracts): read one stored model credential for the key test (SMA-1014)`.

---

### Task 8: the full gate graph

- [ ] **Step 1: Run the `moon ci` command** between the `ci-targets` markers of the root `CLAUDE.md`, after all commits. For gates that need another bash version, follow the "This development Mac only" section.
- [ ] **Step 2: Check the codegen drift**: `moon run contracts:generate --force`, then `git status --short` is empty.
- [ ] **Step 3: Diagnose each red task** with the procedure in `CLAUDE.md`. Report a failure that is not from this branch, with its evidence. Do not hide it with a re-run.
- [ ] **Step 4: Lint the commit range** with commitlint from `origin/main` to `HEAD`.
