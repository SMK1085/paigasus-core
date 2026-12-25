# SMA-1014: model routes for one caller scope

- **Issue:** SMA-1014, "Bound or page the model route set of one org (GetModelRoutes)"
- **Date:** 2026-12-23
- **Status:** approved by Sven on 2026-12-23, with an HTTP path for the new RPC
- **Follows:** SMA-986 (`2026-12-21-sma-986-byok-org-models-design.md`), PR 691

Labels in this document: **[Sven]** is a decision by Sven. **[Call]** is a decision by the author,
open to correction. **[Calculated]** is arithmetic from known sizes, not a measurement.

## 1. Problem

`GetModelRoutes` sends all credentials, models, grants and project parents of one org in one gRPC
message. `max_model_credentials` and `max_models` count for each owner scope. The number of teams
and projects in an org has no limit. So the message has no bound.

PR 691 raised the decode limit of the gateway client to 64 MiB. One owner scope at the ceilings
encodes to about 35 MB. An org with more scopes can go over the limit. Then every caller of that org
gets 503 when the last good entry is older than 300 s.

## 2. Why the gateway does not need the whole org

One gateway request has one caller scope: an org, a team or a project. The gateway uses:

- the models that `resolve()` finds for that scope, and
- the credentials of those models: provider, base URL, generation, state and sealed blob.

Grants and project parents are only input to `resolve()`. Models and credentials of other scopes
have no use for the request. `resolve()` is in `paigasus-iam-core`, and IAM already runs it for
`ListAvailableModels`. The search of the SMA-986 spec found no recorded reason to send the full org.

## 3. Goals and non-goals

**Goals**

- G1. The size of the message that the gateway reads has a known bound. The number of teams and
  projects in the org does not change it.
- G2. A test builds the worst case that the limits accept and shows that it fits the decode limit.
- G3. The gateway holds sealed blobs only for scopes that send requests.
- G4. The result for each caller does not change: the same models, the same shadowing, the same
  error codes, the same metric outcomes.
- G5. A key change still applies after the NATS flush, as in SMA-986.

**Non-goals**

- No org-wide limit and no pagination.
- No change to the default or the ceiling of a `[models]` limit.
- No change to the cache timings.
- No limit on the number of entries in the gateway cache (section 9 gives the memory numbers).
- No removal of `GetModelRoutes` in this issue (section 5.6).

## 4. Approaches

| Approach | Result |
|---|---|
| A. A limit for the whole org | Bounds the message. Still sends data that no request uses. A large org can reach the limit. |
| B. Pagination | Bounds one message, not the full set. Pages need a version check, because a write can occur between two pages. |
| C. A and B | The most code. |
| **D. Routes for one caller scope** | **Chosen [Sven].** The existing limits bound it, because a caller reads at most three owner scopes. |

Two variants of D are not in scope: a separate fetch of each sealed blob, and a fetch for each model
name. The first adds a second IAM call to the first request. The second needs a cache of unknown
names, and `GET /v1/models` still needs the full list.

**Accepted costs of D [Sven]:**

- The gateway makes one IAM call for each active scope every 30 s, and again after a flush. Today it
  makes one for each active org. An active scope is a scope that a request read in the last 3600 s.
  So one single request can cause about 120 loads.
- Today, one request loads the routes of all scopes of its org. With D, a scope that is not in the
  cache gets 503 during an IAM outage.

## 5. Design

### 5.1 Contract

`contracts/proto/paigasus/iam/v1/models.proto` gets one RPC:

```proto
rpc GetScopeModelRoutes(GetScopeModelRoutesRequest) returns (GetScopeModelRoutesResponse);

message GetScopeModelRoutesRequest {
  // An organization, a team or a project.
  string scope_prn = 1;
}

message GetScopeModelRoutesResponse {
  // The models that the scope can use, after the grant and shadowing rules. Each name occurs once.
  // A disabled model is in the list. Sorted by name.
  repeated RouteModel models = 1;
  // Only the credentials that `models` use. Each id occurs once. Sorted by id.
  repeated RouteCredential credentials = 2;
}
```

