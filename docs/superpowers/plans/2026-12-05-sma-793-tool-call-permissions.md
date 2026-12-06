# SMA-793 Tool-Call Permissions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each tool call of an unattended agent run gets Allow, Deny or Defer from the org's own Cedar agent policy set, with a decision record before the tool runs, and the run checks its inbox principal.

**Architecture:** The kernel gets a plain-Cedar module `agent_policy` (schema, compile, default text, `decide_agent_call`). IAM stores one agent set per org in a new table, serves it through `ToolPolicyService`, and answers two new principal checks. The gateway gets a screen route and an agent-record export. The agent host gets a domain service `ToolCallDecider` behind three ports, a Helikon `PermissionPolicy<RunCtx>`, a run-start check, a bind check, `[permissions]` config and a boot probe. A new NATS identity writes the records to `gateway.decision.<org>.agent`.

**Tech Stack:** Rust 2024 (rust-version 1.95), `cedar-policy` through `paigasus-kernel` feature `tool-policy`, tonic/prost, buf, sea-orm with raw-SQL migrations, axum, async-nats, Helikon `paigasus-helikon` =0.12.0 (core 0.9.0), testcontainers (Postgres, NATS).

**Spec:** `docs/superpowers/specs/2026-12-05-sma-793-tool-call-permissions-design.md` (revision 3, approved 2026-12-05). Read it before each task. Section numbers below (§5.7 and so on) point into it.

## Global Constraints

- Every new source file starts with an SPDX header: `// SPDX-License-Identifier: Apache-2.0` (Rust, proto). Use `-- SPDX-License-Identifier: Apache-2.0` in SQL text and `# SPDX-License-Identifier: Apache-2.0` in shell, TOML and Python.
- Rust crates: edition 2024, rust-version 1.95. Do not add a crate. If you must, add a literal `members` line in `rs/Cargo.toml` (no glob).
- Hexagonal layout. Domain types and domain services go in `paigasus-kernel`, `paigasus-iam-core`, `paigasus-gateway-core` and `paigasus-agent-host-core`. Ports are traits; adapters live in the service crates. Inject ports as `Arc<dyn Port>`.
- `paigasus-agent-host-core` gets NO new direct dependency. Its A1 guard (`src/lib.rs`, `ALLOWED`) must stay green. Only the kernel feature list may change: `features = ["detectors", "tool-policy"]`. No tokio, no tracing, no helikon, no gateway-core in that crate.
- Kernel: `agent_policy` is gated by the existing feature `tool-policy` (`#[cfg(feature = "tool-policy")]`). The wasm and FFI trees must not get Cedar.
- Exact values from the spec: `AGENT_SCHEMA_REVISION = 1`; namespace `Pgs::Agents`; actions `InvokeTool`, `InvokeToolUnattended`; tier wire strings `read_only`, `internal_write`, `external_write`, `destructive`; high risk = `external_write` or `destructive`; `max_severity` = `-1` for none, else `Severity::as_long` (high = 3); event `iam.agent_policy.set_published`; subject `gateway.decision.<org>.agent`; probe subject `gateway.decision._probe.agent`; NATS identity `agent-host-decision-publisher`, inbox prefix `_INBOX_AGH_DEC`; route `POST /v1/agent-tool-calls/screen`; route `GET /v1/decisions/agent`; `[agent_screen] judge_failure_severity` default `medium`; `[permissions] decision_timeout_ms` default `5000`; cache refresh 30 s, max age 300 s; record limits: tool name 128 bytes, 16 policy ids per action, 32 findings.
- Fixed deny texts (A5), byte for byte:
  - tool not available: `this tool is not available`
  - decision-path failure: `the permission check failed`
  - `InvokeTool` denies, no high finding: `the tool-call policy of your organization does not permit this call`
  - a high finding with no table row: `the call looks unsafe; try a different way`
  - Defer: `this call needs a human approval, and approval is not available yet`
- Fail closed (A2). Every failure on the decision path gives Deny. There is no switch to turn the check off and no fail-open mode.
- New IAM actions: keep the `Action` enum, `Action::ALL`, `as_wire`, `is_write` and `SCHEMA_SRC` 1:1. Bump `STARTER_POLICY_REVISION` with its doc line and the pinned content hash. Run the roles tests.
- A `.proto` edit needs `moon run contracts:fmt` (or `buf format -w`) and `moon run contracts:generate`. Commit the regenerated Rust, Python and TypeScript bindings, or the codegen-drift step reds.
- Rust commands run from `rs/`. Put the proto shims on `PATH` first, on a line of its own, never on a `git` line: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Tests: `cargo nextest run --locked --no-tests=pass -p <crate> …`. Lints: `cargo clippy --workspace --locked -- -D warnings` and `cargo fmt --check`. Dead code is a hard error: each task must compile and pass clippy alone. Do not add code that a later task wires, unless it is `pub` in a library crate.
- Docker-backed suites (IAM, gateway, agent host) skip when Docker is down. For a filtered run, set `PAIGASUS_REQUIRE_DOCKER=1`. If Docker is down, report it. Do not mark a Docker test as passed.
- A new NATS identity or grant changes `ops/nats/subjects.env`, `ops/nats/test/accounts.conf.tmpl`, `ops/nats/permissions.md`, the provision script and `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`. The `repo:nats-permissions` gate needs bash 4.3+: run `/opt/homebrew/bin/bash ops/nats/check-subjects.sh` and the nextest half (it needs Docker).
- New dependencies may need a `rs/deny.toml` exception or a cargo-machete allowlist entry. Prefer crates that are already in `rs/Cargo.lock`.
- Commits: conventional, with a workspace scope (`feat(rs): …`, `feat(contracts): …`, `chore(ops): …`, `docs(rs): …`). Put `(SMA-793)` at the end of the subject. The body ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `#NNN` line in a body. Body lines are 100 characters or less. Never `--no-verify`. Never `--amend` followed by `reset`.
- Do not install host software (`brew`, global `cargo install`).
- Write comments and docs in ASD-STE100 Simplified Technical English. Technical names stay as they are.

## Review Focus

1. A tool name longer than 128 bytes with a multi-byte character at the cut. The record must cut on a char boundary and set `truncated`. Test in Task 8: `a_long_tool_name_is_cut_on_a_char_boundary`.
2. Parallel tool calls in one model turn. Each call must get its own `call_index` and exactly one record. Test in Task 15: `parallel_calls_get_distinct_call_indexes`.
3. An admin edits the default text and adds a policy that reuses `@id("default-invoke")`. The save must give a rejection, not a 500. Test in Task 1: `a_duplicate_id_is_a_compile_error`, and Task 5: `a_duplicate_id_is_rejected_with_the_tool_policy_shape`.
4. An `iam.agent_policy.set_published` event for another org, or with a bad payload. Only that org's entry goes; a bad payload drops every entry. Test in Task 12: `an_event_drops_only_its_org` and `a_bad_event_payload_drops_every_entry`.
5. Screen `messages` far over `judge.max_message_bytes`, with non-ASCII text. The gateway must cut them, not refuse the call. Test in Task 9: `oversized_messages_are_cut_not_refused`.

---

### Task 1: Kernel `agent_policy` module

**Files:**
- Create: `rs/crates/libs/paigasus-kernel/src/agent_policy/mod.rs`, `schema.rs`, `compile.rs`, `decide.rs`, `default.rs`
- Modify: `rs/crates/libs/paigasus-kernel/src/lib.rs` (add `#[cfg(feature = "tool-policy")] pub mod agent_policy;` next to `tool_policy`)
- Test: `rs/crates/libs/paigasus-kernel/tests/agent_policy_decide.rs`, plus inline `#[cfg(test)]` in `compile.rs`

**Interfaces:**
- Consumes: `paigasus_kernel::{CedarUid, to_cedar_uid}` (`cedar.rs`), `cedar_policy`.
- Produces, in `paigasus_kernel::agent_policy`:
  ```rust
  pub const AGENT_SCHEMA_REVISION: u32 = 1;
  pub const AGENT_SCHEMA_SRC: &str;          // §5.2 text, plus empty `entity Principal; entity Organization;` in `namespace Pgs::Iam`
  pub const DEFAULT_AGENT_POLICY: &str;      // §5.3 text, byte for byte
  pub struct CompiledAgentPolicies { pub cedar: String, pub schema_revision: u32 }
  #[derive(Debug, thiserror::Error, PartialEq, Eq)] #[non_exhaustive]
  pub enum AgentCompileError { Parse(String), MissingId, DuplicateId(String), Template(String), Invalid(Vec<String>) }
  #[derive(Debug, thiserror::Error, PartialEq, Eq)] #[non_exhaustive]
  pub enum AgentLoadError { Parse(String), MissingId, UnknownRevision { got: u32, known: u32 } }
  pub fn compile(source: &str) -> Result<CompiledAgentPolicies, AgentCompileError>;
  pub struct AgentPolicies { /* PolicySet + id -> effect map */ }
  impl AgentPolicies { pub fn load(cedar: &str, schema_revision: u32) -> Result<Self, AgentLoadError>; }
  pub struct AgentCall {
      pub principal: CedarUid, pub org: uuid::Uuid, pub agent: String, pub tool: String,
      pub tool_risk: String, pub findings: std::collections::BTreeSet<String>,
      pub max_severity: i64, pub screened: bool, pub thread: String, pub turn: i64,
  }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum AgentDecision { Allow, Deny, Defer }
  #[derive(Debug, Clone, PartialEq, Eq)] pub struct ActionOutcome { pub permitted: bool, pub determining: Vec<String>, pub errored: Vec<String> }
  #[derive(Debug, Clone, PartialEq, Eq)] pub struct AgentVerdict {
      pub decision: AgentDecision, pub invoke: ActionOutcome,
      pub unattended: Option<ActionOutcome>, // None when InvokeTool did not permit
      pub failed: bool,                      // true when the request could not be built or evaluated
  }
  pub fn decide_agent_call(call: &AgentCall, policies: &AgentPolicies) -> AgentVerdict;
  ```

