# Usage export targets in IAM (SMA-1178)

- **Date:** 2027-01-02
- **Base:** `origin/main` at `352c2f697`
- **Status:** Approved by the owner on 2027-01-02
- **Issues:** SMA-1179 (pull request 1) and SMA-1178 (pull request 2)
- **Parent design:** `2026-12-29-sma-988-gateway-usage-record-design.md` ("the approved design"). It is
  binding. This document makes its step 9 concrete.

Short path forms: `IAM/` is `rs/crates/services/paigasus-iam/src/`. `GW/` is
`rs/crates/services/paigasus-gateway/src/`. `CORE/` is `rs/crates/libs/paigasus-iam-core/src/`.
`PROTO/` is `contracts/proto/paigasus/`.

Marks: **[Design]** is decided in the approved design. **[Call]** is a decision of this document, open
for correction. **[Owner]** is a decision of the owner of 2027-01-02. A code fact without a mark was read
in the source. No test, build or gate ran for this document, except the server test of section 7.7.

## 1. Intent and why

Each organization can send its usage records to its own Langfuse project. The gateway sends them, and
IAM stores the target. This step builds the IAM part and the contracts that the gateway and the console
need later. After this step, an administrator can store a target with the API. Nothing is sent yet.

IAM owns the target because it has the organization, the rights, the audit log, the seal and the
refresh path **[Design]**.

## 2. Goals

- IAM stores at most one export target for each organization, with its secret sealed to the gateway.
- `org_admin` can read, write and remove the target of its organization, and of no other one.
- The gateway can read the active target and its sealed blob.
- `model-credentials reseal` also handles the export blobs, so a key rotation stays safe.
- The contracts of the status, the test action and the capability exist. Steps 12 and 13 can use them.
- A second backend is possible with no change of stored rows and no breaking change of a contract.

## 3. Non-goals

- The settings page (step 12).
- The target cache, the router, the address rules, the Langfuse adapter, the status table and the real
  test action in the gateway (step 13).
- A check by IAM that the endpoint answers or that the key is correct.

## 4. Anti-goals

- No export of the whole platform, and no target for a team or a project **[Design]**.
- No row in `model_credential`, and no export key on the Models page **[Design]**.
- No plug-in system. A new backend is one value, one message and one adapter in the source.
- No clear secret in an answer, an audit entry, an event, a log line or an error text.

## 5. Constraints from the code

- **The seal is typed.** `paigasus-model-seal` has a sealed trait `SealContext` with two contexts. The
  IAM port `CredentialSealer` (`IAM/application/models/sealer.rs`) accepts only `CredentialAad`.
- **A third blob type must join the reseal command** and the runbook
  (`rs/crates/libs/paigasus-model-seal/src/lib.rs`).
- **A write is refused on an archived organization, for each role.** `forbid-archived-writes` comes
  from `Action::is_write` (`CORE/authz/roles.rs`). One action has one class. `ManageUsageExport` is a
  write, so it blocks Get, Put and Delete there.
- **Archive sends no policy event.** It emits `iam.organization.archived`
  (`IAM/application/organizations.rs`). The gateway reads only `iam.policy.>`
  (`GW/adapters/nats/policy_events.rs`).
- **`UsageService` is a generated Rust trait with no default methods.** A new RPC does not compile
  until the gateway implements it (`GW/adapters/grpc/usage/mod.rs`).
- **The usage contract is pinned.** `rs/crates/libs/paigasus-proto/tests/usage_contract.rs` lists each
  request field of the gateway package and the four method names.
- **The last migration is `m0028`.** An older IAM does not start on a database with a newer migration.
- **The last numbers in use:** IAM error 101, capability 22, event list 28, actions 80, starter policy
  revision 21.
- **Redaction is explicit.** A secret or blob message needs a `skip_debug` entry in
  `contracts/buf.gen.yaml` and a `Debug` in `rs/crates/libs/paigasus-proto/src/lib.rs`.

## 6. Approaches

### 6.1 Settings of one backend, in the table

| Option | For | Against |
|---|---|---|
| **A. Typed columns with CHECKs** | The approved column list. Postgres checks the values | A new kind needs a small migration of the CHECKs, and perhaps one nullable column |
| B. One `jsonb` column for the settings | A new kind needs no new column | Postgres checks nothing. The AAD needs a canonical form of JSON |
| C. One table for each kind | Exact columns | "At most one for each organization" needs a second table or a trigger |

**Choice: A [Call].** The approved design names these columns. The migration for a new kind changes no
row. It only replaces CHECKs.

### 6.2 Settings of one backend, in the proto

| Option | For | Against |
|---|---|---|
| A. An enum `kind` and flat fields | Short | A field has a meaning only for some kinds. The reader must know which |
| **B. A `oneof` with one message for each kind** | The kind and its fields cannot disagree. A new member is additive | One more message |

**Choice: B [Call].** An old reader sees an unset `oneof` for a new kind. It must then fail closed.

### 6.3 Reseal of the export blobs

| Option | For | Against |
|---|---|---|
| A. Two RPCs on `UsageExportService`, with the right `ResealModelCredentials` | Same operator account and token. Typed messages. The command already supports more than one store | The action name says "Model" |
| **B. As A, with a new action and a new role** | Exact rights | A third grant in each rotation. The separate agent role exists only because its token goes to another service |
| C. Export rows in `ListResealCandidates` of `ModelService` | An old command sees a row that it cannot handle, so it does not report success | It mixes two types in one contract. An old command can never finish |

