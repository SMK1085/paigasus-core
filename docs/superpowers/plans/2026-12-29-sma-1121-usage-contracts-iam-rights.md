# Usage contracts and IAM rights (SMA-1121) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the read contract of the gateway usage record and the two rights that guard it. Add the
IAM fields that name the team, the project, the service account and the key of a call.

**Architecture:** The contract is `paigasus.gateway.v1.UsageService`. No service implements it here.
IAM gets two read actions with their roles. Two IAM answers get additive fields, so the gateway needs
no new call on the request path.

**Tech Stack:** protobuf with buf, Rust (tonic, prost, SeaORM, Cedar), TypeScript (protobuf-es),
Python (betterproto2).

**Spec:** `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, sections 3
("Attribution"), 5 and 7.

**Order:** Merge this pull request before SMA-1124. Both change `models.proto`, the generated `iam/v1`
files and the IAM model mapping. SMA-1124 can be built at the same time, but it rebases and generates
again. Task 11 of SMA-1122 also waits for this pull request. SMA-1123 is independent.

## Global Constraints

- Write only the key SMA-1121 in commit messages and in the pull request. Do not write the key of the
  parent issue. Linear closes a parent on the first pull request that names it.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: `feat(contracts): …` or `feat(rs): …`, each line 100 characters or less, with the
  attribution trailer of your session. No `--no-verify`, no amend followed by reset.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- **This plan has no migration.** `m0028` belongs to SMA-1124.
- **Only this plan changes the starter policy.** `STARTER_POLICY_REVISION` goes from 19 to 20. If
  `main` already has 20, use the next number and tell the coordinator.
- Generate only with `moon run contracts:generate --force`. Never run a bare `buf generate`. Never
  edit a generated file. Commit the Rust, the Python and the TypeScript output together.
- After a generation, run `git status`. If
  `ts/packages/paigasus-proto/src/generated/google/rpc/error_details_pb.ts` is deleted, a BSR rate
  limit caused it. Restore it with `git checkout -- <file>`, and generate again later.
- Gates that this plan touches: `contracts:lint`, `contracts:fmt`, `contracts:breaking` (all changes
  are additive), the codegen drift check of `ci.yml`. Gates that must stay as they are:
  `repo:error-code-single-site` (no new error code), `repo:pyo3-stub-drift`, `repo:helm-render`,
  `repo:observability-drift`, `repo:input-liveness`.
- `contracts:breaking` reads `../.git`, which is a file in a git worktree. In a worktree, run this in
  `contracts/`: `buf breaking --against "$(git rev-parse --path-format=absolute
  --git-common-dir)#branch=main,subdir=contracts"`. The local `main` must be up to date.
- A test literal of a changed proto message gets `..Default::default()`, not the new fields.

## Parallel task map

| Wave | Tasks | Reason |
|---|---|---|
| 1 | 1 contract and capability, 3 actions and roles | No shared file |
| 2 | 2 attribution fields | Generates the same Rust descriptor and index files as Task 1 |
| 3 | 4 key labels, 5 scope names | Both use Task 2. 4 changes the authentication path, 5 the model path |
| 4 | 6 runbook and full check | Needs all |

## Review Focus

1. A request field that lets a client select the view of another person. There must be none. Task 1.
2. `ReadOwnUsage` on a role that is not `org_member`, or an action that counts as a write. Task 3.
3. A name lookup that fails: the key must still authenticate. Task 4.
4. A Redis entry that an older IAM wrote: it must still decode. Task 4.
5. The names of an archived team, or of a project in another organization. Task 5.

---

### Task 1: `usage.proto` and the capability

**Files:**
- Create: `contracts/proto/paigasus/gateway/v1/usage.proto`
- Create: `rs/crates/libs/paigasus-proto/tests/usage_contract.rs`
- Modify: `contracts/proto/paigasus/common/v1/service_info.proto`,
  `rs/crates/libs/paigasus-proto/src/capability.rs`,
  `ts/packages/paigasus-discovery/src/types.ts`
- Test: `ts/packages/paigasus-proto/src/capability.test.ts`,
  `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`
- Generated: the three `generated/` directories

**Interfaces:**
- Produces: the contract below. Copy names and numbers exactly. SMA-1122 uses the same names for its
  Rust enums (`UsageKind`, `UsageOutcome`, `UsageSource`, `CostStatus`) and record fields.