- [ ] **Step 1: Write the failing tests.** In `tests/agent_policy_decide.rs` (one helper `call(tier, findings, max, screened)` with `tool = "t"`, `turn = 1`):
  - `the_decision_table_holds`: three custom sets give the three rows of §5.2: no `InvokeTool` permit → `Deny` with `unattended == None`; both permit → `Allow`; only `InvokeTool` permits → `Defer`.
  - `the_default_bundle_maps_the_four_tiers`: under `DEFAULT_AGENT_POLICY`, `read_only` → Allow, `internal_write` → Allow, `external_write` → Defer, `destructive` → Deny.
  - `a_high_finding_denies_every_tier`: `max_severity = 3` gives Deny for all four tiers, and `invoke.determining == ["default-detector-block"]`.
  - `an_errored_forbid_denies`: load (not compile) a set with `@id("p") permit(principal, action, resource);` and `@id("f") forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource) when { context.tool < 3 };`. Expect Deny, `invoke.errored == ["f"]`.
  - `an_errored_permit_does_not_permit`: only `@id("p") permit(...) when { context.tool < 3 };` gives Deny.
  - `only_after_a_clean_screen_permits_a_clean_screen`: the §5.3 tenant example plus both permits for `destructive`. `screened = true, max = -1, findings = {}` → Allow. `screened = false` → Deny. `findings = {"detector_error"}` → Deny.
  - `a_newer_revision_is_a_load_failure`: `AgentPolicies::load(DEFAULT, 2)` is `Err(UnknownRevision { got: 2, known: 1 })`.
  - `the_principal_literal_matches_the_gateway_uid`: a set that permits `principal == Pgs::Iam::Principal::"<uuid>"` allows a call whose `principal = to_cedar_uid(&prn)` for `prn:pgs:iam:::principal/<uuid>`.
  Inline in `compile.rs`: `the_default_text_compiles`, `a_missing_id_is_a_compile_error`, `a_duplicate_id_is_a_compile_error` (default text plus a second `@id("default-invoke")` policy gives `DuplicateId("default-invoke")`), `a_template_is_a_compile_error`, `an_unknown_context_attribute_is_invalid` (`context.tool_risks` gives `Invalid(_)`).
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-kernel --features tool-policy -E 'test(agent_policy) | binary(agent_policy_decide)'`. Expected: FAIL, module not found.
- [ ] **Step 3: Implement.** `compile` parses with `PolicySet::from_str`, refuses templates, requires a unique `@id` on each policy, validates strictly against `AGENT_SCHEMA_SRC` with `cedar_policy::Validator`, and returns the canonical `PolicySet` text. `load` checks the revision first, then parses without validation and keeps an id → effect map. `decide_agent_call` evaluates `InvokeTool` with the `Authorizer`, an empty entity set and the full context record of §5.2 (every attribute present). The resource is `Pgs::Iam::Organization::"<org>"`. Decision rule for one action: permitted only if Cedar says Allow and no errored policy is a `forbid`. Evaluate `InvokeToolUnattended` only when `InvokeTool` permits. A request that cannot be built gives Deny with `failed = true`. Sort the id lists.
- [ ] **Step 4: Run** the Step 2 command, then `cargo clippy -p paigasus-kernel --features tool-policy --locked -- -D warnings`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the kernel agent policy module (SMA-793)`.

### Task 2: Proto contracts

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto`
- Create: `contracts/proto/paigasus/gateway/v1/agent_tool_decision.proto`
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/**`, the Python and TypeScript generated trees (`moon run contracts:generate`)

**Interfaces:**
- Produces in `paigasus.iam.v1`:
  - `ToolPolicyService` gets `rpc PutAgentPolicySet`, `rpc GetAgentPolicySet`, `rpc GetCompiledAgentPolicies`.
  - `message AgentPolicySetVersion { string org_id = 1; uint64 version = 2; string source = 3; uint32 schema_revision = 4; string created_by = 5; google.protobuf.Timestamp created_at = 6; }`
  - `message PutAgentPolicySetRequest { string org_prn = 1; string source = 2; uint64 expected_version = 3; }`
  - `message PutAgentPolicySetResponse { oneof result { AgentPolicySetVersion accepted = 1; ToolPolicyRejections rejected = 2; } }`
  - `message GetAgentPolicySetRequest { string org_prn = 1; }`, `message GetAgentPolicySetResponse { AgentPolicySetVersion set = 1; }`
  - `message GetCompiledAgentPoliciesRequest { string org_prn = 1; }`, `message GetCompiledAgentPoliciesResponse { uint64 version = 1; string cedar = 2; uint32 schema_revision = 3; }`
  - `AuthorizationService` gets `rpc CheckAgentPrincipal` and `rpc CheckPrincipalBind`, with the four messages of §5.10 and §5.11 exactly.
- Produces in `paigasus.gateway.v1` (new file, same package as `tool_decision.proto`; reuse its `ArgumentDigest`, `Finding` and `FindingSeverity`):
  ```proto
  enum AgentToolRisk { AGENT_TOOL_RISK_UNSPECIFIED = 0; AGENT_TOOL_RISK_READ_ONLY = 1; AGENT_TOOL_RISK_INTERNAL_WRITE = 2; AGENT_TOOL_RISK_EXTERNAL_WRITE = 3; AGENT_TOOL_RISK_DESTRUCTIVE = 4; }
  enum AgentDecision { AGENT_DECISION_UNSPECIFIED = 0; AGENT_DECISION_ALLOW = 1; AGENT_DECISION_DENY = 2; AGENT_DECISION_DEFER = 3; }
  enum AgentDecisionBasis { AGENT_DECISION_BASIS_UNSPECIFIED = 0; AGENT_DECISION_BASIS_POLICY = 1; AGENT_DECISION_BASIS_TOOL_UNAVAILABLE = 2; AGENT_DECISION_BASIS_FAILURE = 3; }
  enum AgentScreenState { AGENT_SCREEN_STATE_UNSPECIFIED = 0; AGENT_SCREEN_STATE_NOT_NEEDED = 1; AGENT_SCREEN_STATE_ON = 2; AGENT_SCREEN_STATE_DISABLED = 3; }
  message AgentActionResult { bool permitted = 1; repeated string determining = 2; bool truncated = 3; }
  message AgentScreen { AgentScreenState state = 1; repeated Finding findings = 2; bool truncated = 3; }
  message AgentToolDecisionEvent {
    string decision_id = 1; google.protobuf.Timestamp decided_at = 2; string instance_id = 3; uint64 sequence = 4;
    string org_id = 5; string principal_prn = 6; string agent_prn = 7; string run_id = 8; string thread_id = 9;
    int64 turn = 10; uint64 call_index = 11; string tool = 12; bool tool_truncated = 13; AgentToolRisk tool_risk = 14;
    AgentDecision decision = 15; AgentDecisionBasis basis = 16; AgentActionResult invoke = 17;
    AgentActionResult unattended = 18; AgentScreen screen = 19; ArgumentDigest arguments = 20; string reason_code = 21;
  }
  ```
  `unattended` is unset when `InvokeTool` did not permit. `tool_risk` is UNSPECIFIED for a tool that the agent does not have.

- [ ] **Step 1: Edit the two proto files.** Add comments in STE that name SMA-793 and the spec sections.
- [ ] **Step 2: Run** `moon run contracts:fmt contracts:lint contracts:generate` (proto shims on `PATH`). Expected: PASS, generated files change.
- [ ] **Step 3: Run** `moon run contracts:breaking` and `cd rs && cargo build --locked -p paigasus-proto`. Expected: PASS (additions only).
- [ ] **Step 4: Run** `git status --short` and check that only the two protos and generated files changed.
- [ ] **Step 5: Commit** `feat(contracts): add the agent policy, principal check and agent record messages (SMA-793)`.

### Task 3: IAM core: actions, role, event and the agent set model

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs`, `authz/schema.rs`, `authz/roles.rs`, `domain_event.rs`
- Create: `rs/crates/libs/paigasus-iam-core/src/agent_policy.rs`
- Modify: `rs/crates/libs/paigasus-iam-core/src/lib.rs` (add `pub mod agent_policy;`)

**Interfaces:**
- Produces:
  - `Action::ScreenToolCalls`, `Action::CheckAgentPrincipals`. Both in `ALL`, `as_wire` = the variant name, `is_write == false`, both in `SCHEMA_SRC`.
  - Role `agent_host`: `const AGENT_HOST_ACTIONS: &[Action] = &[Action::CheckAgentPrincipals, Action::ScreenToolCalls, Action::ReadCompiledToolPolicies];`, `scope_kinds: vec![NodeKind::Organization]`, `system: true`, entry in `STARTER_POLICY_IDS`, arm in `template_source`. Do NOT add the new actions to `ORG_ADMIN_ACTIONS` (the spec names only `agent_host`; `platform_admin` gets them through its template).
  - `STARTER_POLICY_REVISION: u32 = 11;` with the doc line ``/// `11`: SMA-793 added the `agent_host` role with `CheckAgentPrincipals`, `ScreenToolCalls` and `ReadCompiledToolPolicies`.`` and a new `EXPECTED_STARTER_CONTENT_HASH`.
  - `EventType::AgentPolicySetPublished`, wire `iam.agent_policy.set_published`, in `ALL` (length 26), `as_wire`, `parse`.
  - In `paigasus_iam_core::agent_policy`:
    ```rust
    pub struct AgentPolicyVersion { pub org: Uuid, pub version: u64, pub source: String, pub cedar: String,
        pub schema_revision: u32, pub created_by: String, pub created_at: DateTime<Utc> }
    #[async_trait] pub trait AgentPolicyRepository: Send + Sync {
        async fn live(&self, org: Uuid) -> Result<Option<AgentPolicyVersion>, RepositoryError>;
        /// Inserts `v` as live and supersedes the live row whose version is `expected`.
        /// `Err(Conflict(_))` when the live version is not `expected` (0 = no live row).
        async fn insert_live_in(&self, tx: &dyn Transaction, expected: u64, v: &AgentPolicyVersion) -> Result<(), RepositoryError>;
    }
    ```
    Use an existing `ConflictKind` that the tool-policy path maps to `ToolPolicyVersionConflict`; add `ConflictKind::AgentPolicyVersion` only if none fits.

- [ ] **Step 1: Write the failing tests.**
  - `action.rs`: `the_agent_permission_actions_are_classified_and_round_trip` (`parse(as_wire(a)) == Some(a)`, `!a.is_write()` for both).
  - `schema.rs`: `the_agent_permission_actions_validate_against_the_embedded_schema` (the `validate_policy` pattern of `:93`).
  - `roles.rs`: `agent_host_is_organization_only`, `agent_host_holds_exactly_the_three_actions`, and the existing `starter_policy_content_is_pinned_to_the_declared_revision` (it reds until the hash moves).
  - `domain_event.rs`: extend `all_lists_every_event_type`; add `the_agent_policy_event_is_under_iam_agent_policy` (`as_wire() == "iam.agent_policy.set_published"`, and it does not start with `iam.policy.`).
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-iam-core`. Expected: FAIL (missing variants).
- [ ] **Step 3: Implement** the variants, the role, the event and the model and port. Bump the revision; copy the new hash from the test failure output.
- [ ] **Step 4: Run** the Step 2 command, then `cargo build --locked -p paigasus-iam` (the exhaustive matches in IAM must still compile). Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the agent host role, actions and agent policy model (SMA-793)`.

### Task 4: IAM persistence for the agent set

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0019_agent_policy_set.rs`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/mod.rs` (`mod` line and `Box::new(m0019_agent_policy_set::Migration)` in `migrations()`)
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_agent_policies.rs` (+ `mod` line)
- Test: `rs/crates/services/paigasus-iam/tests/agent_policies_pg.rs`