**Choice: B [Owner].** The name `ResealModelCredentials` would mislead: an export key is not a model
credential. The new action is `ResealUsageExportTargets`, and the new role is `usage_export_resealer`.
Section 7.11 takes the good part of C: a marker row that stops an old command.

### 6.4 What the approved design leaves no choice in

The place (IAM), the table, one target for each organization, the two actions, the event name and the
capability name are fixed. This document gives no alternatives for them.

## 7. Design

### 7.1 Table `usage_export_target`

Migration `m0029_usage_export_target`, raw SQL with `SET LOCAL lock_timeout = '5s'`, as `m0024`.

| Column | Type | Constraint |
|---|---|---|
| `org_id` | `uuid` | Primary key. `REFERENCES "organization"(id) ON DELETE CASCADE` |
| `target_id` | `uuid NOT NULL` | `UNIQUE`. New at each create **[Call]** |
| `kind` | `text NOT NULL` | `IN ('langfuse')` |
| `endpoint` | `text NOT NULL` | 1 to 2 048 bytes |
| `public_ref` | `text NULL` | 1 to 200 bytes. `kind <> 'langfuse' OR public_ref IS NOT NULL`. For Langfuse, the public key |
| `state` | `text NOT NULL` | `IN ('active', 'disabled')` |
| `sealed_secret` | `bytea NOT NULL` | More than 57 bytes, the size of an empty sealed blob |
| `secret_hint` | `text NULL` | At most 4 characters |
| `generation` | `bigint NOT NULL` | At least 1 |
| `created_at`, `updated_at` | `timestamptz NOT NULL` | |
| `created_by`, `updated_by` | `text NOT NULL` | PRN of the person or the service account |

- **`target_id` is an addition to the approved column list.** Without it, a target that is removed and
  made again has generation 1 again. The gateway could then show the status of the old target for the
  new one. The approved status table keys on the generation.
- **A change of the parent design that step 13 must apply:** the table `usage_export_status` of the gateway
  also stores `target_id`. Its rows are valid only for the pair of `target_id` and `generation`.
- Each CHECK has a name, so a later migration can replace it.
- The table starts empty. There is no backfill.
- **Rollback:** section 7.14.

**A second kind, for example `otlp`:** one migration replaces the `kind` CHECK. It adds a nullable
column only when the kind has a new field. Each Langfuse row stays as it is.

The gateway store has one more place: the CHECK of `usage_loss.sink` permits only `store` and `langfuse`
(`GW/adapters/usage_store/persistence/migration/m0001_create_usage.rs`). A second kind widens it too.

### 7.2 The sealed blob

`paigasus-model-seal` gets a third context, `UsageExportAad`, and the functions `seal_usage_export` and
`open_usage_export`.

- HPKE `info`: `paigasus/usage-export/v1`.
- AAD fields, in this order, each with its length as the two contexts today: the tag `usage-export`,
  organization id, target id, generation, kind, endpoint, public reference (for Langfuse, the public key).
- An absent public reference is an empty field. IAM refuses an empty value for Langfuse.
- The endpoint field is the stored text of section 7.7, byte for byte.
- The blob layout does not change: version, key id, encapsulated key, ciphertext.
- The seal library adds no dependency.

A new kind with one more field that decides where data goes needs a new `info` version or a new
context for that kind. The bytes for Langfuse stay, so the stored blobs stay valid.

The port `CredentialSealer` gets a second method for `UsageExportAad`. `FileSealer` reads the same
`model_credentials.recipient_public_key_file`. So there is no new configuration and no new secret.

### 7.3 Contract of IAM: `PROTO/iam/v1/usage_export.proto`

```proto
service UsageExportService {
  rpc GetUsageExportTarget(GetUsageExportTargetRequest) returns (GetUsageExportTargetResponse);
  rpc PutUsageExportTarget(PutUsageExportTargetRequest) returns (PutUsageExportTargetResponse);
  rpc DeleteUsageExportTarget(DeleteUsageExportTargetRequest) returns (DeleteUsageExportTargetResponse);
  rpc GetUsageExportRoute(GetUsageExportRouteRequest) returns (GetUsageExportRouteResponse);
  rpc ListUsageExportResealCandidates(ListUsageExportResealCandidatesRequest)
      returns (ListUsageExportResealCandidatesResponse);
  rpc ResealUsageExportTarget(ResealUsageExportTargetRequest) returns (ResealUsageExportTargetResponse);
}

enum UsageExportState {
  USAGE_EXPORT_STATE_UNSPECIFIED = 0;
  USAGE_EXPORT_STATE_ACTIVE = 1;
  USAGE_EXPORT_STATE_DISABLED = 2;
}
```