`RouteModel` and `RouteCredential` do not change. `GetModelRoutes` gets `option deprecated = true`.
The generated Rust client method can then get `#[deprecated]`, and the workspace denies warnings. The
plan checks the generated code first, and adds `#[allow(deprecated)]` only at the calls that stay.

A disabled model stays in the answer. The gateway needs it for the metric outcome `disabled`. A
disabled credential stays too, without a blob. The gateway answers 403 `model-credential-disabled`
for it.

### 5.2 IAM: repository

A new method on `ModelRegistryRepository`:

```rust
/// The part of the route set that `caller` needs.
async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs)
    -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError>;
```

`SealedBlobs` is `Include` or `Omit`. It returns a `RouteSet`, so `resolve()` stays the only
implementation of the grant and shadowing rules.

| Caller | Models read | Grants read |
|---|---|---|
| Org | The org models | None |
| Team `t` | Org models with a grant to `t`; models of `t` | Grants to `t` |
| Project `p` | Org models and models of the parent team, with a grant to `p`; models of `p` | Grants to `p` |

- The credentials are only those that the read models name in `credential_id`.
- `project_teams` holds the parent team of `p` for a project caller, and is empty otherwise.
- The archive rules of `route_set` stay: an archived org, team, project or parent team gives no rows.
- Every query filters on `org_id = $1`. A team or a project of another org gives an empty set.
- All queries run in one read-only `REPEATABLE READ` transaction, as today.
- With `Omit`, the SQL does not read the blob column.

**Indexes [Call].** `model_grant` has no index that starts with the grantee. Without one, each load
scans all grants of the org, up to 100000 rows. The migration `m0025` adds two partial indexes:
`model_grant (team_id) WHERE team_id IS NOT NULL` and
`model_grant (project_id) WHERE project_id IS NOT NULL`.

### 5.3 `resolve()`

Today `resolve()` scans all grants for each model and all credentials for each model. With 15000
models and 3000 credentials this is 45 million comparisons **[Calculated]**. `resolve()` gets a set
of the grants and a map of the credentials, which it builds once for each call. The rules and the
signature do not change.

### 5.4 IAM: use cases and transports

**`scope_model_routes(actor, scope)`**

1. Parse the PRN with `TenancyNodeRef::from_prn`. Root, another kind, a team or project PRN with no
   org, and a PRN that the domain refuses give `invalid-prn`.
2. Take the org from the PRN. Check `ReadModelRoutes` on that org, as `GetModelRoutes` does. The
   gateway role, the policies and the starter policy revision do not change.
3. Call `scope_route_set` with `Include`, then `resolve()`.
4. Return the resolved models and the distinct credentials that they use.

An unknown scope gives an empty answer, not an error. Today the gateway gives 404
`model-not-configured` for such a caller, and this stays.

**`list_available`** uses `scope_route_set` with `Omit`. Its result does not change. It no longer
loads the full org set and its blobs.

**HTTP [Sven].** The new RPC gets the HTTP twin `GET /v1/{level}/{id}/scope-model-routes`, where
`{level}` is `organizations`, `teams` or `projects`. This follows rule C18 of the SMA-986 spec. The
name is not `model-routes`, because `GET /v1/organizations/{id}/model-routes` exists with another
shape. That path does not change.

- The JSON answer has `models` and `credentials`, with the same field names as the existing path. A
  sealed blob is base64 text.
- The path holds an id, not a PRN. So a team or project path loads the record first, as all level
  routes do. An unknown team or project gives 404, and gRPC gives an empty answer. This 404 comes
  before the `ReadModelRoutes` check, as on the other level routes.
- An unknown org gives the result of the `ReadModelRoutes` check, as on the existing path.
- With the capability `iam.models` off, the answer is `capability-disabled`.

### 5.5 Gateway

**Port.** `ModelRouteSource::routes` takes a `ScopeKey { org: Uuid, caller: CallerScope }` and
returns `ScopeRoutes`:

```rust
pub struct ScopeRoutes {
    pub models: BTreeMap<String, ResolvedRoute>,
    pub sealed: HashMap<Uuid, SealedSecret>,
}
```

`ResolvedRoute.credential` becomes `Arc<RouteCredential>`, so many models can share one base URL.
`OrgRoutes`, `OrgView` and `for_caller` go away. The gateway no longer calls `resolve()`.