- Produces: `CAPABILITY_GATEWAY_USAGE = 20`, wire key `gateway.usage`. No service advertises it yet.
  A later sub-issue adds it to the gateway descriptor. Do not change `dev-world.ts`.
- `UsageExportService` and the export capability belong to a later sub-issue. Do not add them.

```proto
syntax = "proto3";

package paigasus.gateway.v1;

import "google/protobuf/timestamp.proto";

// The usage of the model calls of one scope. The caller sends a Bearer token or an API key.
// The gateway selects the view: ReadUsage gives the scope, ReadOwnUsage gives the calls of the caller.
service UsageService {
  rpc GetUsageReport(GetUsageReportRequest) returns (GetUsageReportResponse);
  rpc ListUsageFacets(ListUsageFacetsRequest) returns (ListUsageFacetsResponse);
  rpc ListUsageRecords(ListUsageRecordsRequest) returns (ListUsageRecordsResponse);
  rpc GetUsageRecord(GetUsageRecordRequest) returns (GetUsageRecordResponse);
}

enum UsageKind { USAGE_KIND_UNSPECIFIED = 0; USAGE_KIND_MODEL = 1; USAGE_KIND_JUDGE = 2; }
// UNSPECIFIED is the same as USER.
enum UsageCalls { USAGE_CALLS_UNSPECIFIED = 0; USAGE_CALLS_USER = 1; USAGE_CALLS_SYSTEM = 2; USAGE_CALLS_ALL = 3; }
enum UsageOutcome {
  USAGE_OUTCOME_UNSPECIFIED = 0;
  USAGE_OUTCOME_SUCCEEDED = 1;
  USAGE_OUTCOME_UPSTREAM_ERROR = 2;
  USAGE_OUTCOME_GATEWAY_ERROR = 3;
  USAGE_OUTCOME_CANCELLED = 4;
  USAGE_OUTCOME_REFUSED = 5;
}
enum UsageSource { USAGE_SOURCE_UNSPECIFIED = 0; USAGE_SOURCE_REPORTED = 1; USAGE_SOURCE_ESTIMATED = 2; USAGE_SOURCE_NONE = 3; }
enum CostStatus { COST_STATUS_UNSPECIFIED = 0; COST_STATUS_PRICED = 1; COST_STATUS_NO_PRICE = 2; COST_STATUS_NO_TOKENS = 3; }
enum UsageVisibility { USAGE_VISIBILITY_UNSPECIFIED = 0; USAGE_VISIBILITY_SCOPE = 1; USAGE_VISIBILITY_OWN = 2; }
enum UsageDimension {
  USAGE_DIMENSION_UNSPECIFIED = 0;
  USAGE_DIMENSION_MODEL = 1;
  USAGE_DIMENSION_API_KEY = 2;
  USAGE_DIMENSION_TEAM = 3;
  USAGE_DIMENSION_PROJECT = 4;
  USAGE_DIMENSION_PRINCIPAL = 5;
}
enum UsageBucket { USAGE_BUCKET_UNSPECIFIED = 0; USAGE_BUCKET_HOUR = 1; USAGE_BUCKET_DAY = 2; }

// Filters that a report, the facets and the record list share. An empty string means "no filter".
message UsageFilter {
  UsageCalls calls = 1;
  string team_id = 2;
  string project_id = 3;
  string api_key_id = 4;
  string principal_prn = 5;
  string model_name = 6;
}

message UsageTotals {
  int64 requests = 1;
  int64 succeeded = 2;
  int64 upstream_errors = 3;
  int64 gateway_errors = 4;
  int64 cancelled = 5;
  int64 refused = 6;
  int64 input_tokens = 7;
  int64 output_tokens = 8;
  int64 cache_read_tokens = 9;
  int64 cache_write_tokens = 10;
  // USD, as decimal text. Absent when no request is priced. Never "0" for a missing price.
  optional string cost_usd = 11;
  // The part of cost_usd that comes from estimated requests.
  optional string estimated_cost_usd = 12;
  int64 priced_requests = 13;
  int64 no_price_requests = 14;
  int64 estimated_requests = 15;
}

message UsagePoint { google.protobuf.Timestamp start = 1; UsageTotals totals = 2; }

message UsageBreakdownRow {
  // The model id, key id, team id, project id or principal PRN. Empty when the value is not known.
  string id = 1;
  string name = 2; // for a key: the service account name
  string key_prefix = 3; // API_KEY only
  UsageTotals totals = 4;
}

message UsageBreakdown {
  UsageDimension dimension = 1;
  repeated UsageBreakdownRow rows = 2;
  // The sum of all rows that are not in `rows`. Absent when `rows` is complete.
  UsageTotals other = 3;
}

message UsageLosses {
  bool some_missing = 1;
  // Absent in the OWN view, because the number counts the calls of all people.
  optional int64 records = 2;
}

message GetUsageReportRequest {
  string scope_prn = 1; // an organization, a team or a project
  google.protobuf.Timestamp since = 2; // inclusive
  google.protobuf.Timestamp until = 3; // exclusive, at most 366 days after since
  UsageFilter filter = 4;
  repeated UsageDimension breakdowns = 5;
  int32 breakdown_limit = 6; // 0 means 10, at most 50
}

message GetUsageReportResponse {
  UsageVisibility visibility = 1;
  repeated UsageKind included_kinds = 2;
  UsageBucket bucket = 3; // HOUR up to 48 hours, else DAY (UTC)
  UsageTotals totals = 4;
  repeated UsagePoint series = 5; // each bucket of the range, also an empty one
  repeated UsageBreakdown breakdowns = 6;
  UsageLosses losses = 7;
  // The system calls that `calls = USER` left out. Absent in the OWN view.
  optional int64 excluded_system_requests = 8;
}

message UsageFacet { string id = 1; string name = 2; string key_prefix = 3; }

message ListUsageFacetsRequest {
  string scope_prn = 1;
  google.protobuf.Timestamp since = 2;
  google.protobuf.Timestamp until = 3;
  UsageCalls calls = 4;
}

message ListUsageFacetsResponse {
  UsageVisibility visibility = 1;
  repeated UsageKind included_kinds = 2;
  repeated UsageFacet models = 3; // at most 200 of each
  repeated UsageFacet api_keys = 4;
  repeated UsageFacet teams = 5;
  repeated UsageFacet projects = 6;
}

message ListUsageRecordsRequest {
  string scope_prn = 1;
  google.protobuf.Timestamp since = 2;
  google.protobuf.Timestamp until = 3;
  UsageFilter filter = 4;
  UsageOutcome outcome = 5;
  bool only_no_price = 6;
  bool only_estimated = 7;
  string request_id = 8;
  int32 page_size = 9; // 0 means 50, at most 200
  string page_token = 10; // opaque, valid only with the same scope and filters
}

message ListUsageRecordsResponse {
  UsageVisibility visibility = 1;
  repeated UsageKind included_kinds = 2;
  repeated UsageRecord records = 3; // newest first
  string next_page_token = 4; // empty on the last page
  UsageLosses losses = 5;
}

message GetUsageRecordRequest { string scope_prn = 1; string id = 2; }

message GetUsageRecordResponse {
  UsageVisibility visibility = 1;
  repeated UsageKind included_kinds = 2;
  UsageRecord record = 3;
}

// One model call. It never holds a prompt, an answer or the text of an upstream error.
message UsageRecord {
  string id = 1;
  google.protobuf.Timestamp occurred_at = 2;
  UsageKind kind = 3;
  string parent_id = 4;
  string org_id = 5;
  string team_id = 6;
  string project_id = 7;
  string principal_prn = 8;
  string api_key_id = 9;
  string endpoint = 10;
  bool stream = 11;
  string model_name = 12;
  string model_id = 13;
  string model_credential_id = 14;
  optional int64 credential_generation = 15;
  string provider = 16;
  string vendor_model = 17;
  UsageOutcome outcome = 18;
  optional int32 http_status = 19;
  string error_code = 20;
  UsageSource usage_source = 21;
  bool usage_asked = 22;
  // Absent means that the vendor did not report the number. The four numbers do not overlap.
  optional int64 input_tokens = 23;
  optional int64 output_tokens = 24;
  optional int64 cache_read_tokens = 25;
  optional int64 cache_write_tokens = 26;
  // USD for one million tokens, at the time of the call, as decimal text.
  optional string price_input = 27;
  optional string price_output = 28;
  optional string price_cache_read = 29;
  optional string price_cache_write = 30;
  optional string cost_usd = 31;
  CostStatus cost_status = 32;
  int64 duration_ms = 33;
  optional int64 first_byte_ms = 34;
  string request_id = 35;
  string correlation_id = 36;
  string team_name = 37;
  string project_name = 38;
  string principal_name = 39;
  string key_prefix = 40;
}
```