| Message | Fields |
|---|---|
| `LangfuseExportSettings` | `string public_key = 1` |
| `UsageExportSettings` | `string endpoint = 1`; `oneof backend { LangfuseExportSettings langfuse = 2; }` |
| `UsageExportSecret` (redacted) | `string value = 1` |
| `SealedUsageExportSecret` (redacted) | `bytes blob = 1` |
| `UsageExportTarget` | `string org_prn = 1`; `string target_id = 2`; `UsageExportSettings settings = 3`; `UsageExportState state = 4`; `optional string secret_hint = 5`; `int64 generation = 6`; `Timestamp created_at = 7`; `Timestamp updated_at = 8`; `string created_by = 9`; `string updated_by = 10` |
| `GetUsageExportTargetRequest` | `string org_prn = 1` |
| `GetUsageExportTargetResponse` | `UsageExportTarget target = 1`, absent when there is no target |
| `PutUsageExportTargetRequest` | `string org_prn = 1`; `UsageExportSettings settings = 2`; `UsageExportState state = 3`; `UsageExportSecret secret = 4`, absent to keep the stored secret |
| `PutUsageExportTargetResponse` | `UsageExportTarget target = 1` |
| `DeleteUsageExportTargetRequest` | `string org_prn = 1` |
| `DeleteUsageExportTargetResponse` | `bool deleted = 1` |
| `GetUsageExportRouteRequest` | `string org_prn = 1` |
| `UsageExportRoute` | `string org_prn = 1`; `string target_id = 2`; `UsageExportSettings settings = 3`; `int64 generation = 4`; `SealedUsageExportSecret sealed = 5` |
| `GetUsageExportRouteResponse` | `UsageExportRoute route = 1`, absent when there is nothing to send to |
| `ListUsageExportResealCandidatesRequest` | `string cursor = 1`; `uint32 limit = 2` (0 means 50, at most 100) |
| `ListUsageExportResealCandidatesResponse` | `bytes recipient_key_id = 1`; `repeated UsageExportRoute candidates = 2`; `string next_cursor = 3` |
| `ResealUsageExportTargetRequest` (redacted) | `string org_prn = 1`; `string target_id = 2`; `int64 expected_generation = 3`; `bytes expected_key_id = 4`; `bytes sealed_blob = 5` |
| `ResealUsageExportTargetResponse` | `int64 generation = 1` |

- **Comment on `LangfuseExportSettings.public_key`:** the public key is not a secret. The gateway sends
  `Authorization: Basic base64(public_key:secret)`. The key selects the Langfuse project. A key for several
  projects is not supported.
- **A second kind** adds `OtlpExportSettings otlp = 3` to the `oneof`. `buf breaking` accepts this.
- **Fail closed:** the gateway treats a route with an unset `backend` as "no usable target", and not as
  Langfuse. IAM refuses a Put with an unset `backend`. The console must not offer to save a target that
  it cannot read.
- **Comment on `UsageExportSettings.endpoint`:** IAM returns the stored form. The gateway opens the blob
  with this text exactly as received. It does not parse it and write it again.
- **Comment on `GetUsageExportRouteResponse`:** the gateway builds the AAD with the organization of its
  REQUEST, and not with the one of the answer. It refuses a route with another `org_prn`.
- The route carries no state. A disabled target has no route, so the gateway drops its records
  **[Design]**.
- The target carries no blob. Only the route and the reseal list carry it.

`ts/packages/paigasus-proto/src/iam.ts` exports the new generated file.

**One field in `PROTO/iam/v1/models.proto`:** `ListResealCandidatesRequest` gets
`bool reseals_usage_export = 3`. A command sets it when it also handles the export blobs. Section 7.11
gives the use.

### 7.4 Contract of the gateway: two RPCs on `UsageService`

```proto
rpc GetUsageExportStatus(GetUsageExportStatusRequest) returns (GetUsageExportStatusResponse);
rpc TestUsageExport(TestUsageExportRequest) returns (TestUsageExportResponse);
```

| Message | Fields |
|---|---|
| `GetUsageExportStatusRequest` | `string org_prn = 1` |
| `GetUsageExportStatusResponse` | `string target_id = 1`; `int64 generation = 2`; `optional Timestamp last_success_at = 3`; `UsageExportFailure last_failure = 4`; `optional Timestamp last_failure_at = 5`; `int64 lost_records_24h = 6` |
| `TestUsageExportRequest` | `string org_prn = 1` |
| `TestUsageExportResponse` | `UsageExportTestOutcome outcome = 1`; `string target_id = 2`; `int64 generation = 3` |

- `UsageExportFailure`: `UNSPECIFIED = 0` (none), `KEY_REFUSED = 1`, `ADDRESS_REFUSED = 2`,
  `NOT_REACHABLE = 3`, `SERVER_ERROR = 4`, `KEY_NOT_READABLE = 5`, `REJECTED = 6`, `RATE_LIMITED = 7`.
- `UsageExportTestOutcome`: `UNSPECIFIED = 0`, `ACCEPTED = 1`, `KEY_REFUSED = 2`, `ADDRESS_REFUSED = 3`,
  `NOT_REACHABLE = 4`, `SERVER_ERROR = 5`, `KEY_NOT_READABLE = 6`, `REJECTED = 7`.
- **`REJECTED` is a small departure** from the six classes of the approved design. It is a 4xx answer that
  is not about the key, for example 404 for a wrong path. `SERVER_ERROR` would send the administrator to
  the wrong place.
- Each enum value has the full prefix of its enum name.
- **How the console reads the status.** It compares the status with the target of IAM:

  | `target_id` | `generation` | Meaning |
  |---|---|---|
  | Empty, or different | Any | No status |
  | Same | Older | Status from before the last change of the stored key |
  | Same | Same | Current status |

  A reseal also increases the generation. So "older" can also mean a key rotation with the same secret.
- The names have no "Langfuse", so a second backend uses the same messages.
- No message holds a text of the other server.
- "No target" in a test is an error, not an outcome. Step 13 adds its gateway error code.
- **Comments on `TestUsageExport`:** it needs a signed-in person. An API key cannot start it. A disabled
  target has no route, so nobody can test it. Step 12 disables the button for it.

**Until step 13,** both RPCs in the gateway answer `capability-disabled` with the metadata
`capability = gateway.usage.export`. The gRPC status is `UNIMPLEMENTED` **[Call]**. The gateway does not
report the capability, so no console calls them.

- **The stubs authenticate nobody.** They read no credential, no store and no IAM answer. So each caller
  gets the same answer, and it tells only that the function is off.
