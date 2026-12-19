# SMA-917 PR 1: Tool grants in IAM — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** IAM stores tool grants per team, project and API key, generates Cedar `forbid` rules from them, and serves them merged into `GetCompiledToolPolicies` with no gateway code change.

**Architecture:** A pure domain layer in `paigasus-iam-core` (`tool_grant/`) computes effective tools, validates saves and generates the rules. The IAM service stores grants and generated versions in new tables, regenerates in the transaction of every cause (grant save, `CreateProject`, catalog write, generator revision) under the per-org `tool_grant_state` row lock, and merges the live grants text into the tenant set on read with the served version `(tenant << 32) | grants`.

**Tech Stack:** Rust (edition 2024, rust-version 1.95), tonic/prost, SeaORM + raw SQL on Postgres, cedar-policy 4.14, `paigasus-kernel` tool policy compile, buf (Rust/TS/Py codegen), cargo nextest, Docker-backed IAM suites.

**Spec:** `docs/superpowers/specs/2026-12-17-sma-917-team-key-tool-grants-design.md`

## Global Constraints

- The gateway code does not change. Only gateway test files change (`tests/tool_policy_iam_source.rs`, `tests/perf.rs`).
- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- Commits are conventional with a workspace scope (`feat(rs): …`, `feat(contracts): …`, `test(rs): …`, `docs(repo): …`) and end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Every shell step first runs `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Served version: `served = (tenant_version << 32) | grants_version`. Both parts must stay below `2^32` (`VERSION_PART_LIMIT = 1 << 32`).
- No live tenant set: the answer is unchanged — `version` 0, an empty `org_id`, no rules. Grants are not served then.
- `STARTER_POLICY_REVISION` goes from 13 to 14, with a new `EXPECTED_STARTER_CONTENT_HASH`.
- `TOOL_SCHEMA_REVISION` stays 3. The probe and the generator validate against `tenant_schema_json` at revision 3.
- `limits.max_grant_bytes` default: 512 KiB (`524_288`). `max_result_bytes` default: 3 MiB (`3_145_728`). The tonic decode limit: 4 MiB (`4_194_304`).
- `@id` prefix `grant/` is reserved. Rule ids: `grant/team/<uuid>`, `grant/project/<uuid>`, `grant/keys/<n>`.
- Lock order: tenant `tool_policy_state` row first, then `tool_grant_state` row. No path takes them in the other order.
- An empty emitted name list gives a rule with no `unless` clause. `action in []` is never emitted.
- New rejection codes: `tool-grant-unknown-tool`, `tool-grant-exceeds-parent`, `tool-grant-subject-invalid`, `tool-grant-subject-archived`, `tool-grant-set-too-large`. Conflicts reuse `tool-policy-version-conflict`. The `grant/` prefix rejection reuses `tool-policy-id-invalid`.
- Event: `iam.policy.tool_set.published` with `version` = the new served version. No new NATS subject.
- Audit actions: `PutToolGrant`, `DeleteToolGrant`.
- Docker-backed IAM suites need `PAIGASUS_REQUIRE_DOCKER=1` when run with a filter.
- `repo:error-code-single-site` scans every `src/**/*.rs` file. In `src/**`, outside the error-registry MANIFEST files, compare with `RejectionReason::X` or `.code()`. Never write a code string such as `"tool-grant-exceeds-parent"` there. Literals are allowed only under `tests/`. Tasks 13 to 20 run `python3 ci/error-registry/check.py --single-site` in Step 4.

## Review Focus

1. **Name spelling.** A client sends `GitHub.Create_Issue` or a name with spaces, not the `name_key`. Pinned in Task 16 by `put_canonicalises_names_to_name_keys`.
2. **Cedar escaping.** A PRN or key id with `"`, `\` or non-ASCII text breaks the rule text. Pinned in Task 6 by `cedar_string_escapes_quote_backslash_and_unicode` (it also parses the output with cedar).
3. **No live tenant set, but grants exist.** The answer must stay version 0 with no `grant/` text. Pinned in Task 18 by `no_live_tenant_set_serves_version_zero_and_no_grant_rules`.
4. **ABA after delete and re-create.** A stale client holds the revision of a deleted grant. Pinned in Task 16 by `a_recreated_grant_never_reuses_a_revision`.
5. **A pre-rollout raw version in `version = Some(v)`.** `v = 3` (tenant part 0) must give `tool-policy-version-not-found`, not tenant version 3. Pinned in Task 18 by `a_raw_pre_rollout_version_is_not_found`.

---

## File Structure

**contracts/**
- `contracts/proto/paigasus/iam/v1/iam.proto` — three RPCs, the grant messages and enums, the served-version comment on `GetCompiledToolPoliciesResponse`.
- `contracts/proto/paigasus/common/v1/error.proto` — reasons 71 to 75.
- Generated (commit as produced): `rs/crates/libs/paigasus-proto/src/generated/**`, `ts/packages/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`.
- `rs/crates/libs/paigasus-proto/src/error.rs` — the registry mirror (130 to 135 reasons).

**rs/crates/libs/paigasus-iam-core/**
- `src/tool_grant/mod.rs` — model types, served-version functions, re-exports.
- `src/tool_grant/ports.rs` — `ToolGrantRepository`, `ToolGrantsHook`, `GrantHookError`.
- `src/tool_grant/effective.rs` — the effective-tools function and the blocking level.
- `src/tool_grant/validate.rs` — the save validator.
- `src/tool_grant/generate.rs` — the generator, `TOOL_GRANT_GENERATOR_REVISION`, Cedar string escaping, reserved-id scan.
- `src/lib.rs` — `pub mod tool_grant;`.
- `src/authz/action.rs`, `src/authz/roles.rs`, `src/authz/schema.rs` — two new actions, starter roles, revision 14.
- `tests/tool_grant_probe.rs` — the strict-validation probe (kept as a regression test).
- `tests/tool_grant_kernel.rs` — the kernel-level decision tests.

**rs/crates/services/paigasus-iam/**
- `src/adapters/persistence/migration/m0021_tool_grants.rs` + `migration/mod.rs` — five tables, backfill, `grant/` check.
- `src/adapters/persistence/pg_tool_grants.rs` + `persistence/mod.rs` — `PgToolGrants`.
- `src/adapters/persistence/pg_tool_policies.rs` — refuse a tenant version at or above `2^32`; `model_to_tool` becomes `pub(super)`.
- `src/application/tool_policies/grants.rs` — `GrantRegenerator`, the `ToolGrantsHook` impl, the generator-revision sweep.
- `src/application/tool_policies/grant_rpcs.rs` — `put_tool_grant`, `get_tool_grant`, `delete_tool_grant`.
- `src/application/tool_policies/mod.rs` — deps field, reserved-id check, catalog-write trigger.
- `src/application/tool_policies/fetch.rs` — grants in `CompiledTenant`, `Some(v)` decoding.
- `src/application/tool_policies/events.rs` — `grants_published`.
- `src/application/tool_policies/rejection.rs` — five new reasons.
- `src/application/error.rs` — `TenancyError::ToolGrantSetTooLarge`.
- `src/application/projects.rs` — `grants_hook` in `ProjectServiceDeps`, call in `create`.
- `src/application/fakes.rs` — `FakeToolGrants`, `RecordingGrantsHook`, `FailingGrantsHook`.
- `src/adapters/http/mod.rs` — build the regenerator once, wire it into both services.
- `src/adapters/tool_policy_wire.rs` — `served_compiled`.
- `src/adapters/grpc/tool_policies.rs` — the three RPCs; `served_compiled` in `GetCompiledToolPolicies`.
- `src/adapters/http/tool_policies.rs` — `served_compiled` in the compiled route.
- `src/config.rs`, `iam.toml.example` — `tool_policies.max_grant_bytes` and its start-up check.
- `src/main.rs` — the boot sweep.
- `tests/tool_grants_pg.rs` — repository, migration, sweep, lock order (Docker).
- `tests/grpc_tool_grants.rs` — service-level grant tests (Docker).
- Existing tests that build `ToolPolicyServiceDeps` or read compiled versions: `tests/agent_policies_pg.rs`, `tests/tool_policies_pg.rs`, `tests/tool_policies_held_pg.rs`, `tests/mcp_servers_pg.rs`, `tests/grpc_tool_policies.rs`, `tests/grpc_tool_policies_held.rs`, `tests/grpc_mcp_servers.rs`, `tests/http_tool_policies.rs`.

**Other crates (tests only)**
- `rs/crates/services/paigasus-gateway/tests/tool_policy_iam_source.rs` — RPC stubs and the served-version recompile test.
- `rs/crates/services/paigasus-gateway/tests/perf.rs` — the 500-tool, 200-rule case.
- `rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs` — RPC stubs.

**docs/**
- `docs/tool-policies/tenant-guide.md` — section "8. Tool grants (SMA-917)" and the error table.
- `docs/ops/RUNBOOK-tool-policies.md` — section "15. Tool grants (SMA-917)".

---

## Task 1: Strict-validation probe of the rule forms

**Files:** Create `rs/crates/libs/paigasus-iam-core/tests/tool_grant_probe.rs`.

**Interfaces:**
- Consumes: `paigasus_iam_core::tool_policy::{check_compiled, tenant_schema_json, CompiledOutput, SetKind, ToolEntry, ToolKind, ToolSource, NameGrammar, parse_tool_name}`; `paigasus_kernel::tool_policy::ToolPolicies::{compile_floor, compile}`.
- Produces: the verified rule forms. Task 6 emits exactly the forms that pass here.

- [ ] **Step 1: Write the probe.** A helper `catalog(names: &[&str]) -> Vec<ToolEntry>` builds `ToolKind::Custom` entries (`input_schema: None`, `cedar_input_type: json!({"type":"Record","attributes":{}})`, `ToolSource::Mcp`, grammar `NameGrammar::Mcp`). A helper `probe(text, names)` asserts both `check_compiled(SetKind::Tenant, &CompiledOutput { cedar_policies: text, cedar_schema_json: tenant_schema_json(&catalog), conditions: vec![] })` is `Ok(())` and `ToolPolicies::compile(Arc::new(ToolPolicies::compile_floor("").unwrap()), text, &names)` is `Ok`. Tests, one per form, with the catalog `["github.create_issue", "web.search"]` (full catalog = both names):
  - `probe_team_rule_with_project_list` — `@id("grant/team/<uuid>") forbid (principal, action, resource) when { ["<team PRN>", "<project PRN 1>", "<project PRN 2>"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::"github.create_issue", Pgs::Gateway::Action::"web.search"] };`
  - `probe_project_rule_one_name` — `when { context.request.scope == "<project PRN>" } unless { action in [Pgs::Gateway::Action::"web.search"] }`.
  - `probe_empty_list_rule_has_no_unless` — `@id("grant/project/<uuid>") forbid (principal, action, resource) when { context.request.scope == "<project PRN>" };`
  - `probe_grouped_key_rule` — `@id("grant/keys/0123456789abcdef") forbid (principal, action, resource) when { ["<32 hex key id 1>", "<32 hex key id 2>"].contains(context.request.key) } unless { action in [ … full catalog … ] };`
  - `probe_fallback_forms` — `action == A || action == B` and `context.request.scope == P1 || context.request.scope == P2` (recorded, in case a form above fails).
  PRNs come from `TeamId::from_parts(..).canonical()` and `ProjectId::from_parts(..).canonical()`; key ids from `ApiKeyId::from_uuid(..).to_string()`.
- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-iam-core --test tool_grant_probe`. Expected: all pass (the test needs no production code). If a primary form fails, keep its fallback test, delete the failing form test, and write the chosen form into Task 6's expected strings and the spec §5.5 before you continue.
- [ ] **Step 3: Commit.** `git add rs/crates/libs/paigasus-iam-core/tests/tool_grant_probe.rs` — `test(rs): probe the tool grant rule forms under strict validation (SMA-917)`.

## Task 2: Contracts — RPCs, messages and reason codes

**Files:** Modify `contracts/proto/paigasus/iam/v1/iam.proto` (service block at lines 1549-1574; the comment of `GetCompiledToolPoliciesResponse` at lines 1414-1417; new messages after `GetCompiledAgentPoliciesResponse`, end of file). Modify `contracts/proto/paigasus/common/v1/error.proto` (after line 296). Modify `rs/crates/libs/paigasus-proto/src/error.rs` (IAM list near line 237; count at line 318; a new resolve test after line 496). Modify `ts/packages/paigasus-sdk/src/errors/presentation.ts` (five rows after `ErrorReason.LAST_ADMIN`; the table is total over `ErrorReason`). Modify the two TS count pins `ts/packages/paigasus-sdk/tests/presentation.test.ts` (line 13) and `ts/packages/paigasus-proto/src/error.test.ts` (line 61). Add stubs: `rs/crates/services/paigasus-iam/src/adapters/grpc/tool_policies.rs` (in `impl ToolPolicyService for ToolPolicyGrpc`), `rs/crates/services/paigasus-gateway/tests/tool_policy_iam_source.rs` (in `impl ToolPolicyService for Fake`), `rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs`.

**Interfaces:**
- Produces (proto, verbatim — PR 2 depends on it):

```proto
  // SMA-917: the tool grant of a team, a project or an API key.
  rpc GetToolGrant(GetToolGrantRequest) returns (GetToolGrantResponse);
  rpc PutToolGrant(PutToolGrantRequest) returns (PutToolGrantResponse);
  rpc DeleteToolGrant(DeleteToolGrantRequest) returns (DeleteToolGrantResponse);

// SMA-917: the subject of a tool grant.
message ToolGrantSubject {
  oneof subject {
    // The PRN of a team or a project.
    string node_prn = 1;
    // The id of an API key, as IntrospectApiKeyResponse.key_id gives it.
    string api_key_id = 2;
  }
}

enum ToolGrantLevel {
  TOOL_GRANT_LEVEL_UNSPECIFIED = 0;
  TOOL_GRANT_LEVEL_ORG = 1;
  TOOL_GRANT_LEVEL_TEAM = 2;
  TOOL_GRANT_LEVEL_PROJECT = 3;
}

enum ToolGrantNameState {
  TOOL_GRANT_NAME_STATE_UNSPECIFIED = 0;
  // The name is allowed: it is in the catalog and every grant above allows it.
  TOOL_GRANT_NAME_STATE_EFFECTIVE = 1;
  // A grant above does not allow the name. blocked_at names its level.
  TOOL_GRANT_NAME_STATE_BLOCKED_ABOVE = 2;
  // The name is not in the catalog now. The grant keeps it.
  TOOL_GRANT_NAME_STATE_NOT_IN_CATALOG = 3;
}

// One stored name of a grant.
message ToolGrantName {
  string name = 1;
  ToolGrantNameState state = 2;
  // Set only for BLOCKED_ABOVE: the nearest level whose grant does not allow the name.
  ToolGrantLevel blocked_at = 3;
}

// One effective name of the parent of the subject.
message ToolGrantParentName {
  string name = 1;
  // The name entered the catalog after the last save of this grant, and the grant does not hold it.
  bool new_not_selected = 2;
}

// SMA-917: what the gateway does with grants now. Team and project admins cannot call
// GetToolPolicySettings, so the grant answer carries this state.
enum ToolGrantEnforcement {
  TOOL_GRANT_ENFORCEMENT_UNSPECIFIED = 0;
  // The org mode is enforce. A grant blocks a tool call.
  TOOL_GRANT_ENFORCEMENT_ENFORCED = 1;
  // The org mode is log_only. The gateway logs a blocked call but does not stop it.
  TOOL_GRANT_ENFORCEMENT_LOG_ONLY = 2;
  // The org mode is off. The gateway does not apply grants.
  TOOL_GRANT_ENFORCEMENT_OFF = 3;
  // The org has no live tenant set. Grants are not served then (spec 5.6).
  TOOL_GRANT_ENFORCEMENT_NO_TENANT_SET = 4;
}

message GetToolGrantRequest {
  ToolGrantSubject subject = 1;
}

// restricted = false: the subject has no grant and inherits every tool that its parent allows.
// Then names is empty, revision is 0 and set_by is empty.
message GetToolGrantResponse {
  bool restricted = 1;
  repeated ToolGrantName names = 2;
  uint64 revision = 3;
  string set_by = 4;
  ToolGrantLevel set_at_level = 5;
  google.protobuf.Timestamp updated_at = 6;
  repeated ToolGrantParentName parent_effective = 7;
  // The enforcement state of the org of the subject. Any caller who passes ReadToolGrants on the
  // subject gets it.
  ToolGrantEnforcement enforcement = 8;
}

message PutToolGrantRequest {
  ToolGrantSubject subject = 1;
  // Catalog name keys. An empty list blocks every tool.
  repeated string names = 2;
  // 0 when the subject has no grant.
  uint64 expected_revision = 3;
}

message ToolGrantWriteAccepted {
  // The revision of the stored grant. 0 after a delete.
  uint64 revision = 1;
  // The new grants version. 0 when the generated rules did not change.
  uint64 grants_version = 2;
}

message PutToolGrantResponse {
  oneof result {
    ToolGrantWriteAccepted accepted = 1;
    ToolPolicyRejections rejected = 2;
  }
}

message DeleteToolGrantRequest {
  ToolGrantSubject subject = 1;
  uint64 expected_revision = 2;
}

message DeleteToolGrantResponse {
  oneof result {
    ToolGrantWriteAccepted accepted = 1;
    ToolPolicyRejections rejected = 2;
  }
}
```

- Plan decision (enforcement field): `GetToolGrantResponse.enforcement` is `NO_TENANT_SET` when the org has no live tenant set. Otherwise it follows the org mode: `enforce` gives `ENFORCED`, `log_only` gives `LOG_ONLY`, `off` gives `OFF`. `UNSPECIFIED` is never sent by this IAM. The field reveals only the mode, to any caller who passes `ReadToolGrants` on the subject. That is acceptable: team and project admins need it to show the notice, and the mode is not a secret inside the org. Spec 5.9 needs the state; the field was missing from spec 5.8, so this plan adds it.
- The new comment of `GetCompiledToolPoliciesResponse` (replace the first comment line, keep the rest):

```proto
// An org with no live tenant set gets a set with version = 0, empty cedar_policies and no
// conditions; tool grants are not served then. Otherwise set.version is the served version
// (tenant_version << 32) | grants_version, and cedar_policies is the tenant text followed by the
// generated grant rules (@id prefix "grant/"). A request version decodes the same way.
```

- `error.proto` (IAM range, after `ERROR_REASON_LAST_ADMIN = 70;`):

```proto
  // "tool-grant-unknown-tool" — rejection: a name that a tool grant save adds is not in the catalog.
  ERROR_REASON_TOOL_GRANT_UNKNOWN_TOOL = 71;
  // "tool-grant-exceeds-parent" — rejection: a name that a tool grant save adds is not allowed by
  // the grants above the subject.
  ERROR_REASON_TOOL_GRANT_EXCEEDS_PARENT = 72;
  // "tool-grant-subject-invalid" — rejection: the subject does not exist, is in another
  // organization, or is a revoked API key.
  ERROR_REASON_TOOL_GRANT_SUBJECT_INVALID = 73;
  // "tool-grant-subject-archived" — rejection: the subject, or the scope node of the key, is archived.
  ERROR_REASON_TOOL_GRANT_SUBJECT_ARCHIVED = 74;
  // "tool-grant-set-too-large" — the generated tool grant rules exceed tool_policies.max_grant_bytes,
  // or a grant names more tools than tool_policies.max_tools. A rejection on a grant save; gRPC
  // FAILED_PRECONDITION, HTTP 409 on CreateProject and on a catalog write.
  ERROR_REASON_TOOL_GRANT_SET_TOO_LARGE = 75;
```

- [ ] **Step 1: Failing test.** In `error.rs` add the five codes to the IAM list, change `assert_eq!(actual.len(), 130, …)` to `135`, and add:

```rust
#[test]
fn the_tool_grant_reasons_resolve_both_ways() {
    for (code, reason, n) in [
        ("tool-grant-unknown-tool", ErrorReason::ToolGrantUnknownTool, 71),
        ("tool-grant-exceeds-parent", ErrorReason::ToolGrantExceedsParent, 72),
        ("tool-grant-subject-invalid", ErrorReason::ToolGrantSubjectInvalid, 73),
        ("tool-grant-subject-archived", ErrorReason::ToolGrantSubjectArchived, 74),
        ("tool-grant-set-too-large", ErrorReason::ToolGrantSetTooLarge, 75),
    ] {
        assert_eq!(ErrorReason::from_wire_reason(code), Some(reason));
        assert_eq!(reason as i32, n);
    }
}
```

- [ ] **Step 1b: Presentation rows.** `PRESENTATION` in `ts/packages/paigasus-sdk/src/errors/presentation.ts` is total over `ErrorReason`. Without five new rows, `paigasus-sdk-ts:typecheck` fails in this PR. After `[ErrorReason.LAST_ADMIN]: 'from-transport',` add a comment line and five rows, in the shape of the `TOOL_POLICY_*` rows:

```ts
  // SMA-917. The tool grant rejections. The transport status table already presents each status.
  [ErrorReason.TOOL_GRANT_UNKNOWN_TOOL]: 'from-transport',
  [ErrorReason.TOOL_GRANT_EXCEEDS_PARENT]: 'from-transport',
  [ErrorReason.TOOL_GRANT_SUBJECT_INVALID]: 'from-transport',
  [ErrorReason.TOOL_GRANT_SUBJECT_ARCHIVED]: 'from-transport',
  [ErrorReason.TOOL_GRANT_SET_TOO_LARGE]: 'from-transport',
```

  The rows can only compile after Step 3 regenerates the TS enum. Add them in Step 3.
- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-proto error`. Expected: compile error (no `ErrorReason::ToolGrantUnknownTool`).
- [ ] **Step 3: Edit the protos** as above. `cd contracts && buf format -w`. Then `moon run contracts:fmt contracts:lint contracts:generate`. Add the five rows of Step 1b. In `ts/packages/paigasus-sdk/tests/presentation.test.ts:13` and `ts/packages/paigasus-proto/src/error.test.ts:61` change `toHaveLength(130)` to `toHaveLength(135)`. Add the three stub methods (each `Err(Status::unimplemented("not part of this test"))` in the two fakes; `Err(Status::unimplemented("SMA-917: Task 19"))` in `ToolPolicyGrpc`).
- [ ] **Step 4: Run.** `cd rs && cargo nextest run -p paigasus-proto error && cargo build --workspace --all-targets`. Expected: pass. `moon run paigasus-sdk-ts:typecheck`. Expected: pass (it fails without the Step 1b rows). `moon run paigasus-sdk-ts:test paigasus-proto-ts:test`. Expected: pass (both fail without the two `135` pins). `cd contracts && buf breaking --against "$(git rev-parse --git-common-dir)#branch=main,subdir=contracts"`. Expected: no output, exit 0 (additions only). `python3 ci/error-registry/check.py --self-test && python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add contracts/proto rs/crates/libs/paigasus-proto ts/packages/paigasus-proto/src/generated py/packages/paigasus-proto/src/paigasus_proto/generated rs/crates/services/paigasus-iam/src/adapters/grpc/tool_policies.rs rs/crates/services/paigasus-gateway/tests/tool_policy_iam_source.rs rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs ts/packages/paigasus-sdk/src/errors/presentation.ts ts/packages/paigasus-sdk/tests/presentation.test.ts ts/packages/paigasus-proto/src/error.test.ts` — `feat(contracts): add the tool grant RPCs and reason codes (SMA-917)`.

## Task 3: iam-core model, served version and ports

**Files:** Create `rs/crates/libs/paigasus-iam-core/src/tool_grant/mod.rs`, `src/tool_grant/ports.rs`. Modify `src/lib.rs` (line 18: add `pub mod tool_grant;`).

**Interfaces:**
- Consumes: `crate::{RepositoryError, Transaction, ApiKeyId}`, `paigasus_kernel::Prn`, `crate::tool_policy::ToolEntry`.
- Produces (`paigasus_iam_core::tool_grant`):

```rust
pub const VERSION_PART_LIMIT: u64 = 1 << 32;
pub enum SubjectKind { Team, Project, Key }            // as_str: "team" | "project" | "key"; parse(&str) -> Option<Self>
pub enum GrantLevel { Org, Team, Project }             // as_str: "org" | "team" | "project"; parse
pub enum GrantOrigin { GrantChange, CatalogChange, TenancyChange, Regenerate } // as_str: "grant_change" | "catalog_change" | "tenancy_change" | "regenerate"; parse(&str) -> Option<Self>
pub struct GrantKey { pub org: Uuid, pub kind: SubjectKind, pub id: Uuid }
/// catalog_revision = the tenant catalog revision (`tool_policy_state.catalog_revision`) read at the save.
pub struct StoredGrant { pub key: GrantKey, pub names: BTreeSet<String>, pub revision: u64, pub set_by: String, pub set_at_level: GrantLevel, pub catalog_revision: u64, pub updated_at: DateTime<Utc> }
pub struct ToolGrantState { pub live_version: u64, pub next_revision: u64, pub generator_revision: u32 } // no catalog revision: the catalog counter is the tenant one
pub struct ToolGrantSetVersion { pub org: Uuid, pub version: u64, pub cedar: String, pub origin: GrantOrigin, pub created_by: String, pub created_at: DateTime<Utc> }
pub enum SubjectRef { Node(Prn), Key(ApiKeyId) }
pub struct ResolvedSubject {
    pub key: GrantKey,
    pub own_prn: Prn,          // ReadToolGrants is checked here (the scope PRN for a key)
    pub parent_prn: Prn,       // ManageToolGrants is checked here (§5.4 table)
    pub org_prn: Prn,          // the org of the subject; the top of the level probe (Task 16)
    pub team_prn: Option<Prn>, // the team of a project, or of a key scoped to a team or a project; None for a team or an org-scoped key
    pub ancestors: Vec<GrantKey>, // nearest first: key→[project, team]; project→[team]; team→[]
    pub archived: bool,        // own or scope node effectively archived
    pub revoked: bool,         // keys only
}
pub struct TeamRuleInput { pub team: Uuid, pub team_prn: String, pub project_prns: Vec<String>, pub names: BTreeSet<String> }
pub struct ProjectRuleInput { pub project: Uuid, pub project_prn: String, pub names: BTreeSet<String> }
pub struct KeyRuleInput { pub key_id: String, pub revoked: bool, pub names: BTreeSet<String> }
pub struct GrantModel { pub teams: Vec<TeamRuleInput>, pub projects: Vec<ProjectRuleInput>, pub keys: Vec<KeyRuleInput> }
pub fn served_version(tenant: u64, grants: u64) -> Option<u64>; // None when a part >= VERSION_PART_LIMIT
pub fn split_served(served: u64) -> (u64, u64);                // (tenant, grants)
```

- `ports.rs` (all `_in` methods run on the caller's transaction; a writer calls `lock_state_in` first):

```rust
#[async_trait]
pub trait ToolGrantRepository: Send + Sync {
    async fn lock_state_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<ToolGrantState, RepositoryError>; // insert ON CONFLICT DO NOTHING, then SELECT … FOR UPDATE
    async fn state(&self, org: Uuid) -> Result<ToolGrantState, RepositoryError>;
    async fn grant(&self, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError>;
    async fn grant_in(&self, tx: &dyn Transaction, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError>;
    async fn take_revision_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError>; // next_revision += 1, returns the new value
    async fn put_grant_in(&self, tx: &dyn Transaction, grant: &StoredGrant) -> Result<(), RepositoryError>; // replaces the row and its entries
    async fn delete_grant_in(&self, tx: &dyn Transaction, key: &GrantKey) -> Result<bool, RepositoryError>;
    async fn model_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<GrantModel, RepositoryError>;
    /// The catalog and the tenant catalog revision, read with a plain SELECT of `tool_policy_state.catalog_revision` (no row lock, so the lock order does not change).
    async fn catalog_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<(Vec<ToolEntry>, u64), RepositoryError>;
    async fn tenant_live_version_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError>;
    async fn live(&self, org: Uuid) -> Result<Option<ToolGrantSetVersion>, RepositoryError>;
    async fn version(&self, org: Uuid, version: u64) -> Result<Option<ToolGrantSetVersion>, RepositoryError>;
    async fn insert_live_version_in(&self, tx: &dyn Transaction, v: &ToolGrantSetVersion) -> Result<(), RepositoryError>; // CAS v.version == live_version + 1 and < VERSION_PART_LIMIT, else Conflict(ConflictKind::ToolPolicyVersion)
    async fn set_generation_in(&self, tx: &dyn Transaction, org: Uuid, generator_revision: u32) -> Result<(), RepositoryError>;
    async fn orgs_with_generator_other_than(&self, generator_revision: u32) -> Result<Vec<Uuid>, RepositoryError>;
    async fn resolve_subject(&self, subject: &SubjectRef) -> Result<Option<ResolvedSubject>, RepositoryError>;
    async fn record_first_seen_in(&self, tx: &dyn Transaction, org: Uuid, names: &[String], catalog_revision: u64) -> Result<(), RepositoryError>; // ON CONFLICT DO NOTHING
    async fn first_seen(&self, org: Uuid) -> Result<BTreeMap<String, u64>, RepositoryError>;
}

#[async_trait]
pub trait ToolGrantsHook: Send + Sync {
    /// Called by CreateProject inside its transaction, after the project row is written.
    async fn on_project_created(&self, tx: &dyn Transaction, org: Uuid, team: Uuid, actor: &Prn) -> Result<(), GrantHookError>;
}

#[derive(Debug, thiserror::Error)]
pub enum GrantHookError {
    #[error("the generated tool grant rules are {bytes} bytes; the limit is {limit} bytes")]
    SetTooLarge { bytes: usize, limit: usize },
    #[error("the generated tool grant rules are not valid: {0}")]
    Invalid(String),
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}
```

- [ ] **Step 1: Failing tests** in `mod.rs`:
  - `served_version_packs_the_tenant_part_high`: `served_version(5, 2) == Some((5 << 32) | 2)`; `split_served((5 << 32) | 2) == (5, 2)`; `served_version(0, 7) == Some(7)`.
  - `served_version_refuses_a_part_at_the_limit`: `served_version(VERSION_PART_LIMIT, 1) == None`; `served_version(1, VERSION_PART_LIMIT) == None`; `served_version(VERSION_PART_LIMIT - 1, VERSION_PART_LIMIT - 1) == Some(u64::MAX)`.
  - `served_version_grows_when_either_part_grows`: for `(t, g)` in `[(1,0),(1,1),(2,0),(2,5)]` the served values are strictly increasing.
  - `the_wire_strings_round_trip`: `parse(as_str())` for every variant of `SubjectKind`, `GrantLevel` and all four `GrantOrigin` variants (`GrantOrigin::parse` is new, Task 11 reads the origin text back with it); `GrantOrigin::Regenerate.as_str() == "regenerate"`; `GrantOrigin::parse("x") == None`.
- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-iam-core tool_grant`. Expected: compile error.
- [ ] **Step 3: Implement** the types and the two functions in `mod.rs`, the traits in `ports.rs`.
- [ ] **Step 4: Run** the same command. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-iam-core/src/tool_grant rs/crates/libs/paigasus-iam-core/src/lib.rs` — `feat(rs): add the tool grant model, served version and ports (SMA-917)`.

## Task 4: The effective-tools function

**Files:** Create `rs/crates/libs/paigasus-iam-core/src/tool_grant/effective.rs`; re-export from `mod.rs`.

**Interfaces:**
- Produces:

```rust
pub struct ChainLink<'a> { pub kind: SubjectKind, pub names: Option<&'a BTreeSet<String>> } // None = no grant row = inherit
/// The intersection of every grant in the chain, limited to `catalog`. An empty chain or all-None gives the catalog.
pub fn effective_tools(chain: &[ChainLink<'_>], catalog: &BTreeSet<String>) -> BTreeSet<String>;
/// The nearest link that has a grant and does not hold `name`.
pub fn blocked_by(name: &str, chain: &[ChainLink<'_>]) -> Option<SubjectKind>;
```

- [ ] **Step 1: Failing tests:** `no_grant_in_the_chain_allows_the_whole_catalog`; `the_effective_set_is_the_intersection` (key `{a,b}`, project `{b,c}`, team `None`, catalog `{a,b,c,d}` → `{b}`); `an_empty_grant_blocks_everything` (→ empty); `a_name_out_of_the_catalog_is_never_effective` (grant `{a,z}`, catalog `{a}` → `{a}`); `blocked_by_names_the_nearest_blocking_level` (chain `[Project {a}, Team {b}]`: `blocked_by("b") == Some(Project)`, `blocked_by("a") == Some(Team)`, with the chain `[Project None, Team {a}]`: `blocked_by("a") == None`).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core tool_grant::effective`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-iam-core/src/tool_grant` — `feat(rs): add the effective tools function of tool grants (SMA-917)`.

## Task 5: The save validator

**Files:** Create `rs/crates/libs/paigasus-iam-core/src/tool_grant/validate.rs`; re-export.

**Interfaces:**
- Produces:

```rust
pub enum GrantViolation { UnknownTools(Vec<String>), ExceedsParent(Vec<String>), TooManyNames { count: usize, limit: usize } }
/// added = new − stored (or new − parent_effective for a new grant). An added name out of the
/// catalog is UnknownTools only; an added catalog name out of parent_effective is ExceedsParent.
/// Lists are sorted. Empty result = valid.
pub fn validate_grant(new: &BTreeSet<String>, stored: Option<&BTreeSet<String>>, parent_effective: &BTreeSet<String>, catalog: &BTreeSet<String>, max_names: usize) -> Vec<GrantViolation>;
```

- [ ] **Step 1: Failing tests:** `adding_a_name_the_parent_blocks_is_rejected` (stored `{a}`, new `{a,b}`, parent `{a}`, catalog `{a,b}` → `[ExceedsParent(["b"])]`); `adding_an_unknown_name_is_rejected` (new `{a,x}` → `[UnknownTools(["x"])]`, not also ExceedsParent); `removing_names_is_accepted` (stored `{a,b}`, new `{a}` → `[]`); `a_stored_name_blocked_above_does_not_reject` (stored `{a,b}`, new `{a,b}`, parent `{a}` → `[]`); `a_stored_name_out_of_the_catalog_does_not_reject` (stored `{a,z}`, new `{a,z}`, catalog `{a}` → `[]`); `a_new_grant_that_only_removes_is_accepted` (stored `None`, parent `{a,b}`, new `{a}` → `[]`); `too_many_names_is_rejected` (`max_names = 1`, new `{a,b}` → contains `TooManyNames { count: 2, limit: 1 }`).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core tool_grant::validate`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-iam-core/src/tool_grant` — `feat(rs): add the tool grant save validator (SMA-917)`.

## Task 6: The generator

**Files:** Create `rs/crates/libs/paigasus-iam-core/src/tool_grant/generate.rs`; re-export. Modify `rs/crates/libs/paigasus-iam-core/tests/tool_grant_probe.rs` (one new test).

**Interfaces:**
- Consumes: `GrantModel` (Task 3); the forms verified in Task 1.
- Produces:

```rust
pub const TOOL_GRANT_GENERATOR_REVISION: u32 = 1;
pub const GRANT_ID_PREFIX: &str = "grant/";
/// Teams by uuid, then projects by uuid, then key groups by id. Deterministic. "" for an empty model.
pub fn generate_grant_rules(model: &GrantModel, catalog: &BTreeSet<String>) -> String;
/// A Cedar string literal with quotes: `\`, `"` and every non-printable or non-ASCII char escaped.
pub fn cedar_string(s: &str) -> String;
/// "grant/keys/" + the first 16 hex chars of blake3 over the emitted names joined by "\n".
pub fn key_group_id(emitted: &[String]) -> String;
/// Every @id in `cedar` that starts with GRANT_ID_PREFIX. Text that does not parse gives an empty list.
pub fn reserved_grant_ids(cedar: &str) -> Vec<String>;
```

Body rules the tests do not fix by themselves: emitted names = stored names ∩ `catalog`, sorted; a team rule lists the team PRN first, then every project PRN (archived included) sorted; a revoked key is skipped; keys with equal emitted lists share one rule whose `when` lists their key ids sorted.

- [ ] **Step 1: Failing tests** (assert exact text with `assert_eq!` against literal expected strings built from fixed uuids):
  - `a_team_rule_lists_the_team_and_all_its_projects` (two projects, one archived in the input list → both PRNs in the `contains` list).
  - `an_empty_grant_gives_a_rule_without_unless` (text has no `unless`; text does not contain `action in []`).
  - `a_grant_whose_names_left_the_catalog_blocks_everything` (stored `{gone}`, catalog `{a}` → no `unless`).
  - `keys_with_the_same_list_share_one_rule` (3 keys, 2 equal lists → 2 rules; the shared rule lists 2 key ids; id equals `key_group_id(&["a".into()])`).
  - `a_revoked_key_is_skipped`.
  - `the_output_is_deterministic` (shuffle input vectors → equal text).
  - `cedar_string_escapes_quote_backslash_and_unicode`: `cedar_string("a\"b\\c\u{e9}\n")` contains `\"`, `\\`, no raw `\n`; then `format!("@id(\"x\") forbid (principal, action, resource) when {{ context.request.scope == {} }};", cedar_string(..))` parses with `cedar_policy::PolicySet::from_str`, and the parsed literal equals the input.
  - `reserved_grant_ids_finds_the_prefix_only`: text with `@id("grant/x")` and `@id("grants")` → `["grant/x"]`.
  - `generated_rules_pass_strict_validation_and_kernel_compile`: write it in `tests/tool_grant_probe.rs`, not in `generate.rs`. It builds a model with a team, a project and a key group, calls `generate_grant_rules`, and runs the output through the existing Task 1 `probe` helper. Do not copy the helper.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core tool_grant::generate`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same command and `cd rs && cargo nextest run -p paigasus-iam-core --test tool_grant_probe`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-iam-core/src/tool_grant rs/crates/libs/paigasus-iam-core/tests/tool_grant_probe.rs` — `feat(rs): generate Cedar forbid rules from tool grants (SMA-917)`.

## Task 7: Kernel-level decision tests

**Files:** Create `rs/crates/libs/paigasus-iam-core/tests/tool_grant_kernel.rs`.

**Interfaces:**
- Consumes: `generate_grant_rules`, `effective_tools`, `ChainLink`; `paigasus_kernel::tool_policy::{ToolPolicies, Facts, RequestInfo, SessionInfo, ToolInvocation, ToolInput, Declared, Findings, Effect, decide}`, `paigasus_kernel::to_cedar_uid`.

- [ ] **Step 1: Write the tests.** Tenant text `@id("all") permit(principal, action, resource);` plus the generated text; catalog `["a","b","c"]`. Facts as in `paigasus-kernel/tests/tool_policy_decide.rs::facts`, with `RequestInfo::new(scope, "chat_completions", "m", key)`.
  - `a_project_scoped_key_is_bound_by_its_team_grant`: team grant `{a}`, no project grant; scope = project PRN, key = an unrelated id → `b` is `Deny`, `a` is `Allow`.
  - `an_oidc_request_is_not_bound`: scope = org PRN, key = `""` → `a`, `b`, `c` all `Allow`.
  - `an_unregistered_tool_is_blocked_when_a_grant_applies`: name `zzz` → `Deny` for the project-scoped key, `Allow` for OIDC.
  - `the_effective_function_agrees_with_the_kernel`: for a model with team `{a,b}`, project `{b,c}`, key grant `{b}`, for each of 4 request shapes (team key, project key, project key with own grant, org key) and each catalog tool in `["a","b","c"]`, `decide(..).decision == Allow` iff the name is in `effective_tools(chain, catalog)`. For the unregistered name `zzz` the rule is different: `Deny` iff at least one link of the chain has a grant, else `Allow` (the org-key shape has no grant, so the kernel allows `zzz` while `effective_tools` excludes it; do not change the generator to block unregistered tools for traffic that no grant binds).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core --test tool_grant_kernel`. Expected: pass (no production change). A failure is a generator defect: fix Task 6 first.
- [ ] **Step 3: Commit.** `git add rs/crates/libs/paigasus-iam-core/tests/tool_grant_kernel.rs` — `test(rs): check generated grant rules against kernel decisions (SMA-917)`.

## Task 8: IAM actions, starter roles, revision 14

**Files:** Modify `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (enum near lines 95-113, `ALL` lines 132-199, `as_wire` lines 204-270, `is_write` lines 298-366, test `all_covers_every_variant` lines 410-490); `src/authz/roles.rs` (doc + `STARTER_POLICY_REVISION` line 95, `EXPECTED_STARTER_CONTENT_HASH` line 128, `ORG_ADMIN_ACTIONS` ~line 175, `TEAM_ADMIN_ACTIONS` lines 200-224, `PROJECT_ADMIN_ACTIONS` lines 234-252, `starter_policy_table`); `src/authz/schema.rs` (action list lines 20-36, tests).

**Interfaces:**
- Produces: `Action::ManageToolGrants` (wire `"ManageToolGrants"`, a non-restore write), `Action::ReadToolGrants` (wire `"ReadToolGrants"`, a read). Both in `org_admin`, `team_admin`, `project_admin`; not in `org_member`. `STARTER_POLICY_REVISION = 14`.

- [ ] **Step 1: Failing tests.** In `action.rs`: add both arms to `all_covers_every_variant`, change the count `66` to `68` with "+ 2 SMA-917 tool grants" in the message; add `the_tool_grant_actions_are_classified_and_round_trip` (`ManageToolGrants.is_write()`, `!is_restore()`, `!ReadToolGrants.is_write()`, `parse(as_wire())` round-trip). In `schema.rs`: `the_tool_grant_actions_validate_against_the_embedded_schema` for both names. In `roles.rs` `starter_policy_table` add cases: `team_admin allows ManageToolGrants on a project in its team`, `team_admin denies ManageToolGrants on its parent org`, `project_admin allows ManageToolGrants on its project`, `team_admin allows ReadToolGrants on its own team`, `org_member denies ReadToolGrants on its org`, `org_admin allows ManageToolGrants on its org`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core authz`. Expected: compile error, then the hash pin test fails.
- [ ] **Step 3: Implement.** Add the variants, the wire names, the role lists, the schema list. Bump `STARTER_POLICY_REVISION` to 14 with a doc line: "`14`: SMA-917 added `ManageToolGrants` (a non-restore write) and `ReadToolGrants` to `org_admin`, `team_admin` and `project_admin`." Copy the new hash from the failing pin test message into `EXPECTED_STARTER_CONTENT_HASH`.
- [ ] **Step 4: Run** `cd rs && cargo nextest run -p paigasus-iam-core authz && cargo nextest run -p paigasus-iam --lib`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-iam-core/src/authz` — `feat(rs): add the ManageToolGrants and ReadToolGrants actions (SMA-917)`.

## Task 9: Rejection reasons and the too-large error

**Files:** Modify `rs/crates/services/paigasus-iam/src/application/tool_policies/rejection.rs` (enum lines 13-28, `code` lines 31-44, test count line 117); `src/application/error.rs` (every site that names `McpServerLimitExceeded`: lines 238, 305, 361, 441, 596). Do not edit `src/adapters/grpc/convert.rs` or `src/adapters/http/error.rs`: neither file matches `McpServerLimitExceeded`. The class table in `error.rs` and the registry test in `convert.rs` cover the new variant.

**Interfaces:**
- Produces: `RejectionReason::{GrantUnknownTool, GrantExceedsParent, GrantSubjectInvalid, GrantSubjectArchived, GrantSetTooLarge}` with codes `tool-grant-unknown-tool`, `tool-grant-exceeds-parent`, `tool-grant-subject-invalid`, `tool-grant-subject-archived`, `tool-grant-set-too-large`. `TenancyError::ToolGrantSetTooLarge` with code `tool-grant-set-too-large`, class `ErrorClass::Precondition`. `from_wire` does not change (the compiler never sends them).

- [ ] **Step 1: Failing tests.** In `rejection.rs` change `assert_eq!(seen, 9)` to `14`. In `error.rs` add the row `(TenancyError::ToolGrantSetTooLarge, "tool-grant-set-too-large", ErrorClass::Precondition, None)` to the table near line 596.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib rejection error`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same command and `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/application` — `feat(rs): add the tool grant rejection reasons (SMA-917)`.

## Task 10: Migration m0021

**Files:** Create `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0021_tool_grants.rs`. Modify `migration/mod.rs` (after lines 24 and 51). Create `rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs`.

**Interfaces:**
- Produces tables (new tables only; `tool_policy_*` tables do not change):
  - `tool_grant_state(org_id uuid PK → organization ON DELETE CASCADE, live_version bigint NOT NULL DEFAULT 0 CHECK (live_version >= 0 AND live_version < 4294967296), next_revision bigint NOT NULL DEFAULT 0, generator_revision integer NOT NULL DEFAULT 0)`. It has no catalog revision column.
  - `tool_grant(org_id, subject_kind text CHECK IN ('team','project','key'), subject_id uuid, revision bigint NOT NULL, set_by text NOT NULL, set_at_level text CHECK IN ('org','team','project'), catalog_revision bigint NOT NULL /* the tenant catalog revision at the save */, updated_at timestamptz NOT NULL, PK (org_id, subject_kind, subject_id))`, org FK cascade.
  - `tool_grant_entry(org_id, subject_kind, subject_id, name_key text, PK (all four), FK (org_id, subject_kind, subject_id) → tool_grant ON DELETE CASCADE)`.
  - `tool_grant_set_version(org_id, version bigint CHECK (version > 0 AND version < 4294967296), cedar text NOT NULL, bytes integer NOT NULL, origin text CHECK IN ('grant_change','catalog_change','tenancy_change','regenerate'), created_at timestamptz NOT NULL, created_by text NOT NULL, PK (org_id, version))`, org FK cascade.
  - `tool_catalog_first_seen(org_id, name_key text, catalog_revision bigint NOT NULL, PK (org_id, name_key))`, org FK cascade; backfilled with `INSERT … SELECT org_id, name_key, 0 FROM tool_catalog_entry`.
  - Before the tables: a `DO $$ … $$` block that raises `tool grants (m0021): the live tenant set of organization <id> uses the reserved @id prefix "grant/"; rename that policy and save the set before you upgrade` when a row of `tool_policy_set_version` with `kind = 'tenant' AND status = 'live'` has `source ~ '@id\s*\(\s*"grant/'`.
  - `SET LOCAL lock_timeout = '5s';` first, as m0020. `down` drops the five tables.

- [ ] **Step 1: Failing tests** in `tests/tool_grants_pg.rs` (module doc as `tool_policies_pg.rs`; `mod support;`):
  - `m0021_creates_the_grant_tables_and_backfills_first_seen`: migrate to m0020 (`support::steps_down_to`), insert one catalog row for a seeded org, run up; `tool_catalog_first_seen` holds that name with revision 0; the five tables exist.
  - `m0021_refuses_a_live_tenant_set_with_a_grant_id`: at m0020 insert a live tenant version with source `@id("grant/x") forbid(principal, action, resource);`; up fails and the error text contains `reserved @id prefix "grant/"`.
  - `m0021_down_drops_the_tables`.
  - `a_grant_version_at_the_limit_is_refused_by_the_check`: raw insert of `version = 4294967296` fails with a check violation.
- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test tool_grants_pg m0021`. Expected: fail.
- [ ] **Step 3: Implement** the migration and register it.
- [ ] **Step 4: Run.** Expected: pass. Also `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test migration_lock_pg --test tenancy_schema`. Expected: pass (a migration-count assertion there may need `+1`).
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/adapters/persistence/migration rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs` — `feat(rs): add the tool grant tables (SMA-917)`.

## Task 11: `PgToolGrants`

**Files:** Create `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_tool_grants.rs`. Modify `persistence/mod.rs` (export `PgToolGrants`), `pg_tool_policies.rs` (lines 167, 395-451, 525-566: `model_to_tool` to `pub(super)`; refuse a `Tenant` version `>= VERSION_PART_LIMIT` in `insert_live_version_in` and `insert_held_in` with `tracing::error!` and `corrupt(..)`). Extend `tests/tool_grants_pg.rs`.

**Interfaces:**
- Consumes: `ToolGrantRepository` (Task 3), `recover_txn`, `map_err`, `TeamId::from_parts`, `ProjectId::from_parts`, `ApiKeyId`.
- Produces: `pub struct PgToolGrants` with `pub fn new(db: DatabaseConnection) -> Self` implementing `ToolGrantRepository`. Raw SQL, as `pg_agent_policies.rs`. `model_in` reads every grant of the org, every project of each granted team (archived included), and each granted key's status (`revoked = status != 'active'`). `resolve_subject` reads the node or the key with its effective archived state (own, team and org status) and builds `ResolvedSubject` per the §5.4 table: team → parent org PRN, no level field (the saver's level is found in Task 16); project → parent team PRN; key → scope PRN for both. It also fills `org_prn` and `team_prn` (Some for a project, and for a key scoped to a team or a project). A node PRN whose embedded org differs from the stored org gives `None`.

- [ ] **Step 1: Failing tests** (Docker):
  - `lock_state_blocks_a_second_locker_until_commit` (copy the shape of `tool_policies_pg.rs::lock_state_blocks_a_second_locker_until_commit`, with `support::race::expect_racer_blocked` and the prefix of the state lock SQL).
  - `lock_state_makes_a_missing_row`: an org with no row → state `(0,0,0)` and the row exists after commit.
  - `a_revision_is_never_reused`: `take_revision_in` gives 1, 2; delete the grant; the next is 3.
  - `put_and_read_a_grant_round_trips` (names, `set_by`, `set_at_level`, `catalog_revision`; the origin text of a stored version parses back with `GrantOrigin::parse`).
  - `catalog_in_returns_the_tenant_catalog_revision` (raw-set `tool_policy_state.catalog_revision = 7` → `catalog_in` gives 7 and the catalog rows; it takes no row lock).
  - `model_in_lists_archived_projects_and_flags_revoked_keys`.
  - `model_in_sees_a_project_written_earlier_in_the_same_transaction`.
  - `insert_live_version_is_a_compare_and_set` (version 2 on live 0 → `Conflict(ConflictKind::ToolPolicyVersion)`).
  - `first_seen_keeps_the_first_revision` (record at 3, then at 5 → 3).
  - `resolve_subject_follows_the_table` (team, project, org-key, team-key, project-key; `org_prn` always set, `team_prn` per the Task 3 rule; archived team → project `archived = true`; revoked key → `revoked = true`; forged node PRN with another org → `None`).
  - `a_tenant_version_at_the_limit_is_refused` (in `tool_policies_pg.rs`-style: state raw-set to `last_version = 4294967295`, then `insert_live_version_in` of `4294967296` → `Err`).
- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test tool_grants_pg`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same and `--test tool_policies_pg`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/adapters/persistence rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs` — `feat(rs): store tool grants in Postgres (SMA-917)`.

## Task 12: `tool_policies.max_grant_bytes`

**Files:** Modify `rs/crates/services/paigasus-iam/src/config.rs` (`ToolPoliciesConfig` lines 356-399, `ToolPoliciesDefaults` lines 1143-1182, `Default` lines 1186-1207, `validate` near line 1816, tests near line 4750), `rs/crates/services/paigasus-iam/iam.toml.example` (near line 289).

**Interfaces:**
- Produces: `ToolPoliciesConfig.max_grant_bytes: usize` (default `524_288`, env `IAM_TOOL_POLICIES__MAX_GRANT_BYTES`); `pub const GRANT_RESPONSE_MARGIN_BYTES: usize = 262_144;`. `validate` refuses `max_grant_bytes == 0` and `max_result_bytes + max_grant_bytes + GRANT_RESPONSE_MARGIN_BYTES >= TONIC_DEFAULT_DECODE_LIMIT_BYTES`, with a message that names `tool_policies.max_grant_bytes`.

- [ ] **Step 1: Failing tests:** `max_grant_bytes_defaults_to_512_kib` (`== 524_288`; the defaults pass `validate`: 3_145_728 + 524_288 + 262_144 = 3_932_160 < 4_194_304); `max_grant_bytes_must_fit_the_decode_limit_with_max_result_bytes` (`max_grant_bytes = 0` and `max_grant_bytes = 786_433` with the default result limit both fail with `tool_policies.max_grant_bytes` in the error; `786_431` passes).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib config::tests::max_grant_bytes`. Expected: compile error.
- [ ] **Step 3: Implement** and document the key in `iam.toml.example`.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/config.rs rs/crates/services/paigasus-iam/iam.toml.example` — `feat(rs): add the tool grant size budget setting (SMA-917)`.

## Task 13: `GrantRegenerator`, the event and the in-memory fake

**Files:** Create `rs/crates/services/paigasus-iam/src/application/tool_policies/grants.rs`. Modify `tool_policies/mod.rs` (line 30-40: `pub mod grants;`; make the private struct `Author` (line 183) and `Author::of` `pub(crate)`), `tool_policies/events.rs` (add `grants_published`), `application/fakes.rs` (add `FakeToolGrants`).

**Interfaces:**
- Consumes: `ToolGrantRepository`, `generate_grant_rules`, `check_compiled`, `tenant_schema_json`, `ToolPolicies::{compile_floor, compile}`, `served_version`, `super::Author`, `Outbox`, `IdGenerator`, `Clock`.
- Produces:

```rust
pub struct GrantLimits { pub max_grant_bytes: usize, pub max_names: usize }
pub enum RegenOutcome { Unchanged, Published { version: u64 } }
pub enum RegenError { TooLarge { bytes: usize, limit: usize }, Invalid(String), Tenancy(TenancyError) }
pub struct GrantRegenerator<I, C> { /* repo, outbox, limits, ids: Arc<I>, clock: Arc<C> */ }
impl<I: IdGenerator, C: Clock> GrantRegenerator<I, C> {
    pub fn new(repo: Arc<dyn ToolGrantRepository>, outbox: Arc<dyn Outbox>, limits: GrantLimits, ids: I, clock: C) -> Self;
    pub fn repo(&self) -> &Arc<dyn ToolGrantRepository>;
    pub fn limits(&self) -> GrantLimits;
    /// `lock_in` and `regenerate_in` are `pub(crate)`: `Author` is `pub(crate)`, and a `pub` method with it fails the `private_interfaces` lint under `warnings = "deny"`. All callers are in this crate.
    /// The grants lock. Every path that writes a grants version calls it before any read.
    pub(crate) async fn lock_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<ToolGrantState, TenancyError>;
    /// Precondition: lock_in ran in tx. Reads model_in, generates, checks size, check_compiled and
    /// the kernel compile, compares with the live text (absent = ""). Byte-identical → Unchanged
    /// (no version, no event). Else inserts version live_version + 1 (refused at VERSION_PART_LIMIT
    /// with tracing::error and TenancyError::Internal), enqueues grants_published with the served
    /// version (tenant_live_version_in << 32 | new), and sets the generator revision.
    pub(crate) async fn regenerate_in(&self, tx: &dyn Transaction, org: Uuid, catalog: &[ToolEntry], origin: GrantOrigin, author: &Author, corr: Uuid) -> Result<RegenOutcome, RegenError>;
}
// events.rs
pub(crate) fn grants_published(ids: &impl IdGenerator, corr: Uuid, author: &Author, org_prn: &Prn, org: Uuid, served: u64, origin: GrantOrigin, now: DateTime<Utc>) -> DomainEvent; // EventType::ToolPolicySetPublished, payload {"org_id","version": served,"origin": origin.as_str()}
// fakes.rs
pub struct FakeToolGrants { /* Mutex state */ }
impl FakeToolGrants { pub fn lock_calls(&self) -> usize; pub fn seed_team_projects(&self, org: Uuid, team: Uuid, project_prns: Vec<String>); pub fn set_tenant_live(&self, org: Uuid, v: u64); pub fn seed_subject(&self, subject: SubjectRef, resolved: ResolvedSubject); pub fn set_state(&self, org: Uuid, state: ToolGrantState); pub fn seed_catalog(&self, org: Uuid, catalog: Vec<ToolEntry>, catalog_revision: u64); } // the fake models no rollback: unit tests assert "writes nothing" as no new version, no event, no audit entry and `uow.commits() == 0`; the unchanged grant row is proved only in the Docker test of Task 19
```

- [ ] **Step 1: Failing unit tests** in `grants.rs` (with `FakeToolGrants`, `FakeUnitOfWork`, `FakeOutbox`, `SeqIds`, `FixedClock`):
  - `a_first_grant_writes_version_1_and_one_event` (event type `iam.policy.tool_set.published`, payload `version == (4 << 32) | 1` when the tenant live version is 4, `origin == "grant_change"`).
  - `a_byte_identical_regeneration_writes_nothing` (second call → `Unchanged`, no new event).
  - `the_event_carries_the_grants_version_alone_without_a_tenant_set` (tenant live 0 → payload `version == 1`).
  - `a_set_over_the_budget_is_too_large` (`max_grant_bytes = 10` → `RegenError::TooLarge { bytes, limit: 10 }`; nothing written).
  - `a_version_at_the_limit_is_refused` (`set_state(org, ToolGrantState { live_version: VERSION_PART_LIMIT - 1, .. })` → `Err(RegenError::Tenancy(TenancyError::Internal))`).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib tool_policies::grants`. Expected: compile error.