Write each message over several lines. `buf format -w` sets the layout. A string field that has no
value is empty.

- [ ] **Step 1: Write the failing tests**

```rust
// usage_contract.rs: decode paigasus::gateway::v1::FILE_DESCRIPTOR_SET, as agents_smoke.rs does
#[test]
fn no_request_field_selects_the_view() {
    for name in ["GetUsageReportRequest", "ListUsageFacetsRequest", "ListUsageRecordsRequest", "GetUsageRecordRequest"] {
        let fields = field_names(name);
        assert!(fields.contains(&"scope_prn".to_owned()), "{name}");
        for word in ["visibility", "own", "view", "org_id"] {
            assert!(!fields.iter().any(|f| f == word), "{name} has {word}");
        }
    }
}

#[test]
fn the_service_has_the_four_reads() {
    assert_eq!(method_names("UsageService"), ["GetUsageReport", "ListUsageFacets", "ListUsageRecords", "GetUsageRecord"]);
}

#[test]
fn a_missing_cost_and_a_zero_cost_are_different() {
    assert_eq!(UsageTotals::default().cost_usd, None);
    assert_eq!(UsageRecord::default().input_tokens, None);
}
```

`field_names` and `method_names` are helpers of this file. The other cases:

- `capability.rs`, in `the_registry_spells_the_adr_keys_exactly`:
  `assert_eq!(Capability::GatewayUsage.as_wire_key().unwrap(), "gateway.usage");`
