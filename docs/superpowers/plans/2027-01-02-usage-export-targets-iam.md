# Usage export targets in IAM Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** IAM stores one usage export target for each organization, with its secret sealed to the gateway, and a rotation of the gateway key covers these secrets.

**Architecture:** Pull request 1 adds the contracts, the rights, the seal type and two gateway stubs. Pull request 2 adds the table, the service `UsageExportService`, the reseal in IAM and the third store of the gateway command. The design follows the model credentials of IAM. Nothing sends a usage record yet.

**Tech Stack:** Rust (edition 2024, tokio, tonic, SeaORM, Cedar, HPKE), Postgres, protobuf with buf, TypeScript (vitest), Moon.

**Spec:** `docs/superpowers/specs/2027-01-02-sma-1178-usage-export-targets-iam-design.md`, approved on 2027-01-02. "Spec 7.3" below means section 7.3 of it. When the plan and the spec differ, the spec wins.

**Base:** `352c2f697`.

**Short paths:** `IAM/` is `rs/crates/services/paigasus-iam/src/`, `IAMT/` is its `tests/`. `GW/` is `rs/crates/services/paigasus-gateway/src/`, `GWT/` is its `tests/`. `CORE/` is `rs/crates/libs/paigasus-iam-core/src/`. `PB/` is `rs/crates/libs/paigasus-proto/`. `SEAL/` is `rs/crates/libs/paigasus-model-seal/`. `PROTO/` is `contracts/proto/paigasus/`. `SCRATCH` is the scratch directory that the dispatch message names, outside the repository.

## Global Constraints

**From the spec**

- At most one target for each organization. None for a team, a project or the platform.
- The clear secret is in no answer, audit entry, event, log line or error text. Only the route and the reseal list hold the sealed blob.
- The stored endpoint is `validate_url(raw)?.as_str()`. IAM stores, returns, compares and seals this text.
- A new `kind` needs no change of a stored row and no breaking change of a contract.
- New numbers: migration `m0029`, policy revision 22, capability 23, error reasons 102 to 106, 83 actions, 29 event types.
- The reseal right is `ResealUsageExportTargets`, with the role `usage_export_resealer`. Never use `ResealModelCredentials` for an export blob.
- No new dependency, configuration key, secret, metric family or chart value.

**Code**

- Each new source file starts with the SPDX header: `// SPDX-License-Identifier: Apache-2.0`. In SQL or Python, use the comment form of the language.
- Comments and documents use Simplified Technical English.
- Generate code only with `moon run contracts:generate --force`. A bare `buf generate` deletes `ts/packages/paigasus-proto/src/generated/google/rpc/error_details_pb.ts`. After a BSR rate limit, restore that file from git and try again.
- Do not edit a CHANGELOG. Do not weaken or delete a test to make it pass.
- If a fact of this plan is wrong on `main`, make the smallest correct choice and report "Deviation: what, why".

**Git**

- Branches: `feature/sma-1179-usage-export-contracts` (PR 1) and `feature/sma-1178-usage-export-targets` (PR 2, from `main` after PR 1 merged).
- Conventional commits with a workspace scope. Each line has at most 100 characters. The subject ends with the key of its own pull request.
- Commits are signed. Never use `--no-verify`. After a signing error, stop and report BLOCKED.
- End each commit message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`, or the trailer of your own model. Pull request bodies end with `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- No branch, commit or pull request text has the key of the parent issue or the file name of the parent design.
- Do not push, amend, reset or install host software. The coordinator pushes.

**Shell**