- `GW/adapters/grpc/status.rs` has no text and no `capability` metadata for `CapabilityDisabled` today. It
  gets both.
- **The stubs have no metric label and write no sample [Call].** `result_label` maps `UNIMPLEMENTED` to
  `error`, and the alert `GatewayUsageReadsFailing` counts `error`. So `METHODS` in
  `GW/adapters/grpc/usage/mod.rs` keeps its four reads. Step 13 selects the labels.
- The header comment of `usage.proto` lists the reasons of each call. It gets `capability-disabled`
  (`UNIMPLEMENTED`) for the two new calls.

**Recorded for step 13:** the gateway has no reference to the egress mark today. IAM cannot see the mark of
a request that an agent sends to the gateway. So the gateway itself must refuse a marked request for
`TestUsageExport`.

`usage_contract.rs` gets the two request fields and the two method names. `org_prn` cannot widen a
view, which is the risk that this test controls. Its test name `the_service_has_the_four_reads` changes.

**Other pinned lists that PR 1 must change:**

- `ts/packages/paigasus-proto/src/usage.test.ts`: the method names.
- `rs/crates/libs/paigasus-proto/src/error.rs`: `EXPECTED_REASONS`.
- `rs/crates/libs/paigasus-proto/src/capability.rs`: `ALL`, the literals and the check that 23 is free.
- `ts/packages/paigasus-proto/src/capability.test.ts`.

### 7.5 Rights

| Action | Class | Agent egress, in IAM | Role | Asked at |
|---|---|---|---|---|
| `ManageUsageExport` | Write | Refused **[Design]** | `org_admin`. `platform_admin` holds each action | The organization |
| `ReadUsageExportRoutes` | Read | Refused **[Call]** | `tool_policy_reader` | Root **[Design]** |
| `ResealUsageExportTargets` | Write | Refused, as `ResealModelCredentials` and `ResealAgentCredentials` | `usage_export_resealer` (new, Root only) | Root **[Owner]** |

- `ReadAgentRoutes` is in the refused list today, and `ReadModelRoutes` is not. An agent has no reason to
  read an export blob, so this document follows the first one.
- **The refusal of agent egress is a check of IAM only** (`IAM/application/authorize.rs`). It works for a
  marked request that arrives at IAM. Section 7.4 has the part of the gateway.
- No other role gets a new right.
- **Who else can read a sealed blob:** `platform_admin`, because its policy permits each action, and a
  principal with a custom Cedar policy for `ReadUsageExportRoutes`. A blob does not open without the
  private key of the gateway.
- **What a holder of `ResealUsageExportTargets` can do:** read the blobs that the reseal list shows. These are
  only the blobs that do not use the current key. It can also replace a blob when it knows `target_id`
  and the generation. So it can put another secret in place, but it cannot change the endpoint. The
  texts of the action and of the role say this.
- **The three resealer roles are separate.** Each one holds one action and cannot do the work of another
  one. A holder of only `ResealModelCredentials` learns one fact about the exports: the marker row of
  section 7.11 says that at least one export blob uses an old key. The row has no organization, no count
  and no blob.
- **The id `usage_export_resealer` is reserved.** IAM does not start when a policy of an operator has this
  id (`operator_collision`). The runbook says to look for it before the upgrade.
- **Other lists of the roles:** the role tables of the IAM console and the list
  `ROLES_WITH_NO_READ_USAGE` of the gateway. Tests hold them to the role list of IAM.
- The changes: `CORE/authz/action.rs` (83 actions), `CORE/authz/schema.rs`, `CORE/authz/roles.rs` with the
  revision 22, the new content hash, the revision list and the description of `tool_policy_reader`.
- **The upgrade needs no new grant.** The gateway account holds `tool_policy_reader` at Root, and the
  starter policies change at the boot of IAM.

### 7.6 The operations

A new use case in `IAM/application/usage_export/`, a repository port in `CORE/`, a Postgres adapter and a
gRPC adapter. The service is registered in `routes()` of `IAM/adapters/grpc/mod.rs`.

**Production wiring:** `AppState::with_models` also builds the export service, with the same sealer. A
source test already requires that `main.rs` calls `.with_models(`. So the export service cannot be absent
in production while all tests pass.

**Secrets in memory:** the clear secret is a `Zeroizing<String>`. It moves from the adapter to the sealer,
and nothing clones it. Each domain type with a secret or a blob has a `Debug` that hides it.

**Order of a write,** as for a model credential: authorize, validate, begin, take the lock of the
organization, read the row, check, seal, write, audit and event, commit. The lock is
`pg_advisory_xact_lock` with the key `usage_export:<org>`. It does not block model writes.

**Put:**

| Stored row | Secret in the request | Result |
|---|---|---|
| None | Yes | New row, new `target_id`, generation 1 |
| None | No | Refused: `usage-export-secret-required` |
| Exists | Yes | New blob and new hint, generation plus 1, same `target_id` |
| Exists, same kind, endpoint and public key | No | Only the state changes. Blob and generation stay |
| Exists, other kind, endpoint or public key | No | Refused: `usage-export-secret-required` |

- A Put that changes nothing writes no row, no audit entry and no event **[Call]**.
- **The comparison uses the stored form** of the endpoint (section 7.7). `https://a`, `https://a/` and
  `https://A` are equal, so a Put with another one of them needs no secret.
- The last write wins, as for the vendor keys. There is no expected generation in Put.
- **Known limit:** a form that was open before another administrator disabled the target can enable it
  again. An optional `expected_updated_at` in the request can prevent this later. It is an additive
  change.