- [ ] **Step 3: Implement** `FakeToolGrants`, `grants_published` and `GrantRegenerator`.
- [ ] **Step 4: Run.** Expected: pass. Then `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/application` — `feat(rs): regenerate the tool grant rules under the grants lock (SMA-917)`.

## Task 14: The `CreateProject` hook and the wiring

**Files:** Modify `rs/crates/services/paigasus-iam/src/application/projects.rs` (`ProjectServiceDeps` lines 30-39, struct lines 46-55, `new`, `create` lines 163-167, tests lines 289-340 and 834); `application/tool_policies/grants.rs` (hook impl); `application/fakes.rs` (`RecordingGrantsHook`, `FailingGrantsHook`); `adapters/http/mod.rs` (lines 504-513: hook; line 982: create `tool_policy_outbox` before the projects block; new field `grant_regenerator`; accessor); `application/tool_policies/mod.rs` (deps field `grants`, lines 89-106 and 136-182; the `ToolPolicyServiceDeps` literal at line 944). Also `adapters/http/mod.rs:360` (`with_tool_policies` builds a `ToolPolicyServiceDeps`).

**Interfaces:**
- Consumes: `ToolGrantsHook`, `GrantHookError` (Task 3), `GrantRegenerator` (Task 13).
- Produces:
  - `ProjectServiceDeps.grants_hook: Arc<dyn ToolGrantsHook>`.
  - `impl<I: IdGenerator + 'static, C: Clock + 'static> ToolGrantsHook for GrantRegenerator<I, C>`: `lock_in` **without a condition**, then `grant_in(Team)`; no team grant → `Ok(())`; else `catalog_in` (use the catalog, drop the revision) and `regenerate_in(.., GrantOrigin::TenancyChange, ..)`. Maps `RegenError::TooLarge` → `GrantHookError::SetTooLarge`, `Invalid` → `Invalid`, `Tenancy` → `Repository` via a logged backend error.
  - `ProjectService::create` calls `self.grants_hook.on_project_created(&*tx, org, team, actor.prn())` after `create_in` and before the outbox write. `SetTooLarge` → `TenancyError::ToolGrantSetTooLarge`; `Invalid` → `tracing::error!` and `TenancyError::Internal`; `Repository(e)` → `e.into()`.
  - `ToolPolicyServiceDeps.grants: Arc<GrantRegenerator<I, C>>`.
  - `AppState::grant_regenerator(&self) -> Arc<GrantRegenerator<KernelIdGenerator, SystemClock>>`, built once in `AppState::new` from `PgToolGrants`, the tool policy outbox and `GrantLimits { max_grant_bytes: cfg.tool_policies.max_grant_bytes, max_names: cfg.tool_policies.max_tools }`. It exists also when the tool policy feature is off.
  - `fakes.rs`: `RecordingGrantsHook { uow: FakeUnitOfWork, calls: Mutex<Vec<(Uuid, Uuid, usize)>> }` (it holds a clone of the `FakeUnitOfWork` of the harness and records `(org, team, commits_at_call)`, the commit count read at call time), `FailingGrantsHook(fn() -> GrantHookError)`.