- `capability.test.ts`: the same case, and `toHaveLength(20)` becomes `toHaveLength(21)`.
- `vocabulary.test.ts`: `'gateway.usage'` in the declared list.

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-proto` in `rs/`. Expected: FAIL, because
  `UsageTotals` and `Capability::GatewayUsage` do not exist.
- [ ] **Step 3: Implement.** Write the proto. In `service_info.proto`, add
  `CAPABILITY_GATEWAY_USAGE = 20;` after `CAPABILITY_AGENTS_EXTERNAL`. Its comment starts with
  `"gateway.usage" —`, because a reader of the file gets the key from there. Generate. Change
  `ALL: [Capability; 19]` to 20 entries, and the match of
  `adding_a_capability_forces_updating_these_tests`. Add `'gateway.usage'` to `CapabilityKey`.
- [ ] **Step 4: Verify**

```bash
moon run contracts:lint contracts:fmt contracts:breaking contracts:generate --force
(cd rs && cargo nextest run -p paigasus-proto)
pnpm -C ts/packages/paigasus-proto exec vitest run
pnpm -C ts/packages/paigasus-discovery exec vitest run
```

Expected: PASS. A second generation changes no file.
- [ ] **Step 5: Commit.** `feat(contracts): add the usage read contract and its capability (SMA-1121)`

---

### Task 2: The attribution fields in the IAM contract

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto`, `contracts/proto/paigasus/iam/v1/models.proto`
- Modify: each full struct literal of the two messages in `rs/crates/services/paigasus-iam`,
  `paigasus-gateway` and `paigasus-agent-host`
- Generated: the three `generated/` directories

**Interfaces:**
- Produces, in `IntrospectApiKeyResponse`: `string principal_name = 8;` (the service account name) and
  `string key_prefix = 9;` (the display prefix of the key, never the token).
- Produces, in `GetScopeModelRoutesResponse`: `string team_id = 3;`, `string team_name = 4;` and
  `string project_name = 5;`. They describe the scope of the request. `team_id` is a uuid, also for a
  project scope. Each one is empty when it does not apply or when an older IAM answers.

- [ ] **Step 1: Write the failing test** in `rs/crates/libs/paigasus-proto/tests/usage_contract.rs`