**Adapter.** `IamModelRouteSource` calls `GetScopeModelRoutes`. The decode limit stays 64 MiB. The
answer is a `SourceError::Decode` when:

- a PRN belongs to another org;
- an owner cannot be visible to the caller: an org caller accepts the org only; a team caller accepts
  the org and that team; a project caller accepts the org, one team, and that project;
- a model name or a credential id occurs twice;
- a field has a wrong shape, as today.

A model that names a missing credential, or one with another owner, is left out alone, with a warning
that names the model id. IAM runs `resolve()` first, so this must not occur. The rule keeps the
effect of `resolve()` today: one bad row does not stop the full scope.

**Cache.** `ModelRouteCache` uses `ScopeKey` as the key of `entries` and `loads`. The flush
generation, the shared load, the refresh, the stale rule and the idle removal keep their logic. The
flush still marks all entries stale. Only scopes of authenticated callers become keys, so a client
cannot add entries with invented names.

**Load limit [Call].** Today, loads that requests start have no limit. A flush by any `iam.policy.>`
event marks all entries of all orgs stale, so D makes the burst larger. IAM sets no pool size for its
database, and the chart runs one IAM replica. The cache gets one semaphore of 8 loads for each
gateway. The refresh pass uses at most 4 of them (today 16), so requests always have at least 4. The
1000 ms of a load start when it gets a permit. A request still waits at most 1000 ms in total. Then it
uses the old entry, or gets 503 when it has none.

A queued load does not call IAM when a flush overtook it before it got its permit. Its answer cannot
be stored. A request that waits for this load joins or starts the load of the current flush
generation. Its total wait stays at most 1000 ms. A load that holds its permit at the flush finishes:
its requests get the answer, and the gateway stores nothing. The refresh pass does not repeat a
skipped load.

The target is 300 active scopes for each gateway at the default limits **[Decision: Sven,
2026-12-23]**. The first target was 500, but section 6 measured 1397 to 1644 ms for 500 loads. At the
slowest measured rate, about 304 loads finish in 1000 ms **[Calculated]**.

**Opened keys.** `SealedResolver` keeps an opened key by `(org, credential id, generation)`, and
removes keys by org. With entries for each scope, a load of scope X would remove the keys of scope Y.
Its cleanup epoch is global, so a load of X would also stop the caching of a key that Y opens. The
store becomes a map from `ScopeKey` to its own epoch and its own keys, by
`(credential id, generation)` **[Call]**. `resolve`, `retain` and `forget` take a `ScopeKey`. A
credential that two scopes use is opened once for each scope. Only a load of a scope creates its
entry. `resolve` does not create one. A scope with no entry gets its key, but the gateway does not keep the key. So
the gateway keeps opened keys only for the scopes that the route cache holds.

`ModelRouteObserver::loaded` and `evicted` take a `ScopeKey`. `Selected` keeps its fields.

**Logs.** `the model routes could not be loaded` gets the field `scope` (`org`, `team/<id>` or
`project/<id>`) next to `org`. The new kind `unsupported` is for the gRPC code `UNIMPLEMENTED`, so an
old IAM does not look like a stopped IAM. No log contains a blob or a key.

### 5.6 Upgrade

- **Deploy** IAM before the gateway. **Roll back** the gateway before IAM. In the wrong order, every
  load fails, and all model calls get 503 when the last good entries are older than 300 s.
- A new gateway with an old IAM logs the kind `unsupported`. It does not fall back to
  `GetModelRoutes` **[Call]**, because the fallback would keep the unbounded path.
- An old gateway with a new IAM works, because `GetModelRoutes` stays. It keeps its size problem.
- With an old IAM, the key test of a new gateway gives 503 with the cause `load_unsupported`.
- An older IAM does not boot on a database with `m0025`. An IAM rollback must first undo this
  migration. The runbook gives the steps.
- `GetModelRoutes` and its messages stay in the proto permanently, because `contracts:breaking`
  refuses the removal. After one IAM release, a later change can make the server answer
  `UNIMPLEMENTED`, and can remove the HTTP path and `route_set`. A new gateway has no call of
  `GetModelRoutes`, so this later step stays possible. That change must replace the
  equality test of section 7 with fixed expected results.