**Delete** removes the row and its blob. With no row, it answers `deleted = false` and writes nothing.

**Get** answers the target or an absent message. The absent message shows nothing to a caller without
the right, because the check runs first.

**Route:** IAM asks `ReadUsageExportRoutes` at Root, before it reads a row. Then it answers a route only
when the target is active and the organization is live. Each other case gives an absent route: no target,
disabled, archived or unknown organization. So the gateway has one "no target" answer to cache.

**What the gateway does with each answer.** This is part of the contract, and step 13 builds it:

| Answer to `GetUsageExportRoute` | The gateway |
|---|---|
| An absent route | No target. It drops the records |
| `capability-disabled`, or `UNIMPLEMENTED` with no reason (an IAM without this service) | The same as no target |
| Each other failure | IAM is down. It uses the cached target for its time, and then it buffers |

### 7.7 Validation at the time of the write

| Field | Rule |
|---|---|
| `org_prn` | A PRN of an organization. IAM finds the stored row and compares the PRN, as `TenancyNodes` does |
| `settings.endpoint` | `validate_url` **[Design]**: `https` or `http`, host, no user info, no query, no fragment, at most 2 048 bytes. For Langfuse, the path must not end in `/api/public/otel` or `/v1/traces` |
| `settings.backend` | Set |
| `langfuse.public_key` | 1 to 200 bytes of visible ASCII, no space. The gateway puts it into a header |
| `state` | `ACTIVE` or `DISABLED`. IAM has no default |
| `secret.value` | 1 to 8 192 bytes of visible ASCII, no space. The gateway puts it into a header |

- **The stored form of the endpoint is `validate_url(raw)?.as_str()`,** as for a model `base_url`. IAM stores,
  returns, compares and seals this text. The parser writes the host in lower case and adds the `/` of an
  empty path.
- **The path rule** ignores a `/` at the end. The adapter adds the OTLP path, so an endpoint that already
  has it gives a doubled path. The refusal has a fixed text that says to remove the path. The rule of the
  models for `/v1` is the precedent (`IAM/application/models/credentials.rs`).
- IAM does not check the prefix `sk-lf-` or `pk-lf-`. The format belongs to Langfuse and can change.
- `secret_hint` has the last four characters only when the secret has at least 8.
- IAM does not resolve the host. The gateway enforces the address rules at the send **[Design]**.
  IAM accepts `http`, and the gateway refuses it without a `private_target`.

**The credential form [Owner].** The gateway sends `Authorization: Basic base64(public_key:secret)`. The
target stores the public key and the secret key. The public key is not a secret. The key selects the
Langfuse project, so the target has no project id. The owner decided this on 2027-01-02.

A test agent measured these facts on 2027-01-02, on own servers in Docker and on Langfuse cloud:

| Server | `Bearer <secret>` + `langfuse-project-id` | `Basic public:secret` |
|---|---|---|
| v3.22.0, v3.23.0 | 401 | key accepted, ingestion fails with 500 |
| v3.24.0 | 401 | 207, stored, trace visible in the project of the key |
| v3.227.3 | 401 | 200, stored, trace visible in the project of the key |
| v4.108.0 | 200 | 200, stored in the project of the key |
| Langfuse cloud (v4.108.0) | 200, stored (the owner saw the trace) | 200, stored (the owner saw the trace) |

- No tested own server reads the header `langfuse-project-id` for a project key. A wrong key gives 401 on
  own servers. An endpoint that already has the OTLP path gives 404, also on Langfuse cloud.
- The lowest supported own server is v3.24.0. The runbook of PR 2 says so.
- A Langfuse key for several projects needs a project header. It is not supported. The settings page must
  say "use a project API key".
- The keys of a test come only from environment variables that the owner sets. No key goes into a file of
  the repository, a log or a report.

**Langfuse cloud.** The test ran on 2027-01-02 against `cloud.langfuse.com`, with a project API key. The
server version was 4.108.0, from `/api/public/health`. The Basic form passed the test.

| Request | Result |
|---|---|
| Basic, the correct public key and secret key | 200. The owner saw the trace in the Langfuse page |
| Basic, a wrong secret key | 401 |
| Basic, a wrong public key and the correct secret key | 200 |
| Bearer secret key and `langfuse-project-id` | 200. The owner saw the trace in the Langfuse page |
| A doubled OTLP path | 404 |

- No request gave 207 or a timeout.
- A 200 answer is a receipt of the queue. It does not prove that the server stored the data. The test key
  had no `traces:read` right, so the test could not read the trace back (403). The owner looked in the page.
- **Inference, not proven:** the cloud takes the project from the secret key and does not check the public
  key. So a send does not find a wrong public key in a target. The design does not change.
- Paigasus uses the Basic form only, because the Bearer form fails on own v3 servers.

**Notes for step 13:**

- The gateway keeps the header `x-langfuse-ingestion-version: 4`. It had no measured effect on own servers.
- A 2xx status does not prove that the server stored the data. v3.24.0 answers 207 with errors in the body
  for a span with no instrumentation scope name. Set a scope name, and read the body of a 207 answer.
- Never log the response body. It holds the public key and the project id of the server.
- A wrong key (401) is `KEY_REFUSED`. A doubled path (404) is `REJECTED`.

### 7.8 Refusals