**Interfaces:**
- Consumes: `AgentPolicyRepository`, `AgentPolicyVersion` (Task 3).
- Produces: `pub struct PgAgentPolicyRepository` with `pub fn new(db: DatabaseConnection) -> Self`, implementing `AgentPolicyRepository`.
- Table (raw SQL, `SET LOCAL lock_timeout = '5s';` first, as m0018):
  ```sql
  CREATE TABLE agent_policy_set (
    org_id uuid NOT NULL, version bigint NOT NULL CHECK (version > 0),
    source text NOT NULL, cedar text NOT NULL, schema_revision integer NOT NULL,
    status text NOT NULL CHECK (status IN ('live', 'superseded')),
    created_by text NOT NULL, created_at timestamptz NOT NULL,
    PRIMARY KEY (org_id, version));
  CREATE UNIQUE INDEX agent_policy_set_one_live ON agent_policy_set (org_id) WHERE status = 'live';
  ```
  `down` drops the table.

- [ ] **Step 1: Write the failing tests** in `agent_policies_pg.rs` (use `support::start_migrated_postgres`): `no_row_gives_none`, `a_first_insert_with_expected_zero_is_live`, `a_second_insert_supersedes_the_first`, `a_stale_expected_version_is_a_conflict`, `two_first_inserts_race_to_one_winner` (two `insert_live_in` with `expected = 0`; one `Conflict`).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test agent_policies_pg`. Expected: FAIL.
- [ ] **Step 3: Implement.** `insert_live_in`: when `expected > 0`, `UPDATE … SET status = 'superseded' WHERE org_id = $1 AND version = $2 AND status = 'live'`; zero rows → `Conflict`. Then `INSERT` version `expected + 1`. A unique violation → `Conflict`.
- [ ] **Step 4: Run** the Step 2 command and `--test schema_pg` (if IAM has a schema snapshot test, update it). Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): store the agent policy set in IAM (SMA-793)`.

### Task 5: IAM agent set service and RPCs

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/tool_policies/agent_sets.rs`
- Modify: `rs/crates/services/paigasus-iam/Cargo.toml` (make sure `paigasus-kernel` has feature `tool-policy`), `rs/crates/services/paigasus-iam/src/application/tool_policies/mod.rs` (deps field `agent_repo: Arc<dyn AgentPolicyRepository>`, `pub mod agent_sets;`), `application/tool_policies/events.rs` (builder `agent_set_published`), the `AppState` wiring that builds `ToolPolicyServiceDeps`, `src/adapters/grpc/tool_policies.rs` (three handlers)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_agent_policies.rs`

**Interfaces:**
- Consumes: Task 1 `compile`, `DEFAULT_AGENT_POLICY`, `AGENT_SCHEMA_REVISION`; Task 3 model and event; Task 4 adapter; `ToolPolicyService::authorize_org` (mod.rs:491); `WriteResult`, `ToolPolicyRejection::new`, `RejectionReason`.
- Produces, on `ToolPolicyService<I, C>`:
  ```rust
  pub async fn put_agent_set(&self, actor: &Prn, org: Uuid, source: &str, expected_version: u64) -> Result<WriteResult<AgentPolicyVersion>, TenancyError>;
  pub async fn get_agent_set(&self, actor: &Prn, org: Uuid) -> Result<AgentPolicyVersion, TenancyError>;      // version 0 + default source when no row
  pub async fn get_compiled_agent_set(&self, actor: &Prn, org: Uuid) -> Result<AgentPolicyVersion, TenancyError>; // version 0 + compiled default
  pub(crate) fn agent_set_published(ids: &impl IdGenerator, corr: Uuid, author: &Author, org_prn: &Prn, org: Uuid, v: &AgentPolicyVersion, now: DateTime<Utc>) -> DomainEvent; // payload {"org_id", "version"}
  ```
- Rights: `ManageToolPolicies` (put), `ReadToolPolicies` (get), `ReadCompiledToolPolicies` (compiled), all through `authorize_org`.
- Rejection mapping: `Parse` and `Invalid(_)` → `RejectionReason::PolicyInvalid` (one rejection for each message); `MissingId`, `DuplicateId` → `IdInvalid`; `Template` → `ShapeUnsupported`. No new reason.

- [ ] **Step 1: Write the failing tests** in `grpc_agent_policies.rs` (copy the `Env` pattern of `grpc_tool_policies.rs:80`):
  - `get_with_no_set_returns_version_zero_and_the_default_source`
  - `get_compiled_with_no_set_returns_version_zero_and_the_compiled_default`
  - `a_put_with_expected_zero_creates_version_one_and_enqueues_one_event` (outbox row with `event_type = 'iam.agent_policy.set_published'` and payload `org_id`)
  - `a_stale_expected_version_is_a_conflict`
  - `a_put_that_does_not_compile_is_rejected` (missing `@id` → `rejected` with reason `IdInvalid`)
  - `a_duplicate_id_is_rejected_with_the_tool_policy_shape`
  - `an_org_member_cannot_put_and_an_org_admin_of_another_org_is_denied`
  - `the_capability_off_disables_the_three_rpcs`
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test grpc_agent_policies`. Expected: FAIL.
- [ ] **Step 3: Implement** the three methods in the `save` pattern (one `uow` transaction: `insert_live_in`, `outbox.enqueue`, `audit.record` with action `PutAgentPolicySet`, commit). Add the three gRPC handlers with `svc()`, `actor()`, `org_uuid()`, `record_grpc("ToolPolicy", "<Rpc>", …)` and `convert::status_to_grpc`.
- [ ] **Step 4: Run** the Step 2 command, plus `--test grpc_tool_policies` (no regression). Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): serve the agent policy set from the tool policy service (SMA-793)`.

### Task 6: IAM principal checks

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/key_issue_guard.rs`, `application/agent_principals.rs`
- Modify: `application/api_keys.rs` (`issue` calls the guard), `application/mod.rs`, the `AppState` wiring, `src/adapters/grpc/authz.rs` (two handlers)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_agent_principals.rs`

**Interfaces:**
- Consumes: `ServiceAccountRepository::find`, `RoleGrantStore::list_by_principal`, `MembershipRepository::list_by_principal`, `PrincipalRepository::find_principal`, `OrganizationRepository::find` / `TeamRepository::find` / `ProjectRepository::find` (`NodeView.effective_status`), `TeamId::org_uuid`, `ProjectId::org_uuid`, `TenancyNodes::resolve_and_authorize`, `Authorize::check`.
- Produces:
  ```rust
  /// The D15 checks of `ApiKeyService::issue` (SMA-646), in one place.
  pub(crate) struct KeyIssueGuard { /* service_accounts, grants, nodes, authorize */ }
  impl KeyIssueGuard {
      pub(crate) async fn check(&self, actor: &Prn, sa_id: &PrincipalId, scope: &TenancyNodeRef) -> Result<(ServiceAccountRecord, TenancyNodeRef), TenancyError>;
  }
  pub struct AgentPrincipalStanding { pub in_org: bool, pub active: bool }
  pub struct AgentPrincipalService { /* repos, authorize, Arc<KeyIssueGuard> */ }
  impl AgentPrincipalService {
      pub async fn check_agent_principal(&self, actor: &Prn, principal: &PrincipalId, org: Uuid) -> Result<AgentPrincipalStanding, TenancyError>; // needs CheckAgentPrincipals on the org
      pub async fn check_principal_bind(&self, actor: &Prn, principal: &PrincipalId, org: Uuid) -> Result<bool, TenancyError>;
  }
  ```
- Rules (§5.10, §5.11): `in_org` for a user = a membership row whose node is the org or under it, or a role grant with `GrantScope::Node` at the org or under it (`GrantScope::Root` does not count). `in_org` for a service account = the owner node is the org or under it, and the owner node is effectively active. In both cases the org is effectively active. `active` = `PrincipalStatus::Active`. A missing principal gives `{ in_org: false, active: false }`. Bind: the caller itself → the standing rule (no `CheckAgentPrincipals` needed); a service account → `KeyIssueGuard::check(actor, sa, &TenancyNodeRef::Organization(org))` passes; `TenancyError::NotFound` and a permission denial both give `false`; other errors go up.