### 5.7 One stored credential for the key test

**Why.** The merge of `main` added the test of a stored vendor key (SMA-995). The gateway loads the
route set of the full org for it through `GetModelRoutes`. `GetScopeModelRoutes` cannot replace this
call: it returns only the credentials that resolved models use, but a person can test a key that no
model uses. Sven decided on 2026-12-23 to add one RPC for one credential to this change.

```proto
rpc GetRouteCredential(GetRouteCredentialRequest) returns (GetRouteCredentialResponse);

message GetRouteCredentialRequest {
  // The organization, the team or the project that owns the credential.
  string scope_prn = 1;
  string credential_id = 2;
}

message GetRouteCredentialResponse {
  RouteCredential credential = 1;
}
```

- **Authorization.** The same as for `GetScopeModelRoutes`: `ReadModelRoutes` on the org of the PRN,
  before any read. The gateway role can already read this credential, so it gets no new access.
- **Result.** The credential with this id that the scope itself owns. Models and grants have no
  effect. A disabled credential comes with no blob.
- **Not found.** An unknown id, a credential of another scope or another org, and an archived org,
  team, project or parent team all give the same `NOT_FOUND`. The answer does not say which one it is.
- **Read.** One SQL query by id, org and owner, with the archive rules of `scope_route_set`.
- **HTTP twin.** `GET /v1/{level}/{id}/route-credentials/{credential_id}`, with the 404 order and the
  capability check of section 5.4. The JSON answer has the field `credential`, with the same shape as
  an entry of `credentials` in section 5.4.
- **Size.** One `RouteCredential` at its longest size is about 10.5 kB. A test shows that it is below
  16 KiB, so the default decode limit of 4 MiB is sufficient.
- **Gateway.** The port `CredentialSource` stays, and its adapter calls this RPC. `NOT_FOUND` gives
  `None`. `UNIMPLEMENTED` gives `Unsupported`, with no fallback to `GetModelRoutes`. The gateway
  refuses an answer with another id or another owner as a decode error. The gateway then has no call
  of `GetModelRoutes`.

## 6. Bound

A project caller reads at most three owner scopes **[Calculated]**:

| Limits | Models | Credentials | Size |
|---|---|---|---|
| Ceilings | 3 x 5000 x 662 bytes | 3 x 1000 x 10454 bytes | about 41 MB (39 MiB) |
| Defaults | 3 x 200 x 662 bytes | 3 x 50 x 10454 bytes | about 2 MB |

The test budget is 48 MiB, which is 75% of the 64 MiB decode limit. `ListAvailableModels` keeps its
worst case of about 3.43 MB, below the 4 MiB limit of the agent host. Its existing test stays.

**Load time.** The gateway must load a scope in 1000 ms. The transfer of 41 MB at 1 Gbit/s needs
about 330 ms **[Calculated]**, and a loopback test does not show it.

**The stop rule.** If one load at the ceilings takes more than 500 ms, or 500 loads at the defaults
take more than 1000 ms, the author stops and gives Sven the numbers. The choice is then to lower the
ceilings, to raise the timeout, or to document the limit.

**Result: the stop rule applies.** 500 loads at the defaults took more than 1000 ms in all 9 rounds.
One load at the ceilings stayed below 500 ms (median).

**Decision (Sven, 2026-12-23): document the limit.** The target is 300 active scopes for each gateway.
The timeout of 1000 ms and the ceilings do not change. The runbook states these two limits:

- **More than about 300 scopes in the second after a flush.** A late request waits at most 1000 ms.
  Then it uses the old entry, if that entry is less than 300 s old. With no usable entry, for example
  after a restart of the gateway, it gets 503. A later request tries again.
- **Parallel loads at the ceilings.** 8 parallel loads took up to 951 ms each on loopback. At
  1 Gbit/s, the transfer of 8 responses adds about 2.6 s **[Calculated]**, so these loads can exceed
  the timeout. One such load needs about 670 ms **[Calculated]**.

**Measurement** (2026-12-23). The test is `tests/scope_routes_load_time.rs` (`#[ignore]`), in a
release build.