| Case | Reason | Class |
|---|---|---|
| No right, or Get, Put or Delete on an archived organization | `forbidden` (16, exists) | Permission denied |
| A marked request of an agent arrives at IAM | `forbidden`. IAM audits it with the policy `agent_egress` | Permission denied |
| Unknown organization, for Get, Put and Delete | `not-found` (exists) | Not found |
| `org_prn` is not a PRN of an organization | `invalid-prn` (8, exists) | Invalid argument |
| `org_prn` has the id of an organization but is not its stored PRN, for Get, Put and Delete | `prn-mismatch` (9, exists), after the check of the right | Invalid argument |
| No recipient key file in IAM | `capability-disabled`, metadata `capability = iam.models` (exists) | Unimplemented, as `ModelService` |
| The key file cannot be read at a Put | As for a model credential (exists) | As `ModelService` |
| Endpoint | `usage-export-endpoint-invalid` (102) | Invalid argument |
| Backend, public key, state or secret | `usage-export-field-invalid` (103), metadata `field` | Invalid argument |
| Secret missing | `usage-export-secret-required` (104) | Failed precondition |
| Reseal: the blob has a bad form, or is for another recipient key | `usage-export-field-invalid` (103), `field = sealed_blob` | Invalid argument |
| Reseal: another `expected_generation`, `expected_key_id` or `target_id` than the stored row | `usage-export-target-changed` (105) | Aborted |
| Reseal: no row | `usage-export-target-not-found` (106) | Not found |

- `insufficient-permissions` (302) is a reason of the gateway. Only the two RPCs of section 7.4 use it, from
  step 13.
- The reseal list and the reseal write ask `ResealUsageExportTargets`. Without it, the answer is `forbidden`.
- An error text names the field and the rule. It never repeats a value of the request.
- Each new reason needs the registry in `PROTO/common/v1/error.proto`, the mapping in
  `IAM/application/error.rs` and a text in `ts/packages/paigasus-sdk/src/errors/presentation.ts`.
- **Known limit:** the missing key file blocks all RPCs of the service, also Delete. `ModelService` does the
  same.
- There is no new IAM capability. The same file turns on both services **[Call]**.

### 7.9 Audit

One entry in the transaction of each write. The resource is the PRN of the organization.

| Action text | `detail` |
|---|---|
| `PutUsageExportTarget` | `target_id`, `kind`, `endpoint` as `scheme://host[:port]`, `public_ref`, `state`, `generation`, `created` (bool), `secret_replaced` (bool) |
| `DeleteUsageExportTarget` | `target_id`, `kind`, `endpoint` in the same form, `public_ref`, `state`, `generation` |
| `ResealUsageExportTarget` | `target_id`, `generation`, `old_key_id`, `new_key_id` |

- No entry holds the secret, the hint or the blob. The path of the endpoint is not in the entry.
- Actor, time, outcome and correlation id come from `AuditEntry`, as for the models.
- A refused call makes the normal entry of `Authorize`.
- A Get and a Route read make no entry of their own, as for the models.

### 7.10 Event

- Type: `iam.policy.usage_export.changed` **[Design]**, `EventType::UsageExportChanged`.
- Aggregate: the PRN of the organization. Payload: `{"org_id": "<uuid>"}` and nothing more.
- Put and Delete send it. Reseal does not, as for the models: the old blob still opens.
- The gateway already reads `iam.policy.>`. So `ops/nats/subjects.env` does not change.
  `ops/nats/permissions.md` gets the new type in its list.

### 7.11 Reseal

**In IAM.** The list returns each row whose blob does not use the current key id. It includes disabled
targets and targets of archived organizations. The cursor is the organization id. The write checks the
blob form and its key id, takes the lock, compares `target_id`, generation and old key id, and writes
generation plus 1. It also sets `updated_at` and `updated_by`, as the reseal of a model credential.

**In the gateway command.** `model-credentials reseal` gets a third store next to the models and the
agents (`GW/application/model_reseal.rs`, `GW/adapters/model_reseal.rs`). It uses the IAM channel and the
IAM token of `--iam-credential-file`. So the first account of a rotation has two roles at Root:
`model_credential_resealer` and `usage_export_resealer`. The output gets a third block, "usage export
targets", after the two blocks of today. The exit code covers all stores. A dry run counts the export blobs and writes nothing. A candidate with an unset `backend` is a failed row, never a
skipped one. For the reason 103 with `sealed_blob`, the command adds the hint "IAM can have another recipient
key", as for the models (`iam_stop` in `GW/adapters/model_reseal.rs`).

**When the account does not have the new role,** the export store answers `forbidden`. The command stops this
store, prints the hint "the account needs the role usage_export_resealer at Root", shows
`remaining: unknown` in the third block, and ends with exit code 2. The other stores still run. It is never
a silent skip.

**Mixed versions:**

| IAM | Command | Result |
|---|---|---|
| New | New | Complete |
| Old | New | IAM answers `Unimplemented`. The command stops with "IAM is too old" and does not report success |
| New | Old | The command cannot see the export blobs. The marker row prevents exit code 0 |

**The marker row.** An old command reads only `ListResealCandidates` of `ModelService`. Without a control, it
reports success while export blobs still need the old key. So IAM adds one row to that list when two
things are true:

- The request does not set `reseals_usage_export`.
- At least one export blob does not use the current key.

**The marker row leaks nothing more.** The caller needs only `ResealModelCredentials`. So the row has no
organization, no target id, no count and no blob, and its generation is 0. It is on the last page, after
the real rows, and does not change the cursor. Its `credential_id` is the text `usage-export-targets`, its
`scope_prn` is the Root PRN, and its provider is `UNSPECIFIED`.

**What an old command does with it** (read in `GW/adapters/model_reseal.rs` and
`GW/application/model_reseal.rs`, and in the first version of the command, `c311532db`):