- Start with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` and `export PROTO_REPORTER=text`.
- Set up: `proto install`, `pnpm -C ts install --frozen-lockfile`, `uv sync` in `py/`, `cargo fetch` in `rs/`.
- Never read a `.env*` file, a `secrets/` directory or a `*.pem` file.
- Rust commands run in `rs/`. Docker must run for the Postgres suites. Set `PAIGASUS_REQUIRE_DOCKER=1`, so that a missing Docker is a failure and not a skip.
- `pnpm --filter <pkg> test` runs nothing here. Use `pnpm -C <dir> exec vitest run`.

## Review Focus

No task of the spec covers these cases. Each one has a test in the task that is named.

1. An administrator pastes a secret with a newline at its end. IAM must refuse it with `field = secret`, and must not store a key that always fails (Task 9).
2. The endpoint is unusual but valid: an IPv6 address with a port and a path, or a host with an umlaut. The returned text must open the blob, and the audit entry must show no path (Task 9).
3. One administrator deletes the target while another one only changes its state. The state change must not make the target again without a secret (Task 10).
4. The organization is archived between the check of the right and the write of a Put. The target can then be stored, but the route must be absent (Task 10).
5. The number of model rows is an exact multiple of the page size, or is zero. The marker row must still appear exactly one time (Task 11).

---

# Part 1: pull request 1 (SMA-1179)

### Task 1: The numbers are free

**Files:** none. **Produces:** a table in the report, and no commit.

- [ ] **Step 1: List the open pull requests.** Run `gh pr list --state open --limit 200 --json number,headRefName,headRefOid`.
- [ ] **Step 2: Fetch each head** with `git fetch origin pull/<number>/head`. If the fetch fails because of the SSH agent, stop and report BLOCKED. Also check each remote branch with no pull request (`git branch -r --no-merged origin/main`).
- [ ] **Step 3: Search each head** with `git grep -nE <pattern> <sha> -- contracts rs/crates`, without the generated trees:
  - `m0029_`
  - `STARTER_POLICY_REVISION: u32 = 2[2-9]`
  - `CAPABILITY_[A-Z_]+ = 23;`
  - `ERROR_REASON_[A-Z_]+ = 10[2-6];`
- [ ] **Step 4: Decide.** No match: continue. A match: **stop and report** the pull request and the number. Do not select another number yourself.
- [ ] **Step 5: Do the check again** directly before each of the two pull requests merges.

### Task 2: The credential form works on real Langfuse servers

Spec 7.7. Start this first: a bad result changes the bytes of Task 4 and the contract of Task 3. The other tasks do not wait for the keys of the owner, but PR 1 does not merge before all three servers have a result.

**Files:** only in `SCRATCH`. Later, one result table in spec 7.7.

**Environment, set by the owner:** `LANGFUSE_TEST_ENDPOINT`, `LANGFUSE_TEST_PROJECT_ID`, `LANGFUSE_TEST_SECRET_KEY`, and optionally `LANGFUSE_TEST_PUBLIC_KEY`. The script reads them. Never print them, pass them as an argument, or write them to a file. Turn off shell tracing. When one of the first three is absent, report "cloud test: waits for the owner", continue with the own servers and with Tasks 3 to 7, and report that PR 1 must not merge.

**Result on 2027-01-02.** Steps 1 to 3 are done for the own servers. The cloud run is open. The owner
decided the form: Basic authentication with a public key and the secret key, and no project id (spec 7.7).
The text of the steps below describes the test of the old form.
The cloud run needs `LANGFUSE_TEST_PUBLIC_KEY` and `LANGFUSE_TEST_SECRET_KEY` with the endpoint.

| Server | `Bearer <secret>` + `langfuse-project-id` | `Basic public:secret` |
|---|---|---|
| v3.22.0, v3.23.0 | 401 | key accepted, ingestion fails with 500 |
| v3.24.0 | 401 | 207, stored, trace visible in the project of the key |
| v3.227.3 | 401 | 200, stored, trace visible in the project of the key |
| v4.108.0 | 200 | 200, stored in the project of the key |
| Langfuse cloud | not tested yet | not tested yet (waits for the keys of the owner; PR 1 does not merge before it) |

- [x] **Step 1 (own servers): Write `SCRATCH/otlp_probe.py`.** Run it with `uv run --no-project --with opentelemetry-proto --with requests python SCRATCH/otlp_probe.py <case>`. It sends one `ExportTraceServiceRequest` as protobuf to `<endpoint>/api/public/otel/v1/traces`. The span name is `paigasus.test`, and the trace id is random. The headers are `Authorization: Bearer <secret>`, `langfuse-project-id`, `x-langfuse-ingestion-version: 4` and `Content-Type: application/x-protobuf`. It prints only the case, the trace id and the status code.

  | Case | Change | Expected |
  |---|---|---|
  | `good` | none | 2xx, and the trace is visible in the project |
  | `wrong-project` | another project id | not 2xx |
  | `wrong-key` | the last character of the secret changed | not 2xx; record the code |
  | `doubled-path` | the endpoint already has `/api/public/otel/v1/traces` | not 2xx; record the code |

- [x] **Step 2: Start the two own servers in Docker,** v3.22.0 and the latest v3, each with the compose file of its own release tag and local keys that you make for the test. Assumed: a setup with no Langfuse account is possible through the `LANGFUSE_INIT_*` variables. Read the self-host documentation. If it is not possible, report it.
- [x] **Step 3 (own servers; the cloud run is open): Run the four cases on each of the three servers.** Prove "visible" in the project page or with the public trace API. The API can need the public key. If you have neither for the cloud project, ask the owner to look for the trace id.
- [ ] **Step 4: Apply the rule.**

  | Result | What changes |
  |---|---|
  | `good` and `wrong-project` are as expected on all three | Nothing. Continue |
  | Only v3.22.0 fails | No code change. Find the lowest version that passes. Task 14 writes it into the runbook |
  | The latest own server or the cloud needs a public key too | **Stop and report.** After the approval of the owner: `LangfuseExportSettings` holds `public_key = 1` and no project id (Task 3), the last field of `UsageExportAad` is `public_ref` (Task 4), the table has a nullable column `public_ref` with a CHECK for Langfuse (Task 8), and Put treats a change of the public key as a change of the endpoint (Tasks 9 and 10). This row applied, also for the own v3 servers |
  | `wrong-project` gives 2xx | **Stop and report.** The project id does not protect against a wrong target |

- [ ] **Step 5: Put the result table into spec 7.7:** server, version, case, status code. No key, project id, host of a person or trace id. Stop the containers that you started. Commit `docs(repo): record the Langfuse credential test (SMA-1179)`.

### Task 3: The contracts of IAM and the registries

**Files:**
- Create: `PROTO/iam/v1/usage_export.proto`, `PB/tests/usage_export_contract.rs`
- Modify: `PROTO/iam/v1/models.proto`, `PROTO/common/v1/error.proto`, `PROTO/common/v1/service_info.proto`, `contracts/buf.gen.yaml`, `PB/src/lib.rs`, `PB/src/error.rs`, `PB/src/capability.rs`
- Modify (a new field breaks these literals): `GW/adapters/model_reseal.rs:109`, `IAMT/grpc_models.rs:1216`, `IAMT/model_reseal_e2e.rs:177`
- Modify: `ts/packages/paigasus-proto/src/{iam.ts,capability.test.ts}`, `ts/packages/paigasus-discovery/src/types.ts` and `tests/vocabulary.test.ts`, `ts/packages/paigasus-sdk/src/errors/presentation.ts`
- Generated: the three trees under `PB/src/generated`, `py/packages/paigasus-proto/src/paigasus_proto/generated`, `ts/packages/paigasus-proto/src/generated`

**Interfaces — Produces:**

- `usage_export.proto`: the service, the enum and all messages with the field numbers of spec 7.3.
- `ListResealCandidatesRequest.reseals_usage_export = 3` (bool). Its comment: "True when the caller also reseals the usage export targets. When it is false and an export blob does not use the current key, the last page has one more row that is no credential."
- `CAPABILITY_GATEWAY_USAGE_EXPORT = 23`, wire key `gateway.usage.export`.
- The reasons, in the IAM range:

  | Number | Name | Wire | gRPC |
  |---|---|---|---|
  | 102 | `ERROR_REASON_USAGE_EXPORT_ENDPOINT_INVALID` | `usage-export-endpoint-invalid` | INVALID_ARGUMENT |
  | 103 | `ERROR_REASON_USAGE_EXPORT_FIELD_INVALID` | `usage-export-field-invalid` | INVALID_ARGUMENT, metadata `field` |
  | 104 | `ERROR_REASON_USAGE_EXPORT_SECRET_REQUIRED` | `usage-export-secret-required` | FAILED_PRECONDITION |
  | 105 | `ERROR_REASON_USAGE_EXPORT_TARGET_CHANGED` | `usage-export-target-changed` | ABORTED |
  | 106 | `ERROR_REASON_USAGE_EXPORT_TARGET_NOT_FOUND` | `usage-export-target-not-found` | NOT_FOUND |

- [ ] **Step 1: Write the failing tests**
  - `PB/tests/usage_export_contract.rs`:
    - `no_message_prints_a_secret_or_a_blob`: `format!("{:?}")` of `UsageExportSecret`, `SealedUsageExportSecret`, `ResealUsageExportTargetRequest`, and of a `PutUsageExportTargetRequest`, a `GetUsageExportRouteResponse` and a `ListUsageExportResealCandidatesResponse` that hold `canary-secret` or the blob bytes `b"canary-blob"`, has neither the text nor the byte list of it.
    - `the_target_has_no_blob_field`: no field of `UsageExportTarget` has the type `SealedUsageExportSecret` or `bytes`.
    - `the_field_numbers_are_pinned`: the descriptor numbers of `UsageExportSettings`, `UsageExportTarget`, `UsageExportRoute` and `ResealUsageExportTargetRequest` equal spec 7.3.
  - `PB/src/error.rs`: five entries in `EXPECTED_REASONS`, and the count 197 becomes 202.
  - `PB/src/capability.rs`: `GatewayUsageExport` in `ALL` and in the literals, and `try_from(24).is_err()`.
  - `capability.test.ts`: `capabilityWireKey(Capability.GATEWAY_USAGE_EXPORT)` is `gateway.usage.export`, and the length is 24. `vocabulary.test.ts`: the key is in `declared`.
- [ ] **Step 2: Run them.** `cargo nextest run -p paigasus-proto` does not compile.
- [ ] **Step 3: Write the proto files** with the normative comments of spec 7.3: the endpoint is used exactly as received; the AAD uses the organization of the request, and the gateway refuses a route with another `org_prn`; an unset `backend` is "no usable target"; the meaning of each route answer (spec 7.6).
- [ ] **Step 4: Add `skip_debug`** for the three redacted messages, and their `Debug` in `PB/src/lib.rs`, in the form of `AgentCredentialSecret`. The reseal request prints `org_prn`, `target_id` and `expected_generation`.
- [ ] **Step 5: Generate,** then set `reseals_usage_export: false` in the three literals. Add the five reasons to `presentation.ts` as `'from-transport'`, and the key to the union in `types.ts`.
- [ ] **Step 6: Run.** All pass:

  ```bash
  ( cd contracts && buf format --exit-code && buf lint )
  ( cd contracts && buf breaking --against "$(git rev-parse --git-common-dir)#branch=origin/main,subdir=contracts" )
  ( cd rs && cargo nextest run -p paigasus-proto --locked && cargo check --workspace --all-targets --locked )
  for d in paigasus-proto paigasus-discovery paigasus-sdk; do
    pnpm -C ts/packages/$d exec vitest run && pnpm -C ts/packages/$d exec tsc --noEmit
  done
  python3 ci/error-registry/check.py --self-test && python3 ci/error-registry/check.py --single-site
  ```

  In a worktree, `.git` is a file. So the command of the Moon task `contracts:breaking` fails there. The form above uses the shared directory.
- [ ] **Step 7: Commit** `feat(contracts): add the usage export contract of IAM (SMA-1179)`

### Task 4: The seal type

**Files:** Modify `SEAL/src/{aad.rs,blob.rs,lib.rs}`, `SEAL/tests/seal_open.rs`. Create `SEAL/tests/fixtures/usage-export-v1.hex`, and describe it in the `README.md` there.

**Interfaces — Produces:**

```rust
pub struct UsageExportAad<'a> {
    pub org: Uuid, pub target_id: Uuid, pub generation: i64,
    pub kind: &'a str,
    pub endpoint: &'a str,             // the stored text, byte for byte
    pub public_ref: Option<&'a str>,   // the Langfuse public key; None encodes as an empty field
}
// SealContext::INFO = b"paigasus/usage-export/v1"
pub fn seal_usage_export(pk: &RecipientPublicKey, aad: &UsageExportAad<'_>, secret: &str) -> Result<Vec<u8>, SealError>;
pub fn open_usage_export(ring: &KeyRing, aad: &UsageExportAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError>;
```

- [ ] **Step 1: Write the failing tests** in `seal_open.rs`, with `org()`, `target_id: cred()`, generation 3, `langfuse`, `https://lf.example.com/` and `pk-lf-1`:
  - `the_usage_export_context_is_pinned`: the INFO bytes, and this AAD in hex:

    ```text
    0000000c 75736167652d6578706f7274
    00000010 01930000000070008000000000000001
    00000010 01930000000070008000000000000003
    00000008 0000000000000003
    00000008 6c616e6766757365
    00000017 68747470733a2f2f6c662e6578616d706c652e636f6d2f
    00000007 706b2d6c662d31
    ```

  - `a_usage_export_blob_opens_only_with_its_exact_context`: the secret comes back. A change of each of the six fields gives `AadMismatch`.
  - `no_type_opens_as_another`: replaces `neither_type_opens_as_the_other`, with all six pairs of the three types.
  - `a_stored_usage_export_blob_still_opens`: reads the fixture with `SK1`. Make the fixture one time with `seal_usage_export`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-model-seal --locked`. It does not compile.
- [ ] **Step 3: Implement** over `seal_with` and `open_with`. Change the rule in `lib.rs`: three types exist, and a fourth one must join the command.
- [ ] **Step 4: Run** the same command. It passes. The fixture of the model blob did not change.
- [ ] **Step 5: Commit** `feat(rs): add the seal type of a usage export secret (SMA-1179)`

### Task 5: The rights, the role and the event type

**Files:**
- Modify: `CORE/authz/{action.rs,schema.rs,roles.rs}`, `CORE/domain_event.rs`, the role list in the doc of `IAM/application/roles.rs:110-116`, `GW/application/usage_read/access.rs` (`ROLES_WITH_NO_READ_USAGE`)
- Modify: `ts/apps/iam-console/app/(console)/roles/role-catalog.ts`, `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts`, `ts/apps/iam-console/tests/unit/{role-table,members-roles}.test.ts`
- Modify: `ops/nats/permissions.md`, `docs/ops/RUNBOOK-gateway-usage.md` (the list of roles near line 331)
- Test: the unit tests of these files, `IAMT/agent_gateway_authz.rs`

**Interfaces — Produces:**

| Action | `is_write` | Agent egress | Holder below `platform_admin` |
|---|---|---|---|
| `ManageUsageExport` | true | refused | `org_admin` |
| `ReadUsageExportRoutes` | false | refused | `tool_policy_reader` |
| `ResealUsageExportTargets` | true | refused | `usage_export_resealer` |

- The role `usage_export_resealer`: last in `system_roles()` and `STARTER_POLICY_IDS`, scope Root only, description "Seal the stored secrets of the usage export targets to a new gateway key (the operator's reseal command)."
- `EventType::UsageExportChanged`, wire `iam.policy.usage_export.changed`.

- [ ] **Step 1: Write the failing tests**
  - `action.rs`: `the_usage_export_actions_are_classified_and_round_trip` holds the table above, and `is_restore` is false for each. The pinned egress list gets the three actions. The count is 83.
  - `roles.rs`:
    - `usage_export_resealer_is_root_only_and_holds_one_action`.
    - `each_resealer_role_permits_only_its_own_action`: the three resealer roles and the three reseal actions, nine decisions at Root, three allowed.
    - `only_org_admin_manages_the_usage_export`: each role except `platform_admin` and `org_admin` lacks `ManageUsageExport`.
    - `tool_policy_reader` holds exactly the three actions of today plus `ReadUsageExportRoutes`.
    - Rows in `starter_policy_table`: `org_admin` of A is allowed on A, denied on B, and denied on an archived A; `platform_admin` is denied on an archived A; `tool_policy_reader` at Root can read the routes, and `org_admin` cannot.
    - The forbid source has the two write actions and not the read.
  - `agent_gateway_authz.rs`: `a_grant_of_the_export_reseal_role_works_only_at_root`, in the form of the test for `agent_credential_resealer`. The account then has neither `ResealModelCredentials` nor `ResealAgentCredentials`.
  - `domain_event.rs`: 29 variants, and the round trip of the wire name.
  - `role-table.test.ts`: six Root-only roles. `members-roles.test.ts`: the label `Usage export resealer`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam-core --locked`. It does not compile.
- [ ] **Step 3: Implement.** Set `STARTER_POLICY_REVISION` to 22 and add its line to the revision doc. Take the new hash from the message of `starter_policy_content_is_pinned_to_the_declared_revision`. The docs of the actions say what a holder can do (spec 7.5). Each description text must be final now: PR 2 must not change the policy content.
- [ ] **Step 4: Run.** All pass:

  ```bash
  ( cd rs && cargo nextest run -p paigasus-iam-core --locked )
  ( cd rs && cargo nextest run -p paigasus-gateway --locked -E 'test(usage_read)' )
  ( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --locked -E 'binary(agent_gateway_authz) or binary(/^authz_/)' )
  pnpm -C ts/apps/iam-console exec vitest run tests/unit/role-table.test.ts tests/unit/members-roles.test.ts
  /opt/homebrew/bin/bash ops/nats/check-subjects.sh
  ```

- [ ] **Step 5: Commit** `feat(rs): add the rights, the role and the event of the usage export (SMA-1179)`

### Task 6: The gateway contract and its stubs

**Files:**
- Modify: `PROTO/gateway/v1/usage.proto` and the generated trees, `GW/adapters/grpc/status.rs`, `GW/adapters/grpc/usage/mod.rs`
- Test: `GW/adapters/grpc/usage/tests.rs`, `PB/tests/usage_contract.rs`, `ts/packages/paigasus-proto/src/usage.test.ts`

**Interfaces — Produces:** the two RPCs, the four messages and the two enums of spec 7.4, with its numbers and comments. And:

```rust
// GW/adapters/grpc/status.rs: UNIMPLEMENTED, reason `capability-disabled`, metadata `capability` and `retryable` = false
pub fn capability_disabled(capability: Capability) -> Status;
```

- [ ] **Step 1: Write the failing tests**
  - `usage_contract.rs`: `GetUsageExportStatusRequest.org_prn` and `TestUsageExportRequest.org_prn` are in `REQUEST_FIELDS`. The method test gets the name `the_service_has_four_reads_and_two_export_calls`.
  - `usage.test.ts`: the sorted list has the six methods.
  - `usage/tests.rs`:
    - `the_export_calls_are_off`: both calls, with no credential and with a valid one, give `Unimplemented`, `capability-disabled` and `capability` = `gateway.usage.export`. The fake IAM and the fake reader see no call.
    - `the_export_calls_write_no_read_sample`: after both calls, no series of `gateway_usage_reads_total` is above 0.
  - `GW/service_info.rs`: with usage on, the capabilities do not hold `gateway.usage.export`.
- [ ] **Step 2: Generate the code.** `cargo check -p paigasus-gateway` fails: two trait methods are missing.
- [ ] **Step 3: Implement** the two stubs. They do not use `CallRecord`. `METHODS` keeps its four entries. The header comment of `usage.proto` lists `capability-disabled UNIMPLEMENTED` for the two calls. The comment of `TestUsageExport` says: a signed-in person only, and a disabled target cannot be tested.
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-gateway -p paigasus-proto --locked -E 'test(export_calls) or test(usage) or binary(usage_contract)'`, `pnpm -C ts/packages/paigasus-proto exec vitest run`, and the three `buf` commands of Task 3. All pass.
- [ ] **Step 5: Commit** `feat(rs): add the export calls of the usage service as stubs (SMA-1179)`

### Task 7: The gates of pull request 1

**Files:** none, except the fixes of a red gate.

- [ ] **Step 1: Check the drift.** With a clean tree, run `moon run contracts:generate --force`. Then `git status --short` shows nothing.
- [ ] **Step 2: Run the gates:**

  ```bash
  ( cd rs && cargo fmt --check && cargo clippy --workspace --all-targets --locked -- -D warnings )
  ( cd rs && cargo nextest run --locked -p paigasus-proto -p paigasus-model-seal -p paigasus-iam-core -p paigasus-gateway -p paigasus-agent-host )
  ( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --profile iam )
  cargo machete rs
  cargo deny --locked --manifest-path rs/Cargo.toml check
  python3 ci/error-registry/check.py --single-site
  /opt/homebrew/bin/bash ops/nats/check-subjects.sh
  /opt/homebrew/bin/bash ci/version-lockstep/run.sh
  /opt/homebrew/bin/bash ci/publish-metadata/run.sh
  /bin/bash ci/affected-graph/run.sh
  moon run :typecheck
  for p in packages/paigasus-proto packages/paigasus-sdk packages/paigasus-discovery apps/iam-console; do
    TSESTREE_SINGLE_RUN=false pnpm -C ts/$p exec eslint .
  done
  pnpm -C ts exec prettier --check <the changed TypeScript files>
  ```

  A suite with a process env in its `moon.yml` (the policy compiler, the agent host) needs that env. Use `moon run <project>:test` for it.
- [ ] **Step 3: Run the nextest half of `repo:nats-permissions`** as the root `CLAUDE.md` gives it. The publisher can send `iam.policy.usage_export.changed`.
- [ ] **Step 4: Run the full graph** of the root `CLAUDE.md` (the `ci-targets` block). Read the gates that need another bash from Step 2.
- [ ] **Step 5: Write the pull request text** in `SCRATCH`. It says: no behaviour changes for a user; the starter policies get revision 22; the result table of Task 2; IAM must roll out before the gateway. Do Task 1 again.

---

# Part 2: pull request 2 (SMA-1178)

### Task 8: The table and the repository

**Files:**
- Create: `CORE/usage_export.rs` (types and port; add the module to `lib.rs`), `IAM/adapters/persistence/migration/m0029_usage_export_target.rs`, `IAM/adapters/persistence/entities/usage_export_target.rs`, `IAM/adapters/persistence/pg_usage_export.rs`, `IAMT/usage_export_pg.rs`
- Modify: `migration/mod.rs`, `entities/mod.rs`, `persistence/mod.rs`, `IAM/application/fakes.rs` (`InMemoryUsageExports`)

**Interfaces — Produces:**

```rust
// CORE/usage_export.rs. `state` uses the existing `model_registry::RecordState`.
pub enum ExportBackend { Langfuse { public_key: String } }
impl ExportBackend {
    pub fn kind(&self) -> &'static str;          // "langfuse"
    pub fn public_ref(&self) -> Option<&str>;
}
pub struct UsageExportRow {                       // Debug hides `sealed` and `secret_hint`
    pub org: Uuid, pub target_id: Uuid, pub endpoint: String, pub backend: ExportBackend,
    pub state: RecordState, pub sealed: Vec<u8>, pub secret_hint: Option<String>, pub generation: i64,
    pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc>, pub created_by: String, pub updated_by: String,
}
#[async_trait]
pub trait UsageExportRepository: Send + Sync {
    async fn target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError>;
    /// Only an active target of an organization that is not archived.
    async fn live_target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError>;
    async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError>;
    async fn target_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError>;
    async fn upsert_in(&self, tx: &dyn Transaction, row: &UsageExportRow) -> Result<(), RepositoryError>;
    async fn delete_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<bool, RepositoryError>;
    /// Rows whose first 9 bytes are not `header`, by organization id, after `cursor`. All states.
    async fn reseal_candidates(&self, header: &[u8; 9], cursor: Option<Uuid>, limit: u32) -> Result<Vec<UsageExportRow>, RepositoryError>;
    async fn has_reseal_candidate(&self, header: &[u8; 9]) -> Result<bool, RepositoryError>;
}
```

The columns and the CHECKs are those of spec 7.1. Each CHECK has a name `usage_export_target_<column>_check`. The lock is `pg_advisory_xact_lock(hashtextextended('usage_export:' || $1::text, 0))`.

- [ ] **Step 1: Write the failing tests** in `usage_export_pg.rs`:
  - `the_checks_refuse_bad_rows`: one row each for an unknown kind, an empty endpoint, an endpoint of 2049 bytes, a Langfuse row with no `public_ref`, a `public_ref` of 201 bytes, an unknown state, a blob of 57 bytes, a hint of 5 characters and generation 0. The control row passes.
  - In `CORE/usage_export.rs`: `a_row_prints_no_blob_and_no_hint`, with a canary blob and hint in `format!("{:?}")`.
  - `one_target_for_each_organization`: a second insert fails, and an upsert changes the row.
  - `a_deleted_organization_row_removes_its_target`.
  - `the_migration_goes_down_and_up_again`: `steps_down_to("m0028_model_ask_stream_usage")`, then up; the table exists and is empty.
  - `a_live_target_is_active_and_not_archived`: active, disabled and archived; restore gives the same row back.
  - `reseal_candidates_include_disabled_and_archived_rows`, by organization id, and paging with a limit of 1 sees each row one time.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam-core --locked -E 'test(usage_export)'` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --locked -E 'binary(usage_export_pg)'`. It does not compile.
- [ ] **Step 3: Implement.** The migration uses raw SQL with `SET LOCAL lock_timeout = '5s'`, and has the "Rollback hazard" doc note of `m0024`. An unknown `kind` in a row is a repository error, and never Langfuse.
- [ ] **Step 4: Run** the same command, and `-E 'binary(migration_lock_pg) or binary(shared_postgres)'`. All pass.
- [ ] **Step 5: Commit** `feat(rs): add the table of the usage export targets (SMA-1178)`

### Task 9: Validation, the seal and the errors

**Files:**
- Create: `IAM/application/usage_export/mod.rs`, `IAM/application/usage_export/input.rs`
- Modify: `IAM/application/mod.rs`, `IAM/application/error.rs`, `IAM/application/models/sealer.rs`, and each exhaustive match over `TenancyError` that the compiler names

**Interfaces — Produces:**

```rust
// error.rs
TenancyError::UsageExportEndpointInvalid { reason: &'static str }   // 102, invalid argument
TenancyError::UsageExportFieldInvalid { field: &'static str }       // 103, invalid argument, field()
TenancyError::UsageExportSecretRequired                             // 104, failed precondition
TenancyError::UsageExportTargetChanged                              // 105, as ModelCredentialChanged
TenancyError::UsageExportTargetNotFound                             // 106, not found

// input.rs
pub struct PutTarget { pub endpoint: String, pub backend: Option<ExportBackend>, pub state: Option<RecordState>, pub secret: Option<Zeroizing<String>> }  // Debug hides `secret`
pub(crate) struct ValidTarget { pub endpoint: url::Url, pub backend: ExportBackend, pub state: RecordState, pub secret: Option<Zeroizing<String>> }      // no Debug
pub(crate) fn validate(input: PutTarget) -> Result<ValidTarget, TenancyError>;

// trait CredentialSealer, for FileSealer and UnconfiguredSealer
async fn seal_usage_export(&self, aad: &UsageExportAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError>;
```

The values of `field`: `backend`, `langfuse.public_key`, `state`, `secret`, `sealed_blob`. The fixed text for the path rule: "remove the OTLP path from the endpoint: the gateway adds it".

- [ ] **Step 1: Write the failing tests** in `input.rs`:
  - `the_endpoint_has_one_stored_form`: `https://a`, `https://a/` and `https://A` all give `https://a/`.
  - `an_endpoint_with_the_otlp_path_is_refused`: `/api/public/otel`, `/api/public/otel/`, `/api/public/otel/v1/traces` and `/x/v1/traces` give the fixed text. `/langfuse` passes.
  - `each_url_rule_gives_the_export_error`: a query, a fragment, user info, `ftp`, no host and 2049 bytes give `UsageExportEndpointInvalid`, and never `McpServerUrlInvalid`.
  - `the_fields_have_exact_limits`: public keys of 0, 1, 200 and 201 bytes; secrets of 0, 1, 8192 and 8193 bytes; a space, a control character and a letter with an accent in each.
  - `a_secret_with_a_newline_at_its_end_is_refused`: `"sk-lf-abc\n"` and `"sk-lf-abc\r\n"` give `field = secret` (Review Focus 1).
  - `an_absent_backend_or_state_is_refused`.
  - `an_unusual_address_keeps_one_form`: `https://[2001:db8::1]:3000/langfuse` and `https://bücher.example/lf`. The stored text passes `validate` again with no change. `audit_url` has no path and keeps the port (Review Focus 2).
  - `a_put_input_prints_no_secret`: `format!("{:?}")` of `PutTarget`.
  - `no_error_repeats_a_value`: the text of each error lacks the canary values of the input.
  - `sealer.rs`: `an_export_secret_is_sealed_to_the_current_key` opens the blob with `open_usage_export`. `UnconfiguredSealer` gives `KeyFile`.
  - `error.rs`: code, class and field of the five variants, in the form of `the_mcp_server_errors_have_their_codes_classes_and_fields`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --lib --locked -E 'test(usage_export) or test(sealer) or test(application::error)'`. It does not compile.
- [ ] **Step 3: Implement.** Use `validate_url` and `audit_url` of the MCP servers, and `secret_hint` of the model credentials. Do not copy them. A seal error is `TenancyError::Internal`, as for a model credential.
- [ ] **Step 4: Run** the same command, and `python3 ci/error-registry/check.py --single-site`. Both pass.
- [ ] **Step 5: Commit** `feat(rs): validate and seal a usage export target (SMA-1178)`

### Task 10: Get, Put and Delete

**Files:** Create `IAM/application/usage_export/{targets.rs,events.rs}`. Modify `IAM/application/usage_export/mod.rs`, `IAMT/usage_export_pg.rs`.

**Interfaces**

- Consumes: `UsageExportRepository`, `validate`, `CredentialSealer::seal_usage_export`, `TenancyNodes::resolve_and_authorize`, `IdGenerator::new_model_record_id` for `target_id`.
- Produces:

```rust
pub struct UsageExportDeps<I, C> {
    pub repo: Arc<dyn UsageExportRepository>, pub scopes: TenancyNodes, pub authorize: Authorize,
    pub uow: Arc<dyn UnitOfWork>, pub audit: Arc<dyn AuditLog>, pub outbox: Arc<dyn Outbox>,
    pub sealer: Arc<dyn CredentialSealer>, pub ids: I, pub clock: C,
}
impl<I: IdGenerator, C: Clock> UsageExportService<I, C> {
    pub fn new(deps: UsageExportDeps<I, C>) -> Self;
    pub async fn get(&self, actor: &Prn, org: &Prn) -> Result<Option<UsageExportRow>, TenancyError>;
    pub async fn put(&self, actor: &Prn, org: &Prn, input: PutTarget) -> Result<UsageExportRow, TenancyError>;
    pub async fn delete(&self, actor: &Prn, org: &Prn) -> Result<bool, TenancyError>;
}
```

The order of a write, the Put table, the audit `detail` and the event payload are in spec 7.6, 7.9 and 7.10.

- [ ] **Step 1: Write the failing unit tests** in `targets.rs`, with the fakes:
  - `put_follows_its_table`: the five rows of the Put table, with generation, `target_id`, hint and blob.
  - `another_spelling_of_the_endpoint_needs_no_secret`, and `another_public_key_or_path_needs_the_secret`.
  - `a_put_with_no_change_writes_nothing`: no upsert, audit entry or event.
  - `an_empty_delete_writes_nothing` and answers false.
  - `a_new_target_gets_a_new_id`: delete and create give another `target_id` and generation 1.
  - `the_right_is_asked_before_the_input_is_checked`: a caller with no right and a bad endpoint gets `Forbidden`.
  - `the_audit_entry_has_exactly_its_keys`: the key set of each action; the `endpoint` of a target with a path is `scheme://host[:port]`.
  - `the_event_holds_the_organization_only`.
  - `a_project_prn_is_refused` with `invalid-prn`, and a PRN that is not the stored one with `PrnMismatch`.
- [ ] **Step 2: Write the failing Postgres tests** in `usage_export_pg.rs`:
  - `a_put_commits_row_audit_and_event_together`: with a failing audit write, no row and no event exist.
  - `two_creates_give_one_row`: two concurrent Puts with a secret; one row, generation 2.
  - `a_state_change_after_a_delete_needs_a_secret`: hold the lock, delete, then release a Put with no secret. It gives `UsageExportSecretRequired`, and no row exists (Review Focus 3).
  - `an_archive_during_a_put_gives_no_route`: archive the organization after the authorization and before the commit. `live_target` is `None` (Review Focus 4).
- [ ] **Step 3: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --locked -E 'test(usage_export) or binary(usage_export_pg)'`. It does not compile.
- [ ] **Step 4: Implement,** then run the same command. All pass.
- [ ] **Step 5: Commit** `feat(rs): read, write and remove a usage export target (SMA-1178)`

### Task 11: The route, the reseal and the marker row

**Files:**
- Create: `IAM/application/usage_export/{routes.rs,reseal.rs}`
- Modify: `IAM/application/models/reseal.rs`, `IAM/application/models/mod.rs`, `IAM/adapters/grpc/models.rs`, `IAM/adapters/http/{mod.rs,models.rs}`, and each `ModelRegistryDeps {` literal (`git grep -n 'ModelRegistryDeps {'`)

**Interfaces — Produces:**

```rust
// UsageExportService
pub async fn route(&self, actor: &Prn, org: &Prn) -> Result<Option<UsageExportRow>, TenancyError>;
pub async fn list_reseal_candidates(&self, actor: &Prn, cursor: Option<Uuid>, limit: u32) -> Result<UsageExportResealPage, TenancyError>;
pub async fn reseal(&self, actor: &Prn, input: UsageExportResealInput) -> Result<i64, TenancyError>;
pub struct UsageExportResealPage { pub recipient_key_id: KeyId, pub candidates: Vec<UsageExportRow>, pub next_cursor: Option<Uuid> }
pub struct UsageExportResealInput { pub org: Prn, pub target_id: Uuid, pub expected_generation: i64, pub expected_key_id: KeyId, pub sealed: Vec<u8> }  // Debug shows the length of `sealed`

// ModelRegistryDeps gets `usage_exports: Arc<dyn UsageExportRepository>`.
// ModelRegistryService
pub async fn list_reseal_candidates(&self, actor: &Prn, cursor: Option<Uuid>, limit: u32, reseals_usage_export: bool) -> Result<ResealPage, TenancyError>;
// ResealPage gets `usage_export_left: bool`. True only on the last page.
```

- [ ] **Step 1: Write the failing tests**
  - `routes.rs`: `the_route_asks_at_root_before_it_reads`: a denied caller causes no repository call. `each_case_with_nothing_to_send_is_absent`: none, disabled, archived, unknown organization.
  - `usage_export/reseal.rs`:
    - `each_call_needs_its_own_right`: an actor with only `ResealModelCredentials` gets `Forbidden` from the list and the write.
    - `the_limits_of_a_page`: 0 means 50, and 101 means 100.
    - `a_reseal_changes_the_blob_the_generation_and_the_stamp`: state, hint, endpoint and `target_id` stay. One audit entry with `old_key_id` and `new_key_id`, and **no event**.
    - `a_bad_blob_is_a_field_error`: a short blob, version 2, and a blob for another recipient key give `field = sealed_blob`.
    - `the_reseal_input_prints_no_blob`: `format!("{:?}")` shows only its length.
    - `another_row_is_a_change`: another generation, key id or `target_id` gives `UsageExportTargetChanged`. No row gives `UsageExportTargetNotFound`. Nothing is written.
  - `models/reseal.rs`:
    - `the_marker_is_only_on_the_last_page`: with 0, 50, 51 and 100 model rows and a page of 50, exactly one page has it (Review Focus 5).
    - `a_caller_that_reseals_exports_gets_no_marker`, and `no_old_export_blob_gives_no_marker`.
  - `grpc/models.rs`: `the_marker_row_names_nothing`: `credential_id` = `usage-export-targets`, `scope_prn` = the Root PRN, provider `UNSPECIFIED`, no `base_url`, generation 0, no `sealed`, and `next_cursor` is empty.
  - `usage_export_pg.rs`: `a_replace_during_a_reseal_wins`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --lib --locked -E 'test(reseal) or test(usage_export)'`. It does not compile.
- [ ] **Step 3: Implement.** The REST twin of the model list passes `false`. The blob check of the models (`validate_blob`) moves to a shared function that returns `bool`, and each caller makes its own error. Compare the header with `BLOB_VERSION` and the current key id, as the models do.
- [ ] **Step 4: Run** the command of Step 2, and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --locked -E 'binary(usage_export_pg) or binary(model_reseal_e2e) or binary(http_models) or binary(grpc_models) or binary(model_registry_pg)'`. All pass.
- [ ] **Step 5: Commit** `feat(rs): route and reseal the usage export targets (SMA-1178)`

### Task 12: The gRPC service and the end-to-end rules

**Files:**
- Create: `IAM/adapters/grpc/usage_export.rs`, `IAMT/grpc_usage_export.rs`
- Modify: `IAM/adapters/grpc/mod.rs` (`routes()`), `IAM/adapters/http/mod.rs` (`AppState::with_models` also builds the export service with the same sealer and repository), `IAMT/model_reseal_e2e.rs`

**Interfaces — Produces:** `UsageExportGrpc::new(state: AppState)`, which implements the six RPCs. Each call uses `record_grpc("UsageExport", <method>, started, &result)`. With no recipient key file, each one answers `capability_disabled("iam.models")`.

- [ ] **Step 1: Write the failing tests** in `grpc_usage_export.rs`, with real Postgres, the real server and the real seal. Each refusal has a partner call that succeeds.
  - `an_administrator_sets_reads_and_removes_the_target`: the answers have no blob. The hint is the last four characters.
  - `the_gateway_opens_the_blob_with_the_returned_text`: Put with `https://LF.example.com`; the route answers `https://lf.example.com/`; the blob opens with exactly that text and the organization of the request.
  - `organizations_are_separate`: the administrator of A gets `forbidden` for Get, Put and Delete on B. The route of A has no data of B. The blob of A does not open with the organization of B.
  - `each_role_gets_only_its_calls`: `org_admin`, `team_admin`, `project_admin`, `org_member`, `tool_policy_reader` and the three resealer roles, each alone, against the six RPCs.
  - `an_archived_organization_keeps_its_target`: Get, Put and Delete give `forbidden`, also for `platform_admin`. The route is absent. Restore gives the same blob.
  - `an_agent_cannot_use_the_service`: with the egress mark, each of the six RPCs is refused for a caller that has the right, and the audit log has an entry with the policy `agent_egress`.
  - `the_secret_stays_inside`: capture the log lines at level TRACE. Do a Put, a replace, a refused Put, a Delete and a reseal. Search all answers, error texts, audit rows, outbox rows and log lines for the secret. The blob, in raw, hex and base64 form, is only in the route and the reseal list. A planted log line with the canary is found, so the search works.
  - `no_key_file_turns_the_service_off`: all six RPCs, Delete too.
  - `an_unset_backend_is_refused`, and an unspecified state, each with its `field`.
- [ ] **Step 2: Extend `model_reseal_e2e.rs`:** `a_rotation_reseals_every_export_target`: an active, a disabled and an archived target; after the run, each blob opens with the new key only. `an_old_command_sees_the_marker_until_the_exports_are_done`: a list with no new field has the marker before the export reseal and not after it.
- [ ] **Step 3: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --locked -E 'binary(grpc_usage_export) or binary(model_reseal_e2e)'`. It does not compile.
- [ ] **Step 4: Implement.** The clear secret moves out of the request into `Zeroizing<String>` with no clone. The test `production_probes_the_compiler_and_wires_tool_policies` already holds `.with_models(` in `main.rs`, so it stays as it is.
- [ ] **Step 5: Run** the same command and the lib tests of `adapters::grpc`. All pass.
- [ ] **Step 6: Remove the temporary sentences of the contract:** "IAM does not serve `UsageExportService` yet" in the header of `usage_export.proto`, and "Until the export targets exist, IAM ignores this field" at `reseals_usage_export` in `models.proto`. Run `moon run contracts:generate --force`.
- [ ] **Step 7: Commit** `feat(rs): serve the usage export targets over gRPC (SMA-1178)`

### Task 13: The third store of the reseal command

**Files:**
- Create: `GWT/support/usage_export_iam.rs` (a fake `UsageExportService`)
- Modify: `GW/application/model_reseal.rs`, `GW/adapters/model_reseal.rs`, `GWT/model_reseal_cli.rs`, `GWT/support/model_iam.rs` (records `reseals_usage_export`)

**Interfaces — Produces:**

```rust
pub const USAGE_EXPORT_STORE: StoreText = StoreText { service: "IAM", heading: "usage export targets" };
pub struct UsageExportCandidate {   // Debug hides the blob and the endpoint
    pub org_prn: String, pub org: Uuid, pub target_id: Uuid, pub endpoint: String,
    pub kind: &'static str, pub public_ref: Option<String>, pub generation: i64, pub blob: Vec<u8>,
}
impl ResealRow for UsageExportCandidate {}   // name(): "the usage export target of <org PRN>"
pub fn combined(model: StoreExit, usage_exports: StoreExit, agents: AgentPart) -> Exit;  // the priorities of today
```

The order of the run and of the blocks: model credentials, external agent credentials, usage export targets. The export store uses the channel and the token of `--iam-credential-file`. No argument changes.

- [ ] **Step 1: Write the failing tests**
  - `application/model_reseal.rs`:
    - `the_exit_code_covers_the_three_stores`: a table of all combinations. `Done` needs three times done, or no agent host.
    - `an_export_row_is_resealed_and_checked`: the new blob opens with the generation plus 1 and the endpoint exactly as received.
  - `model_reseal_cli.rs`:
    - `a_run_reseals_the_export_targets`: three blocks in this order, exit code 0. The model list request has `reseals_usage_export` = true.
    - `a_dry_run_writes_no_export_target`: exit code 3, and the fake gets no write.
    - `a_missing_export_role_is_a_failure`: `PermissionDenied` with `forbidden` from the export list gives exit code 2, `remaining: unknown` in the third block, and the text "the account needs the role usage_export_resealer at Root" on stderr. The model credentials and the agent credentials are still resealed.
    - `an_iam_without_the_service_is_too_old`: `Unimplemented` with no reason gives exit code 2 and the existing hint.
    - `an_export_row_with_no_backend_counts_as_failed`: exit code 3.
    - `another_recipient_key_gives_a_hint`: `usage-export-field-invalid` from the reseal gives the hint of the models.
    - `a_changed_and_a_removed_target_are_counted`: reasons 105 and 106 give `changed: 1` and `gone: 1`.
    - `the_marker_row_gives_exit_code_3`: the fake model list answers with the marker row, in a dry run and in a write run. The code that reads a model row did not change, so this is also the behaviour of an old command.
    - `no_output_has_a_secret_an_endpoint_or_a_token`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway --locked -E 'test(model_reseal) or binary(model_reseal_cli)'`. It does not compile.
- [ ] **Step 3: Implement** the store over `UsageExportServiceClient`. Change the texts in the module docs and the `--help` text that name two stores. `row_of` and the loop `run` must not change.
- [ ] **Step 4: Run** the same command. It passes.
- [ ] **Step 5: Commit** `feat(rs): reseal the usage export targets with the gateway command (SMA-1178)`

### Task 14: The runbooks

**Files:** Modify `docs/ops/RUNBOOK-model-credentials.md`, `docs/ops/RUNBOOK-gateway-usage.md`.

- [ ] **Step 1: Change section 5 (rotation)** of `RUNBOOK-model-credentials.md`:
  - "Before you start": the lowest IAM and gateway releases that know the export targets. Look for a policy of your own with the id `usage_export_resealer` before the upgrade (`operator_collision`).
  - Step 3: the **first** account gets two roles at Root, `model_credential_resealer` and `usage_export_resealer`, with two grants. The check of item 6 expects these two lines. The rule "never one account for both tokens" stays. The text must name the pair that it forbids: an IAM role and the agent role.
  - Step 4: the example output with three blocks. Each text that says "two blocks" or "the two databases" changes (`git grep -n 'two blocks' docs/ops/RUNBOOK-model-credentials.md`). New rows in the table of exit code 2: the missing role, and "IAM is too old" for the export calls.
  - Steps 4, 6 and 8: **a missing block "usage export targets" means stop, also with exit code 0.**
  - Step 5: an export row that fails; the line `cannot read the model credential usage-export-targets`, which means "deploy the gateway of the same release"; the repair for an archived organization (restore, then Delete or Put, then archive).
  - Step 7: remove the two grants.
- [ ] **Step 2: Add** the section "Roll back IAM over m0029" with the text and the two queries of spec 7.14, in the form of section 4.7. Add the five reasons to section 7.1.
- [ ] **Step 3: Add** "Set an export target" to `RUNBOOK-gateway-usage.md`: who has the right; the calls with `buf curl --schema contracts`, where the request with the secret comes from stdin and never from an argument; the address rules; what leaves the platform; nothing is sent until the gateway supports it; the lowest Langfuse version of Task 2 (v3.24.0); "use a project API key"; a restore starts the export again; to make a key useless, revoke it in Langfuse; known limits (an old form can turn a target on again; no Delete without the key file).
- [ ] **Step 4: Run** the query of Step 2 and the `buf curl` calls one time against a local IAM and Postgres. Run `cargo nextest run -p paigasus-observability --test drift --locked` and the gateway tests that read `RUNBOOK-gateway-usage.md` (`git grep -ln 'RUNBOOK-gateway-usage' rs/crates`). All pass.
- [ ] **Step 5: Commit** `docs(repo): describe the usage export targets and their rotation (SMA-1178)`

### Task 15: The gates of pull request 2

- [ ] **Step 1: Run** the gates of Task 7, Steps 1, 2 and 4. `git diff origin/main --stat -- contracts` is empty. `STARTER_POLICY_REVISION` and its hash did not change. If one of them must change, stop and report.
- [ ] **Step 2: Prove that the tests bite.** For each line, make the change, see the named test fail, and change it back by hand:
  - Remove the organization from `UsageExportAad::encode`: `organizations_are_separate`.
  - Ask `ResealModelCredentials` in the export list: `each_call_needs_its_own_right`.
  - Return `usage_export_left` = false always: `an_old_command_sees_the_marker_until_the_exports_are_done`.
  - Log the request in `put`: `the_secret_stays_inside`.
- [ ] **Step 3: Write the pull request text** in `SCRATCH`: what an administrator can do now; nothing is sent yet; IAM rolls out first, then the gateway; the new role in a rotation; the rollback loses all targets. Do Task 1 again.

---

## Spec coverage

| Spec | Task |
|---|---|
| 7.1 table | 8 |
| 7.2 blob | 4, 9 |
| 7.3 IAM contract | 3 |
| 7.4 gateway contract, stubs, pinned lists | 3, 6 |
| 7.5 rights | 5 |
| 7.6 operations, wiring | 10, 11, 12 |
| 7.7 validation, server test | 9, 2 |
| 7.8 refusals | 3, 9, 12 |
| 7.9 audit, 7.10 event | 5, 10, 11 |
| 7.11 reseal, marker, role | 11, 12, 13, 14 |
| 7.12 capability | 3, 6 |
| 7.13 archive | 8, 12, 14 |
| 7.14 rollback | 8, 14 |
| 9 delivery | 1, 7, 15 |

Left to step 13 of the parent design: `target_id` in the status table, the refusal of a marked request in the gateway, and the metric labels of the two calls.