- **Host:** Apple M5 Max (18 CPUs, 128 GB), macOS 27.2.1. Docker 29.10.1 with 8 CPUs and 7.7 GiB.
  PostgreSQL 16.15 with `shared_buffers` 128 MB. About 30 other PostgreSQL containers were idle on
  the host. The 1-minute load average was 3 to 9, and the 15-minute value was 16 to 23.
- **Path:** the IAM gRPC layers with TLS on loopback, the API key of a gateway, one client
  connection, the 64 MiB decode limit. IAM, the client and the test run in one process. The times do
  not include the conversion of the answer in the gateway.
- **Data:** 500 organizations at the defaults, each with one team and one project. One more
  organization at the ceilings, with one team and 8 projects. Each caller is a project. All fields
  have the longest size. In total: 350000 models, 85001 credentials, 280000 grants.
- **Response size:** 1954850 bytes at the defaults (600 models, 150 credentials). 41037000 bytes at
  the ceilings (15000 models, 3000 credentials), which is 99.7% of the worst case of 41142000 bytes.

The test ran 3 times with 3 rounds each. Each median is for one round. The second run stopped with
a test data error after all time measurements.

| Case | Median, ms (range of 9 rounds) | Maximum, ms |
|---|---|---|
| One load, defaults (10 scopes) | 9.6 to 10.2 | 12.8 |
| One load, ceilings (10 calls) | 321 to 347 | 586 |
| 8 parallel, defaults, each call | 21.3 to 24.8 | 110 |
| 8 parallel, ceilings, each call | 526 to 568 | 951 |
| 500 loads of 500 scopes, defaults, 8 in parallel, total time | 1397 to 1644 | 1644 |

- One load at the ceilings: in each of the 3 runs, the first call of round 1 took 570 to 586 ms,
  also after the warm-up. The maximum of each other round was 442 ms or less.
- A warm-up call of each size ran before round 1. The results do not include it. It took 28 to 31 ms
  at the defaults and 440 to 473 ms at the ceilings.
- 8 parallel loads at the ceilings took more than 500 ms (median). The stop rule does not name this
  case.

**Where the time goes** (third run, medians):

| Part | Defaults | Ceilings |
|---|---|---|
| Repository read (SQL and row mapping) | 8.0 ms | 295 ms |
| The same read with no sealed blobs | 5.0 ms | 195 ms |
| `resolve()` | 0.1 ms | 1.9 ms |
| Use case (authorization, read, `resolve()`) | 8.1 ms | 301 ms |
| Protobuf encode and decode | 0.3 ms | 6.4 ms |
| Full RPC | 8.7 ms | 336 ms |

For 500 loads with 8 in parallel, the repository reads alone took 1135 to 1200 ms (2 rounds in each
of the 3 runs). So the database part alone is above the limit of 1000 ms.

**Query plans** (`auto_explain` with `ANALYZE` and `BUFFERS`, after `VACUUM ANALYZE`):

- Both indexes of `m0025` are in use: `model_grant_project_idx` for a project caller, and
  `model_grant_team_idx` for a team caller, at the defaults and at the ceilings.
- The model query uses `model_org_idx` in the generic plan. At the ceilings it then removes 35000
  rows with a filter for a project caller.
- After 5 runs on one connection, PostgreSQL used a generic plan. At the ceilings, the grant query
  of a project then took 104 to 111 ms, and 3 to 5 ms with the first plan. The credential query took
  103 to 168 ms, and 65 to 100 ms with the first plan. These are the values of 2 runs.
- With the first plan at the ceilings, the model query used JIT compilation (143 to 170 ms for a
  project caller, 2 runs).

These are times with the cost of `auto_explain`. No query, limit, timeout or index changed.

## 7. Tests

**IAM**

One PostgreSQL fixture has two teams, several projects, grants, shadowed names, disabled records and
archived scopes. The callers are the org, each team and each project, and also a missing scope, an
archived scope and a scope of another org.

- **Raw output.** For each caller, a test checks the exact ids that `scope_route_set` returns:
  models, grants, credentials, blobs and the parent map. This finds a query that reads too much. The
  equality test does not, because `resolve()` hides the extra rows.
- **Equality.** For each caller, `resolve(route_set(org), caller)` equals
  `resolve(scope_route_set(org, caller), caller)`, and the blobs of the resolved credentials are
  equal. This proves the IAM half of G4.