- [ ] **Step 1: Failing tests** in `projects.rs`:
  - `create_calls_the_grants_hook_inside_the_transaction` (the hook records `(org, team, commits_at_call)`; assert `commits_at_call == 0` and a uow commit count of 1 after the call).
  - `create_fails_and_commits_nothing_when_the_grant_set_is_too_large` (`FailingGrantsHook` with `SetTooLarge` → `Err(TenancyError::ToolGrantSetTooLarge)`, commit count 0, no `ProjectCreated` event).
  In `grants.rs`: `the_hook_locks_even_when_the_team_has_no_grant` (`FakeToolGrants::lock_calls() == 1`, no version written) and `the_hook_regenerates_when_the_team_has_a_grant` (the new project PRN is in the live text).
  Update every `ProjectServiceDeps` and `ToolPolicyServiceDeps` literal (unit harnesses and `tests/agent_policies_pg.rs:229`, `tests/tool_policies_pg.rs:687`, `tests/tool_policies_held_pg.rs:560`, `tests/mcp_servers_pg.rs:238`, `adapters/http/mod.rs:360`, `application/tool_policies/mod.rs:944`).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib projects tool_policies::grants`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, then `cd rs && cargo build -p paigasus-iam --all-targets` and `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src rs/crates/services/paigasus-iam/tests` — `feat(rs): bind a new project to its team grant in CreateProject (SMA-917)`.

## Task 15: The catalog-write trigger, first-seen and the lock order

**Files:** Modify `rs/crates/services/paigasus-iam/src/application/tool_policies/mod.rs` (`catalog_write`, lines 679-780). Extend `tests/tool_grants_pg.rs`.

**Interfaces:**
- Consumes: `GrantRegenerator::{lock_in, regenerate_in}`, `ToolGrantRepository::record_first_seen_in`.
- Produces: in `catalog_write` step 4, after `apply_catalog_in` and the coupled tenant version: `self.grants.lock_in(&*tx, org)` (the tenant `tool_policy_state` lock is already held from step 3), `record_first_seen_in(tx, org, <upsert name keys>, catalog_revision)` (`catalog_revision` is the tenant catalog revision that `apply_catalog_in` sets in this write; the grant save of Task 16 stamps the same counter), `regenerate_in(tx, org, &next, GrantOrigin::CatalogChange, &author, corr)`. `RegenError::TooLarge` → `Err(TenancyError::ToolGrantSetTooLarge)` (the transaction drops; nothing is written). `CatalogAccepted` does not change.

- [ ] **Step 1: Failing tests.** Unit (`mod.rs` tests, harness with `FakeToolGrants`): `a_catalog_write_regenerates_the_grant_rules` (a team grant `{a}`; put tool `b`; the live grants text still lists only `a`, and it changes when tool `a` is deleted: no `unless`); `a_catalog_write_over_the_grant_budget_fails_and_writes_nothing` (assert the error, no new grants version, no event, no audit entry and `uow.commits() == 0`; the fake does not model a rollback of the grant row); `a_catalog_write_records_first_seen_revisions`. Docker (`tool_grants_pg.rs`, real `ToolPolicyService` built as in `tool_policies_pg.rs:687`): `a_catalog_write_takes_the_tenant_lock_before_the_grants_lock` (hold `tool_grant_state` in tx A; a `put_tool` racer must block inside the grant-state lock statement — `expect_racer_blocked` — and it already holds the tenant row: a second probe tx with `SELECT … FROM tool_policy_state … FOR UPDATE NOWAIT` fails). The test `a_grant_save_never_locks_the_tenant_state` needs `put_tool_grant`, so it lives in Task 16.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib tool_policies::tests::a_catalog_write` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test tool_grants_pg a_catalog_write_takes`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass. Then `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/application/tool_policies/mod.rs rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs` — `feat(rs): regenerate tool grant rules on every catalog write (SMA-917)`.

## Task 16: The grant use cases (put, get, delete) and audit

**Files:** Create `rs/crates/services/paigasus-iam/src/application/tool_policies/grant_rpcs.rs`. Modify `tool_policies/mod.rs` (`mod grant_rpcs;`, re-exports). Extend `rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs` (Docker, one test).

**Interfaces:**
- Consumes: `ResolvedSubject`, `validate_grant`, `effective_tools`, `blocked_by`, `name_key`, `GrantRegenerator`, `Authorize::check`, `ToolPolicyRepository::catalog_snapshot`.
- Produces:

```rust
pub struct GrantAccepted { pub revision: u64, pub grants_version: u64 }
pub enum GrantNameState { Effective, BlockedAbove, NotInCatalog }
pub struct GrantNameView { pub name: String, pub state: GrantNameState, pub blocked_at: Option<SubjectKind> }
pub struct ParentNameView { pub name: String, pub new_not_selected: bool }
pub enum GrantEnforcement { Enforced, LogOnly, Off, NoTenantSet }
pub struct ToolGrantView { pub grant: Option<StoredGrant>, pub names: Vec<GrantNameView>, pub parent_effective: Vec<ParentNameView>, pub enforcement: GrantEnforcement }
impl<I: IdGenerator, C: Clock> ToolPolicyService<I, C> {
    pub async fn get_tool_grant(&self, actor: &Prn, subject: &SubjectRef) -> Result<ToolGrantView, TenancyError>;
    pub async fn put_tool_grant(&self, actor: &Prn, subject: &SubjectRef, names: &[String], expected_revision: u64) -> Result<WriteResult<GrantAccepted>, TenancyError>;
    pub async fn delete_tool_grant(&self, actor: &Prn, subject: &SubjectRef, expected_revision: u64) -> Result<WriteResult<GrantAccepted>, TenancyError>;
}
```

Order of a write: (1) `resolve_subject`. `None`: a node PRN → authorize `ManageToolGrants` at the org PRN inside the node PRN, then reject `GrantSubjectInvalid`; a key id → reject `GrantSubjectInvalid`. (2) Authorize `ManageToolGrants` and find `set_at_level` top-down. Probe these PRNs in order with the same `Authorize::check`, with no audit entry: `org_prn`; then `team_prn` when it is `Some`; then `parent_prn` when it is lower than both (a project-scoped key). The first allow gives the level (`Org`, `Team`, `Project`). No allow at all is `PermissionDenied` (the last probe is the check at `parent_prn`). `set_at_level` is the level of the person who saves, not the level of the parent; `set_by` names the person. (3) `revoked` → `GrantSubjectInvalid`; `archived` → `GrantSubjectArchived`. (4) Canonicalise names with `name_key`, dedupe into a `BTreeSet`. (5) Begin tx; `self.grants.lock_in`; `grant_in` of the subject; `expected_revision` differs → `ToolPolicyVersionConflict` (no row and `expected_revision == 0` is a match). (6) Read the ancestors' grants with `grant_in`, and `(catalog, catalog_revision) = catalog_in`; `parent_effective = effective_tools(ancestors)`; `validate_grant(.., self.grants.limits().max_names)`; violations → `Rejected` (`UnknownTools` → `GrantUnknownTool`, `ExceedsParent` → `GrantExceedsParent` with the names in the message, `TooManyNames` → `GrantSetTooLarge`). (7) `take_revision_in`, `put_grant_in` (`set_by = actor.canonical()`, `set_at_level` = the level from step 2, `catalog_revision` = the tenant catalog revision that `catalog_in` returned in step 6), `regenerate_in(.., GrantOrigin::GrantChange, ..)`; `TooLarge` → `Rejected(GrantSetTooLarge)`. (8) One audit entry `PutToolGrant` at `own_prn` with detail `{"subject_kind","subject_id","level","added":[…],"removed":[…],"revision","grants_version"}`, same `corr` as the event. Commit. Delete follows the same steps (no name checks; a missing row with `expected_revision == 0` is `Accepted { revision: 0, grants_version: 0 }` and writes nothing; audit action `DeleteToolGrant`). `get_tool_grant`: unresolved → `NotFound` after the org authorization above; else authorize `ReadToolGrants` at `own_prn`; names: `NotInCatalog` when out of the catalog, else `BlockedAbove` with `blocked_by(ancestors)`, else `Effective`; `parent_effective` sorted, `new_not_selected = grant.is_some() && !grant.names.contains(n) && first_seen[n] > grant.catalog_revision` (both counters are the tenant catalog revision; `get` reads the catalog with `catalog_snapshot`). `enforcement`: read the live tenant set and the mode of the subject's org with the same repository reads that `get_compiled` and `get_tool_policy_settings` use, with no `ReadToolPolicies` check (the caller passed `ReadToolGrants`). No live tenant set → `NoTenantSet`. Else the mode: `Enforce` → `Enforced`, `LogOnly` → `LogOnly`, `Off` → `Off`.

- [ ] **Step 1: Failing unit tests** (harness with `FakeToolGrants`, `FakeAuthorizer`):
  - `put_creates_a_grant_and_one_audit_entry` (audit action `PutToolGrant`, detail `level == "org"` for a team subject saved by an org admin).
  - `set_at_level_is_the_level_of_the_saver` (`FakeAuthorizer` allows `ManageToolGrants` only at the team PRN: a project subject is stored with `set_at_level == Team`; allowed at the org PRN: `Org`; a project-scoped key saved by a project admin: `Project`).
  - `put_canonicalises_names_to_name_keys` (`["GitHub.Create_Issue", "github.create_issue"]` → stored `{"github.create_issue"}`).
  - `put_rejects_an_added_name_the_parent_blocks` (`tool-grant-exceeds-parent`, message names the tool).
  - `put_rejects_an_unknown_tool`.
  - `put_rejects_a_revoked_key`, `put_rejects_an_archived_subject`, `put_rejects_an_unknown_subject`.
  - `a_stale_expected_revision_is_a_conflict`.
  - `a_recreated_grant_never_reuses_a_revision` (put rev 1, delete with 1, put with 0 → rev 3; a put with expected 1 → `ToolPolicyVersionConflict`).
  - `manage_is_checked_at_the_parent_and_read_at_the_subject` (`FakeAuthorizer::checks()` holds `(ManageToolGrants, <org PRN>)` for a team put, `(ReadToolGrants, <team PRN>)` for a team get; for a project put the checks run `<org PRN>`, then `<team PRN>`, and stop at the first allow).
  - `a_put_takes_the_grants_lock` (`FakeToolGrants::lock_calls() == 1`).
  - `get_marks_blocked_above_not_in_catalog_and_new_not_selected`.
  - `get_enforcement_is_no_tenant_set_without_a_live_tenant_set` (mode `enforce` stored, no live set → `NoTenantSet`).
  - `get_enforcement_follows_the_org_mode` (`it`-style table over a live set: `Enforce` → `Enforced`, `LogOnly` → `LogOnly`, `Off` → `Off`).
  - `get_enforcement_needs_no_read_tool_policies` (`FakeAuthorizer::checks()` holds no `ReadToolPolicies`).
  - `a_save_over_the_budget_is_rejected_and_writes_nothing` (assert `Rejected(GrantSetTooLarge)`, no new version, no event, no audit entry and `uow.commits() == 0`; the fake does not model a rollback of `put_grant_in`).
  - `a_put_uses_the_catalog_revision_of_the_tenant_state` (`seed_catalog(org, catalog, 7)` → the stored grant has `catalog_revision == 7`).
  Docker, in `tests/tool_grants_pg.rs`: `a_grant_save_never_locks_the_tenant_state` (hold the tenant `tool_policy_state` row in a raw tx; `put_tool_grant` completes). Moved here from Task 15: it needs `put_tool_grant`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib tool_policies::grant_rpcs`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass. Then `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test tool_grants_pg a_grant_save_never_locks` and `python3 ci/error-registry/check.py --single-site`. Expected: pass. In `src/`, compare reasons with `RejectionReason::X`, never with a code string.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/application/tool_policies rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs` — `feat(rs): add the tool grant use cases (SMA-917)`.

## Task 17: Reserve the `grant/` id prefix on tenant saves

**Files:** Modify `rs/crates/services/paigasus-iam/src/application/tool_policies/mod.rs` (`compile`, lines 529-567).

**Interfaces:**
- Consumes: `reserved_grant_ids` (Task 6).
- Produces: for `SetKind::Tenant`, after `check_compiled` passes, each id from `reserved_grant_ids(&out.cedar_policies)` is a `RejectionReason::IdInvalid` rejection with `policy_id = Some(id)` and the message `the @id prefix "grant/" is reserved for generated tool grant rules`. The floor is not checked. Add a doc comment on the check: the Dogwood compiler already refuses `/` in an `@id` (`rs/tools/paigasus-policy-compiler/src/compile.rs:193,210`), so this check is defence in depth; the spec requires the reservation.

- [ ] **Step 1: Failing test** in the `mod.rs` tests: `a_tenant_save_with_a_grant_id_is_rejected` (the fake compiler answers with `@id("grant/team/x") forbid(principal, action, resource);` → one `tool-policy-id-invalid` rejection naming `grant/team/x`; nothing stored); `a_floor_save_with_a_grant_id_is_not_checked`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib tool_policies::tests::a_tenant_save_with_a_grant_id`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass. Then `python3 ci/error-registry/check.py --single-site`. Expected: pass (use `RejectionReason::IdInvalid`, no code string, in `src/`).
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/application/tool_policies/mod.rs` — `feat(rs): reserve the grant/ policy id prefix (SMA-917)`.

## Task 18: Merge grants into `GetCompiledToolPolicies`

**Files:** Modify `rs/crates/services/paigasus-iam/src/application/tool_policies/fetch.rs` (`CompiledTenant` lines 13-24, `get_compiled` lines 45-60); `src/adapters/tool_policy_wire.rs` (after line 78); `src/adapters/grpc/tool_policies.rs` (line 555); `src/adapters/http/tool_policies.rs` (line 346). Update version assertions in `application/tool_policies/mod.rs` tests (lines 2300-2390), `mcp_servers.rs:453`, `tests/grpc_tool_policies.rs`, `tests/grpc_tool_policies_held.rs`, `tests/grpc_mcp_servers.rs`, `tests/http_tool_policies.rs` (find them with `grep -n "get_compiled\|GetCompiledToolPolicies\|compiled-tool-policies"`).

**Interfaces:**
- Produces:
  - `CompiledTenant.grants: Option<ToolGrantSetVersion>` — `None` when `set` is `None`.
  - `get_compiled(.., version: Option<u64>)`: `None` → live tenant, then live grants. `Some(v)` → `(t, g) = split_served(v)`; tenant `read_version(Tenant, Some(t))` (t = 0 gives `ToolPolicyVersionNotFound`); `g == 0` → no grants; else `grants.repo().version(org, g)` or `ToolPolicyVersionNotFound`.
  - `pub(crate) fn served_compiled(fetched: &CompiledTenant, org: Uuid) -> Result<pb::CompiledToolPolicySet, TenancyError>` — `compiled_or_empty` of the tenant; when a set exists: `version = served_version(tenant, grants_or_0)` (None → `tracing::error!` + `Internal`), and `cedar_policies = tenant + "\n" + grants.cedar` when the grants text is not empty. Both adapters call it.
- [ ] **Step 1: Failing tests** (unit, `fetch.rs`/`mod.rs` tests and `tool_policy_wire.rs` tests):
  - `the_served_set_appends_the_grant_rules_and_packs_the_version` (tenant v3, grants v2 → `version == (3 << 32) | 2`, text ends with the grant rule).
  - `no_live_tenant_set_serves_version_zero_and_no_grant_rules` (grants v1 exist → `version == 0`, `org_id == ""`, text empty).
  - `a_grants_version_alone_changes_the_served_version`.
  - `a_requested_version_decodes_both_parts` (`Some((1 << 32) | 1)` → tenant 1, grants 1).
  - `a_missing_grants_part_is_not_found` (`Some((1 << 32) | 9)` → `ToolPolicyVersionNotFound`).
  - `a_raw_pre_rollout_version_is_not_found` (`Some(3)` → `ToolPolicyVersionNotFound`).
  - Update the existing assertions to the served form (`Some(1)` → `Some(1 << 32)`; `version == N` → `N << 32`).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib tool_policies tool_policy_wire`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, then `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_tool_policies --test grpc_tool_policies_held --test grpc_mcp_servers --test http_tool_policies`, then `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam` — `feat(rs): serve tool grant rules with the tenant set (SMA-917)`.