1. `row_of` cannot read the id, so the row is a `BadRow`. The command counts it as `failed` and continues.
2. A dry run counts each row that it saw. A write run counts the rows of the second list. So `remaining` is
   at least 1 in both.
3. The exit code is 0 only with `remaining: 0`. So it is 3, or 2 after a stop.

The real model credentials are still resealed. The operator sees `cannot read the model credential
usage-export-targets of <Root PRN>`. The runbook already says for such a line: deploy the gateway of the same
release as IAM, and run again. The REST twin of the list cannot set the field, so it always shows the row.

**The runbook is the second control.** Steps 4, 6 and 8 of its section 5 require three blocks in the output.
When the block "usage export targets" is missing, the operator stops, also with exit code 0. Step 3 of that
section grants the second role to the first account, and its check expects the two roles there.

**An archived organization can block a rotation.** When its export blob does not open, the command cannot
reseal it, and IAM refuses Put and Delete there. The repair in the runbook: restore the organization, Delete
the target or Put the secret again, then archive the organization. The export runs while the organization is
live and its target is active.

### 7.12 Capability

`CAPABILITY_GATEWAY_USAGE_EXPORT = 23`, name `gateway.usage.export`, in
`PROTO/common/v1/service_info.proto`. This step adds only the constant. The gateway reports it from step
13, when the store and `usage.organization_exports.enabled` are on.

### 7.13 An archived organization

- The row stays. The route is absent **[Design]**. Restore brings the route back with the same blob.
- **The gateway learns it from the refresh, not from an event.** It can send for at most 30 s more while
  IAM answers. This step adds no event **[Call]**. The same delay exists for model routes today.
- Get, Put and Delete are refused, also for `platform_admin`. To remove the target, restore the
  organization first **[Owner]**.
- The runbook says two things. A restore starts the export again when the target is active. To make the key
  useless while the organization is archived, revoke it in Langfuse.
- A hard delete of the organization row removes the target with the cascade.

### 7.14 Rollback of IAM

The form is section 4.7 of `RUNBOOK-model-credentials.md`. An older IAM does not start on a database with
`m0029`.

1. Stop all IAM pods.
2. Write down the affected organizations. This is the query:

   ```sql
   SELECT org_id, kind, endpoint, public_ref, state FROM usage_export_target ORDER BY org_id;
   ```

3. Drop the table, and delete the `seaql_migrations` row of `m0029_usage_export_target`, in one transaction.
4. Start the old IAM.

- **All targets are lost.** After the next upgrade, each administrator types the endpoint, the public key
  and the secret again. The secret is not in the query result, and nobody can recover it.
- **Open events, only for an IAM from before PR 1.** That IAM does not know
  `iam.policy.usage_export.changed`. Its relay counts each try as a failure and then parks the row
  (`IAM/adapters/events/relay.rs`). Before step 1, wait until this query gives 0:

  ```sql
  SELECT count(*) FROM event_outbox
  WHERE event_type = 'iam.policy.usage_export.changed' AND published_at IS NULL;
  ```

  If it does not become 0, continue. A parked row blocks no other event. The gateway loses only an early
  refresh. Discard the parked rows with the dead-letter procedure.

## 8. Tests

| Class | Place | What it proves |
|---|---|---|
| Seal | `paigasus-model-seal/tests/seal_open.rs` | The AAD bytes are pinned. Each changed field fails. No type opens as another type. A fixed blob still opens |
| Redaction | `paigasus-proto` | `Debug` of each secret, blob and reseal message, and of a request that holds one, shows no value. The same for each domain type of IAM with a secret or a blob |
| Contract pin | `usage_contract.rs`, capability tests in Rust and TypeScript | The fields, the six methods and the name `gateway.usage.export` |
| Rights | `CORE/authz` | The matrix of all roles and the three actions, allowed and denied. Each of the three resealer roles alone permits its own action and not the other two. `org_admin` of A is denied on B. Root asks for the route. The refused list is pinned |
| Put rules | Use case, unit | Each row of the Put table. Each rule of section 7.7, with the limit and the limit plus one. `https://a`, `https://a/` and an upper-case host give one stored text, need no secret again, and the blob opens with the returned text. An endpoint with the OTLP path is refused |
| Table | Postgres | The CHECKs, one row for each organization, the cascade, migration up, down and up again |
| Organization isolation | gRPC, Postgres | The administrator of A cannot get, put, delete or see a target of B. A route for A never has data of B. A blob of A does not open with the AAD of B |
| Secret stays inside | gRPC, Postgres, with captured logs | After Put, replace, a refused Put, Delete and reseal, the known secret is in no answer, audit row, outbox row, error text or log line. The blob is only in the route and the reseal list. The test also finds a planted value, so that it cannot pass empty |
| Agent egress | gRPC | Each of the three actions with the egress mark is refused and audited, also for a caller that has the right |
| Route | gRPC, Postgres | Active gives a blob. None, disabled, archived and unknown give an absent route. Restore gives the same blob. `org_admin` is refused |
| Archived organization | gRPC, Postgres | Get, Put and Delete are refused with `forbidden`, also for `platform_admin`. The same calls work before the archive and after the restore |
| Create again | Postgres | Delete and a new create give another `target_id` and generation 1 |
| Audit and event | Postgres | The exact `detail` keys. The `endpoint` value has no path, for a target with a path. A reseal makes an entry and no event. Row, audit and event commit or roll back together. A Put with no change and an empty Delete write nothing |
| Concurrency | Postgres | A replace during a reseal wins. Two creates give one row |
| Reseal in IAM | Postgres, real seal | Archived and disabled rows are listed. Paging sees each row one time. A wrong key id, generation or `target_id` is refused. A blob for another recipient key is refused with `field = sealed_blob`. The new blob opens with the new key |
| Reseal command | `GW/../tests/model_reseal_cli.rs`, fake IAM | Three stores in the summary. A failed export row gives a non-zero exit code. A dry run writes nothing. An old IAM stops the command. An account with only `model_credential_resealer` gives exit code 2 and the hint |
| Marker row | IAM: gRPC, Postgres. Gateway: the command against a fake IAM | The row exists only without the new field and only with an export blob on an old key. It is on the last page one time. It has no organization, target id or blob. A command that does not know the export store ends with exit code 3, in a dry run and in a write run |
| No key file | gRPC | Each RPC answers `capability-disabled`, also Delete |
| Gateway stubs | gRPC | Both RPCs answer `capability-disabled`, also with no credential. The service info does not have the capability. `gateway_usage_reads_total` does not change |