- Each caller with an empty result has a control with a result that is not empty.
- `Omit` returns no blobs.
- gRPC: the gateway role can call the new RPC. An org admin gets a denial. Each bad PRN of section
  5.4 gets `invalid-prn`.
- HTTP: the three levels give the same models, credentials and blobs as gRPC. An org admin gets 403.
  An unknown team and an unknown project get 404. The capability test covers the new path.
- The A1 test for response types permits a sealed blob in `GetModelRoutes` and
  `GetScopeModelRoutes` only. Its method count changes from 12 to 13.
- Size: three owner scopes at the ceilings, all fields at the longest size and all names distinct,
  encode to at most 48 MiB. The test for one scope of the old RPC stays.

The in-memory repository and the two test wrappers of the repository trait get the new method. The
in-memory version filters by caller, or it hides scope defects.

**Gateway**

- The fakes (`tests/support/model_iam.rs`) hold a `RouteSet` and call the real `resolve()` for the
  requested scope. So `byok_routing.rs` still tests grants and shadowing.
- One test sends an answer that IAM code made through the gateway decode and `select_route`. It
  checks a hit, a disabled model, a disabled credential and a shadowed name. It proves the gateway
  half of G4. If neither crate can depend on the other in tests, a checked-in encoded answer is used.
- Two scopes of one org have separate entries and separate loads.
- A load or an idle removal of scope X does not remove the opened keys of scope Y. A load of
  X during an open for Y does not stop the caching of the key of Y.
- A flush marks all scopes stale. The next call of each scope uses the new key.
- After one flush with 500 active scopes and a slow fake, at most 8 loads run at the same time, and a
  refresh pass does not use the permits of requests.
- A scope in the cache works during an IAM outage. A scope that is not in the cache gets 503.
- `UNIMPLEMENTED` gives the kind `unsupported`.
- Each `Decode` rule of section 5.5 has a test, and so does the rule for a missing credential.
- The adapter decodes an answer larger than 4 MiB.

**Tests to rewrite.** `for_caller_is_memoised` goes away with its function. The flush-race tests use
`project_teams` as the marker of a load. They must use a model name as the new marker, and each must
fail when the generation check is removed.

**Other suites.** The fake IAM of the agent host and of the gateway-console e2e tests get the new RPC.

## 8. Documents

- `docs/ops/RUNBOOK-model-credentials.md`: how the gateway loads routes, the behaviour in an IAM
  outage, the deploy and rollback order, the log field `scope`, the kind `unsupported`, and the bound
  in place of the "larger than 64 MiB" advice. All lines that name `GetModelRoutes` or a load for
  each org change.
- `iam.toml.example`: the bound next to the `[models]` limits.
- `gateway.toml.example`: the list of RPCs that the service credential calls.
- The header comments of `models.proto` and of the gRPC and HTTP model adapters in IAM.
- The changelogs of `paigasus-iam` and `paigasus-gateway`: the new RPC, the bound, the deprecation
  and the deploy order.
- The comment on `MODEL_ROUTES_DECODE_LIMIT` and the comments that name SMA-1014.

This issue has no separate ADR **[Call]**. It changes the delivery of SMA-986 data, not who can open
a key.

## 9. Risks

| Risk | Answer |
|---|---|
| A flush causes one IAM call for each active scope at almost the same time. | The limit of 8 parallel loads (section 5.5). |
| With more than about 300 active scopes, a load after a flush can wait more than 1000 ms. | The scope uses its old entry for at most 300 s. A scope with no entry gets 503. The runbook names the limit. |
| Flushes repeat for minutes, faster than one round of loads, and requests come in a fixed order. Some scopes then never get a load. | These scopes get 503 after 300 s. The runbook names the limit and tells the operator to spread bulk changes. |
| The scoped SQL and `route_set` disagree. | The raw output test and the equality test of section 7. |
| More memory for org models that many scopes share. | Each grant can add one copy of a model and a credential, about 11 KB. This is about 11 MB for one org at the default of 1000 grants, and about 1.1 GB at the ceiling of 100000 **[Calculated]**. Entries go away after 3600 s with no request. |