## Task 19: gRPC adapter and service-level Docker tests

**Files:** Modify `rs/crates/services/paigasus-iam/src/adapters/grpc/tool_policies.rs` (replace the three stubs of Task 2). Create `rs/crates/services/paigasus-iam/tests/grpc_tool_grants.rs`.

**Interfaces:**
- Consumes: Task 16 methods; `rejections_to_pb`; `convert::status_to_grpc`; `record_grpc`.
- Produces: `fn subject_from_pb(s: Option<pb::ToolGrantSubject>) -> Result<SubjectRef, Status>` — a missing oneof, an unparsable PRN, a PRN that is not a team or a project (`TenancyNodeRef::from_prn` accepts an organization PRN, so `subject_from_pb` refuses `TenancyNodeRef::Organization` itself with `InvalidArgument`), or an unparsable key id (`ApiKeyId::from_str`) is `InvalidArgument` through `convert::node_uuid`'s error path; `fn level_to_pb(GrantLevel) -> i32`; `fn kind_level_to_pb(SubjectKind) -> i32` (`Team` → `TEAM`, `Project` → `PROJECT`); `fn grant_view_to_pb(&ToolGrantView) -> pb::GetToolGrantResponse` (sets `enforcement`; `fn enforcement_to_pb(GrantEnforcement) -> i32`). RPC names in `record_grpc`: `GetToolGrant`, `PutToolGrant`, `DeleteToolGrant`.