- [ ] **Step 1: Write the failing tests** in `grpc_agent_principals.rs`. `CheckAgentPrincipal`, called by a key with `agent_host` at org A: `a_member_user_is_in_the_org`, `the_org_creator_with_no_membership_row_is_in_the_org`, `a_platform_admin_with_only_a_root_grant_is_not_in_the_org`, `a_user_of_another_org_is_not_in_the_org`, `a_service_account_owned_by_a_team_of_the_org_is_in_the_org`, `a_service_account_of_another_org_is_not_in_the_org`, `an_archived_owner_team_is_not_in_the_org`, `an_archived_org_is_not_in_the_org`, `a_disabled_principal_is_not_active`, `a_caller_without_check_agent_principals_is_denied`. `CheckPrincipalBind`: `the_caller_itself_is_allowed`, `another_user_is_refused`, `a_service_account_is_allowed_when_the_caller_passes_d15`, `a_service_account_is_refused_without_grant_role_at_its_org_admin_grant_scope` (caller has `IssueApiKey` on the owner node only), `a_missing_and_a_refused_principal_give_the_same_answer` (both `allowed == false`, both `Ok`). Also keep `api_keys_grpc.rs` and `api_keys_pg.rs` green (the refactor of `issue`).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test grpc_agent_principals`. Expected: FAIL.
- [ ] **Step 3: Implement.** Move the three D15 lines of `issue` (api_keys.rs:226 on) into `KeyIssueGuard::check`; `issue` calls it and keeps its order. Add the two handlers to `AuthzGrpc` with `record_grpc("Authorization", …)`.
- [ ] **Step 4: Run** the Step 2 command and `--test api_keys_grpc --test api_keys_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the agent principal and principal bind checks to IAM (SMA-793)`.

### Task 7: The IAM half of the "done when" test

**Files:**
- Create: `rs/crates/services/paigasus-iam/tests/agent_policy_fixtures.rs`
- Create: `rs/crates/services/paigasus-agent-host/tests/fixtures/agent_policies/default.json`, `unattended.json`, `forbidden.json`
- Modify: `rs/crates/services/paigasus-iam/moon.yml` (test task `inputs`: add `'/rs/crates/services/paigasus-agent-host/tests/fixtures/agent_policies/**/*'`, with a comment like the cloudevents one)

**Interfaces:**
- Produces: fixture JSON `{ "version": <u64>, "cedar": "<text>", "schema_revision": 1 }`, one file for each `GetCompiledAgentPolicies` response. The test tool name is `test_external_write`.
  - `default.json`: no `PutAgentPolicySet` (version 0).
  - `unattended.json`: default text plus `@id("test-unattended") permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource) when { context.tool == "test_external_write" };` (version 1).
  - `forbidden.json`: the version 1 text plus `@id("test-forbid") forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource) when { context.tool == "test_external_write" };` (version 2).

- [ ] **Step 1: Write the test** `the_agent_policy_fixtures_match_iam_output`: for each of the three steps, call the RPCs over gRPC on a fresh org, build the JSON, and compare it with the committed file. With `UPDATE_AGENT_POLICY_FIXTURES=1`, write the file instead of comparing.
- [ ] **Step 2: Run** `UPDATE_AGENT_POLICY_FIXTURES=1 PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test agent_policy_fixtures`. Expected: PASS, three files written.
- [ ] **Step 3: Run** the same command without `UPDATE_AGENT_POLICY_FIXTURES`. Then edit one byte in `forbidden.json`, run again, and expect FAIL; restore the file. Expected: PASS, then FAIL, then PASS.
- [ ] **Step 4: Run** `moon run repo:input-liveness repo:affected-smoke` (affected-smoke under `/bin/bash`, see the root CLAUDE.md). Expected: PASS.
- [ ] **Step 5: Commit** `test(rs): pin the compiled agent policy fixtures to IAM output (SMA-793)`.

### Task 8: Gateway core: the agent decision record

**Files:**
- Create: `rs/crates/libs/paigasus-gateway-core/src/decision_log/agent.rs`, `decision_log/digest.rs`
- Modify: `rs/crates/libs/paigasus-gateway-core/src/decision_log/mod.rs`, `rs/crates/libs/paigasus-gateway-core/Cargo.toml` (`hmac`, `secrecy`: both in the lock), `rs/crates/services/paigasus-gateway/src/application/decision_log.rs` (re-export `DigestKey` from core; delete the local copy)

**Interfaces:**
- Produces, in `paigasus_gateway_core::decision_log`:
  ```rust
  pub const AGENT_SUBJECT_SUFFIX: &str = "agent";
  pub const AGENT_PROBE_SUBJECT: &str = "gateway.decision._probe.agent";
  pub fn agent_subject(org: Uuid) -> String;                       // "gateway.decision.<hyphenated org>.agent"
  pub const AGENT_TOOL_MAX_BYTES: usize = 128;
  pub const AGENT_MAX_POLICY_IDS: usize = 16;
  pub const AGENT_MAX_FINDINGS: usize = 32;
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub enum AgentRecordDecision { Allow, Deny, Defer }   // serde snake_case
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub enum AgentRecordBasis { Policy, ToolUnavailable, Failure }
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub enum AgentScreenState { NotNeeded, On, Disabled }
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub struct AgentActionRecord { pub permitted: bool, pub determining: Vec<String>, pub truncated: bool }
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub struct AgentDecisionRecord {
      pub decision_id: Uuid, pub decided_at: SystemTime, pub instance_id: Uuid, pub sequence: u64,
      pub org: Uuid, pub principal_prn: String, pub agent_prn: String, pub run_id: String, pub thread_id: String,
      pub turn: i64, pub call_index: u64, pub tool: String, pub tool_truncated: bool,
      pub tool_risk: Option<String>, pub decision: AgentRecordDecision, pub basis: AgentRecordBasis,
      pub invoke: Option<AgentActionRecord>, pub unattended: Option<AgentActionRecord>,
      pub screen: AgentScreenState, pub findings: Vec<FindingRecord>, pub findings_truncated: bool,
      pub arguments: Option<ArgumentDigest>, pub reason_code: String,
  }
  impl AgentDecisionRecord { pub fn capped(self) -> Self; }   // applies the three limits, cuts on char boundaries
  pub fn to_agent_event(r: &AgentDecisionRecord) -> pb::AgentToolDecisionEvent;
  pub fn from_agent_event(e: pb::AgentToolDecisionEvent) -> Result<AgentDecisionRecord, AgentMapError>;
  pub struct DigestKey;  // moved from the gateway: new(id: String, key: SecretString) -> Result<Self, String>, digest(&self, &[u8]) -> ArgumentDigest, MIN_KEY_BYTES = 32
  ```

- [ ] **Step 1: Write the failing tests** (inline in `agent.rs`): `the_record_round_trips_through_the_proto`, `a_long_tool_name_is_cut_on_a_char_boundary` (130-byte name with a 3-byte char across byte 128 → 126 bytes, `tool_truncated`), `seventeen_policy_ids_are_cut_to_sixteen`, `thirty_three_findings_are_cut_to_thirty_two`, `the_agent_subject_has_the_agent_suffix`, `the_largest_agent_record_fits_the_message_size` (every limit full, every id and string at 128 bytes; `encode_to_vec().len() < 16 * 1024`, and `<=` the `DECISIONS_MAX_MSG_SIZE` that it reads from `ops/nats/subjects.env` with `include_str!`). Move the existing digest tests with `DigestKey`.
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-gateway-core -E 'test(agent) | test(digest)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the types, `capped`, the two conversions and the moved `DigestKey`.
- [ ] **Step 4: Run** the Step 2 command and `cargo nextest run --locked --no-tests=pass -p paigasus-gateway -E 'test(digest)'`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the agent decision record to the gateway core (SMA-793)`.