Each refusal test needs a partner test that permits the same call with the right role. New Postgres test
binaries use the shared server of `paigasus_test_docker` and the nextest group that exists.

**Gates to expect:** codegen drift (Rust, Python, TypeScript), `buf breaking`, `buf format`,
`repo:error-code-single-site`, `repo:nats-permissions`, and `:typecheck` for the new reasons. This
document assumes no change of the Helm chart, because there is no new setting.

## 9. Delivery

Two pull requests **[Owner]**. Each one is green alone and harmless alone.

| PR | Content | Why it is safe alone |
|---|---|---|
| **1. Contracts, rights, seal** (SMA-1179, `feature/sma-1179-usage-export-contracts`) | The proto files, generated code, error reasons and their texts, capability constant, redaction, actions, schema, roles, revision 22, event type, `UsageExportAad`, gateway stubs | No table and no service. The new rights permit nothing that exists |
| **2. Targets and reseal** (SMA-1178, `feature/sma-1178-usage-export-targets`) | `m0029`, repository, use cases, gRPC adapter, audit, event, reseal in IAM and in the gateway command, runbooks | The write path and the rotation arrive together, so no blob exists that the command does not see |

- PR 1 is large in lines because of the generated code. The part to review by hand is small.
- The approved design says one pull request for each sub-issue. This document departs from that.
- **Two issues:** Linear can close an issue when its first pull request merges. So each pull request has its
  own issue. No branch, commit or pull request text names the other issue or the parent issue.
- **Before PR 1 merges:** the test of the credential form with real Langfuse servers (section 7.7). It passed
  on 2027-01-02.
- **Rollout:** IAM first, then the gateway. Update the gateway before the next key rotation.
- **Runbooks in PR 2:** `RUNBOOK-model-credentials.md` (reseal with three blocks, the
  extra grant, minimum versions, an archived organization, rollback over `m0029`) and `RUNBOOK-gateway-usage.md` (how to set and remove a target with the API).

## 10. Left to the builder

- Names of modules, ports, constraints and test files.
- The exact text of errors and log lines, within section 7.8.
- Whether the sealer port gets a method or becomes two ports.
- Whether `validate_url` and `audit_url` move to a shared module or stay where they are.
- How much of the reseal loop of the models is shared.
- The order of the tasks inside one pull request.

## 11. Changes after the challenge

**Folded in**

| Item | Section |
|---|---|
| IAM answers `forbidden`. `invalid-prn`, `prn-mismatch` and the `sealed_blob` case have rows | 7.8 |
| The endpoint is normalized, in one stored form | 7.3, 7.6, 7.7 |
| The marker row for an old command, and three blocks in the runbook | 7.3, 7.11 |
| The path rule for the endpoint, and the outcome `REJECTED` | 7.4, 7.7 |
| The criterion and the time of the test with real servers | 7.7, 9 |
| The limits of the egress refusal, and the task for step 13 | 7.4, 7.5 |
| The pinned lists, and the behaviour of the stubs | 7.4 |
| The rule to read the status, and `target_id` in the status table | 7.1, 7.4 |
| A disabled target cannot be tested | 7.4 |
| Secrets in memory, and the production wiring | 7.6 |
| Who can read and replace a blob | 7.5 |
| The organization of the request in the AAD | 7.3 |
| The meaning of each route answer for the gateway | 7.6 |
| Known limits: the stale form, and Delete without a key file | 7.6, 7.8 |
| The rollback, and a rotation with an archived organization | 7.11, 7.14 |
| Two issues for two pull requests | 9 |

**Decisions of the owner (2027-01-02)**

| Decision | Section |
|---|---|
| One secret plus the project id, with a test on real servers before PR 1 merges. Replaced by the next row | 7.7 |
| After the test: Basic authentication with a public key and the secret key. No project id in the target | 7.7 |
| The target of an archived organization stays until restore | 7.13 |
| Two pull requests, SMA-1179 and SMA-1178 | 9 |
| A new action and a new role for the reseal. The owner refused `ResealModelCredentials`, because its name would mislead | 6.3, 7.5, 7.8, 7.11 |

**Departure from the parent design**

The parent design named the column `project_ref`, the header `langfuse-project-id` and a Bearer token. The
test with own servers showed that this form does not work on v3. This document uses the column
`public_ref`, no project header and Basic authentication.

**Rejected or corrected**

- **"The holder of the reseal right can read all export blobs."** The list shows only blobs that do not
  use the current key. Section 7.5 has the exact limits.
- **"An older generation means a status from before the last key change."** A reseal also increases the
  generation. Section 7.4 keeps the rule with this note.