- [ ] **Step 1: Failing tests** in `tests/grpc_tool_grants.rs` (copy `Env` and `setup(true, true, ..)` from `tests/grpc_tool_policies.rs`; create teams and projects with the tenancy gRPC service; issue keys with the service-account gRPC service; put the catalog `["a","b","c"]` and an accepting tenant set):
  - `the_authorization_table_holds`: team subject — `org_admin` put accepted, `team_admin` of that team → `PermissionDenied`; project subject — `team_admin` accepted, `project_admin` of it → `PermissionDenied`; project-scoped key — `project_admin` accepted, `org_member` → `PermissionDenied`; `team_admin` get of its own team → OK; `org_member` get → `PermissionDenied`.
  - `a_grant_save_does_not_change_the_tenant_set_version` (`GetToolPolicySet` version before == after; served version tenant part unchanged, grants part +1).
  - `two_parallel_grant_saves_for_different_subjects_both_land` (both rule ids in `cedar_policies`).
  - `a_grant_save_waits_for_the_grants_lock` (hold `tool_grant_state` in a raw tx; the put racer blocks — `expect_racer_blocked` on the lock statement prefix; after commit it succeeds).
  - `create_project_waits_for_a_held_grants_lock` (hold the lock in tx A with **no** team grant committed; spawn `CreateProject`; `expect_racer_blocked`; in tx A insert a team grant through the repository and regenerate; commit; await the project; the live cedar's team rule lists the new project PRN).
  - `a_new_project_joins_the_team_rule` (no race).
  - `a_project_scoped_key_is_decided_against_the_served_set` (issue a key scoped to a project of a team with grant `{a}`; `IntrospectApiKey` gives `scope_prn` and `key_id`; compile the `GetCompiledToolPolicies` answer with `ToolPolicies::compile` and decide with `RequestInfo::new(scope_prn, "chat_completions", "m", key_id)` → `b` is `Deny`, `a` is `Allow`).
  - `the_size_budget_rejects_a_save_and_fails_create_project` (config `max_grant_bytes` small: a put gets `tool-grant-set-too-large`; with a stored team grant just under the budget, `CreateProject` fails with reason `tool-grant-set-too-large` and `ListProjects` is empty).
  - `an_archived_subject_and_a_revoked_key_are_rejected`.
  - `a_tenant_save_with_a_grant_id_is_rejected_over_grpc`.
  - `an_organization_prn_subject_is_invalid_argument` (a `ToolGrantSubject` with the org PRN → `InvalidArgument` on `GetToolGrant` and `PutToolGrant`; no `tool-grant-subject-invalid` rejection).
  - `get_reports_the_parent_effective_names`.
  - `get_reports_the_enforcement_state` (a `team_admin`, who lacks `ReadToolPolicies`, gets `NO_TENANT_SET` before the first tenant save, then `ENFORCED` after a save with mode enforce, then `LOG_ONLY` and `OFF` after mode changes).
- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_tool_grants`. Expected: `Unimplemented` failures.
- [ ] **Step 3: Implement** the three RPCs.
- [ ] **Step 4: Run.** Expected: pass. Then `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src/adapters/grpc/tool_policies.rs rs/crates/services/paigasus-iam/tests/grpc_tool_grants.rs` — `feat(rs): serve the tool grant RPCs (SMA-917)`.

## Task 20: The generator-revision sweep at boot

**Files:** Modify `rs/crates/services/paigasus-iam/src/application/tool_policies/grants.rs`, `src/main.rs` (spawn next to the re-compile boot run, lines 755-790). Extend `tests/tool_grants_pg.rs`.

**Interfaces:**
- Produces: `pub async fn sweep_generator_revision(&self) -> Result<usize, TenancyError>` on `GrantRegenerator`. For each org from `orgs_with_generator_other_than(TOOL_GRANT_GENERATOR_REVISION)`: begin, `lock_in`, re-check the revision, `catalog_in` (use the catalog, drop the revision), `regenerate_in(.., GrantOrigin::Regenerate, Author::of(None), ..)`, `set_generation_in(tx, org, TOOL_GRANT_GENERATOR_REVISION)`, commit. A `TooLarge` or `Invalid` org is logged with `tracing::error!` and skipped (its old version stays). Returns the number of orgs processed (the generator revision was stamped), including an org whose text did not change. `main` spawns it the same way as the boot recompile (`servers.spawn`, lines 761-787), always (also with the tool policy feature off), and logs the count.

- [ ] **Step 1: Failing tests** (Docker): `the_sweep_regenerates_an_org_at_an_older_generator_revision` (raw-set `generator_revision = 0` with a grant row and no version → sweep returns 1 (processed); version 1 with `origin = 'regenerate'`; `generator_revision == TOOL_GRANT_GENERATOR_REVISION`); `the_sweep_writes_no_version_for_identical_text` (a second sweep after a raw reset of the revision → returns 1 (processed, text unchanged), no version 2).
- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test tool_grants_pg sweep`. Expected: compile error.
- [ ] **Step 3: Implement** and wire in `main.rs`.
- [ ] **Step 4: Run.** Expected: pass. `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test boot_lifecycle_pg`, then `python3 ci/error-registry/check.py --single-site`. Expected: pass.
- [ ] **Step 5: Commit.** `git add rs/crates/services/paigasus-iam/src rs/crates/services/paigasus-iam/tests/tool_grants_pg.rs` — `feat(rs): regenerate tool grant rules after a generator change (SMA-917)`.

## Task 21: Gateway-level test (no gateway code change)

**Files:** Modify `rs/crates/services/paigasus-gateway/tests/tool_policy_iam_source.rs` (after `a_mode_change_alone_at_iam_applies_on_the_next_load`, ~line 468).

**Interfaces:**
- Consumes: the real `IamPolicySource` (it calls `tenant_from_response`) and `PolicyCache`, `RequestToolPolicy`, the fake server, `tenant_response`.

- [ ] **Step 1: Write the tests.** `PERMIT_ALL` does not exist in this file. Define `const PERMIT_ALL: &str = r#"@id("all") permit(principal, action, resource);"#;` in the test file.
  - `a_grants_part_change_alone_recompiles_the_set`: script `tenant_response((3 << 32) | 1, Enforce, PERMIT_ALL)`; tools `x`, `y` both pass. Script `tenant_response((3 << 32) | 2, Enforce, PERMIT_ALL + "\n@id(\"grant/keys/0000000000000000\") forbid (principal, action, resource) unless { action in [Pgs::Gateway::Action::\"y\"] };")`; `cache.invalidate_all()`; the next apply sends only `y`.
  - `the_same_served_version_keeps_the_stored_set` (control): the second script keeps `(3 << 32) | 1` with the grant text; after `invalidate_all()` both tools still pass. This proves that the version, not the text, drives the recompile.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-gateway --test tool_policy_iam_source grants_part same_served`. Expected: pass. If the first fails, the served encoding does not reach the token: stop and report.
- [ ] **Step 3: Commit.** `git add rs/crates/services/paigasus-gateway/tests/tool_policy_iam_source.rs` — `test(rs): prove a grants version change recompiles the gateway set (SMA-917)`.

## Task 22: Perf case

**Files:** Modify `rs/crates/services/paigasus-gateway/tests/perf.rs` (new tests after line 246).

**Interfaces:**
- Consumes: `paigasus_iam_core::tool_grant::{generate_grant_rules, GrantModel, TeamRuleInput, ProjectRuleInput}` (dev-dependency), `FilePolicySource` (`catalog.json` beside `policies.cedar`).

- [ ] **Step 1: Write the tests** (`#[ignore = "a measurement in release mode"]`):
  - `p99_policy_overhead_with_500_tools_and_200_grant_rules`: catalog of 500 names (`read_file`, `blocked_rm`, `tool_0..497`); 100 team rules and 100 project rules, each with 60 names, so the generated text is close to 512 KiB; assert `text.len() <= 524_288`; tenant text = `tenant_policies()` + generated text; same request loop and `assert!(p99 < 0.015)` as `p99_policy_overhead_with_50_policies`. Print the text bytes.
  - `cold_load_and_compile_with_200_grant_rules`: as `cold_load_and_compile_of_50_policies`; `assert!(took < Duration::from_millis(50))`.
  - `tools_list_decisions_over_500_tools_with_200_grant_rules`: compile with `ToolPolicies::compile`; decide each of the 500 names with a scope that one team rule matches; print the total; `assert!(total < Duration::from_millis(15))`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --release -p paigasus-gateway --test perf --run-ignored only --no-capture grant`. Expected: pass. Write the printed numbers into the runbook in Task 23. If a limit fails, lower the default `max_grant_bytes` (Task 12 test and Global Constraints too) until the case passes at the new budget, and record both runs.
- [ ] **Step 3: Commit.** `git add rs/crates/services/paigasus-gateway/tests/perf.rs` — `test(rs): measure tool grant rules at the size budget (SMA-917)`.

## Task 23: Docs

**Files:** Modify `docs/tool-policies/tenant-guide.md` (new "## 8. Tool grants (SMA-917)" after section 7; the error table in section 6, line 575); `docs/ops/RUNBOOK-tool-policies.md` (new "## 15. Tool grants (SMA-917)").

- [ ] **Step 1: Write.** Tenant guide: grants limit API keys only, not people who sign in; no grant = inherit; an empty grant blocks all tools; new catalog tools are blocked until selected; the reserved `grant/` prefix; rule ids `grant/team/<uuid>`, `grant/project/<uuid>`, `grant/keys/<n>` with origin `tenant` in the decision trace; who edits which grant (the §5.4 table, and that a lower admin can edit a grant that a higher admin saved, with `set_by` and `set_at_level`; `set_at_level` is the level at which the save was authorized, found top-down, so an org admin who saves a project grant shows `org`; the compiler already refuses `/` in an `@id`, so the `grant/` reservation is defence in depth); mode `off` and `log_only`; no grants without a live tenant set; fail-open with `max_stale` stops grants with the tenant set; the propagation delay (the event, then the next load); the SMA-756 hand-written examples stay valid. Add the five codes to the error table. Runbook: `max_grant_bytes` and its start-up check with `max_result_bytes` and the 256 KiB margin; the served-version encoding and the one-time recompile at rollout; the Task 22 numbers; the generator-revision sweep; rollback: an older IAM ignores the tables, serves the tenant version alone, the served version goes down and the gateway loads the tenant-only set, so **grants stop being enforced and nothing reports it**; the down migration drops the five tables.
- [ ] **Step 2: Check.** `grep -n "grant/" docs/tool-policies/tenant-guide.md` shows the new section. If the docs name `ciReport.json`, add the `<!-- moon-diagnosis:ok -->` marker (ci/CLAUDE.md check 12).
- [ ] **Step 3: Commit.** `git add docs/tool-policies/tenant-guide.md docs/ops/RUNBOOK-tool-policies.md` — `docs(repo): document tool grants for tenants and operators (SMA-917)`.

## Task 24: Mutation checks and the full gate run

**Files:** none changed at the end (mutations are reverted).

- [ ] **Step 1: Clean tree.** `git status --short` is empty. Each mutation must compile: run with `--no-fail-fast`.
- [ ] **Step 2: Mutation A — remove the lock call.** Delete the `self.grants.lock_in(..)` line in `put_tool_grant` (`grant_rpcs.rs`). Run `cd rs && cargo nextest run -p paigasus-iam --lib --no-fail-fast tool_policies::grant_rpcs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_tool_grants --no-fail-fast`. Expected: `a_put_takes_the_grants_lock` and `a_grant_save_waits_for_the_grants_lock` fail. Revert with `git checkout -- <file>`.
- [ ] **Step 3: Mutation B — remove the CreateProject hook.** Delete the `on_project_created` call in `projects.rs`. Expected: `create_calls_the_grants_hook_inside_the_transaction`, `a_new_project_joins_the_team_rule` and `create_project_waits_for_a_held_grants_lock` fail. Revert.
- [ ] **Step 4: Mutation C — conditional lock.** In the hook impl, move `lock_in` after the `grant_in(Team)` check and return early when there is no team grant. Expected: `the_hook_locks_even_when_the_team_has_no_grant` and `create_project_waits_for_a_held_grants_lock` fail. Revert. `git status --short` is empty.
- [ ] **Step 5: Full graph.** Run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md` with `--base origin/main --include-relations`. Re-run the bash-4+ gates under `/opt/homebrew/bin/bash` (`ci/ruff/run.sh`, `ci/next-public/run.sh`, `ci/publish-metadata/run.sh`, `ops/nats/check-subjects.sh`, `ci/version-lockstep/run.sh`) as the root `CLAUDE.md` says. Expected: green, or only the documented host artifacts.
- [ ] **Step 6: Record** the three mutation results (test names that failed) in the PR description draft. No commit.

---

## Self-review

**Spec coverage**

| Spec | Tasks |
|---|---|
| §5.1 model, inherit, chain, effective, unregistered, new tools blocked | 3, 4, 6, 7 |
| §5.2 storage, revision without ABA | 10, 11, 16 |
| §5.3 validation and rejection codes | 5, 9, 16, 19 |
| §5.4 authorization, starter roles, revision 14, archived subject | 8, 16, 19 |
| §5.5 generator, revision constant, escaping, `grant/` prefix, migration check, probe | 1, 6, 10, 17 |
| §5.6 merge, served version, `Some(v)`, proto comment, event, size budget, perf, mode | 2, 12, 13, 18, 21, 22, 23 |
| §5.7 locking rule, lock order, triggers, byte-identical, failure semantics, hook wiring | 11, 13, 14, 15, 20 |
| §5.8 RPCs, parent effective names, first-seen revision, enforcement state | 2, 11, 15, 16, 19 |
| §5.9 console (the enforcement notice reads `GetToolGrantResponse.enforcement`: 2, 16, 19) | PR 2 |
| §5.10 audit, tenant guide, runbook | 16, 23 |
| §5.11 rollout, rollback, down migration | 10, 23 |
| §6 probe | 1 |
| §6 iam-core units (effective, generator, validator) | 4, 5, 6 |
| §6 kernel-level | 7 |
| §6 gateway-level | 21 |
| §6 IAM service (triggers, tenant version unchanged, parallel saves, CreateProject race, introspected key, size budget, authorization, archived, revoked, prefix) | 15, 19, 20 |
| §6 mutations | 24 |
| §6 perf | 22 |
| §6 starter policy | 8 |
| §6 console | PR 2 |

**Type consistency.** New names are defined once: `SubjectKind`, `GrantLevel`, `GrantOrigin`, `GrantKey`, `StoredGrant`, `ToolGrantState`, `ToolGrantSetVersion`, `SubjectRef`, `ResolvedSubject`, `GrantModel` and its inputs, `ToolGrantRepository`, `ToolGrantsHook`, `GrantHookError`, `served_version`, `split_served`, `VERSION_PART_LIMIT` (Task 3); `ChainLink`, `effective_tools`, `blocked_by` (Task 4); `GrantViolation`, `validate_grant` (Task 5); `TOOL_GRANT_GENERATOR_REVISION`, `GRANT_ID_PREFIX`, `generate_grant_rules`, `cedar_string`, `key_group_id`, `reserved_grant_ids` (Task 6); `RejectionReason::Grant*`, `TenancyError::ToolGrantSetTooLarge` (Task 9); `PgToolGrants` (Task 11); `GRANT_RESPONSE_MARGIN_BYTES`, `max_grant_bytes` (Task 12); `GrantLimits`, `RegenOutcome`, `RegenError`, `GrantRegenerator`, `grants_published`, `FakeToolGrants` (Task 13); `grants_hook`, `grants`, `grant_regenerator()` (Task 14); `GrantAccepted`, `ToolGrantView`, `GrantNameView`, `GrantNameState`, `ParentNameView` (Task 16); `served_compiled` (Task 18); `subject_from_pb` (Task 19); `sweep_generator_revision` (Task 20). Existing names used as read: `lock_state_in`, `check_compiled`, `compiled_or_empty`, `authorize_org`, `WriteResult::Rejected`, `ToolPolicySetKey`, `STARTER_POLICY_REVISION`, `EXPECTED_STARTER_CONTENT_HASH`, `TONIC_DEFAULT_DECODE_LIMIT_BYTES`, `TenancyNodeRef::canonical`, `ApiKeyId` `Display`.

**Review Focus check.** Each item has a test in its owning task: 1 → Task 16, 2 → Task 6, 3 → Task 18, 4 → Task 16, 5 → Task 18.

**Deviations from the spec text, made inside §7's latitude.**
- Five tables, not four: `tool_catalog_first_seen` holds the first-seen catalog revision per name (§5.8) without a change to an existing table (§5.2, §5.11).
- `tool_grant` also stores `catalog_revision`, the tenant catalog revision at the save (needed for "new, not selected", §5.8). `tool_grant_state` has no catalog revision.
- A grant with more names than `limits.max_tools` is rejected with `tool-grant-set-too-large`; the spec names no code for it.
- The tenant `iam.policy.tool_set.published` event of a tenant write keeps its raw tenant version. Only the grants event carries the served version (§5.6 states only that).
- Added after the PR 2 plan found two gaps: the five SDK `PRESENTATION` rows (Task 2, Step 1b), because the TS table is total over `ErrorReason` and `paigasus-sdk-ts:typecheck` fails in this PR without them; and `GetToolGrantResponse.enforcement` (Tasks 2, 16, 19), because team and project admins lack `ReadToolPolicies` and the console cannot read the mode.

---

## Addendum: kernel performance (user decision 2026-12-18)

**Decision.** Task 22 failed all three limits at 200 rules (p99 14.6-15.5 ms, cold load 121-135 ms, tools/list 67 ms). No rule shape fixes this (`.superpowers/sdd/2026-12-17-sma-917-pr1-iam-tool-grants/perf-investigation.md` §3). The user chose the kernel fix in PR 1. Tasks 22a-22c come after Task 22 and before Task 23.

**Scope change to the Global Constraints.** The gateway code still does not change (`paigasus-gateway`, `paigasus-gateway-core`). `paigasus-kernel` `src/tool_policy/` changes. The kernel public API gains one read-only accessor (`ToolPolicies::grant_prefilter`). The decision result types (`Verdict`, `ToolVerdict`) do not change.

**FFI and wasm.** The `tool-policy` feature is enabled only by `paigasus-gateway-core`, `paigasus-agent-host-core` and `paigasus-iam-core`. No binding crate (`paigasus-wasm`, `paigasus-py-bindings`, `paigasus-node-bindings`) and not `paigasus-kernel-parity` enable it, so no changed type crosses the FFI boundary and no change reaches wasm32. The tasks add no dependency: `regex` is already in the `tool-policy` tree through `detectors`. The cache uses `std::sync::Mutex`. `ToolPolicies` must stay `Send + Sync`, because the gateway shares `Arc<ToolPolicies>` (`policy/snapshot.rs`) across request tasks. A static assertion pins this.

**Rulings.**
- **Part 4 (action-group entities per grant list) is out of PR 1.** It changes the generator text (a `TOOL_GRANT_GENERATOR_REVISION` bump and a boot sweep of every org), the Task 1 probe (the `grant-set/<id>` action is not in the tenant schema at revision 3) and the kernel entity build (a second parent for each listed name). It is not measured end to end. Parts 1-3 pass all three limits without it. Record it as a follow-up in the PR description, not as a Linear issue.
- **tools/list limit: 20 ms, plus a relative assertion.** The 15 ms limit is new in this plan, not an existing limit (SMA-752 and SMA-756 have no tools/list limit). The prototype measured 14.4-14.7 ms, a margin under 0.6 ms. The rest is the 60-literal set that Cedar builds again for the one matching rule (about 5 ms), and that cost does not depend on the rule count. 20 ms still catches the defect that this addendum fixes: without the prefilter, the floor of any 200-rule shape is 36.4 ms (findings §3, `when { false }`). The relative assertion catches a partial regression on any machine: tools/list at 200 rules is at most 1.25 × tools/list at 2 rules (the same matching rule) + 1 ms, measured in the same test run. p99 < 15 ms and cold load < 50 ms stay as they are.

**Security rule for all three tasks.** The prefilter is on the decision path. A wrong prefilter drops a `forbid` from the slice, and the grant then does not apply. So: a tenant policy without the `grant/` prefix is never filtered; a `grant/` policy is filtered only when it passes the structural check of Task 22a; every other `grant/` policy stays in every slice.

### Task 22a: The structural check and the cheap compile path for `grant/` rules

**Files:** Create `rs/crates/libs/paigasus-kernel/src/tool_policy/grant_shape.rs`. Modify `rs/crates/libs/paigasus-kernel/src/tool_policy/mod.rs` (`mod grant_shape;`), `rs/crates/libs/paigasus-kernel/src/tool_policy/compile.rs` (`parse_set`, `compile`).

**Interfaces:**

```rust
// grant_shape.rs
/// The context attribute that the `when` of a generated grant rule reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantField { Scope, Key }

/// Whether `p` (as parsed, before the rekey) is exactly one of the generator's forms
/// (`paigasus-iam-core` `tool_grant/generate.rs`). `None` keeps the policy on the full path.
pub(crate) fn grant_shape(id: &str, p: &Policy) -> Option<GrantField>;
```

`grant_shape` returns `Some` only when all of these hold. The first five use the Cedar API. The last ones use `p.to_cedar()` (the source text; `None` gives `None`):

1. `id` starts with `grant/` (`GRANT_PREFIX`; the kernel does not depend on `paigasus-iam-core`, so define the constant in `grant_shape.rs` with a comment that names `GRANT_ID_PREFIX`).
2. `p.effect() == Effect::Forbid`.
3. `p.principal_constraint()`, `p.action_constraint()` and `p.resource_constraint()` are all `Any`.
4. `p.annotations()` holds exactly one annotation, `id`.
5. The policy is not a template (already true after `parse_set`).
6. The whole text matches this anchored pattern (one `regex::Regex`, built once in a `std::sync::OnceLock`):

```text
STR  = "(?:[^"\\\n]|\\[nrt0\\'"]|\\u\{[0-9a-fA-F]{1,6}\})*"
LIST = \[STR(?:, STR)*\]
ACT  = Pgs::Gateway::Action::STR
WHEN = LIST\.contains\(context\.request\.(scope|key)\)      -> Scope or Key
     | context\.request\.scope == STR                        -> Scope
RULE = ^(?:@id\(STR\)\s*)?forbid \(principal, action, resource\) when \{ WHEN \}(?: unless \{ action in \[ACT(?:, ACT)*\] \})?;?\s*$
```

7. Each `ACT` literal decodes (only `\"`, `\\` and `\u{…}`; any other escape gives `None`) to a name that equals `normalise(name)`. This replaces `check_actions` for a shaped rule. A rule that fails here goes on the full path, and `check_actions` then reports `ActionNotNormal` as before.

The check makes no use of the literal values for the decision. Task 22b evaluates the `when` with Cedar itself. The check only proves that the `when` reads nothing but `context.request.scope` or `context.request.key`, and that the `unless` reads nothing but `action` against `Pgs::Gateway::Action` literals.

Changes in `compile.rs`:
- `parse_set` returns `Vec<(String, Policy, Option<GrantField>)>`. It calls `grant_shape` first, and calls `check_actions` only when the result is `None`. The floor never has shaped rules: `compile_floor` ignores the field.
- `compile` keeps two sets: `base` (floor, non-`grant/` tenant policies and unshaped `grant/` policies) and `grant_rules` (the shaped rules, rekeyed as `tenant/<id>`). `set` stays the full merged set, built as before.
- `optimistic` runs over `base` only, and then adds every shaped rule unchanged. A shaped rule reads only `context.request`, so `optimistic()` would keep it anyway.
- `reads_screen_dependent` runs `screen_dependent` over `base` only. A shaped rule reads only `context.request`, so it is never screen-dependent.

- [ ] **Step 1: Failing tests** in `grant_shape.rs` (`#[cfg(test)] mod tests`). Write each rule text in the generator's exact form (copy the expected strings of `generate.rs` tests `a_team_rule_lists_the_team_and_all_its_projects` and the project rule):
  - `the_three_generator_forms_are_shaped`: the team form gives `Some(Scope)`, the project form gives `Some(Scope)`, the key form gives `Some(Key)`. Each also without `unless` (an empty grant).
  - `escaped_literals_are_shaped`: a scope `prn:"x\y\u{e9}` written with `cedar_string`-style escapes (`\"`, `\\`, `\u{e9}`) gives `Some(Scope)`. A non-ASCII action name `caf\u{e9}` gives `Some(_)`.
  - `variants_are_not_shaped`: each of these gives `None`: an id without `grant/` (`@id("team/x")`); a `permit`; `principal == Pgs::Iam::Principal::"u"` in the head; `action == …` in the head; a second annotation `@reason("x")`; `when { context.request.scope like "*" }`; `when { context.request.model == "m" }`; `when { action == Pgs::Gateway::Action::"a" }`; `when { context has input }`; `when { [..].contains(context.request.scope) || true }`; `when { [..].contains(context.request.scope) && context.input.x == 1 }`; two `when` clauses; `unless { action in Pgs::Gateway::Action::"InvokeTool" }` (no list); an `unless` literal of another type (`Pgs::Iam::Principal::"a"`); an `unless` literal `Read_File` (not normal); a comment `// x` inside the text.
  - In `compile.rs` tests: `a_non_normal_literal_in_a_grant_rule_is_still_a_compile_error` (`@id("grant/team/x") forbid (principal, action, resource) when { context.request.scope == "s" } unless { action in [Pgs::Gateway::Action::"Read_File"] };` gives `ActionNotNormal("Read_File")`).
  - In `compile.rs` tests: `shaped_rules_keep_the_optimistic_and_screen_results`: for a tenant text with `@id("all") permit(principal, action, resource);`, one floor forbid that reads `context.findings`, and three shaped rules, the optimistic set holds the same ids as `optimistic(&full_set, DROP_READS, true)`, and `reads_screen_dependent()` equals the value that the full JSON walk gives (compute both in the test).
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy --lib tool_policy::grant_shape tool_policy::compile`. Expected: compile error (`grant_shape` does not exist).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same command, then `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy && cargo clippy -p paigasus-kernel --features tool-policy --all-targets -- -D warnings`. Expected: pass, with every existing kernel test unchanged.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-kernel/src/tool_policy` — `perf(rs): compile generated grant rules without a JSON walk (SMA-917)`.

**Task 23 update:** none for this task alone (Task 22c gives the numbers).
**Task 24 update:** Mutation D (below) targets `grant_shape`.

### Task 22b: The per-(scope, key) prefilter, the bounded cache and the borrowed `Entities`

**Files:** Create `rs/crates/libs/paigasus-kernel/src/tool_policy/prefilter.rs`. Modify `rs/crates/libs/paigasus-kernel/src/tool_policy/{mod.rs, compile.rs, decide.rs, optimistic.rs}`.

**Interfaces:**

```rust
// prefilter.rs
/// The most cached slices for one compiled `ToolPolicies`. At the bound, the whole map is cleared.
pub(crate) const GRANT_SLICE_CACHE_BOUND: usize = 4096;

/// The base sets and the shaped grant rules of one compiled set, with the slice cache.
pub(crate) struct GrantIndex {
    base_merged: PolicySet,
    base_optimistic: PolicySet,
    rules: PolicySet,                     // the shaped rules, ids `tenant/grant/…`
    bound: usize,                         // GRANT_SLICE_CACHE_BOUND; a smaller value in tests only
    cache: Mutex<HashMap<(String, String), Arc<GrantSlice>>>,
}
/// `Clone` gives the same sets and an EMPTY cache.
impl Clone for GrantIndex { … }

/// base ∪ the shaped rules whose `when` holds (or errors) for one (scope, key).
pub(crate) struct GrantSlice { pub merged: PolicySet, pub optimistic: PolicySet }

/// The sets that one decision evaluates.
pub(crate) enum Sets<'a> { Full(&'a ToolPolicies), Slice(Arc<GrantSlice>) }
impl Sets<'_> { pub fn merged(&self) -> &PolicySet; pub fn optimistic(&self) -> &PolicySet; }

/// Counts for tests and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrantPrefilter {
    /// `grant/` rules that the prefilter may leave out of a slice.
    pub shaped: usize,
    /// `grant/` rules that stay in every slice (they failed the structural check).
    pub unshaped: usize,
}

// compile.rs
impl ToolPolicies {
    /// The prefilter counts of this compiled set.
    #[must_use]
    pub fn grant_prefilter(&self) -> GrantPrefilter;
    /// The sets for a request. `Full` when the set has no shaped rule.
    pub(crate) fn sets_for(&self, request: &RequestInfo) -> Sets<'_>;
    #[cfg(test)] pub(crate) fn without_prefilter(&self) -> ToolPolicies;   // grant index None
    #[cfg(test)] pub(crate) fn with_cache_bound(self, bound: usize) -> ToolPolicies;
    #[cfg(test)] pub(crate) fn cached_slices(&self) -> usize;
}
pub(crate) fn action_entity(policies: &ToolPolicies, normalised: &str) -> (EntityUid, Cow<'_, Entities>, ActionGroup);
// decide.rs
pub(crate) fn request<'p>(…, policies: &'p ToolPolicies) -> Option<(Request, Cow<'p, Entities>, Seen, ActionGroup)>;
```

`ToolPolicies` gets a field `grants: Option<GrantIndex>`: `None` when the compiled set has no shaped rule (no slice, no cache, no extra cost). `ToolPolicies` keeps `#[derive(Clone)]`; the `GrantIndex` `Clone` gives the empty cache.

Body rules that the tests do not fix by themselves:
- **The slice build (one Cedar pass).** Build a request with the parsed principal and resource of the facts, a SENTINEL action of another entity type, `Pgs::Gateway::Prefilter::"sentinel"`, and a context that holds only `{ request: { scope, key } }`. Use `Entities::empty()`. Run `Authorizer::is_authorized` over `rules`. A rule is live when it is in the reason set or in the error set. The sentinel has another type and no parents, so no `unless` list holds it. A shaped forbid is therefore in the reason set exactly when its `when` holds for (scope, key). The slice is `base_merged ∪ live` and `base_optimistic ∪ live`. If the request cannot be built, return `Sets::Full`.
- **The cache.** The key is the pair `(scope, key)`, owned strings in a tuple (never a joined string). Look up under the lock, and release the lock before the Cedar pass. After the pass, insert under the lock. When `len() >= bound`, `clear()` the map first. A poisoned lock gives `Sets::Full` for that decision (correct, only slower). Two threads that miss the same key both build the slice; the second insert replaces the first, and both slices are equal. The cache lives in the `ToolPolicies` instance, so a recompile (a new policy version) starts with an empty cache, and `Clone` starts with an empty cache too. The worst case under eviction is one Cedar pass over the shaped rules per decision, which is the cost of today.
- **Bound: 4096 entries.** Each entry holds two sets that share their policies with the base, plus the live rules. A gateway pod sees one (scope, key) per API key and per signed-in scope. 4096 covers the active keys of one org and caps the memory. Whole-map clear is chosen over LRU: no new dependency, O(1) amortised, and no eviction order to get wrong.
- `decide_with_slots` evaluates `policies.sets_for(&facts.request).merged()`. `is_forbid` and `origin` keep reading the full `set` (every slice policy is in it). `decide_tool`'s `evaluate` uses `.optimistic()` of the same `Sets`.
- `action_entity` returns `Cow::Borrowed(&policies.entities)` for a catalog name and `Cow::Owned(…)` for an unregistered name (as today).

- [ ] **Step 1: Failing tests** in `prefilter.rs` (`#[cfg(test)] mod tests`). The fixture: the shipped floor (`include_str!` as in `compile.rs` tests), a tenant permit-all, one tenant forbid (`no-rm`), and grant rules in the generator's exact form: 2 team rules (team PRN + 2 project PRNs each, overlapping in one project), 2 project rules (one without `unless`), 2 key rules (one with 2 key ids), one rule with escaped literals. Add 4 MALFORMED `grant/` rules that are valid Cedar and that each deny only part of the pool: `when { context.request.scope like "prn:pgs:iam:::team/*" }`, `when { action == Pgs::Gateway::Action::"t1" }`, `when { context.request.model == "m2" }`, `when { context.input has x }`. Catalog: `t0..t9`, `blocked_rm`. The `like "*"` form is covered by `variants_are_not_shaped`; here it would deny every request and hide differences.
  - `prefiltered_decisions_equal_full_decisions` (proptest, 512 cases): draw scope from the 5 PRNs, `prn:pgs:iam:::org/x`, an unmatched PRN and `""`; key from the 3 key ids, an unmatched id and `""`; model from `m1`, `m2`; tool from the catalog and `zzz` (unknown); input from `{}`, `{"x":1}`, free text. For one shared compiled instance `p` and `p.without_prefilter()`: `decide(..)` gives equal `Verdict`s (the whole struct: decision, determining, errored, the forbid lists, the floor flag) and `decide_tool(..)` gives equal `ToolVerdict`s. Run the same draws on a second instance with `with_cache_bound(2)`, so the eviction path runs.
  - `the_fixture_gives_both_outcomes`: fixed draws give at least one `Allow` and one `Deny` from `decide`, and at least one `MayAllow` and one `DeniedForAllInputs` from `decide_tool`, so the equivalence test cannot pass on a set that denies everything.
  - `a_malformed_grant_rule_is_never_filtered`: `p.grant_prefilter() == GrantPrefilter { shaped: 7, unshaped: 4 }`; for every (scope, key) of the pool, each of the 4 malformed ids is in `sets_for(..).merged()` and `.optimistic()` where the full optimistic set holds it.
  - `a_matching_rule_is_in_the_slice_and_a_non_matching_rule_is_not`: for one project PRN, both team rules that list it and its project rule are in the slice; the other project rule is not. For a key id, its key rule is in, the other key rule is not. For scope `""` and key `""`, no shaped rule is in.
  - `a_tenant_policy_is_never_filtered`: every non-`grant/` policy of the full set is in every slice of the pool.
  - `the_cache_keys_on_scope_and_key`: decide with (s1, k1), then with (s1, k2): the key rule of k1 denies in the first and is absent in the second; `cached_slices() == 2`.
  - `the_cache_is_bounded_and_clears_at_the_bound`: with `with_cache_bound(2)`, 3 distinct pairs give `cached_slices() == 1` after the third.
  - `a_recompile_and_a_clone_start_with_an_empty_cache`: after one decision `cached_slices() == 1`; a new `compile` of the same text gives 0; `p.clone()` gives 0.
  - `a_set_without_shaped_rules_uses_the_full_sets`: tenant text without `grant/` gives `GrantPrefilter { shaped: 0, unshaped: 0 }` and `matches!(sets_for(..), Sets::Full(_))`.
  - `concurrent_decisions_agree`: 8 `std::thread::scope` threads share one `&ToolPolicies` (and call through an `Arc`), each runs the whole pool; every verdict equals the `without_prefilter()` verdict.
  - `tool_policies_is_send_and_sync`: `fn assert_send_sync<T: Send + Sync>() {}` called with `ToolPolicies`.
  - In `compile.rs` tests, extend `catalog_and_unregistered_parents`: the catalog name gives `Cow::Borrowed(_)`, the unregistered name gives `Cow::Owned(_)`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy --lib tool_policy::prefilter tool_policy::compile`. Expected: compile error.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same command, then the whole kernel suite and clippy as in Task 22a, then `cd rs && cargo nextest run -p paigasus-iam-core --test tool_grant_kernel --test tool_grant_probe && cargo nextest run -p paigasus-gateway-core`. Expected: pass. The gateway-core suite is the check that the gateway behaviour does not change.
- [ ] **Step 5: Commit.** `git add rs/crates/libs/paigasus-kernel/src/tool_policy` — `perf(rs): prefilter grant rules per scope and key in the kernel (SMA-917)`.

**Task 23 update:** the runbook section 15 states the prefilter: which rules it filters (shaped `grant/` rules only), that an unshaped `grant/` rule stays in every slice, the bound (4096 pairs, whole-map clear), and that a recompile drops the cache.
**Task 24 update:** Mutations D, E and F (below) target this task's tests.

### Task 22c: Re-measure, the generator drift check and the tools/list limit

**Files:** Modify `rs/crates/services/paigasus-gateway/tests/perf.rs` (the three grant tests of Task 22), `rs/crates/libs/paigasus-iam-core/tests/tool_grant_kernel.rs` (one new test).

**Interfaces:**
- Consumes: `ToolPolicies::grant_prefilter`, `GrantPrefilter` (Task 22b); `generate_grant_rules`, `cedar_string` (Task 6).

- [ ] **Step 1: Write the tests.**
  - In `tool_grant_kernel.rs`, `every_generated_rule_is_prefiltered`: a model with a team (2 projects, one archived), a project, two keys with equal lists, one key with an empty list, one grant whose names left the catalog, and a project PRN with `"`, `\` and `é` (escaped by `cedar_string`). Compile the generated text. Assert `grant_prefilter().unshaped == 0` and `shaped` equals the number of `@id("grant/` lines. This test reds when the generator form and the kernel matcher drift apart (a lost speed-up, not a lost forbid).
  - In `perf.rs`, `tools_list_decisions_over_500_tools_with_200_grant_rules`: assert `policies.grant_prefilter() == GrantPrefilter { shaped: 200, unshaped: 0 }` (`assert_eq!` on the two fields, because the struct is `non_exhaustive`). Replace `total < 15 ms` with `total < Duration::from_millis(20)`. Compile a second set with only 2 rules (the matching team rule and one other rule, from the same model), measure its tools/list `small` the same way, and assert `total <= small.mul_f64(1.25) + Duration::from_millis(1)`. Print `total`, `small` and the ratio. Add a comment that cites this addendum's ruling.
  - In `perf.rs`, the p99 test and the cold-load test keep their limits (15 ms, 50 ms). Add the same `grant_prefilter` assertion to the cold-load test, so the measured compile is the shaped path.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core --test tool_grant_kernel every_generated` and `cd rs && cargo nextest run --release -p paigasus-gateway --test perf --run-ignored only --no-capture grant` three times. Expected: pass every time. The prototype figures to compare against: p99 about 1.2-1.5 ms, cold load 32-44 ms, tools/list about 14.4-14.7 ms. If the cold load passes 45 ms in a run, report it to the coordinator with the three numbers. Do not raise the 50 ms limit.
- [ ] **Step 3: Record** the three runs (and the 0-rule baseline of the existing tests) in `.superpowers/sdd/2026-12-17-sma-917-pr1-iam-tool-grants/task-22c-report.md` for Task 23.
- [ ] **Step 4: Commit.** `git add rs/crates/services/paigasus-gateway/tests/perf.rs rs/crates/libs/paigasus-iam-core/tests/tool_grant_kernel.rs` — `test(rs): hold the grant perf limits after the kernel prefilter (SMA-917)`.

**Task 23 update:** the runbook "Task 22 numbers" become two tables: before the kernel fix (Task 22 report: 14.6-15.5 / 121-135 / 67 ms, and the `max_grant_bytes` sweep that shows a byte cap cannot fix it) and after it (the Task 22c runs). State the tools/list limit as 20 ms plus the relative bound, and that it is a new SMA-917 limit, not an SMA-752 limit. State that action-group entities (part 4) are a known further gain of about 5 ms for tools/list.
**Task 24 update:** add these mutation steps before Step 5 (each must compile; run with `--no-fail-fast`; restore by deleting the inserted line, not with `git checkout --`):
- **Mutation D — disable the structural check.** In `grant_shape`, return `Some(GrantField::Scope)` right after the `grant/` prefix test. Run `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy --lib --no-fail-fast tool_policy::`. Expected red: `prefiltered_decisions_equal_full_decisions`, `a_malformed_grant_rule_is_never_filtered`, `variants_are_not_shaped`.
- **Mutation E — drop a matching rule from the slice.** In the slice build, add `.skip(1)` to the iteration over the live rules. Same command. Expected red: `prefiltered_decisions_equal_full_decisions`, `a_matching_rule_is_in_the_slice_and_a_non_matching_rule_is_not`.
- **Mutation F — key the cache on the scope only.** Insert and look up with `(scope, String::new())`. Same command. Expected red: `the_cache_keys_on_scope_and_key`, `prefiltered_decisions_equal_full_decisions`.
- Step 6 records the D, E and F results too.

**Self-review of the addendum.** Security rule → 22a (`variants_are_not_shaped`, non-`grant/` never shaped) and 22b (`a_tenant_policy_is_never_filtered`, `a_malformed_grant_rule_is_never_filtered`, the equivalence proptest over `decide` and `decide_tool`, with no match, one match, several matches, unknown tools and an empty key). Cache bound, eviction and lifetime → 22b. Perf limits → 22c. FFI and wasm → none affected (see above). Mutations → Task 24 D, E, F.