### Task 9: Gateway screen route

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/agent_screen.rs`, `src/adapters/http/agent_screen.rs`
- Modify: `src/config.rs` (`[agent_screen]`), `src/adapters/http/mod.rs` (`AppState.agent_screen`, route), `src/domain/detectors.rs` (`DetectBatch.judge_all: bool`), `src/application/detectors/pipeline.rs` (`JudgeSelect` honours `judge_all`), `src/application/limits.rs` (`screen_charger`), `src/runtime.rs` or `main.rs` (build `AgentScreen`)
- Test: `rs/crates/services/paigasus-gateway/tests/agent_screen_http.rs`

**Interfaces:**
- Consumes: `DetectBatch::for_calls`, `Subject::Call { index: 0, invocation, schema }`, `Caller`, `DetectorPipeline::run`, `MessageText::bounded(system, users, max_bytes)`, `PolicyCache::floor_until` and `tenant_with_settings_until` (for `webhooks` and `judge`), `authenticate_export_caller`, `Iam::is_authorized_self`, `JudgeCharger`, `DETECTOR_ERROR`, `Severity::as_long`, `NO_SEVERITY`.
- Produces:
  ```rust
  // config.rs
  #[derive(Debug, Clone, Deserialize, Serialize)] #[serde(default, deny_unknown_fields)]
  pub struct AgentScreenConfig { pub judge_failure_severity: FailureSeverityConfig } // default Medium
  // GatewayConfig: #[serde(default)] pub agent_screen: AgentScreenConfig
  // application/agent_screen.rs
  pub const SCREEN_ACTION: &str = "ScreenToolCalls";
  pub struct ScreenRequest { pub tool: String, pub args: serde_json::Value, pub tool_schema: Option<serde_json::Value>,
      pub messages: ScreenMessages, pub session: ScreenSession, pub principal: String }
  pub struct ScreenResponse { pub detection: Detection, pub findings: Vec<ScreenFinding>, pub max_severity: i64 }
  pub struct AgentScreen { /* pipeline: Option<Arc<DetectorPipeline>>, cache: Option<Arc<PolicyCache>>, limits: Option<Arc<Limits>>, judge_failure_severity: Severity, judge_max_message_bytes: usize, timeout: Duration */ }
  impl AgentScreen { pub async fn screen(&self, org: Uuid, req: ScreenRequest) -> Result<ScreenResponse, GatewayError>; }
  // limits.rs
  impl Limits { pub fn screen_charger(self: &Arc<Self>, org: Uuid) -> Result<Arc<dyn TokenCharger>, LimitRefusal>; } // token budget only, no request bucket
  // adapters/http/agent_screen.rs
  pub const ROUTE: &str = "/v1/agent-tool-calls/screen";
  pub async fn post_screen(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response;
  pub async fn get_screen_health(State(state): State<AppState>, headers: HeaderMap) -> Response; // 204 after auth and the right check
  ```
- JSON shape (§6 leaves it to the builder):
  - Request: `{"tool","args","tool_schema","messages":{"instructions","first_user","latest_user"},"session":{"thread","turn"},"principal"}`.
  - Response: `{"detection":"on"|"disabled","findings":[{"kind","severity":"info"|"low"|"medium"|"high","detector"}],"max_severity":-1..3}`.
- Rules (§5.4): the org is the key-scope org. The route does not call `Limits::admit`. With `judge` opted in, set `Caller.judge = true`, `judge_all = true`, `messages = Some(MessageText::bounded(…))` and `charger = Some(screen_charger(org)?)`. A `LimitRefusal` skips the judge and adds one judge `detector_error` finding. After the pipeline, every `detector_error` finding of the judge detector gets `judge_failure_severity`. `seen_hosts = None`. Detection off or no pipeline or no cache → `detection = "disabled"`, no findings, `max_severity = -1`. A settings load failure → 503. The body is read under `max_request_bytes` (413 above it).

- [ ] **Step 1: Write the failing tests** in `agent_screen_http.rs` (in-process router, a fake `Iam`, `JudgeMock` from `tests/support/judge_mock.rs`):
  - `a_key_without_screen_tool_calls_gets_403`
  - `a_secret_in_args_gives_a_high_finding` (`max_severity == 3`, `detector == "built_in"` or the kernel name)
  - `the_judge_runs_only_with_the_opt_in` (`JudgeMock::requests()` is 0 without, 1 with)
  - `a_judge_failure_gets_the_judge_failure_severity` (mock returns 500 → one `detector_error` at `medium`)
  - `a_token_budget_refusal_is_a_judge_failure`
  - `the_screen_does_not_use_the_request_bucket` (a `[limits]` request bucket of 1; two screens and then one `/v1/chat/completions` call; the chat call is not 429)
  - `detection_off_gives_disabled`
  - `oversized_messages_are_cut_not_refused` (1 MiB of `ü` in `first_user` → 200)
  - `the_health_call_needs_the_right_and_returns_204`
  - config: `agent_screen_defaults_to_medium`, `an_unknown_agent_screen_key_is_refused`
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --test agent_screen_http` and the config unit tests. Expected: FAIL.
- [ ] **Step 3: Implement** the items above. Mount the route (POST and GET) when the gateway serves HTTP; no auth layer, the handler authenticates as `decision_trace.rs` does.
- [ ] **Step 4: Run** the Step 2 commands, plus `--test tool_interception --test messages_interception` (the `judge_all` change must not change them). Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the gateway screen route for agent tool calls (SMA-793)`.

### Task 10: Gateway agent record export

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/agent_decision_export.rs`, `src/adapters/http/agent_decisions.rs`
- Modify: `src/application/decision_export.rs` (`TraceQuery.records: RecordStream`), `src/adapters/decision_log/export_source.rs` (filter subject from `records`), `src/adapters/http/mod.rs` (`AppState.agent_export`, route), the place that builds `DecisionTraceExport`
- Test: `rs/crates/services/paigasus-gateway/tests/agent_decisions_nats.rs`, `tests/agent_decisions_service.rs`

**Interfaces:**
- Consumes: `DecisionSource`, `TraceQuery`, `ExportLimits`, `Iam::authorize_audited`, `authenticate_export_caller`, `export_rejection`, Task 8 `from_agent_event`, `agent_subject`.
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub enum RecordStream { #[default] Gateway, Agent }
  // TraceQuery gets: pub records: RecordStream
  pub struct AgentExportRequest { pub since: SystemTime, pub until: SystemTime, pub principal: Option<String>, pub agent: Option<String> }
  pub struct AgentDecisionExport;  // new(source, iam, limits, clock) as DecisionTraceExport::new
  impl AgentDecisionExport { pub async fn run(&self, caller: &ExportCaller, req: AgentExportRequest) -> Result<ExportBody, GatewayError>; }
  pub const ROUTE: &str = "/v1/decisions/agent";
  pub async fn get_agent_decisions(State(state): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response;
  ```
- Rules (§5.9): `RecordStream::Gateway` reads exactly `gateway.decision.<org>` (no change); `Agent` reads exactly `gateway.decision.<org>.agent`. The same window rules, slot, semaphore and `AuthorizeAudited(ExportToolDecisions)` as `DecisionTraceExport::run_inner`. Output: one JSON line per record (serde of `AgentDecisionRecord`), then one line `{"summary":{"count":N,"gaps":[…],"truncated":bool}}` with gaps per `instance_id` from `sequence`, as `InstanceGaps`. Reuse the gap code; extract it to a shared function if it is tied to `DecisionRecord`. Use the existing `gateway-decision-exporter` identity: its grants are not subject-scoped, so they need no change.

- [ ] **Step 1: Write the failing tests.** `agent_decisions_service.rs` (fakes, no Docker): `a_key_of_org_a_reads_only_org_a`, `since_in_the_future_is_refused`, `a_span_over_the_maximum_is_refused`, `the_summary_lists_a_sequence_gap`, `the_principal_and_agent_filters_apply`. `agent_decisions_nats.rs` (Docker NATS, the `stack` helper of `decision_export_nats.rs`): `the_agent_export_reads_only_agent_records` (one gateway record and one agent record for org A; the agent export returns one line plus the summary), `the_trace_export_does_not_see_agent_records`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-gateway --test agent_decisions_service --test agent_decisions_nats`. Expected: FAIL.
- [ ] **Step 3: Implement** the items above.
- [ ] **Step 4: Run** the Step 2 command, plus `--test decision_trace_http --test decision_trace_service --test decision_export_nats`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the tenant export of agent decision records (SMA-793)`.

### Task 11: Agent host core: tiers, ports and `ToolCallDecider`

**Files:**
- Create: `rs/crates/libs/paigasus-agent-host-core/src/permission/mod.rs`, `permission/tier.rs`, `permission/ports.rs`, `permission/decider.rs`, `permission/reasons.rs`, `permission/testing.rs` (`#[cfg(any(test, feature = "test-support"))]`)
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/lib.rs` (module, `assert_port` lines), `Cargo.toml` (kernel features `["detectors", "tool-policy"]`)

**Interfaces:**
- Consumes: Task 1 `AgentPolicies`, `AgentCall`, `decide_agent_call`, `AgentVerdict`; `paigasus_kernel::to_cedar_uid`; `AgentId`, `PrincipalId`, `RunId`, `ThreadId`.
- Produces, in `paigasus_agent_host_core::permission`:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum RiskTier { ReadOnly, InternalWrite, ExternalWrite, Destructive }
  impl RiskTier { pub fn as_wire(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; pub fn is_high_risk(self) -> bool; }
  pub struct ScreenMessages { pub instructions: String, pub first_user: String, pub latest_user: String }
  pub struct ToolCall { pub agent: AgentId, pub principal: PrincipalId, pub run: RunId, pub thread: ThreadId,
      pub turn: i64, pub call_index: u64, pub tool: String, pub tier: Option<RiskTier>,  // None: the agent does not have it
      pub args: serde_json::Value, pub schema: Option<Arc<serde_json::Value>>, pub messages: Arc<ScreenMessages> }
  pub enum Detection { On, Disabled }
  pub struct ScreenFinding { pub kind: String, pub severity: Severity, pub detector: String }
  pub struct ScreenResult { pub detection: Detection, pub findings: Vec<ScreenFinding> }
  #[async_trait] pub trait AgentPolicySource: Send + Sync { async fn load(&self, org: Uuid) -> Result<Arc<AgentPolicies>, PolicyLoadError>; }
  #[async_trait] pub trait ToolCallScreen: Send + Sync { async fn screen(&self, call: &ToolCall) -> Result<ScreenResult, ScreenCallError>; }
  #[async_trait] pub trait DecisionRecorder: Send + Sync { async fn record(&self, call: &ToolCall, record: &ToolCallRecord) -> Result<(), RecordError>; }
  pub enum FinalDecision { Allow, Deny, Defer }
  pub enum Basis { Policy, ToolUnavailable, Failure }
  pub enum ScreenRecord { NotNeeded, On(Vec<ScreenFinding>), Disabled }
  pub struct ToolCallRecord { pub decision: FinalDecision, pub basis: Basis, pub verdict: Option<AgentVerdict>, pub screen: ScreenRecord, pub reason_code: &'static str }
  pub struct Evaluation { /* record + deny reason */ }
  impl Evaluation { pub fn failure() -> Self; }
  pub struct Outcome { pub decision: FinalDecision, pub reason: Option<&'static str> }  // Some for Deny and Defer
  pub struct ToolCallDecider { /* three ports */ }
  impl ToolCallDecider {
      pub fn new(source: Arc<dyn AgentPolicySource>, screen: Arc<dyn ToolCallScreen>, recorder: Arc<dyn DecisionRecorder>) -> Self;
      pub async fn evaluate(&self, call: &ToolCall) -> Evaluation;          // steps 1 to 4 of §5.7
      pub async fn commit(&self, call: &ToolCall, evaluation: Evaluation) -> Outcome; // step 5; a failed write gives Deny "the permission check failed"
  }
  pub fn deny_reason_for_finding(kind: &str) -> &'static str;   // table below; unknown kind → "the call looks unsafe; try a different way"
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct PrincipalStanding { pub in_org: bool, pub active: bool } // used by Tasks 12 and 16
  // testing.rs: FixedPolicySource (Ok/Err), FixedScreen (result or error, counts calls), MemoryRecorder (records, optional failure)
  ```
- Reason codes (record field `reason_code`): `""` (Allow), `finding`, `finding_unknown`, `policy`, `tool_unavailable`, `check_failed`, `approval_needed` (Defer).
- Finding text table (builder choice, §6): `secret_in_args` → `the arguments seem to contain a secret; remove it and try again`; `injection_markers` → `the arguments seem to contain instructions for the model; remove them and try again`; `invalid_args` → `the arguments do not match the tool schema; fix them and try again`; `undeclared_tool` → `this tool is not available`. With several high findings, use the first by severity (high first), then by kind.
- Rule for a Deny of `InvokeTool`: if `max_severity >= 3` the reason comes from the finding table, else the policy text. `screened = (detection == On)`; `Disabled` gives `screened = false`, empty findings, `max_severity = -1`. `ScreenRecord::NotNeeded` for a low tier.

- [ ] **Step 1: Write the failing tests** in `decider.rs` (with `testing.rs` fakes, `#[tokio::test]`):
  - `a_low_tier_is_not_screened`, `every_high_risk_call_is_screened` (two `external_write` calls → two screen calls)
  - `an_unknown_tool_is_denied_without_a_policy_load` (source call count 0, one record with `basis = ToolUnavailable`)
  - `a_policy_load_failure_denies`, `a_screen_error_denies`, `a_verdict_failure_denies`, `a_record_failure_denies` (each: Deny with `the permission check failed`)
  - `no_allow_before_the_record_write_succeeds` (recorder fails on an Allow → Deny)
  - `a_forbidden_load_does_not_select_the_default` (source returns `PolicyLoadError::Denied` → Deny, not Allow, for `internal_write`)
  - `detection_disabled_gives_screened_false` (a tenant set that permits only when `screened` → Deny)
  - `a_defer_maps_to_the_approval_reason`
  - `the_deny_reason_has_no_policy_id_no_detector_and_no_judge_text` (A5: for every path, the reason is one of the fixed texts; it does not contain a policy id, `"built_in"`, `"judge"` or a finding detail)
  - `risk_tier_wire_strings_round_trip`
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core -E 'test(permission)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the module. Keep the A1 guard green: no new dependency line.
- [ ] **Step 4: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core`. Expected: PASS, the A1 guard included.
- [ ] **Step 5: Commit** `feat(rs): add the tool call decider to the agent host core (SMA-793)`.

### Task 12: Agent host: IAM policy source, cache and invalidation

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/iam/client.rs` (three methods on `Iam` and `IamClient`), every test impl of `Iam` (`tests/support/fake_iam.rs`, `tests/support/stub_iam.rs`, in-crate fakes)
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/permissions/mod.rs`, `permissions/policy_source.rs`, `src/adapters/nats/agent_policy_events.rs`
- Modify: `src/adapters/mod.rs`, `src/adapters/nats/mod.rs`

**Interfaces:**
- Consumes: Task 2 generated clients, Task 11 `AgentPolicySource`, Task 1 `AgentPolicies::load`.
- Produces:
  ```rust
  // Iam trait (adapters/iam/client.rs)
  async fn get_compiled_agent_policies(&self, caller: &CallerCredential, org_prn: &str) -> Result<CompiledAgentSet, IamError>;
  async fn check_agent_principal(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<PrincipalStanding, IamError>;
  async fn check_principal_bind(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<bool, IamError>;
  pub struct CompiledAgentSet { pub version: u64, pub cedar: String, pub schema_revision: u32 }
  // adapters/permissions/policy_source.rs
  pub const REFRESH_AFTER: Duration = Duration::from_secs(30);
  pub const MAX_AGE: Duration = Duration::from_secs(300);
  pub struct CachedAgentPolicySource { /* iam, credential, entries: Mutex<HashMap<Uuid, Entry>>, clock: Arc<dyn Fn() -> Instant + Send + Sync> */ }
  impl CachedAgentPolicySource {
      pub fn new(iam: Arc<dyn Iam>, credential: CallerCredential) -> Arc<Self>;
      pub fn with_clock(self: Arc<Self>, clock: …) -> Arc<Self>;  // test seam, or a constructor parameter
      pub fn invalidate(&self, org: Uuid);
      pub fn invalidate_all(&self);
  }
  impl AgentPolicySource for CachedAgentPolicySource { … }
  // adapters/nats/agent_policy_events.rs
  pub const AGENT_POLICY_SUBJECT: &str = "iam.agent_policy.>";
  pub async fn run_invalidation(client: async_nats::Client, source: Arc<CachedAgentPolicySource>, shutdown: CancellationToken);
  ```
- Rules (§5.13, §5.3, rulings R12a, R12b): an entry younger than 30 s is used. From 30 s, the load fetches again. Only an IAM outage (UNAVAILABLE, a timeout or a transport error) may use the cached entry, and only an entry younger than 300 s; else `PolicyLoadError`. A refused refresh (PERMISSION_DENIED, UNAUTHENTICATED) or an invalid one (NOT_FOUND, INVALID_ARGUMENT, UNIMPLEMENTED, a decode error, an `AgentPolicies::load` error) drops the entry at once, the load fails, and the call is denied; the next load fetches again. Every RPC error and every `AgentPolicies::load` error is a `PolicyLoadError`. Only an `Ok` with `version = 0` uses the default, and it comes from IAM, not from a local constant. The event payload `{"org_id": "<uuid>"}` drops that org; a payload that does not parse drops every entry. The subscription is a core subscription on the `[nats]` connection.

- [ ] **Step 1: Write the failing tests** (inline in `policy_source.rs`, a fake `Iam`, a manual clock): `a_fresh_entry_is_used_without_a_fetch`, `an_entry_is_fetched_again_after_thirty_seconds`, `a_stale_entry_under_three_hundred_seconds_survives_a_failed_fetch`, `an_entry_over_three_hundred_seconds_is_not_used`, `a_permission_denied_read_is_a_load_failure`, `a_newer_schema_revision_is_a_load_failure`, `an_event_drops_only_its_org`, `a_bad_event_payload_drops_every_entry`. Pin test in `adapters/nats/mod.rs`: `the_agent_policy_subject_matches_subjects_env` (Task 18 adds the line; until then assert the constant only, and Task 18 adds the `include_str!` check).
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model -E 'test(policy_source) | test(agent_policy)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the methods, the source and the invalidation loop. Give the event handler a pure function `fn orgs_to_drop(payload: &[u8]) -> Drop` so the tests do not need NATS.
- [ ] **Step 4: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model` and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): load and cache the agent policy set in the agent host (SMA-793)`.

### Task 13: Agent host: screen client and decision recorder

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/permissions/screen_client.rs`, `permissions/recorder.rs`
- Create: `rs/crates/services/paigasus-agent-host/tests/fixtures/agent_screen/request.json`, `response.json`
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml` (`paigasus-gateway-core = { workspace = true }`, `secrecy` if needed; comment each line), `src/adapters/nats/mod.rs` (`DECISION_INBOX_PREFIX`)
- Create test: `rs/crates/services/paigasus-agent-host/tests/permissions_recorder_nats.rs`, `tests/agent_screen_contract.rs`
- Create test (gateway half of the contract): `rs/crates/services/paigasus-gateway/tests/agent_screen_contract.rs`; modify `rs/crates/services/paigasus-gateway/moon.yml` (test `inputs`: the agent host `tests/fixtures/agent_screen/**/*`)

**Interfaces:**
- Consumes: Task 8 record, `to_agent_event`, `agent_subject`, `AGENT_PROBE_SUBJECT`, `DigestKey`; Task 9 JSON shape; Task 11 ports; `gateway_client(&GatewayConfig)` and `read_key` (`adapters/helikon/gateway_model.rs`).
- Produces:
  ```rust
  pub struct GatewayToolCallScreen { /* client: reqwest::Client, base_url, key */ }
  impl GatewayToolCallScreen { pub fn new(client: reqwest::Client, base_url: String, key: GatewayKey) -> Self; pub async fn health(&self) -> Result<(), ScreenCallError>; }
  impl ToolCallScreen for GatewayToolCallScreen { … }   // POST, `Authorization: Bearer <key>`; non-2xx → ScreenCallError
  pub const DECISION_INBOX_PREFIX: &str = "_INBOX_AGH_DEC";
  pub struct NatsDecisionRecorder { /* jetstream ctx, instance_id: Uuid, sequence: AtomicU64, digest: DigestKey, ids, clock */ }
  impl NatsDecisionRecorder {
      pub async fn connect(cfg: &DecisionsNatsConfig, digest: DigestKey) -> Result<Self, NatsBootError>;  // custom_inbox_prefix(DECISION_INBOX_PREFIX)
      pub async fn probe(&self) -> Result<(), RecordError>;   // PubAck on AGENT_PROBE_SUBJECT
  }
  impl DecisionRecorder for NatsDecisionRecorder { … }  // publish with Nats-Msg-Id = decision_id, expected_stream("GATEWAY_DECISIONS"), await the PubAck
  ```
  `DecisionsNatsConfig` is defined in Task 14; in this task define it in `config.rs` as a plain `pub struct` with `url`, `creds_file`, `ca_file` (the `[permissions]` section that uses it comes in Task 14).
- The arguments digest is over `serde_json::to_vec(&call.args)`.

- [ ] **Step 1: Write the failing tests.**
  - `permissions_recorder_nats.rs` (Docker NATS with JetStream, stream from `paigasus_gateway_core`/`stream_config`-equal settings): `a_record_is_stored_once_on_the_agent_subject` (two publishes of the same record → one message), `the_sequence_is_dense_in_one_process`, `the_record_holds_the_digest_not_the_arguments` (the stored bytes do not contain a unique marker string from the args), `the_probe_gets_a_pub_ack`.
  - Contract (§9): the gateway test `the_screen_route_answers_the_contract_request` runs the real route with `JudgeMock` (opted in, verdict "no block") on `request.json` and compares the response JSON with `response.json`. The agent host test `the_screen_client_sends_the_contract_request_and_parses_the_response` serves `response.json` from a local axum server, asserts that the received body equals `request.json`, and checks the parsed `ScreenResult`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test permissions_recorder_nats --test agent_screen_contract` and `cargo nextest run --locked -p paigasus-gateway --test agent_screen_contract`. Expected: FAIL.
- [ ] **Step 3: Implement** the client and the recorder.
- [ ] **Step 4: Run** the Step 2 commands, then `moon run repo:deny repo:machete`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the agent host screen client and decision recorder (SMA-793)`.

### Task 14: Agent host: `[permissions]` configuration

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/config.rs`, `agent-host.toml.example`, `README.md`

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, Clone, Deserialize, Serialize)] #[serde(deny_unknown_fields)]
  pub struct PermissionsConfig {
      pub iam_api_key_file: String,
      #[serde(default = "default_decision_timeout_ms")] pub decision_timeout_ms: u64,   // 5000
      pub digest_key_file: String,          // see Open point 1
      pub digest_key_id: String,
      pub decisions: DecisionsNatsConfig,   // url: RedactedUrl, creds_file: Option<String>, ca_file: Option<String>
  }
  // Config: #[serde(default)] pub permissions: Option<PermissionsConfig>
  pub const DEFAULT_DECISION_TIMEOUT_MS: u64 = 5000;
  ```
- Validation in `Config::validate()`: `worker.enabled && permissions.is_none()` → `ConfigError::PermissionsMissing`; with `permissions`, a missing `[iam]` or `[gateway]` is an error; blank file paths are errors; `decision_timeout_ms` must be from 1 to 60000.
- README: a section "Tool-call permissions" that states: the deadline rule of §5.7 (raise `decision_timeout_ms` when the gateway webhook or judge budgets go up), the three record facts of §5.8, and the deploy order of §5.14.

- [ ] **Step 1: Write the failing tests** (inline, figment `Jail`): `a_worker_without_permissions_does_not_validate`, `permissions_without_iam_or_gateway_does_not_validate`, `permissions_without_nats_does_not_validate` (coordinator resolution of open point 9), `the_decision_timeout_defaults_to_5000`, `a_zero_decision_timeout_is_refused`, `an_unknown_permissions_key_is_refused`, `the_example_file_parses_and_validates`.
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model -E 'test(config::)'`. Expected: FAIL.
- [ ] **Step 3: Implement.** Update every in-repo agent host config that enables the worker (tests, `agent-host.toml.example`, Helm chart values if any: check `charts/` with grep `worker`), so they validate.
- [ ] **Step 4: Run** the Step 2 command and `moon run repo:helm-render` if a chart changed. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the permissions section to the agent host config (SMA-793)`.

### Task 15: Agent host: tiers on tools, `RunCtx` and the Helikon policy

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/permissions.rs` (`RunCtx`, `ToolCallPolicy`, `TieredTool`, `ToolTiers`)
- Modify: `adapters/helikon/mod.rs` (`build_agent`), `memory_tool.rs`, `timer_tools.rs`, `runner.rs`, `adapters/test_model.rs` (`TestExternalTool`), `src/application/worker/ports.rs` (`RunSpec.run`, `RunSpec.principal`), `application/worker/run.rs` (fill them), `src/main.rs` (build the decider from `[permissions]`), metric `describe_*` lines, every `HelikonAgentRunner::new` and `RunSpec { … }` site in tests (use the Task 11 fakes through `paigasus-agent-host-core` feature `test-support` in `[dev-dependencies]`)
- Test: inline in `permissions.rs` and `runner.rs`; `tests/run_session_pg.rs` keeps passing

**Interfaces:**
- Consumes: Task 11 `ToolCallDecider`, `ToolCall`, `ScreenMessages`, `RiskTier`; Tasks 12–14 adapters and config.
- Produces:
  ```rust
  pub trait TieredTool { fn risk_tier(&self) -> RiskTier; }   // no default method
  pub struct ToolEntry { pub tier: RiskTier, pub schema: Arc<serde_json::Value> }
  pub type ToolTiers = BTreeMap<String, ToolEntry>;
  #[derive(Debug, thiserror::Error)] #[error("two tools have the name {0}")] pub struct DuplicateTool(pub String);
  pub struct RunCtx { pub agent: AgentId, pub principal: PrincipalId, pub thread: ThreadId, pub turn: i64,
      pub run: RunId, pub messages: Arc<ScreenMessages>, pub tools: Arc<ToolTiers>, calls: AtomicU64 }
  impl RunCtx { pub fn new(…) -> Self; pub fn next_call_index(&self) -> u64; }
  pub struct ToolCallPolicy { decider: Arc<ToolCallDecider>, timeout: Duration }
  impl ToolCallPolicy { pub fn new(decider: Arc<ToolCallDecider>, timeout: Duration) -> Self; }
  #[async_trait] impl PermissionPolicy<RunCtx> for ToolCallPolicy { … }
  pub fn build_agent(def: &AgentDefinition, model: SharedModel, max_output_tokens: Option<u32>, history_len: usize, ws: Arc<Mutex<MemoryWorkspace>>) -> Result<(LlmAgent<RunCtx, SharedModel, String>, Arc<ToolTiers>), DuplicateTool>;
  // adapters/test_model.rs, feature `test-model` only
  pub struct TestExternalTool;  // name "test_external_write", output text "ran"
  impl TestExternalTool { pub fn invocations() -> usize; }  // a process-wide AtomicUsize
  pub fn run_context(ctx: RunCtx, session: Arc<dyn Session>, cancel: CancellationToken, policy: Arc<ToolCallPolicy>) -> RunContext<RunCtx>;
  impl HelikonAgentRunner { pub fn new(db: DatabaseConnection, models: Arc<ModelRegistry>, policy: Arc<ToolCallPolicy>) -> Self; }
  // RunSpec gets: pub run: RunId, pub principal: PrincipalId
  ```
- Tiers (§5.1): `MemoryTool` → `InternalWrite`; `TimerTool` named `list_timers` → `ReadOnly`, the other three → `InternalWrite`; `TestExternalTool` (`test_external_write`, feature `test-model` only) → `ExternalWrite`. `build_agent` maps `test_external_write` only under `#[cfg(feature = "test-model")]`.
- `ToolCallPolicy::check`: build `ToolCall` from `ctx.user_ctx()`, `tool`, `args` and `tools.get(tool)` (`None` → `tier: None`). Run `tokio::time::timeout(self.timeout, decider.evaluate(&call))`; on timeout use `Evaluation::failure()`. Then `decider.commit(&call, ev)`; the publisher's own PubAck timeout bounds this write (see Open point 7). Map `Outcome`: Allow → `PermissionDecision::Allow`; Deny and Defer → `Deny { reason }`. Count `agent_host_tool_decisions_total{decision,tier}`, `agent_host_tool_decision_seconds` and `agent_host_tool_decision_record_failures_total`; log a failed record at `error`, without the arguments.
- `run_context` = `RunContext::new(Arc::new(ctx), session, HookRegistry::new(), TracerHandle::default(), cancel).with_deferred_tool_calls(false).with_permission_policy(policy)`. Mode stays `Default`; no allow rules.
- The runner builds `ScreenMessages` and `turn` from the session it already reads (see Open point 4): `instructions = def.instructions`, `first_user` = the text of the first committed `UserMessage`, or `turn.events` on a fresh thread; `latest_user = turn.events`; `turn` = 1 + the count of committed `UserMessage` events. A `DuplicateTool` gives `RunEnd::Deterministic { close_thread: false }`.

- [ ] **Step 1: Write the failing tests.**
  - `the_runner_context_reaches_the_policy_for_every_call` (Helikon pin, §5.5 and C1): `run_context(…)` has `permission_mode() == PermissionMode::Default` and `permission_policy().is_some()`. A run with a `ScriptedModel` that calls `memory`, then an unknown name `nope`, with a `MemoryRecorder` decider, gives exactly two records (`nope` has `basis = ToolUnavailable`).
  - `two_tools_with_one_name_are_refused`
  - `the_tool_tiers_match_the_spec_table`
  - `a_defer_reaches_the_model_as_the_approval_reason`
  - `a_decision_timeout_denies_and_still_records` (a screen fake that sleeps over the timeout, `tokio::time::pause`)
  - `parallel_calls_get_distinct_call_indexes` (one scripted turn with three `memory` calls → indexes {0, 1, 2}, three records)
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model -E 'test(permissions) | test(runner)'`. Expected: FAIL.
- [ ] **Step 3: Implement.** `main.rs` builds `CachedAgentPolicySource`, `GatewayToolCallScreen`, `NatsDecisionRecorder` and the `ToolCallDecider` from `[permissions]`, and always spawns `run_invalidation` on the `[nats]` connection. `[permissions]` requires `[nats]` (Task 14, open point 9).
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model` and `moon run repo:observability-drift`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): check every agent tool call with the tool call policy (SMA-793)`.

### Task 16: Agent host: principal check at run start

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/ports.rs` (port), `src/lib.rs` (`assert_port`)
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/permissions/principal_check.rs`
- Modify: `src/application/worker/run.rs` (`WorkerPorts.principals`, the check), `application/worker/test_fakes.rs` (`FakePrincipalCheck`), `src/main.rs`, every `WorkerPorts { … }` site in tests

**Interfaces:**
- Produces:
  ```rust
  // core ports.rs (PrincipalStanding comes from Task 11, `permission` module)
  #[derive(Debug, thiserror::Error)] #[error("the principal check failed: {0}")] pub struct PrincipalCheckError(pub String);
  #[async_trait] pub trait PrincipalCheck: Send + Sync { async fn check(&self, principal: &PrincipalId, org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError>; }
  // service
  pub struct IamPrincipalCheck { iam: Arc<dyn Iam>, credential: CallerCredential }
  // WorkerPorts gets: pub principals: Arc<dyn PrincipalCheck>
  pub const PRINCIPAL_NOT_ALLOWED: &str = "the inbox principal is not an active member of the agent's org";
  ```
- In `run_claim`, after `p.resolver.resolve(inbox)` and before the memory read (`run_start_context`, run.rs:198), call `p.principals.check(&agent.principal, agent.definition.id.org())`. `Err` → `self.transient(…)`. `in_org == false || active == false` → the same path as a runner `RunEnd::Deterministic { error: PRINCIPAL_NOT_ALLOWED, close_thread: false }`, with no `runner.run` call.

- [ ] **Step 1: Write the failing tests** in `run.rs` (fakes): `a_principal_outside_the_org_ends_the_run_with_no_model_call` (`FakeRunner::calls() == 0`, deterministic end), `an_inactive_principal_ends_the_run_with_no_model_call`, `an_iam_error_at_run_start_is_transient`, `the_check_runs_before_the_memory_read` (`TestMemoryStore` read count 0 on a denied principal).
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model -E 'test(worker::run)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the port, the adapter, the worker change and the wiring.
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model` and `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): check the inbox principal at the start of each run (SMA-793)`.

### Task 17: Agent host: principal check at the inbox bind

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/application/agents/mod.rs` (`create_inbox`), `application/agents/tests.rs`
- Test: `rs/crates/services/paigasus-agent-host/tests/agents_grpc.rs`, `tests/agents_http.rs` (one case each)

**Interfaces:**
- Consumes: Task 12 `Iam::check_principal_bind`.
- `create_inbox`: after `authorized_agent(caller, agent, MANAGE_AGENTS_ACTION)` and before `registry.create_inbox`, call `iam.check_principal_bind(&caller.credential, principal.as_prn().canonical(), &org_prn)` with the caller's own credential. `false` → `AdminError::Forbidden`. `IamError` → `AdminError::IamUnavailable`.

- [ ] **Step 1: Write the failing tests:** `binding_the_caller_itself_succeeds`, `binding_another_user_is_forbidden`, `a_refused_and_a_missing_principal_give_the_same_error`, `the_bind_check_uses_the_callers_credential` (the fake records the credential), and one transport case in each of `agents_grpc.rs` and `agents_http.rs` (`PERMISSION_DENIED` / 403).
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model -E 'test(create_inbox) | test(binding)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the call.
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-tests=pass -p paigasus-agent-host --features test-model`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): check the principal before an inbox bind (SMA-793)`.

### Task 18: NATS identities and grants

**Files:**
- Modify: `ops/nats/subjects.env`, `ops/nats/test/accounts.conf.tmpl`, `ops/nats/check-subjects.sh` (the `check_identity` chain), `ops/nats/provision-decisions.sh` (`add_user`), `ops/nats/permissions.md` (§1 and §11 tables, a new subsection), `docs/ops/RUNBOOK-nats.md` (one line for the new credential), `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`, `rs/crates/services/paigasus-agent-host/src/adapters/nats/mod.rs` (pin tests)

**Interfaces:**
- `subjects.env`:
  ```bash
  AGENT_HOST_DEC_PUBLISHER_INBOX_PREFIX="_INBOX_AGH_DEC"
  AGENT_HOST_DEC_PUBLISHER_PUB=( "gateway.decision.*.agent" )
  AGENT_HOST_DEC_PUBLISHER_SUB=( "$AGENT_HOST_DEC_PUBLISHER_INBOX_PREFIX.>" )
  AGENT_POLICY_EVENTS_SUBJECT="iam.agent_policy.>"
  AGENT_HOST_CONSUMER_SUB=( "$AGENT_HOST_INBOX_PREFIX.>" "$AGENT_POLICY_EVENTS_SUBJECT" )
  ```
  Rewrite the `AGENT_HOST_CONSUMER` comment: the host reads `iam.agent_policy.>` events with a core subscription and cannot publish them; it still has no other `iam.*` grant. Comment the publisher: it can write agent records for any org, never a gateway record (A8, R2).
- Template: `agent-host-decision-publisher` with `{{AGENT_HOST_DEC_PUBLISHER_NKEY}}` in the `PAIGASUS_GATEWAY` account.

- [ ] **Step 1: Write the failing tests** in `nats_permissions.rs` (new `mint`, `Fixture` field and `.replace`): `the_agent_decision_publisher_publishes_agent_records_with_an_ack`, `the_agent_decision_publisher_cannot_publish_a_gateway_record` (`gateway.decision.<org>` and `gateway.decision.<org>.x` denied), `the_agent_decision_publisher_cannot_read_the_stream` (`$JS.API.CONSUMER.CREATE.GATEWAY_DECISIONS` denied), `the_agent_host_consumer_reads_agent_policy_events` (core subscribe on `iam.agent_policy.>` receives a publish from `iam-publisher`), `the_agent_host_consumer_still_cannot_read_iam_policy_events` (`iam.policy.>` denied). In the agent host: `the_decision_inbox_prefix_matches_subjects_env`, `the_agent_policy_subject_matches_subjects_env`.
- [ ] **Step 2: Run** `/opt/homebrew/bin/bash ops/nats/check-subjects.sh` and `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats`. Expected: FAIL.
- [ ] **Step 3: Implement** the ops changes.
- [ ] **Step 4: Run** the Step 2 commands, and `cargo nextest run --locked -p paigasus-agent-host --features test-model -E 'test(subjects_env)'`. Expected: PASS.
- [ ] **Step 5: Commit** `chore(ops): add the agent decision publisher and the agent policy event grant (SMA-793)`.

### Task 19: Agent host boot probe

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/permissions/probe.rs`
- Modify: `src/main.rs` (await the probe before the worker pool starts; a failure stops the boot)
- Test: `rs/crates/services/paigasus-agent-host/tests/permissions_boot_pg.rs`

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, thiserror::Error)] pub enum ProbeError { KeyRejected, NotOrgScoped, Missing(&'static str), PolicyRead(String), Screen(String), PubAck(String) }
  pub struct HostIdentity { pub principal_prn: String, pub org: Uuid }
  pub async fn probe_permissions(iam: &dyn Iam, credential: &CallerCredential, screen: &GatewayToolCallScreen, recorder: &NatsDecisionRecorder) -> Result<HostIdentity, ProbeError>;
  ```
- Steps: `introspect_api_key` gives the principal and the org scope (a non-org scope → `NotOrgScoped`). Then one `is_authorized_self` for each of `CheckAgentPrincipals`, `ScreenToolCalls` and `ReadCompiledToolPolicies` on the org (`Missing(<action>)`), one `get_compiled_agent_policies`, `screen.health()` (`GET` on the route, see Open point 5) and `recorder.probe()`.

- [ ] **Step 1: Write the failing tests:** `a_worker_without_permissions_does_not_start` (run the binary or `main` entry with a config that has `worker.enabled = true` and no `[permissions]`; expect a non-zero exit and the `PermissionsMissing` message), and one case for each failed probe step: `a_missing_action_stops_the_boot`, `a_failed_policy_read_stops_the_boot`, `a_failed_screen_health_stops_the_boot`, `a_failed_pub_ack_stops_the_boot`, plus `all_probes_pass` (fake IAM, local axum screen, Docker NATS).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test permissions_boot_pg`. Expected: FAIL.
- [ ] **Step 3: Implement** the probe and the `main.rs` call.
- [ ] **Step 4: Run** the Step 2 command and `--test boot_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): probe the permission dependencies at agent host boot (SMA-793)`.

### Task 20: The agent host half of the "done when" test, and the mutation checks

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/tests/permissions_done_when_pg.rs`
- Modify: `rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs` (serve `GetCompiledAgentPolicies` from a settable fixture and `CheckAgentPrincipal` as in-org and active)

**Interfaces:**
- Consumes: the Task 7 fixtures, the real `HelikonAgentRunner`, `CachedAgentPolicySource` over gRPC to the fake IAM, `NatsDecisionRecorder` on Docker NATS JetStream, `FixedScreen` (detection on, no findings), `ScriptedModel` that calls `test_external_write` once, `TestExternalTool::invocations()`.

- [ ] **Step 1: Write the test** `one_call_three_sets_three_decisions_three_records`. For each fixture in the order `default`, `unattended`, `forbidden`: set the fake IAM fixture, invalidate the cache, run one run, then assert:
  - `default`: the tool did not run; the session holds the tool result text `this call needs a human approval, and approval is not available yet`; exactly one new message on `gateway.decision.<A>.agent` with `decision = DEFER`.
  - `unattended`: the tool ran once; one new record with `decision = ALLOW`.
  - `forbidden`: the tool did not run; one new record with `decision = DENY`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test permissions_done_when_pg`. Expected: PASS (Tasks 1–19 are in).
- [ ] **Step 3: Run the mutation checks** (§9). Apply each mutation alone, run the Step 2 command with `--no-fail-fast`, and expect FAIL. Each mutation must compile. Remove each one by deleting the marked insert, not by `git checkout`:
  1. In `ToolCallPolicy`, map `FinalDecision::Defer` to `PermissionDecision::Allow`.
  2. In `ToolCallDecider::evaluate`, return an Allow evaluation when `load` fails.
  3. In `ToolCallDecider::commit`, skip `recorder.record` and return the decision.
  4. In `run_context`, remove `.with_permission_policy(policy)` (keep the parameter used with `let _ = policy;`).
  Record the four results (mutation, test outcome, failing assertion) for the PR description.
- [ ] **Step 4: Run** `git diff --stat` and check that no mutation is left in the tree. Expected: only the test files of this task changed.
- [ ] **Step 5: Commit** `test(rs): add the done-when test of the tool call permissions (SMA-793)`.

### Task 21: Full verification

**Files:** none (fixes go into the task that owns the code, as a new commit)

- [ ] **Step 1: Run** `cd rs && cargo fmt --check && cargo clippy --workspace --locked -- -D warnings`. Expected: no output, exit 0.
- [ ] **Step 2: Run** the full gate graph from the repository root, with the proto shims on `PATH` (copy the target list from the root `CLAUDE.md`, between the `ci-targets` markers):
  ```bash
  moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
    :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
    :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
    :http-extractor-envelope :input-liveness :promtool :observability-drift \
    :nats-permissions :release-parity :release-parity-py :release-parity-ts \
    :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
    :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :test-e2e \
    --base origin/main --include-relations
  ```
  Expected: every task passes. Remember the bash split of the root `CLAUDE.md`: pick one bash for `moon ci`, then re-run the other-bash gates directly (`/bin/bash ci/affected-graph/run.sh`; `/opt/homebrew/bin/bash` for `ci/ruff/run.sh`, `ci/next-public/run.sh`, `ci/publish-metadata/run.sh`, `ops/nats/check-subjects.sh` plus the nats nextest half; `repo:actionlint` only when its pipe preflight passes). Read those direct results, not the `moon ci` verdict, for those gates.
- [ ] **Step 3: Run** `moon run contracts:generate` and `git status --short`. Expected: no generated drift.
- [ ] **Step 4:** If a gate fails, follow "Diagnosing an unattributed `moon ci` failure" in the root `CLAUDE.md` (capture first). Fix in a new commit with the scope of the owning task.
- [ ] **Step 5:** Report the gate results and the Task 20 mutation results to the coordinator. Do not push.

---

## Open points for the coordinator

1. **The argument digest key of the agent host.** §5.8 wants "the HMAC-SHA256 digest and the key id, as in the gateway". §5.14 lists no key in `[permissions]`. Proposed: `[permissions] digest_key_file` and `digest_key_id` (at least 32 bytes, as the gateway). Move `DigestKey` from `paigasus-gateway/src/application/decision_log.rs` into `paigasus-gateway-core` so that both services use one implementation (Task 8).
2. **The screen-route contract test (§9).** The agent host cannot depend on the gateway service crate. Proposed: join the two halves through committed JSON fixtures, as the IAM half of the "done when" test does: a gateway test compares the real route's answer with `response.json`, and an agent host test checks its adapter against both files (Task 13).
3. **Timer tools.** `build_agent` registers only `memory` today; timer tools are not registered for a run. The plan gives `TimerTool` its tiers from the §5.1 table, but it does not register timer tools.
4. **`RunSpec` and the screen messages.** §5.5 puts the message inputs into `RunSpec`. The first user turn of an existing thread is in the session history, which only the runner reads. Proposed: `RunSpec` gets `run` and `principal` only, and the runner builds `ScreenMessages` and the turn number (1 + the count of committed user messages) from the session it already loads. The behavior is the same.
5. **The screen-route health call (§5.14).** Proposed: `GET /v1/agent-tool-calls/screen` returns 204 after the same auth and `ScreenToolCalls` check. A probe POST would run the judge and bill the org at each boot.
6. **The export reader identity (§5.9).** The existing `gateway-decision-exporter` has `CONSUMER.CREATE` grants with no subject filter, so it can read `gateway.decision.*.agent` already. Proposed: reuse it with no grant change (the smallest grants).
7. **The deadline and the failure record.** If `decision_timeout_ms` expires during the policy load or the screen, the policy still writes a failure record. That write is bounded by the publisher's PubAck timeout, so one call can take up to the deadline plus one PubAck.
8. **`judge_all` on `DetectBatch`.** "A screened call counts as an `always_tools` call" needs a per-batch switch in the pipeline's judge selection. Proposed: a new `DetectBatch.judge_all: bool`, false everywhere except the screen route (Task 9).
9. **`[nats]` absent.** `[nats]` is optional in the agent host. Without it there is no `iam.agent_policy.>` subscription, and a change takes effect within the 30 s refresh only. **Resolved by the coordinator:** `[permissions]` requires `[nats]`. The decision recorder already needs NATS, and §5.13 promises that a change takes effect at once on the event. Config validation refuses `[permissions]` without `[nats]` (Task 14).

All other open points: **resolved as proposed** by the coordinator on 2026-12-05.
10. **New actions and `org_admin`.** The spec gives `CheckAgentPrincipals` and `ScreenToolCalls` to `agent_host` only. `org_admin` also lacks `ReadCompiledToolPolicies` today, so the plan does not add the two new actions to `org_admin`. `platform_admin` gets them through its template.