```rust
#[test]
fn the_attribution_fields_are_additive() {
    use paigasus_proto::paigasus::iam::v1::{GetScopeModelRoutesResponse, IntrospectApiKeyResponse};
    let old = IntrospectApiKeyResponse { key_id: "k".into(), ..Default::default() };
    assert_eq!((old.principal_name.as_str(), old.key_prefix.as_str()), ("", ""));
    let scope = GetScopeModelRoutesResponse::default();
    assert_eq!((scope.team_id.as_str(), scope.team_name.as_str(), scope.project_name.as_str()), ("", "", ""));
}
```

- [ ] **Step 2: Run it.** Expected: a compile error for the missing fields.
- [ ] **Step 3: Implement.** Add the fields with a comment that says when each one is empty. Generate.
  Then run `cargo check --workspace --all-targets` and add `..Default::default()` to each literal that
  the compiler names. The production mapping in `src/adapters/grpc/convert.rs` and
  `src/adapters/grpc/models.rs` of IAM sets the new fields to empty text here, with no default. Tasks 4
  and 5 fill them.
- [ ] **Step 4: Verify** with `cargo check --workspace --all-targets`, the test of step 1 and
  `moon run contracts:breaking contracts:lint contracts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(contracts): add the names of a caller to two IAM answers (SMA-1121)`

---

### Task 3: `ReadUsage` and `ReadOwnUsage`

**Files (all in `rs/crates/libs/paigasus-iam-core/src/authz/`):**
- Modify and test: `action.rs`, `schema.rs`, `roles.rs`

**Interfaces:**
- Produces: `Action::ReadUsage` and `Action::ReadOwnUsage`, wire names `"ReadUsage"` and
  `"ReadOwnUsage"`. Both are reads. Neither is refused for agent egress.
- Schema: both apply to the principals and the resources of `ReadModels` (Root, Organization, Team,
  Project). The gateway asks `ReadOwnUsage` only on an organization.
- Roles: `ReadUsage` in `ORG_ADMIN_ACTIONS`, `TEAM_ADMIN_ACTIONS` and `PROJECT_ADMIN_ACTIONS`.
  `ReadOwnUsage` in `ORG_MEMBER_ACTIONS` only. `platform_admin` holds each action already.
- `STARTER_POLICY_REVISION = 20`.

- [ ] **Step 1: Write the failing tests**

```rust
// action.rs
#[test]
fn the_usage_actions_are_reads_and_round_trip() {
    for (action, wire) in [(Action::ReadUsage, "ReadUsage"), (Action::ReadOwnUsage, "ReadOwnUsage")] {
        assert_eq!(action.as_wire(), wire);
        assert!(!action.is_write());
        assert!(!action.refused_for_agent_egress());
        assert!(Action::ALL.contains(&action));
    }
}
// roles.rs
#[test]
fn only_administrators_read_the_usage_of_a_scope() {
    for (role, actions) in [("org_admin", ORG_ADMIN_ACTIONS), ("team_admin", TEAM_ADMIN_ACTIONS), ("project_admin", PROJECT_ADMIN_ACTIONS)] {
        assert!(actions.contains(&Action::ReadUsage), "{role}");
        assert!(!actions.contains(&Action::ReadOwnUsage), "{role}");
    }
    assert!(ORG_MEMBER_ACTIONS.contains(&Action::ReadOwnUsage) && !ORG_MEMBER_ACTIONS.contains(&Action::ReadUsage));
    for actions in [TEAM_MEMBER_ACTIONS, PROJECT_MEMBER_ACTIONS, GATEWAY_USER_ACTIONS] {
        assert!(!actions.contains(&Action::ReadUsage) && !actions.contains(&Action::ReadOwnUsage));
    }
}
```

Add these rows to `starter_policy_table`, in the form of its other cases:

| Role and scope | Action | Resource | Expect |
|---|---|---|---|
| `org_admin` at `org_o` | `ReadUsage` | `org_o`, `team_o`, `project_in_o` | allow |
| `org_admin` at `org_o` | `ReadUsage` | `org_other` | deny |
| `team_admin` at `team_o` | `ReadUsage` | `team_o` | allow |
| `team_admin` at `team_o` | `ReadUsage` | `org_o` | deny |
| `project_admin` at `project_in_o` | `ReadUsage` | `project_in_o` | allow |
| `project_admin` at `project_in_o` | `ReadUsage` | `team_o` | deny |
| `org_member` at `org_o` | `ReadOwnUsage` | `org_o` | allow |
| `org_member` at `org_o` | `ReadUsage` | `org_o` | deny |
| `gateway_user` at `org_o` | both | `org_o` | deny |
| `org_admin` at `archived_org` | `ReadUsage` | `archived_org` | allow |

In `all_covers_every_variant`, change 77 to 79. In `org_member_holds_exactly_its_reads`, add
`ReadOwnUsage`. In the schema tests, add one policy for each action that must validate.

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam-core`. Expected: a compile error.
- [ ] **Step 3: Implement.** Set the revision to 20 and add its line to the doc list:
  "`20`: SMA-1121 added `ReadUsage` (administrators) and `ReadOwnUsage` (`org_member`)."
- [ ] **Step 4: Pin the content.** Run the test
  `starter_policy_content_is_pinned_to_the_declared_revision`. It fails and prints the new hash. Copy it
  to `EXPECTED_STARTER_CONTENT_HASH`. Then check that the change of the policy text holds only the two
  actions. Run all tests of the crate again. Expected: PASS.
- [ ] **Step 5: Check the stored policies.** Run
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test authz_bootstrap --test
  authz_policy_store --test authz_schema`. It needs Docker. Expected: PASS.
- [ ] **Step 6: Commit.** `feat(rs): add the usage read actions to IAM (SMA-1121)`

---

### Task 4: The service account name and the key prefix

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authn.rs`
- Modify, in `rs/crates/services/paigasus-iam/src/`: `application/authenticate_api_key.rs`,
  `adapters/api_keys/cache.rs`, `adapters/grpc/convert.rs`, `adapters/http/dto.rs`,
  `adapters/http/mod.rs`
- Test: the test modules of these files, `tests/api_key_auth.rs`, `tests/api_key_cache_redis.rs`

**Interfaces:**
- Consumes: `principal_name` and `key_prefix` of `IntrospectApiKeyResponse` (Task 2).
- Produces: `Credential::ApiKey { key_id, expires_at, scope_prn, key_prefix: String, principal_name:
  String }` in iam-core.
- Produces: `CachedValidation` with `key_prefix: String` and `principal_name: String`. The private
  `WireValidation` has both with `#[serde(default)]`.
- `AuthenticateApiKey` gets `accounts: Arc<dyn ServiceAccountRepository>` as its last constructor
  argument. The prefix comes from `ApiKey.prefix`, the name from `ServiceAccountRepository::find`.
- Rules: IAM reads the name only on a cache miss. An error or a missing row gives an empty name and one
  `warn` line with the principal PRN and no name. The key still authenticates. A new name shows after
  the cache entry ends.
- The REST answer `IntrospectApiKeyResponseDto` gets the same two fields.

- [ ] **Step 1: Write the failing tests**

```rust
// authenticate_api_key.rs, with the fakes of its test module
// 1. a_key_carries_its_prefix_and_the_account_name
assert_eq!((key_prefix.as_str(), principal_name.as_str()), (issued.prefix.as_str(), "ci-runner"));
// 2. a_cache_hit_does_not_read_the_account: two calls, one read
assert_eq!(accounts.finds(), 1);
// 3. a_failed_name_read_does_not_refuse_the_key: the repository answers an error
assert!(result.is_ok());
assert_eq!(principal_name, "");
// cache.rs: an_entry_of_an_older_version_still_decodes
// Take the JSON of a WireValidation, remove the two keys, decode it.
assert_eq!((v.key_prefix.as_str(), v.principal_name.as_str()), ("", ""));
// convert.rs
assert_eq!((pb.principal_name.as_str(), pb.key_prefix.as_str()), ("ci-runner", "pgs_sk_0190a1b2"));
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam authenticate_api_key cache convert`. Expected:
  a compile error.
- [ ] **Step 3: Implement.** The compiler names each literal of `Credential::ApiKey` and
  `CachedValidation`. A pattern that does not need the fields uses `..`. In `authorize` and audit code,
  do not write the name to a log or an audit row.
- [ ] **Step 4: Run** the tests again, then
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test api_key_auth --test
  api_key_cache_redis`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): name the service account and the key in introspection (SMA-1121)`

---

### Task 5: The team and the names of a scope

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/model_registry/mod.rs`, `resolve.rs`
- Modify, in `rs/crates/services/paigasus-iam/src/`: `adapters/persistence/pg_model_registry.rs`,
  `application/fakes.rs`, `application/models/routes.rs`, `adapters/grpc/models.rs`,
  `adapters/http/models.rs`
- Modify: the `RouteSet` literals of `paigasus-gateway` (`tests/models_list.rs`,
  `tests/support/model_iam.rs`, `src/application/model_routes/select.rs`)
- Test: `tests/model_registry_pg.rs`, `tests/grpc_models.rs`, `tests/http_models.rs`

**Interfaces:**
- Consumes: `team_id`, `team_name` and `project_name` of `GetScopeModelRoutesResponse` (Task 2).
- Produces, in `paigasus_iam_core::model_registry`. SMA-1122 uses this type in the gateway:

```rust
/// The team and the display names of a caller scope. Each value is `None` when it does not apply.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ScopeNames {
    pub team_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub project_name: Option<String>,
}
```

- `RouteSet` and `ScopeModelRoutes` get `pub scope_names: ScopeNames`. The signature of
  `scope_route_set` does not change. The full `route_set` of an organization leaves the default.
- The values come from the SQL of `live_caller_query`, in the same snapshot as the routes. No second
  query. Team scope: `t.id`, `t.name`. Project scope: `p.team_id`, `t.name`, `p.name`. Organization
  scope: the default. A scope that is not live gives the default.

- [ ] **Step 1: Write the failing tests** (Docker, in `model_registry_pg.rs`)

```rust
// scope_route_set_names_the_team_and_the_project
assert_eq!(project_set.scope_names, ScopeNames { team_id: Some(team), team_name: Some("Search".into()), project_name: Some("Indexer".into()) });
assert_eq!(team_set.scope_names, ScopeNames { team_id: Some(team), team_name: Some("Search".into()), project_name: None });
assert_eq!(org_set.scope_names, ScopeNames::default());
// Extend scope_route_set_follows_a_project_to_its_new_team: the names are those of the new team.
// Extend scope_route_set_is_empty_for_a_scope_that_is_not_live:
assert_eq!(set.scope_names, ScopeNames::default());
```

In `grpc_models.rs` and `http_models.rs`, assert the three fields for a project scope, and empty text
(gRPC) or an absent key (HTTP) for an organization scope. In the fixture `worst_case_scope_routes`,
set two names of the maximum length. The size test
`the_routes_of_one_project_caller_fit_the_gateway_decode_limit` must stay green.

- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test
  model_registry_pg --test grpc_models --test http_models`. Expected: a compile error.
- [ ] **Step 3: Implement.** The fake repository in `fakes.rs` returns the same values as the SQL.
- [ ] **Step 4: Run** the three tests, `cargo nextest run -p paigasus-iam-core -p paigasus-gateway` and
  the size test. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): send the team and the names of a scope with its routes (SMA-1121)`

---

### Task 6: Runbook and the full check

**Files:**
- Modify: `docs/ops/RUNBOOK-model-credentials.md`, sections 1.1 and 12.2

- [ ] **Step 1: Write.** Section 1.1: the answer now holds the team and the names of the scope, and an
  older gateway ignores them. Section 12.2: the two actions and their roles. Say that no page reads them
  yet. Say that a rollback of IAM does not remove the actions from the stored policies.
- [ ] **Step 2: Full check**

```bash
moon run contracts:lint contracts:fmt contracts:breaking
moon run contracts:generate --force && git status --short   # no change
(cd rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings)
(cd rs && cargo nextest run -p paigasus-proto -p paigasus-iam-core -p paigasus-gateway -p paigasus-agent-host)
(cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam)
for p in proto discovery console-core sdk; do pnpm -C ts/packages/paigasus-$p exec tsc --noEmit && pnpm -C ts/packages/paigasus-$p exec vitest run; done
pnpm -C ts exec prettier --check packages/paigasus-discovery packages/paigasus-proto/src/capability.test.ts
(cd py && uv run pytest packages/paigasus-proto)
/bin/bash ci/affected-graph/run.sh
moon run repo:error-code-single-site
```

Expected: all green. `ci/affected-graph/run.sh` needs the system bash 3.2 on this Mac.
- [ ] **Step 3: Commit.** `docs(repo): describe the usage rights and the scope names (SMA-1121)`
