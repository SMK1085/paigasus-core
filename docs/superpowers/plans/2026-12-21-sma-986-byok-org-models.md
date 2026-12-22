# BYOK: models and vendor keys for each organization (project 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each organization, team and project stores its own models and vendor keys in IAM, and the gateway uses them at runtime without a restart.

**Architecture:** IAM gets a `ModelService` with three new tables. IAM seals each vendor key with HPKE to the gateway's public key, so only the gateway can open it. The gateway fetches the routes of an org with `GetModelRoutes`, caches them for each org, flushes the cache on `iam.policy.models.changed`, and selects the model, the key and the base URL for each call. The agent host reads `ListAvailableModels` every 30 s and no longer reads `[[models]]`.

**Tech Stack:** Rust (tonic, axum, SeaORM, Cedar, `aws-lc-sys` HPKE, `paigasus-net-guard`), Postgres, NATS, buf, Helm.

**Spec:** `docs/superpowers/specs/2026-12-21-sma-986-byok-org-models-design.md`. Read it before each task. "§" in this plan is a section of the spec. Do not reopen the decisions of § 3.1 (Q1-Q12) and § 3.2 (C1-C23).

## Global Constraints

- Pure BYOK. No platform key, no fallback to an operator key or an env var key (G3, A3).
- No vendor key and no sealed blob in a log line, a metric label, a trace, an audit entry, a domain event, a `Debug` output, an error message or an API response (A1). Clear keys live in `Zeroizing` types.
- HPKE suite: base mode, KEM `0x0020` DHKEM(X25519, HKDF-SHA256), KDF `0x0001` HKDF-SHA256, AEAD `0x0002` AES-256-GCM. Info: `"paigasus/model-credential/v1"`.
- Blob: `version (1 byte, = 1) ‖ key id (8 bytes) ‖ enc (32 bytes) ‖ ciphertext`. Key id = `SHA-256(recipient public key)[..8]`.
- Only the new crate `paigasus-model-seal` calls `aws-lc-sys` HPKE functions, and only there is `unsafe` code. No `hpke` crate (ADR-0029, C5).
- Limits: `max_model_credentials` 50 and `max_models` 200 for each owner scope, `max_model_grants` 1000 for each org. A secret is at most 8192 bytes.
- `max_output_tokens` is 1..=128000. `context_window_tokens` is `max_output_tokens + 2 ..= 2_000_000` (C17, the ranges of the agent host's `validate_models`).
- Prices are decimal strings in USD for each million tokens, or absent. "Absent" is not "0" (C12).
- `scripted` is a reserved model name.
- Cache: refresh 30 s, stale for at most 300 s, idle eviction 3600 s. The agent host polls every 30 s.
- Each new source file opens with the SPDX header (`// SPDX-License-Identifier: Apache-2.0`, `#` in YAML and shell). Rust is edition 2024, rust-version 1.95, workspace `warnings = deny`. Add code in the task that uses it, or use it from `#[cfg(test)]`.
- A new crate gets a literal line in `rs/Cargo.toml` `members`, a `moon.yml`, and a row in the `lockfile->all-lint` case of `ci/affected-graph/run.sh`. A `{ workspace = true }` in-tree dependency needs a hand-written `dependsOn` and a `fileGroups.upstreams` entry (`ci/CLAUDE.md`).
- A `.proto` edit needs `buf format -w` in `contracts/`, then `moon run contracts:generate`. Never run `buf generate` by hand.
- Cargo commands run with `--locked`. A `Cargo.lock` change must show only the intended packages.
- Commits: `feat(contracts): …`, `feat(rs): …`, `feat(charts): …`, `docs(repo): …`. Max 100 characters in the header. Each message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `--no-verify`. No `git stash`, no `git reset HEAD~1`, no `--amend` of a commit that another task made.
- Commands: first `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Do not install host software.
- Postgres and NATS tests need Docker. Without Docker they skip and report a pass. For a filtered run, set `PAIGASUS_REQUIRE_DOCKER=1`.

## Review Focus

1. **Two orgs use the same private base URL, and only org A has a private target for it.** Org B's call must be refused (A4). The client pool must not give org B the client that org A's private target opened. Task 18.
2. **Model names with a dot, a colon or a slash** (`gpt-4.1`, `llama3:8b`, `openai/gpt-4o`). Clients send such names today. IAM must accept them, and the gateway must find them. Task 3.
3. **A body with the `model` field in an unusual place** (last key, after a large `messages` array, with spaces around the colon, or with an escaped character in another string). The rewrite changes only the value of the top-level `model` field. Every other byte stays the same. Task 19.
4. **IAM is down when the agent host starts.** The host starts with an empty list. When IAM comes back, the next poll fills the list, and the lease store and the inbox sampler then take the inboxes of the agents again without a restart. Task 23.
5. **A secret is replaced while calls are in progress.** A call that started before the replace finishes with the old key. The next call after the flush uses the new key. The opened-key cache holds no entry for the old generation after the next refresh. Task 17.

## Decisions of this plan (§ 10 left them open, or the code forced them)

- **Crate:** `rs/crates/libs/paigasus-model-seal`. IAM uses its `seal` side, and the gateway uses its `open` side.
- **The resolved set (§ 5.1a) is one pure function in `paigasus-iam-core`** (`model_registry::resolve`). IAM's `ListAvailableModels` and the gateway call the same function, so the agent host sees exactly what the gateway lets its key call (C10). The gateway adds `paigasus-iam-core` as a normal dependency (the Moon edge exists).
- **The model route cache is a new, small type** in the gateway (`application/model_routes/cache.rs`). It copies the semantics of `PolicyCache` (generation counter, `invalidate_all`, refresh, stale, idle), not its code. `PolicyCache` is 2123 lines and holds tool-policy logic.
- **One NATS subscription flushes both caches.** `PolicyEvents::connect` takes a `FanOut` target that holds the tool-policy cache (when it exists) and the model route cache.
- **A model name** matches `^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$`, and is unique in its owner scope with exact case. A credential name follows the MCP label rule (`^[A-Za-z0-9_-]{1,64}$`, unique by its lower-case key). `vendor_model` is 1..=256 bytes with no whitespace and no control character.
- **Create a credential with its secret.** `PutModelCredential` takes an optional `secret`. It is required when the credential is new (the CHECK needs a blob), and refused when the credential exists. A change of `provider` or `base_url` goes through `ReplaceModelCredentialSecret`, which takes the new secret and, optionally, a new `provider` and `base_url` (§ 5.3).
- **IAM checks the syntax of a base URL only** (scheme `https` or `http`, host, no user info, no query, no fragment, at most 2048 bytes), as for MCP servers. IAM does not know the gateway's private targets. The gateway enforces C20 and the SSRF rules at connect time (§ 5.5 step 9).
- **`iam.models` is advertised only when `model_credentials.recipient_public_key_file` is set.** Without it, `ModelService` returns `capability-disabled`. An IAM without the key therefore behaves as before (§ 6 step 1).
- **`GetModelRoutes` returns only active models** of scopes that are not archived, each with the state of its credential. It omits the blob of a disabled credential. A disabled model then gives 404 `model-not-configured`, and a disabled credential gives 403 `model-credential-disabled`.
- **`ListAvailableModels` and the gateway's `GET /v1/models`** list only models whose credential is active.
- **The client pool key is `(base_url, provider, AddressClass)`,** where `AddressClass` is `Global` or `PrivateTarget(org)`. A key of `(base_url, provider)` alone breaks A4 (Review Focus 1).
- **Error numbers:** IAM 86-98, gateway 330-334, shared 937-938 (Task 1). IAM was 79-91 and shared was 936-937 before the merges of main (SMA-974 took 79-85, the timers took 936).
- **One more IAM reason, `model-field-invalid` (98, 91 before the merge of main).** The spec lists no reason for a bad token limit, a bad price, a bad `vendor_model` or an empty secret, and IAM has no generic invalid-argument reason. The error metadata `field` names the field.
- **Grant uniqueness:** `id uuid PRIMARY KEY` plus two partial unique indexes, because a primary key column cannot be NULL.
- **Archived teams and projects.** IAM has no delete for a team or a project, only archive (`application/teams.rs:219`, `projects.rs:252`). `ManageModels` and `ManageModelGrants` go into the Cedar forbid list for archived nodes, as `InvokeMcpTool` does. `GetModelRoutes` omits the models of an archived scope and the grants to an archived grantee. The `ON DELETE CASCADE` stays for a future delete and is tested with a raw SQL delete.

## File Structure

| File | Responsibility |
|---|---|
| `contracts/proto/paigasus/iam/v1/models.proto` (new) | `ModelService`, its messages, `ModelCredentialSecret`, `SealedSource` |
| `contracts/proto/paigasus/common/v1/{error,service_info}.proto` | 20 error reasons, `CAPABILITY_IAM_MODELS = 16` (14 at first; the merges of main took 14 for `agents.timers` and 15 for `iam.invitation.links`) |
| `rs/crates/libs/paigasus-iam-core/src/authz/{action,schema,roles}.rs` | 4 actions, role grants, revision 15 |
| `rs/crates/libs/paigasus-iam-core/src/domain_event.rs` | `EventType::ModelsChanged` |
| `rs/crates/libs/paigasus-iam-core/src/model_registry/{mod,validate,resolve,ports}.rs` (new) | Domain types, validation, the resolved set, the repository port |
| `rs/crates/libs/paigasus-model-seal/src/{lib,hpke,aad,blob,keys}.rs` (new) | The HPKE wrapper, the AAD, the blob format, the key ring |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0024_model_registry.rs` (new; m0023 before the merge of main took m0023 for SMA-974) | Three tables |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/{entities/model_*.rs,pg_model_registry.rs}` (new) | SeaORM adapter |
| `rs/crates/services/paigasus-iam/src/application/models/{mod,credentials,models,grants,routes,sealer}.rs` (new) | `ModelRegistryService` |
| `rs/crates/services/paigasus-iam/src/adapters/{grpc,http}/models.rs` (new) | Transports |
| `rs/crates/services/paigasus-gateway/src/domain/model_routes.rs` (new) | `ModelRouteSource` port, `OrgRoutes`, `CallerScope` mapping |
| `rs/crates/services/paigasus-gateway/src/adapters/model_source/iam.rs` (new) | IAM adapter for `GetModelRoutes` |
| `rs/crates/services/paigasus-gateway/src/application/model_routes/{mod,cache,secrets}.rs` (new) | Route cache, `SecretResolver`, `SealedResolver`, opened-key cache |
| `rs/crates/services/paigasus-gateway/src/adapters/upstream_pool.rs` (new) | `ModelClients`: one client for each `(base_url, provider, AddressClass)` |
| `rs/crates/services/paigasus-gateway/src/adapters/http/{pipeline,models_list,anthropic_passthrough}.rs` | The 9 steps, `/v1/models`, `count_tokens` |
| `rs/crates/services/paigasus-agent-host/src/adapters/helikon/{model_catalog,model_registry,gateway_model}.rs` | Live model list, 30 s poll |
| `charts/paigasus/…`, `docs/ops/RUNBOOK-model-credentials.md` (new) | Helm value, runbook |

---

## Phase 1: Contracts

### Task 1: `ModelService`, error reasons and the capability

**Files:**
- Create: `contracts/proto/paigasus/iam/v1/models.proto`
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (after `ERROR_REASON_INVITATIONS_UNAVAILABLE = 78`, l.322; after the gateway value 329; after `ERROR_REASON_MEMORY_LIMIT_REACHED = 935`), `contracts/proto/paigasus/common/v1/service_info.proto` (after `CAPABILITY_AGENTS_MEMORY = 13`)
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/paigasus/iam/v1/paigasus.iam.v1{,.tonic}.rs`, `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/iam/v1/__init__.py`, `ts/packages/paigasus-proto/src/generated/paigasus/iam/v1/models_pb.ts` (new), `…/common/v1/*`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`, the pin `144` at l.332 becomes `164`), `rs/crates/libs/paigasus-proto/src/capability.rs` (`ALL: [Capability; 14]`, the key test, `Capability::try_from(15).is_err()`), `ts/packages/paigasus-proto/src/iam.ts` (add `export * from './generated/paigasus/iam/v1/models_pb';`), the TS capability vocabulary (`ts/packages/paigasus-discovery/src/types.ts`) and its tests
- Test: the tests in those files, `ts/packages/paigasus-proto/src/capability.test.ts`, `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`

**Interfaces — Produces:**

`models.proto` copies the header of `iam.proto` l.1-7 (`package paigasus.iam.v1;`, imports `google/protobuf/timestamp.proto`). No file option.

```proto
service ModelService {
  rpc PutModelCredential(PutModelCredentialRequest) returns (PutModelCredentialResponse);
  rpc ReplaceModelCredentialSecret(ReplaceModelCredentialSecretRequest) returns (ReplaceModelCredentialSecretResponse);
  rpc DeleteModelCredential(DeleteModelCredentialRequest) returns (DeleteModelCredentialResponse);
  rpc ListModelCredentials(ListModelCredentialsRequest) returns (ListModelCredentialsResponse);
  rpc PutModel(PutModelRequest) returns (PutModelResponse);
  rpc DeleteModel(DeleteModelRequest) returns (DeleteModelResponse);
  rpc ListModels(ListModelsRequest) returns (ListModelsResponse);
  rpc PutModelGrant(PutModelGrantRequest) returns (PutModelGrantResponse);
  rpc DeleteModelGrant(DeleteModelGrantRequest) returns (DeleteModelGrantResponse);
  rpc ListModelGrants(ListModelGrantsRequest) returns (ListModelGrantsResponse);
  rpc ListAvailableModels(ListAvailableModelsRequest) returns (ListAvailableModelsResponse);
  rpc GetModelRoutes(GetModelRoutesRequest) returns (GetModelRoutesResponse);
}
enum ModelProvider { MODEL_PROVIDER_UNSPECIFIED = 0; MODEL_PROVIDER_ANTHROPIC = 1; MODEL_PROVIDER_OPENAI = 2; MODEL_PROVIDER_OPENAI_COMPATIBLE = 3; }
enum ModelState { MODEL_STATE_UNSPECIFIED = 0; MODEL_STATE_ACTIVE = 1; MODEL_STATE_DISABLED = 2; }
enum SecretSourceKind { SECRET_SOURCE_KIND_UNSPECIFIED = 0; SECRET_SOURCE_KIND_SEALED = 1; }
message ModelCredentialSecret { oneof source { string value = 1; } reserved 2, 3; }
message SealedSource { bytes blob = 1; }
message ModelCredential {           // metadata only, never a secret or a blob
  string id = 1; string scope_prn = 2; string name = 3; ModelProvider provider = 4;
  optional string base_url = 5; ModelState state = 6; SecretSourceKind source_kind = 7;
  string secret_hint = 8; int64 generation = 9;
  google.protobuf.Timestamp created_at = 10; google.protobuf.Timestamp updated_at = 11;
}
message ModelPrices { optional string input = 1; optional string output = 2; optional string cache_read = 3; optional string cache_write = 4; }
message Model {
  string id = 1; string scope_prn = 2; string name = 3; string credential_id = 4; string vendor_model = 5;
  ModelState state = 6; uint32 max_output_tokens = 7; uint32 context_window_tokens = 8; ModelPrices prices = 9;
  google.protobuf.Timestamp created_at = 10; google.protobuf.Timestamp updated_at = 11;
}
message ModelGrant { string model_id = 1; string grantee_prn = 2; google.protobuf.Timestamp created_at = 3; }
message PutModelCredentialRequest { string scope_prn = 1; string name = 2; ModelProvider provider = 3; optional string base_url = 4; ModelState state = 5; ModelCredentialSecret secret = 6; }
message PutModelCredentialResponse { ModelCredential credential = 1; bool created = 2; }
message ReplaceModelCredentialSecretRequest { string scope_prn = 1; string name = 2; ModelCredentialSecret secret = 3; optional ModelProvider provider = 4; optional string base_url = 5; bool clear_base_url = 6; }
message ReplaceModelCredentialSecretResponse { ModelCredential credential = 1; }
message DeleteModelCredentialRequest { string scope_prn = 1; string name = 2; }
message DeleteModelCredentialResponse { bool deleted = 1; }
message ListModelCredentialsRequest { string scope_prn = 1; }
message ListModelCredentialsResponse { repeated ModelCredential credentials = 1; }
message PutModelRequest { string scope_prn = 1; string name = 2; string credential_id = 3; string vendor_model = 4; ModelState state = 5; uint32 max_output_tokens = 6; uint32 context_window_tokens = 7; ModelPrices prices = 8; }
message PutModelResponse { Model model = 1; bool created = 2; }
message DeleteModelRequest { string scope_prn = 1; string name = 2; }
message DeleteModelResponse { bool deleted = 1; }
message ListModelsRequest { string scope_prn = 1; }
message ListModelsResponse { repeated Model models = 1; }
message PutModelGrantRequest { string model_id = 1; string grantee_prn = 2; }
message PutModelGrantResponse { ModelGrant grant = 1; bool created = 2; }
message DeleteModelGrantRequest { string model_id = 1; string grantee_prn = 2; }
message DeleteModelGrantResponse { bool deleted = 1; }
message ListModelGrantsRequest { oneof subject { string model_id = 1; string grantee_prn = 2; } }
message ListModelGrantsResponse { repeated ModelGrant grants = 1; }
message ListAvailableModelsRequest { string scope_prn = 1; }   // OIDC caller only; an API key uses its own scope
message AvailableModel { string name = 1; ModelProvider provider = 2; uint32 max_output_tokens = 3; uint32 context_window_tokens = 4; string owner_scope_prn = 5; }
message ListAvailableModelsResponse { repeated AvailableModel models = 1; }
message GetModelRoutesRequest { string org_prn = 1; }
message RouteCredential { string id = 1; string scope_prn = 2; ModelProvider provider = 3; optional string base_url = 4; ModelState state = 5; int64 generation = 6; oneof source { SealedSource sealed = 7; } }
message RouteModel { string id = 1; string scope_prn = 2; string name = 3; string vendor_model = 4; string credential_id = 5; ModelPrices prices = 6; google.protobuf.Timestamp created_at = 7; uint32 max_output_tokens = 8; uint32 context_window_tokens = 9; }
message ProjectParent { string project_id = 1; string team_id = 2; }
message GetModelRoutesResponse { repeated RouteCredential credentials = 1; repeated RouteModel models = 2; repeated ModelGrant grants = 3; repeated ProjectParent project_parents = 4; }
```

| Reason | No. | Emitter | Class / HTTP |
|---|---|---|---|
| `model-name-invalid` | 86 (79 before the merge of main took 79-85 for SMA-974) | IAM | InvalidArgument / 400 |
| `model-limit-exceeded` | 87 (80 before the merge of main took 79-85 for SMA-974) | IAM | FailedPrecondition / 409 |
| `model-credential-limit-exceeded` | 88 (81 before the merge of main took 79-85 for SMA-974) | IAM | FailedPrecondition / 409 |
| `model-duplicate-name` | 89 (82 before the merge of main took 79-85 for SMA-974) | IAM | AlreadyExists / 409 |
| `model-credential-in-use` | 90 (83 before the merge of main took 79-85 for SMA-974) | IAM | FailedPrecondition / 409 |
| `model-credential-not-found` | 91 (84 before the merge of main took 79-85 for SMA-974) | IAM | NotFound / 404 |
| `model-base-url-invalid` | 92 (85 before the merge of main took 79-85 for SMA-974) | IAM | InvalidArgument / 400 |
| `model-credential-source-unsupported` | 93 (86 before the merge of main took 79-85 for SMA-974) | IAM | InvalidArgument / 400 |
| `model-secret-too-large` | 94 (87 before the merge of main took 79-85 for SMA-974) | IAM | InvalidArgument / 400 |
| `model-grant-invalid` | 95 (88 before the merge of main took 79-85 for SMA-974) | IAM | InvalidArgument / 400 |
| `model-grant-limit-exceeded` | 96 (89 before the merge of main took 79-85 for SMA-974) | IAM | FailedPrecondition / 409 |
| `model-credential-scope-mismatch` | 97 (90 before the merge of main took 79-85 for SMA-974) | IAM | InvalidArgument / 400 |
| `model-field-invalid` | 98 (91 before the merge of main took 79-85 for SMA-974) | IAM (metadata `field`) | InvalidArgument / 400 |
| `model-scope-invalid` | 330 | gateway | 403 |
| `model-not-configured` | 331 | gateway | 404 |
| `model-protocol-mismatch` | 332 | gateway | 400 |
| `model-credential-disabled` | 333 | gateway | 403 |
| `model-credential-unavailable` | 334 | gateway | 503 |
| `model-registry-unavailable` | 937 (936 before the merge of main took 936 for `timer-not-active`) | shared (gateway, agent host) | 503 |
| `model-provider-unsupported` | 938 (937 before the merge of main) | shared (agent host) | 400 |

- [ ] **Step 1: Write the failing registry tests.** Add the 20 kebab strings to `EXPECTED_REASONS` in `paigasus-proto/src/error.rs`, and change the pin to the registry size (172 after the merges of main). In `capability.rs`, add `Capability::IamModels` to `ALL`, add `assert_eq!(Capability::IamModels.as_wire_key().unwrap(), "iam.models");`, and change the guard to the first unassigned value: `Capability::try_from(17).is_err()` (`IamModels` is 16). Add `'iam.models'` to the TS vocabulary tests.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-proto`. Expected: FAIL to compile (`IamModels` is missing).
- [ ] **Step 3: Write the protos.** Give each reason a comment in the style of l.288-290 (`// "model-limit-exceeded" — <text>. gRPC FAILED_PRECONDITION, HTTP 409.`). Run `cd contracts && buf format -w`, then `moon run contracts:generate`. If the run fails on a BSR rate limit, restore `error_details_pb.ts` with `git checkout -- <path>` and run again later.
- [ ] **Step 4: Add the TS re-export and the `CapabilityKey` member `'iam.models'`.**
- [ ] **Step 5: Run** `moon run contracts:lint contracts:fmt contracts:breaking`, `cd rs && cargo nextest run --locked -p paigasus-proto`, `moon run paigasus-proto-ts:test paigasus-discovery:test`, and `python3 ci/error-registry/check.py --self-test && python3 ci/error-registry/check.py --single-site`. Expected: PASS. `buf breaking` passes, because the change only adds.
- [ ] **Step 6: Commit** `feat(contracts): add the IAM model service, its error reasons and its capability`.

---

## Phase 2: IAM core

### Task 2: Actions, roles, Cedar schema and the event type

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (enum l.13+, `ALL` l.138-207, `as_wire` l.232+, `is_write` l.328+, `refused_for_agent_egress` l.403+, `REFUSED_FOR_AGENT_EGRESS` l.216-227), `authz/schema.rs` (action list l.18-37), `authz/roles.rs` (role consts l.136-292, `STARTER_POLICY_REVISION` l.98, `EXPECTED_STARTER_CONTENT_HASH` l.130, the archived-forbid source), `src/domain_event.rs` (l.14, `ALL` l.78, `as_wire` l.109, `parse` l.141)
- Test: the tests in those files; `rs/crates/services/paigasus-iam/tests/authz_bootstrap.rs`

**Interfaces — Produces:**
- `Action::{ManageModels, ReadModels, ManageModelGrants, ReadModelRoutes}`, wire strings equal to the names.
- `EventType::ModelsChanged`, wire `"iam.policy.models.changed"`.
- `STARTER_POLICY_REVISION = 15`.

| Role const | Adds |
|---|---|
| `ORG_ADMIN_ACTIONS` | `ManageModels`, `ReadModels`, `ManageModelGrants` |
| `TEAM_ADMIN_ACTIONS` | `ManageModels`, `ReadModels`, `ManageModelGrants` |
| `PROJECT_ADMIN_ACTIONS` | `ManageModels`, `ReadModels` |
| `TEAM_MEMBER_ACTIONS`, `PROJECT_MEMBER_ACTIONS` | `ReadModels` |
| `GATEWAY_USER_ACTIONS` | `ReadModels` (C10) |
| `TOOL_POLICY_READER_ACTIONS` (l.279, the gateway service role, Root) | `ReadModelRoutes` |

- [ ] **Step 1: Write the failing tests.**
  - `action.rs`: `the_model_actions_are_classified_and_round_trip`: `ManageModels` and `ManageModelGrants` are writes; `ReadModels` and `ReadModelRoutes` are reads; each `Action::parse(a.as_wire()) == Some(a)`. Extend `the_agent_egress_list_is_pinned` with `ManageModels` and `ManageModelGrants`. Add the 4 variants to the exhaustive match of `all_covers_every_variant`.
  - `schema.rs`: `the_model_actions_validate_against_the_embedded_schema`.
  - `roles.rs`: `project_admin_holds_manage_models_and_not_manage_model_grants`; `gateway_user_holds_invoke_model_and_read_models`; extend the pin at l.1686 to `tool_policy_reader_holds_read_mcp_servers_and_read_model_routes`; `forbid_archived_writes_covers_manage_models_and_manage_model_grants` (in the style of `forbid_archived_writes_covers_invoke_mcp_tool`).
  - `domain_event.rs`: `EventType::ALL.len() == 28`; `ModelsChanged` in the 4-segment list of `the_tool_policy_events_have_four_segments_under_iam_policy`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-iam-core`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Doc comment on each variant in the style `/// <what>. A non-restore write. Held by org_admin, team_admin, project_admin (BYOK).`. Add a doc line `` /// `15`: BYOK added ManageModels, ReadModels, ManageModelGrants and ReadModelRoutes. `` above the constant.
- [ ] **Step 4: Run** the tests again. `starter_policy_content_is_pinned_to_the_declared_revision` fails and prints the new hash. Paste it into `EXPECTED_STARTER_CONTENT_HASH`. Run `cargo nextest run --locked -p paigasus-iam-core` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test authz_bootstrap`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the model actions, role grants and the models-changed event`.

### Task 3: Domain types, validation and the resolved set

**Files:**
- Create: `rs/crates/libs/paigasus-iam-core/src/model_registry/{mod.rs,validate.rs,resolve.rs}`
- Modify: `rs/crates/libs/paigasus-iam-core/src/lib.rs` (`pub mod model_registry;`)
- Test: unit tests in `validate.rs` and `resolve.rs`

**Interfaces — Produces:**

```rust
pub enum OwnerScope { Org, Team(Uuid), Project(Uuid) }            // within one org
pub enum ModelProvider { Anthropic, OpenAi, OpenAiCompatible }     // as_str: "anthropic" | "openai" | "openai_compatible"
pub enum RecordState { Active, Disabled }
pub enum SourceKind { Sealed }                                     // as_str "sealed"
pub enum Grantee { Team(Uuid), Project(Uuid) }
pub enum CallerScope { Org, Team(Uuid), Project(Uuid) }
pub struct Prices { pub input: Option<Decimal>, pub output: Option<Decimal>, pub cache_read: Option<Decimal>, pub cache_write: Option<Decimal> }
pub struct Decimal(String);                                        // canonical decimal text
pub struct RouteModel { pub id: Uuid, pub owner: OwnerScope, pub name: String, pub vendor_model: String,
                        pub credential_id: Uuid, pub max_output_tokens: u32, pub context_window_tokens: u32, pub prices: Prices,
                        pub created_at: DateTime<Utc> }
pub struct RouteCredential { pub id: Uuid, pub owner: OwnerScope, pub provider: ModelProvider,
                             pub base_url: Option<String>, pub state: RecordState, pub generation: i64 }
pub struct RouteGrant { pub model_id: Uuid, pub grantee: Grantee }
pub struct RouteSet { pub org: Uuid, pub credentials: Vec<RouteCredential>, pub models: Vec<RouteModel>,
                      pub grants: Vec<RouteGrant>, pub project_teams: HashMap<Uuid, Uuid> }
pub struct Resolved<'a> { pub model: &'a RouteModel, pub credential: &'a RouteCredential }

pub fn validate_model_name(s: &str) -> Result<(), NameError>;          // ^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$, != "scripted"
pub fn validate_credential_name(s: &str) -> Result<String, NameError>; // MCP label rule; returns the lower-case key
pub fn validate_vendor_model(s: &str) -> Result<(), NameError>;        // 1..=256 bytes, no whitespace or control
pub fn validate_token_limits(max_output: u32, context_window: u32) -> Result<(), LimitError>;
pub fn parse_price(s: &str) -> Result<Decimal, PriceError>;            // ^(0|[1-9][0-9]{0,8})(\.[0-9]{1,6})?$
pub fn resolve(set: &RouteSet, caller: CallerScope) -> BTreeMap<&str, Resolved<'_>>;
```

`resolve` implements § 5.1a. Insert the lowest priority first, so the higher level overwrites a clash (C23). Org caller: org models. Team `t`: org models granted to `Team(t)`, then `t`'s own models. Project `p` with `team = set.project_teams.get(&p)`: org models granted to `Project(p)`, then team models (of `team`) granted to `Project(p)`, then `p`'s own models. A grant to a team does not reach its projects (C22). A model whose credential is missing from `set.credentials` is left out.

- [ ] **Step 1: Write the failing tests** in `resolve.rs`, one for each row and rule, with a fixture org `O`, team `T` with project `P`, team `T2` with project `P2`:
  - `an_org_caller_gets_only_org_models`: org models `a`, `b`; team model `c` → keys `["a","b"]`.
  - `a_team_caller_gets_its_own_models_and_org_models_granted_to_it`: org `a` granted to `T`, org `b` not granted, team `c` → `["a","c"]`.
  - `a_project_caller_gets_own_then_team_then_org_grants`: org `a` granted to `P`, team `c` granted to `P`, project `d` → `["a","c","d"]`.
  - `a_grant_to_a_team_does_not_reach_its_projects`: org `a` granted to `T`; caller `Project(P)` → empty (C22).
  - `a_team_model_granted_to_a_project_of_another_team_is_ignored`: team `c` of `T2` granted to `P` → not in `P`'s set.
  - `the_own_level_wins_a_name_clash`: org `gpt-4o` granted to `T`, team `gpt-4o` → the result's `model.owner == OwnerScope::Team(T)` (C23). The same for a project over a team grant.
  - `a_granted_org_model_resolves_to_the_org_credential`: caller `Project(P)`, org `a` granted → `credential.owner == OwnerScope::Org`.
  In `validate.rs`: `gpt-4.1`, `llama3:8b`, `openai/gpt-4o`, `claude-sonnet-4-5@20250929` are valid; `""`, `-x`, `a b`, `scripted`, a 129-byte name are invalid. Token limits: `(1, 3)` ok, `(0, 3)`, `(128_001, 200_000)`, `(100, 101)`, `(100, 2_000_001)` invalid. Prices: `"3"`, `"0.075"`, `"15.000000"` ok; `"-1"`, `"1e3"`, `"1.1234567"`, `" 3"` invalid. Note that `"0"` parses to a price of zero and is not the same as `None`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-iam-core model_registry`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the types and functions. No new dependency: `Decimal` holds the checked text.
- [ ] **Step 4: Run** the tests. Expected: PASS. Run `cargo clippy --locked -p paigasus-iam-core --all-targets -- -D warnings`. Expected: no warning.
- [ ] **Step 5: Commit** `feat(rs): add the model registry domain types and the resolved set`.

---

## Phase 3: The seal crate

### Task 4: The crate and the HPKE wrapper with the RFC 9180 vector

**Files:**
- Create: `rs/crates/libs/paigasus-model-seal/{Cargo.toml,moon.yml,src/lib.rs,src/hpke.rs}`, `rs/crates/libs/paigasus-model-seal/tests/fixtures/hpke-x25519-sha256-aes256gcm.json`
- Modify: `rs/Cargo.toml` (`members` line `"crates/libs/paigasus-model-seal"`, in sorted order; `[workspace.dependencies]` lines `paigasus-model-seal = { path = "crates/libs/paigasus-model-seal", version = "0.0.0" }` and `aws-lc-sys = { version = "0.48.0", default-features = false }`), `ci/affected-graph/run.sh` (`lockfile->all-lint` case: add `paigasus-model-seal-rs:lint`), `rs/Cargo.lock`
- Test: `rs/crates/libs/paigasus-model-seal/tests/rfc9180.rs`

**Interfaces — Produces** (`hpke.rs`, `pub(crate)`):

```rust
pub(crate) const ENC_LEN: usize = 32;
pub(crate) fn seal_base(recipient_pk: &[u8; 32], info: &[u8], aad: &[u8], pt: &[u8]) -> Result<([u8; 32], Vec<u8>), HpkeError>;
pub(crate) fn open_base(recipient_sk: &[u8; 32], enc: &[u8; 32], info: &[u8], aad: &[u8], ct: &[u8]) -> Result<Zeroizing<Vec<u8>>, HpkeError>;
pub(crate) fn public_key_of(sk: &[u8; 32]) -> Result<[u8; 32], HpkeError>;
#[cfg(test)] pub(crate) fn seal_base_with_seed(recipient_pk: &[u8; 32], info: &[u8], aad: &[u8], pt: &[u8], sk_e: &[u8; 32]) -> Result<([u8; 32], Vec<u8>), HpkeError>;
pub(crate) enum HpkeError { Setup, Seal, Open }   // no data
```

Use `aws_lc_sys::{EVP_HPKE_CTX_new, EVP_HPKE_CTX_setup_sender, EVP_HPKE_CTX_setup_sender_with_seed_for_testing, EVP_HPKE_CTX_setup_recipient, EVP_HPKE_CTX_seal, EVP_HPKE_CTX_open, EVP_HPKE_CTX_max_overhead, EVP_HPKE_CTX_free, EVP_HPKE_KEY_new, EVP_HPKE_KEY_init, EVP_HPKE_KEY_public_key, EVP_HPKE_KEY_free, EVP_hpke_x25519_hkdf_sha256, EVP_hpke_hkdf_sha256, EVP_hpke_aes_256_gcm}` (signatures: `aws-lc-sys-0.48.0/aws-lc/include/openssl/hpke.h` l.175-285). Free each `CTX` and `KEY` in a `Drop` guard, also on the error path. Each `unsafe` block has a `// SAFETY:` comment. Put `#![deny(unsafe_op_in_unsafe_fn)]` in `lib.rs`.

**The test vector.** RFC 9180 Appendix A has no vector for AES-256-GCM with X25519. Use the official CFRG set that RFC 9180 cites: `https://raw.githubusercontent.com/cfrg/draft-irtf-cfrg-hpke/5f503c564da00b0687b3de75f1dfbdfc4079ad31/test-vectors.json` (sha256 `61fc662f01996cd06d713dacf5e133167bd309a1f329442d53f1e21a47b3ede6`). Commit only the one entry with `mode == 0, kem_id == 32, kdf_id == 1, aead_id == 2`, and only its first encryption. Name the source URL and the sha256 in a `README` line next to the fixture. The values:

```text
info  4f6465206f6e2061204772656369616e2055726e
skRm  497b4502664cfea5d5af0b39934dac72242a74f8480451e1aee7d6a53320333d
pkRm  430f4b9859665145a6b1ba274024487bd66f03a2dd577d7753c68d7d7d00c00c
skEm  179d4b53b6365c45b600c4163b61d95cbc2f4d9e36f1695558dce265ab8bab11
enc   6c93e09869df3402d7bf231bf540fadd35cd56be14f97178f0954db94b7fc256
aad   436f756e742d30
pt    4265617574792069732074727574682c20747275746820626561757479
ct    e5d84cd531cfb583096e7cfa9641bd3079cf3a91cda813c52deb5f512be9931980a41de125a925cdad859d5b7a
```

The `seed` of `…_with_seed_for_testing` is the sender's ephemeral private key `skEm` for X25519 (`hpke.h` l.262-267).

- [ ] **Step 1: Write the failing tests** (unit tests in `hpke.rs`, because the seeded function is `#[cfg(test)]`):
  - `the_cfrg_vector_seals_to_the_expected_enc_and_ct`: `seal_base_with_seed(pkRm, info, aad, pt, skEm)` returns `(enc, ct)` equal to the vector.
  - `the_cfrg_vector_opens_to_the_plaintext`: `open_base(skRm, enc, info, aad, ct) == pt`.
  - `public_key_of_sk_rm_is_pk_rm`.
  - `a_flipped_ciphertext_bit_does_not_open`: `Err(HpkeError::Open)`.
  - `seal_then_open_round_trips_with_a_random_ephemeral_key`, and two seals of the same input give different `enc`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-model-seal`. Expected: FAIL to compile (the crate has no functions).
- [ ] **Step 3: Implement** `hpke.rs`. `moon.yml`: id `paigasus-model-seal-rs`, `layer: 'library'`, `language: 'rust'`, `fileGroups.upstreams: []`. `Cargo.toml`: `publish = false`, workspace package fields, `[lints] workspace = true`, deps `aws-lc-sys`, `aws-lc-rs` (SHA-256 for the key id), `zeroize`, `thiserror`, `uuid`.
- [ ] **Step 4: Run** the tests. Expected: PASS. Run `cd rs && cargo tree --locked -i aws-lc-sys -e features` and `git diff --stat rs/Cargo.lock`. Expected: the lock adds only the `paigasus-model-seal` package entry and its edges. No new `aws-lc-sys` version or feature.
- [ ] **Step 5: Run** `moon run repo:affected-smoke repo:deny repo:machete` (system `/bin/bash` 3.2 for affected-smoke, see root `CLAUDE.md`). Expected: PASS.
- [ ] **Step 6: Commit** `feat(rs): add the paigasus-model-seal crate with an HPKE wrapper over aws-lc-sys`.

### Task 5: AAD, blob format, key ids and the key ring

**Files:**
- Create: `rs/crates/libs/paigasus-model-seal/src/{aad.rs,blob.rs,keys.rs}`
- Modify: `rs/crates/libs/paigasus-model-seal/src/lib.rs`
- Test: unit tests in each file; `rs/crates/libs/paigasus-model-seal/tests/seal_open.rs`

**Interfaces — Produces:**

```rust
pub const INFO: &[u8] = b"paigasus/model-credential/v1";
pub const BLOB_VERSION: u8 = 1;
pub struct KeyId([u8; 8]);                 // to_hex(), Display, Debug "KeyId(<hex>)"
pub struct RecipientPublicKey { bytes: [u8; 32], id: KeyId }
impl RecipientPublicKey { pub fn from_bytes(b: [u8; 32]) -> Self; pub fn read_file(p: &Path) -> Result<Self, KeyFileError>; pub fn id(&self) -> KeyId; }
pub struct KeyRing { keys: Vec<(KeyId, Zeroizing<[u8; 32]>)> }   // Debug shows ids only
impl KeyRing { pub fn new(keys: Vec<Zeroizing<[u8; 32]>>) -> Result<Self, KeyRingError>; pub fn load(paths: &[PathBuf]) -> Result<Self, KeyFileError>; pub fn ids(&self) -> Vec<KeyId>; }
pub enum ScopeRef { Org, Team(Uuid), Project(Uuid) }
pub struct CredentialAad<'a> { pub org: Uuid, pub scope: ScopeRef, pub credential_id: Uuid, pub generation: i64, pub provider: &'a str, pub base_url: Option<&'a str> }
impl CredentialAad<'_> { pub fn encode(&self) -> Vec<u8>; }
pub fn seal(pk: &RecipientPublicKey, aad: &CredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealError>;
pub fn open(ring: &KeyRing, aad: &CredentialAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError>;
pub fn blob_key_id(blob: &[u8]) -> Option<KeyId>;
pub enum OpenError { UnknownKeyId, AadMismatch, Format }   // as_reason(): "unknown_key_id" | "aad_mismatch" | "format"
pub enum KeyRingError { Empty, DuplicateKey }
pub enum KeyFileError { Io { path: PathBuf }, Length { path: PathBuf, len: usize } }   // never the bytes
```

- `KeyId` = `SHA-256(public key)[..8]`. The ring computes the public key of each private key with `public_key_of`.
- `encode()`: for each field in the order org, scope, credential id, generation, provider, base URL: a `u32` big-endian length, then the bytes. The org and the ids are the 16 UUID bytes. The scope is one tag byte (`0` org, `1` team, `2` project) followed by the 16 id bytes for a team or a project. The generation is 8 bytes big-endian. A null base URL is an empty field.
- A key file holds exactly 32 raw bytes. Read one byte more to detect a longer file, as `paigasus-egress-proxy/src/keys.rs:26` does.
- `open` maps a blob shorter than `1 + 8 + 32 + 16`, or a version other than `1`, to `Format`; a key id that is not in the ring to `UnknownKeyId`; an AEAD failure to `AadMismatch`.
- The plaintext is the secret as UTF-8. A non-UTF-8 plaintext gives `Format`.

- [ ] **Step 1: Write the failing tests** in `tests/seal_open.rs`:
  - `seal_then_open_returns_the_secret`.
  - `each_changed_aad_field_fails_with_aad_mismatch`: one case each for org, scope (org → team), team id, credential id, generation (+1), provider, base URL (`None` → `Some("https://x")`) and base URL text.
  - `a_blob_from_a_ring_without_the_key_fails_with_unknown_key_id`.
  - `the_key_id_selects_the_key_from_a_ring_of_two`: ring `[k1, k2]`; a blob sealed to `pk2` opens; a blob sealed to `pk1` opens.
  - `a_short_blob_fails_with_format` (lengths 0, 1, 9, 41, 56), `a_wrong_version_fails_with_format`.
  - `the_blob_layout_is_version_key_id_enc_ciphertext`: `blob[0] == 1`, `blob[1..9] == pk.id()` bytes, `blob.len() == 1 + 8 + 32 + secret.len() + 16`.
  - `the_aad_encoding_is_pinned`: a fixed input gives a fixed hex string (write the value once from the rule above and check it by hand).
  - `debug_of_a_key_ring_shows_ids_only`: the `Debug` text does not contain the hex of any key byte array.
  - `a_31_and_a_33_byte_key_file_are_refused`: `KeyFileError::Length { len: 31 }` and `{ len: 33 }`; the error text contains the path and not the bytes.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-model-seal`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the three files.
- [ ] **Step 4: Run** the tests and `cargo clippy --locked -p paigasus-model-seal --all-targets -- -D warnings`. Expected: PASS, no warning.
- [ ] **Step 5: Commit** `feat(rs): add the model credential AAD, blob format and key ring`.

---

## Phase 4: IAM

### Task 6: The migration

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0024_model_registry.rs` (m0023 before the merge of main), `…/entities/{model_credential,model,model_grant}.rs`
- Modify: `…/migration/mod.rs` (one `mod` line after l.26, one `Box::new(m0024_model_registry::Migration)` after l.55), `…/entities/mod.rs`
- Test: `rs/crates/services/paigasus-iam/tests/model_registry_pg.rs` (new)

Follow `m0020_mcp_server.rs`: `SET LOCAL lock_timeout = '5s';` in `up` and `down`, raw DDL, a doc comment on the rollback hazard. Tables as § 5.1, with these exact rules:

```sql
model_credential: id uuid PK; org_id uuid NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE;
  team_id uuid NULL REFERENCES "team"(id) ON DELETE CASCADE; project_id uuid NULL REFERENCES "project"(id) ON DELETE CASCADE;
  name text NOT NULL; name_key text NOT NULL; provider text NOT NULL; base_url text NULL; state text NOT NULL;
  source_kind text NOT NULL; sealed_secret bytea NULL; source_ref jsonb NULL; secret_hint text NULL;
  generation bigint NOT NULL DEFAULT 1; created_at, updated_at timestamptz NOT NULL; created_by, updated_by text NOT NULL
  CHECK (num_nonnulls(team_id, project_id) <= 1)
  CHECK (name ~ '^[A-Za-z0-9_-]{1,64}$') CHECK (name_key = lower(name COLLATE "C"))
  CHECK (provider IN ('anthropic','openai','openai_compatible')) CHECK (state IN ('active','disabled'))
  CHECK (source_kind IN ('sealed')) CHECK (source_kind <> 'sealed' OR sealed_secret IS NOT NULL)
  CHECK (provider <> 'openai_compatible' OR base_url IS NOT NULL) CHECK (base_url IS NULL OR octet_length(base_url) <= 2048)
  CHECK (generation >= 1) CHECK (secret_hint IS NULL OR char_length(secret_hint) <= 4)
model: as § 5.1, plus name text CHECK (name ~ '^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$' AND name <> 'scripted');
  vendor_model CHECK (octet_length(vendor_model) BETWEEN 1 AND 256);
  CHECK (max_output_tokens BETWEEN 1 AND 128000) CHECK (context_window_tokens BETWEEN max_output_tokens + 2 AND 2000000)
  CHECK (price_* IS NULL OR price_* >= 0) for each of the four numeric(18,6) columns
  credential_id uuid NOT NULL REFERENCES model_credential(id) ON DELETE RESTRICT
model_grant: id uuid PK; org_id …CASCADE; model_id uuid NOT NULL REFERENCES model(id) ON DELETE CASCADE;
  team_id, project_id …CASCADE; CHECK (num_nonnulls(team_id, project_id) = 1); created_at, created_by
Indexes: unique (org_id, name_key) WHERE team_id IS NULL AND project_id IS NULL; unique (team_id, name_key) WHERE team_id IS NOT NULL;
  unique (project_id, name_key) WHERE project_id IS NOT NULL — the same three on model (name, exact case);
  unique (model_id, team_id) WHERE team_id IS NOT NULL; unique (model_id, project_id) WHERE project_id IS NOT NULL;
  index (org_id) on all three tables.
```

C21 (same owner scope) is checked in the service (Task 9), not by a foreign key: a composite foreign key with NULL columns does not enforce.

- [ ] **Step 1: Write the failing tests** in `tests/model_registry_pg.rs` (pattern: `let Some((_node, db)) = support::start_migrated_postgres().await else { return };`):
  - `the_migration_creates_and_drops_the_three_tables` (with `Migrator::down(&db, Some(support::steps_down_to("m0022_invitation")))`).
  - `a_credential_with_a_team_and_a_project_is_refused_by_the_check`.
  - `a_sealed_credential_without_a_blob_is_refused`, `an_openai_compatible_credential_without_a_base_url_is_refused`.
  - `a_model_named_scripted_is_refused`, `a_context_window_below_max_output_plus_two_is_refused`.
  - `two_org_models_with_the_same_name_are_refused_and_a_team_model_with_that_name_is_accepted`.
  - `a_grant_with_neither_or_both_grantees_is_refused`, `a_duplicate_grant_is_refused`.
  - `deleting_a_credential_that_a_model_uses_fails_with_restrict` (SQLSTATE `23503`).
  - `a_raw_delete_of_a_team_removes_its_models_credentials_and_the_grants_it_received`.
- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test model_registry_pg`. Expected: FAIL (no tables).
- [ ] **Step 3: Implement** the migration and the three SeaORM entities.
- [ ] **Step 4: Run** the tests again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the model registry tables to IAM`.

### Task 7: The repository port and the Postgres adapter

**Files:**
- Create: `rs/crates/libs/paigasus-iam-core/src/model_registry/ports.rs`, `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_model_registry.rs`
- Modify: `…/persistence/mod.rs` (re-export, as l.49), `rs/crates/services/paigasus-iam/src/application/fakes.rs` (an `InMemoryModelRegistry`)
- Test: `rs/crates/services/paigasus-iam/tests/model_registry_pg.rs`

**Interfaces — Produces** (`ports.rs`; every method returns `Result<_, RepositoryError>`; `tx: &dyn Transaction`):

```rust
pub struct CredentialRow { pub id: Uuid, pub org: Uuid, pub owner: OwnerScope, pub name: String, pub provider: ModelProvider,
  pub base_url: Option<String>, pub state: RecordState, pub source_kind: SourceKind, pub sealed: Option<Vec<u8>>,
  pub secret_hint: Option<String>, pub generation: i64, pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc>,
  pub created_by: String, pub updated_by: String }      // Debug redacts `sealed` as "<sealed N bytes>"
pub struct ModelRow { pub id: Uuid, pub org: Uuid, pub owner: OwnerScope, pub name: String, pub credential_id: Uuid,
  pub vendor_model: String, pub state: RecordState, pub max_output_tokens: u32, pub context_window_tokens: u32,
  pub prices: Prices, pub created_at, pub updated_at, pub created_by, pub updated_by }
pub struct GrantRow { pub id: Uuid, pub org: Uuid, pub model_id: Uuid, pub grantee: Grantee, pub created_at, pub created_by }
#[async_trait] pub trait ModelRegistryRepository: Send + Sync {
  async fn lock_org(&self, tx, org: Uuid);   // pg_advisory_xact_lock(hashtextextended('model_registry:' || $1::text, 0))
  async fn credentials_in(&self, tx, org: Uuid, owner: OwnerScope) -> Vec<CredentialRow>;
  async fn credentials(&self, org: Uuid, owner: OwnerScope) -> Vec<CredentialRow>;
  async fn credential_by_id_in(&self, tx, org: Uuid, id: Uuid) -> Option<CredentialRow>;
  async fn upsert_credential_in(&self, tx, row: &CredentialRow);
  async fn delete_credential_in(&self, tx, id: Uuid) -> bool;
  async fn models_in(&self, tx, org: Uuid, owner: OwnerScope) -> Vec<ModelRow>;
  async fn models(&self, org: Uuid, owner: OwnerScope) -> Vec<ModelRow>;
  async fn models_using_credential_in(&self, tx, credential_id: Uuid) -> Vec<String>;   // names
  async fn model_by_id(&self, id: Uuid) -> Option<ModelRow>;
  async fn upsert_model_in(&self, tx, row: &ModelRow);
  async fn delete_model_in(&self, tx, id: Uuid) -> bool;
  async fn grants_of_model(&self, model_id: Uuid) -> Vec<GrantRow>;
  async fn grants_to(&self, grantee: Grantee) -> Vec<GrantRow>;
  async fn grant_count_in(&self, tx, org: Uuid) -> usize;
  async fn insert_grant_in(&self, tx, row: &GrantRow) -> bool;              // false when it exists
  async fn delete_grant_in(&self, tx, model_id: Uuid, grantee: Grantee) -> bool;
  async fn route_set(&self, org: Uuid) -> (RouteSet, HashMap<Uuid, Vec<u8>>);  // active models of non-archived scopes; blobs of active credentials
}
```

- [ ] **Step 1: Write the failing tests** in `tests/model_registry_pg.rs`: `upsert_then_list_round_trips_a_credential_and_a_model_with_prices` (a price `"0.075"` returns `"0.075"`, an absent price returns `None`); `two_concurrent_inserts_serialise_on_the_org_lock` (copy `mcp_servers_pg.rs:150`); `route_set_omits_disabled_models_archived_scopes_and_blobs_of_disabled_credentials`; `route_set_lists_the_parent_team_of_each_project_that_owns_a_model_or_receives_a_grant`; `debug_of_a_credential_row_does_not_show_the_blob`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test model_registry_pg`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the port, the SeaORM adapter (`recover_txn(tx)?`, `.map_err(map_err)`, `lock_exclusive()` after the lock, as `pg_mcp_servers.rs`) and the in-memory fake.
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the model registry repository to IAM`.

### Task 8: Credentials: config, seal on receipt, audit and event

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/models/{mod.rs,credentials.rs,sealer.rs,events.rs}`
- Modify: `rs/crates/services/paigasus-iam/src/config.rs` (new `ModelCredentialsConfig`, `ModelsConfig`; defaults; `IamConfig::validate`), `src/application/error.rs` (13 `TenancyError` variants, the `code()` arms, the class map at l.359-369, the test table at l.~626), `src/application/mod.rs`, `iam.toml.example`
- Test: unit tests in `credentials.rs` (in-memory fakes)

**Interfaces — Produces:**

```rust
// config.rs
pub struct ModelCredentialsConfig { pub recipient_public_key_file: Option<PathBuf>, pub allowed_source_kinds: Vec<String> }   // default None, ["sealed"]
pub struct ModelsConfig { pub max_model_credentials: usize, pub max_models: usize, pub max_model_grants: usize }            // 50, 200, 1000
// env: IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE, IAM_MODELS__MAX_MODELS, …
// validate: the path is absolute; allowed_source_kinds is not empty and each entry is "sealed"; 1..=1000, 1..=5000, 1..=100000.

// sealer.rs
#[async_trait] pub trait CredentialSealer: Send + Sync { async fn seal(&self, aad: &CredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError>; }
pub struct FileSealer { path: PathBuf }   // reads RecipientPublicKey::read_file(&self.path) on EACH seal
pub enum SealerError { KeyFile, Seal }    // the log names the path and the KeyFileError kind only

// mod.rs
pub struct ModelRegistryService<I: IdGenerator, C: Clock> { /* uow, repo, authorize, audit, outbox, ids, clock, sealer, limits, allowed_kinds, scopes */ }
pub struct ModelRegistryDeps<I, C> { … }
impl ModelRegistryService<I, C> {
  pub async fn put_credential(&self, actor: &Prn, scope: &Prn, name: &str, provider: ModelProvider, base_url: Option<&str>, state: RecordState, secret: Option<SecretInput>) -> Result<PutOutcome<CredentialRow>, TenancyError>;
  pub async fn replace_credential_secret(&self, actor: &Prn, scope: &Prn, name: &str, secret: SecretInput, provider: Option<ModelProvider>, base_url: BaseUrlChange) -> Result<CredentialRow, TenancyError>;
  pub async fn delete_credential(&self, actor: &Prn, scope: &Prn, name: &str) -> Result<bool, TenancyError>;
  pub async fn list_credentials(&self, actor: &Prn, scope: &Prn) -> Result<Vec<CredentialRow>, TenancyError>;
}
pub enum SecretInput { Value(Zeroizing<String>), Kind(String) }   // Kind: a source kind that the request named but this IAM has no field for
pub enum BaseUrlChange { Keep, Set(String), Clear }
```

Rules:
- `scope` is an org, team or project PRN. `ModelRegistryService::owner_of(scope) -> (org, OwnerScope)` checks that the node exists (`NotFound` else). Authorize `ManageModels` (writes) or `ReadModels` (list) on `scope` with `self.authorize.check(actor, action, scope)` before the transaction.
- `secret_hint` = the last 4 characters of the secret (fewer when the secret is shorter than 8 characters: then no hint).
- A secret longer than 8192 bytes gives `ModelSecretTooLarge`. An empty secret, or a secret with a control character, gives `ModelFieldInvalid { field: "secret" }`.
- A missing or bad key file gives `TenancyError::Internal`. The log names the path and the `KeyFileError` kind.
- A kind not in `allowed_source_kinds` gives `ModelCredentialSourceUnsupported`.
- Order of a write: authorize → validate → `corr` → `uow.begin()` → `repo.lock_org` → read → `now` → duplicate and limit checks → seal (when a secret is given) → upsert → `record_model_write` → commit. The clear secret is dropped at the end of the handler.
- `record_model_write(tx, actor, scope, org, action: &str, detail, corr, now)` writes one `AuditEntry` and enqueues `events::models_changed(ids, corr, actor, org_prn, org, now)` (payload `{"org_id": …}` only), as `record_mcp_write` (`tool_policies/mcp_servers.rs:199-224`). The audit `detail` holds `name`, `provider`, `state`, `base_url` reduced by `audit_url` (`mcp_servers.rs:115`), and `generation`. Never the secret, the hint or the blob.
- An existing credential: a `provider` or `base_url` that differs gives `ModelBaseUrlInvalid` with the reason "change provider or base_url with ReplaceModelCredentialSecret". A given `secret` gives the same error with the reason "replace a secret with ReplaceModelCredentialSecret".
- `replace_credential_secret`: `generation + 1`, then seal with the AAD of the new generation, provider and base URL.
- `delete_credential`: `models_using_credential_in` not empty → `ModelCredentialInUse { models: Vec<String> }` (the names go into the error metadata, not into the message).
- Base URL: the IAM MCP rule `validate_url` (`mcp_servers.rs:80`), with `ModelBaseUrlInvalid { reason }`. Required for `openai_compatible`.

- [ ] **Step 1: Write the failing tests** (in-memory, `tool_policies::tests` style harness):
  - `a_new_credential_needs_a_secret`; `the_stored_blob_opens_with_the_gateway_key_and_the_row_aad` (a test key pair; `paigasus_model_seal::open` with the row's AAD returns the secret).
  - `the_public_key_file_is_read_again_for_each_seal`: seal, overwrite the file with a second key, seal again → the two blobs have different key ids.
  - `a_missing_key_file_fails_the_write_and_logs_the_path_but_no_secret` (`capture_logs`).
  - `replace_raises_the_generation_and_reseals`; `a_base_url_change_without_a_new_secret_is_refused`.
  - `a_secret_of_8193_bytes_is_refused_with_model_secret_too_large`.
  - `a_source_kind_outside_the_allowed_list_is_refused`.
  - `the_51st_credential_of_a_scope_is_refused_and_an_update_at_the_limit_is_accepted`.
  - `a_case_variant_name_is_a_duplicate` (`OpenAI` vs `openai`).
  - `deleting_a_used_credential_fails_with_model_credential_in_use_and_names_the_models`.
  - `a_write_records_one_audit_entry_and_one_event_with_one_correlation_id`; `the_audit_detail_has_no_secret_hint_or_blob_and_a_reduced_url` (base URL `https://u:p@x.example:8443/v1` is refused; `https://x.example:8443/v1` gives `"https://x.example:8443"` in the detail).
  - `an_org_member_cannot_put_a_credential`; `a_team_admin_can_put_in_its_team_and_its_projects_but_not_in_another_team_or_the_org`.
  - In `config.rs`: `model_limits_default_to_50_200_1000`, `a_relative_key_path_is_refused`, `an_empty_source_kind_list_is_refused`, `vault_in_allowed_source_kinds_is_refused`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-iam --lib models`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Add `paigasus-model-seal = { workspace = true }` to `paigasus-iam/Cargo.toml`, `'paigasus-model-seal-rs'` to its `moon.yml` `dependsOn`, and the crate's sources to `fileGroups.upstreams`.
- [ ] **Step 4: Run** the tests, then `cargo clippy --locked -p paigasus-iam --all-targets -- -D warnings`. Expected: PASS. `every_tenancy_code_is_declared_in_the_canonical_registry` passes.
- [ ] **Step 5: Commit** `feat(rs): seal model credentials on receipt in IAM`.

### Task 9: Models

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/models/models.rs`
- Test: unit tests in that file

**Interfaces — Produces:**

```rust
impl ModelRegistryService<I, C> {
  pub async fn put_model(&self, actor: &Prn, scope: &Prn, input: ModelInput) -> Result<PutOutcome<ModelRow>, TenancyError>;
  pub async fn delete_model(&self, actor: &Prn, scope: &Prn, name: &str) -> Result<bool, TenancyError>;
  pub async fn list_models(&self, actor: &Prn, scope: &Prn) -> Result<Vec<ModelRow>, TenancyError>;
}
pub struct ModelInput { pub name: String, pub credential_id: Uuid, pub vendor_model: String, pub state: RecordState,
  pub max_output_tokens: u32, pub context_window_tokens: u32, pub prices: PriceInput }
pub struct PriceInput { pub input: Option<String>, pub output: Option<String>, pub cache_read: Option<String>, pub cache_write: Option<String> }
```

Rules: `validate_model_name` → `ModelNameInvalid`; `validate_vendor_model` → `ModelFieldInvalid { field: "vendor_model" }`; `validate_token_limits` → `ModelFieldInvalid { field: "max_output_tokens" | "context_window_tokens" }`; `parse_price` → `ModelFieldInvalid { field: "prices.<name>" }`. The credential must exist in the org (`ModelCredentialNotFound`) and have the same owner scope (`ModelCredentialScopeMismatch`, C21). The 201st model of a scope gives `ModelLimitExceeded`. A model with the same exact name updates. Audit detail: `name`, `vendor_model`, `state`, `credential_id`, the prices. Event as Task 8.

- [ ] **Step 1: Write the failing tests:** `a_model_with_a_credential_of_another_scope_fails_with_scope_mismatch` (team model, org credential); `a_bad_price_fails_with_model_field_invalid_and_names_the_field`; `a_model_named_scripted_is_refused`; `the_201st_model_is_refused`; `max_output_128001_is_refused`; `an_absent_price_stays_absent_and_zero_stays_zero`; `a_project_admin_can_put_a_model_in_its_project`; `a_put_model_writes_one_audit_entry_and_one_event`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-iam --lib models::models`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add model writes to the IAM model registry`.

### Task 10: Grants

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/models/grants.rs`
- Test: unit tests in that file

**Interfaces — Produces:**

```rust
impl ModelRegistryService<I, C> {
  pub async fn put_grant(&self, actor: &Prn, model_id: Uuid, grantee: &Prn) -> Result<PutOutcome<GrantRow>, TenancyError>;
  pub async fn delete_grant(&self, actor: &Prn, model_id: Uuid, grantee: &Prn) -> Result<bool, TenancyError>;
  pub async fn list_grants(&self, actor: &Prn, subject: GrantSubject) -> Result<Vec<GrantRow>, TenancyError>;
}
pub enum GrantSubject { Model(Uuid), Grantee(Prn) }
```

Rules (§ 5.1): authorize `ManageModelGrants` on the model's owner scope PRN. An org model → grantee is a team or a project of the org. A team model → grantee is a project of that team. A project model → `ModelGrantInvalid`. A grantee in another org or not below the owner → `ModelGrantInvalid`. A disabled model can be granted. The 1001st grant of the org → `ModelGrantLimitExceeded`. `list_grants`: `ReadModels` on the model's owner scope, or on the grantee.

- [ ] **Step 1: Write the failing tests:** `an_org_model_can_be_granted_to_a_team_and_to_a_project`; `a_team_model_to_a_project_of_another_team_fails_with_grant_invalid`; `a_project_model_cannot_be_granted`; `a_grant_to_a_node_of_another_org_fails`; `a_project_admin_cannot_make_a_grant`; `a_team_admin_can_grant_a_team_model_to_its_project`; `a_team_admin_cannot_grant_an_org_model`; `a_disabled_model_can_be_granted`; `the_1001st_grant_is_refused`; `a_second_identical_grant_returns_created_false`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-iam --lib models::grants`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add model grants to the IAM model registry`.

### Task 11: `ListAvailableModels` and `GetModelRoutes`

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/models/routes.rs`
- Test: unit tests in that file

**Interfaces — Produces:**

```rust
impl ModelRegistryService<I, C> {
  pub async fn list_available(&self, actor: &Prn, credential: &Credential, requested_scope: Option<&Prn>) -> Result<Vec<AvailableModel>, TenancyError>;
  pub async fn model_routes(&self, actor: &Prn, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), TenancyError>;
}
pub struct AvailableModel { pub name: String, pub provider: ModelProvider, pub max_output_tokens: u32, pub context_window_tokens: u32, pub owner: OwnerScope }
```

- `list_available`: for `Credential::ApiKey { scope_prn, .. }` the scope is the key's `scope_prn`; a `requested_scope` that differs gives `PermissionDenied`. For an OIDC caller `requested_scope` is required. A Root scope gives `PermissionDenied`. Authorize `ReadModels` on the scope. Then `repo.route_set(org)`, `resolve(&set, caller)`, keep entries whose credential is `Active`, sort by name.
- `model_routes`: authorize `ReadModelRoutes` on `prn:pgs:iam:::organization/<org>`.

- [ ] **Step 1: Write the failing tests:** `a_team_key_lists_its_own_and_granted_models` (the same fixture as Task 3); `a_model_with_a_disabled_credential_is_not_listed`; `an_api_key_cannot_ask_for_another_scope`; `a_root_key_is_denied`; `a_gateway_user_key_can_list`; `model_routes_needs_read_model_routes_and_an_org_admin_is_denied`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-iam --lib models::routes`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add ListAvailableModels and GetModelRoutes to IAM`.

### Task 12: gRPC transport, wiring and the capability

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/grpc/models.rs`
- Modify: `src/adapters/grpc/mod.rs` (`.add_service(ModelServiceServer::new(ModelGrpc::new(state.clone())))` near l.109), `src/adapters/http/mod.rs` (`AppState::with_models(&ModelCredentialsConfig, &ModelsConfig)`, as `with_tool_policies` at l.373), `src/adapters/boot.rs` (~l.320), `src/service_info.rs` (`models: bool` field, `Capability::IamModels` push, the `caps(...)` helper, the combination loop at l.171-186), `src/main.rs`
- Test: `rs/crates/services/paigasus-iam/tests/grpc_models.rs` (new), `tests/{grpc,http}_service_info.rs`, the `service_info.rs` unit tests

**Interfaces — Produces:** `pub struct ModelGrpc { state: AppState }`, `svc(&self) -> Result<&ModelRegistrySvc, Status>` returning `convert::capability_disabled("iam.models")` unless `state.models.is_some() && state.capabilities.models`. Each RPC records `record_grpc("Model", "<Rpc>", started, &result)`. `ModelCredentialSecret.value` goes into `Zeroizing<String>` at once. The tonic request is not logged (check that no `tracing` field or `Debug` of the request exists in the file).

- [ ] **Step 1: Write the failing tests:**
  - `no_model_service_response_can_carry_a_clear_secret`: decode `paigasus_proto::paigasus::iam::v1::FILE_DESCRIPTOR_SET` with `prost_types::FileDescriptorSet::decode` (add `prost-types = { workspace = true }` to IAM's `[dev-dependencies]`). Find `ModelService`, and walk every message type that an output type reaches, recursively. Fail on any reachable field of message type `ModelCredentialSecret`, any field named `value`, `secret`, `key` or `api_key`, and any `bytes` field outside `SealedSource`; fail when `SealedSource` is reachable from a response other than `GetModelRoutesResponse`.
  - `the_capability_is_off_without_the_key_file_and_the_rpcs_say_capability_disabled`.
  - `every_rpc_denies_an_org_admin_of_another_org` (`Code::PermissionDenied`, `"forbidden"`), as `grpc_mcp_servers.rs:393`.
  - `a_gateway_service_principal_can_call_get_model_routes`.
  - `put_then_list_credentials_returns_the_hint_and_the_generation_and_no_blob`.
  - In `tests/model_registry_pg.rs`, with the real `PgOutbox`, `PgAuditLog` and `SeaOrmUnitOfWork` (as `mcp_servers_pg.rs:227-333`): `a_put_and_a_delete_commit_the_row_the_audit_entry_and_the_event` (2 rows in `audit_log` with the actions `PutModelCredential` and `DeleteModelCredential`, 2 rows in `event_outbox` with `event_type = 'iam.policy.models.changed'`, and 0 audit rows whose `detail::text` holds the secret or its hint).
  - In `service_info.rs`: `all_enabled_advertises_every_iam_capability` includes `"iam.models"`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test grpc_models`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the new tests and `cargo nextest run --locked -p paigasus-iam --test grpc_service_info --test http_service_info --lib`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): serve the IAM model service over gRPC`.

### Task 13: The HTTP JSON twin

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/http/models.rs`
- Modify: `src/adapters/http/mod.rs` (`mod models;`; in `app_routes` near l.1186: `if caps.models { protected = protected.merge(models::router()); }`), `src/adapters/http/{path,dto}.rs`
- Test: `rs/crates/services/paigasus-iam/tests/http_models.rs` (new)

Routes (for each `{level}` of `organizations`, `teams`, `projects`, registered as three literal prefixes):

| Method and path | RPC |
|---|---|
| `GET /v1/{level}/{id}/model-credentials` | `ListModelCredentials` |
| `PUT /v1/{level}/{id}/model-credentials/{name}` | `PutModelCredential` |
| `PUT /v1/{level}/{id}/model-credentials/{name}/secret` | `ReplaceModelCredentialSecret` |
| `DELETE /v1/{level}/{id}/model-credentials/{name}` | `DeleteModelCredential` |
| `GET /v1/{level}/{id}/models`, `PUT`/`DELETE …/models/{name}` | `ListModels`, `PutModel`, `DeleteModel` |
| `GET /v1/{level}/{id}/available-models` | `ListAvailableModels` |
| `GET /v1/{level}/{id}/model-grants` | `ListModelGrants` (grantee) |
| `GET /v1/models/{model_id}/grants`, `PUT`/`DELETE /v1/models/{model_id}/grants/{grantee_level}/{grantee_id}` | grants of one model |
| `GET /v1/organizations/{id}/model-routes` | `GetModelRoutes` (blob as base64) |

A model name can hold `/` and `:`. Percent-decode the `{name}` segment. The JSON body field for the secret is `"secret"`. Do not log the body.

- [ ] **Step 1: Write the failing tests:** `put_list_delete_round_trip_at_each_level`; `a_name_with_a_slash_round_trips_percent_encoded` (`openai%2Fgpt-4o`); `the_list_response_has_no_secret_field` (the JSON keys of each listed credential are exactly the `ModelCredential` fields); `an_error_has_the_registry_code` (`model-credential-in-use` with HTTP 409).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test http_models`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS. Then `cd rs && cargo clippy --locked --workspace --all-targets -- -D warnings`. Expected: no warning.
- [ ] **Step 5: Commit** `feat(rs): add the HTTP JSON twin of the IAM model service`.

---

## Phase 5: Gateway

### Task 14: Gateway configuration

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/config.rs` (`GatewayConfig` l.34, `IamClientConfig` l.114 and its check l.980-986, `ToolPolicyConfig` l.1244-1265, `ToolPolicyNatsConfig` l.1969, `McpConfig`/`PrivateTarget` l.1122-1180 as the model), `src/runtime.rs` (`build_policy_events` l.613), `src/main.rs`, `gateway.toml.example`
- Test: config unit tests with `figment::Jail`

**Interfaces — Produces:**

```rust
pub struct ModelCredentialsConfig { pub private_key_files: Vec<PathBuf> }       // #[serde(default, deny_unknown_fields)]
pub struct ModelsConfig { #[serde(default)] pub private_target: Vec<PrivateTarget> }
pub struct IamEventsConfig { pub nats: Option<ToolPolicyNatsConfig> }           // rename the type to IamEventsNatsConfig with a `pub type ToolPolicyNatsConfig = IamEventsNatsConfig;`
impl GatewayConfig { pub fn iam_events_nats(&self) -> Option<&IamEventsNatsConfig>; }   // [iam_events.nats], else the deprecated [tool_policy.nats]
// GatewayConfig gets `model_credentials`, `models`, `iam_events`.
```

Rules:
- `iam.service_credential_file` is required (C16): remove the `tool_policy.enabled` condition at l.980-986.
- `model_credentials.private_key_files` must not be empty. Each path is absolute.
- `[iam_events.nats]` and `[tool_policy.nats]` together is an error. `[tool_policy.nats]` alone works and `validate` returns a warning text, which `main.rs` logs with `tracing::warn!` ("[tool_policy.nats] is deprecated; use [iam_events.nats]").
- `models.private_target`: the checks of `McpConfig::validate` l.1224-1233 (duplicate org, CIDR parse).
- `main.rs` loads `paigasus_model_seal::KeyRing::load(&cfg.model_credentials.private_key_files)` at boot, fails the boot on an error, and logs the loaded key ids (`tracing::info!(key_ids = ?ring.ids(), "model credential keys loaded")`). Store the ring in `AppState.model_keys: Arc<KeyRing>`.
- `build_policy_events` reads `config.iam_events_nats()`, and no longer needs `tool_policy.enabled`.

- [ ] **Step 1: Write the failing tests:** `the_service_credential_file_is_required_without_tool_policies`; `an_empty_private_key_list_is_refused`; `a_relative_key_path_is_refused`; `tool_policy_nats_alone_still_works_and_warns`; `both_nats_blocks_are_refused`; `a_duplicate_model_private_target_org_is_refused`; `a_bad_model_private_target_cidr_is_refused`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-gateway --lib config`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Add `paigasus-model-seal` and `paigasus-iam-core` (normal dependency now) to `paigasus-gateway/Cargo.toml`, `'paigasus-model-seal-rs'` to `moon.yml` `dependsOn` and `fileGroups.upstreams`. Fix the existing tests and fixtures that now need `iam.service_credential_file` and a key file (write a 32-byte temp key in the test support).
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the model credential, private target and IAM events config to the gateway`.

### Task 15: `ModelRouteSource` port and the IAM adapter

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/domain/model_routes.rs`, `src/adapters/model_source/{mod.rs,iam.rs}`
- Modify: `src/domain/mod.rs`, `src/adapters/mod.rs`
- Test: `rs/crates/services/paigasus-gateway/tests/model_source_iam.rs` (new; a fake IAM `ModelService` as `tests/tool_policy_iam_source.rs:91-98`)

**Interfaces — Produces:**

```rust
pub struct OrgRoutes { pub set: RouteSet, pub sealed: HashMap<Uuid, SealedSecret> }    // key: credential id
pub struct SealedSecret(Vec<u8>);                       // Debug "<sealed N bytes>"
#[async_trait] pub trait ModelRouteSource: Send + Sync { async fn routes(&self, org: Uuid) -> Result<OrgRoutes, SourceError>; }
pub fn caller_scope_of(scope_prn: &str) -> Option<(Uuid, CallerScope)>;   // None for Root or another service
pub struct IamModelRouteSource { client: ModelServiceClient<Channel>, credential_file: PathBuf }
impl IamModelRouteSource { pub fn new(channel: Channel, credential_file: impl Into<PathBuf>) -> Self; }
```

`IamModelRouteSource` reads the credential file on each fetch (copy `IamPolicySource::bearer`, `policy_source/iam.rs:50-66`). It maps the proto to `RouteSet` and rejects a response with an unknown provider or state (`SourceError::Decode`).

- [ ] **Step 1: Write the failing tests:** `routes_maps_models_credentials_grants_and_project_parents`; `the_credential_file_is_read_again_for_each_fetch` (change the file between two calls; the fake records two different bearers); `an_unknown_provider_is_a_decode_error`; `caller_scope_of` unit tests for an org, team, project and Root PRN.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --test model_source_iam`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Wire `IamModelRouteSource` in `runtime.rs` with `build_channel(&config.iam)` and keep it in `AppState.model_source` (the cache of Task 16 replaces this field).
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): fetch the model routes of an org from IAM in the gateway`.

### Task 16: The route cache and the NATS flush

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/model_routes/{mod.rs,cache.rs}`
- Modify: `src/adapters/nats/policy_events.rs` (a `FanOut` target), `src/runtime.rs`, `src/main.rs` (l.307-317: start the subscriber when NATS is configured; spawn `ModelRouteCache::run_refresh`), `rs/crates/libs/paigasus-observability/src/names.rs` (`GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL = "gateway_model_route_lookups_total"`, add to `ALL`), `main.rs` `describe_gateway_metrics`
- Test: unit tests in `cache.rs` (a manual clock), `rs/crates/services/paigasus-gateway/tests/model_routes_nats.rs` (Docker)

**Interfaces — Produces:**

```rust
pub struct ModelRouteSettings { pub refresh: Duration, pub max_stale: Duration, pub idle_evict: Duration, pub load_timeout: Duration }  // Default: 30 s, 300 s, 3600 s, 1000 ms
pub struct ModelRouteCache { /* source, settings, clock, entries: Mutex<HashMap<Uuid, Entry>>, gen: AtomicU64 */ }
impl ModelRouteCache {
  pub fn new(source: Arc<dyn ModelRouteSource>, settings: ModelRouteSettings, clock: Arc<dyn Clock>) -> Arc<Self>;
  pub async fn org(&self, org: Uuid) -> Result<Arc<OrgView>, RegistryUnavailable>;
  pub async fn run_refresh(self: Arc<Self>, shutdown: watch::Receiver<()>);
}
impl Invalidate for ModelRouteCache { fn invalidate_all(&self); }
pub struct OrgView { pub routes: OrgRoutes, resolved: Mutex<HashMap<CallerScope, Arc<BTreeMap<String, ResolvedRoute>>>> }
impl OrgView { pub fn for_caller(&self, caller: CallerScope) -> Arc<BTreeMap<String, ResolvedRoute>>; }   // memoised `resolve`
pub struct ResolvedRoute { pub model: RouteModel, pub credential: RouteCredential }
pub struct FanOut(pub Vec<Arc<dyn Invalidate>>);   // impl Invalidate: calls each target
```

Rules: an entry is fresh for `refresh`. After `invalidate_all`, the next `org()` reloads. A failed load serves the old entry while its age is below `max_stale`; else `RegistryUnavailable`. An entry not read for `idle_evict` is dropped by `run_refresh`. `run_refresh` reloads the read entries every `refresh`.

- [ ] **Step 1: Write the failing tests:**
  - `cache.rs`: `a_second_lookup_within_30s_does_not_call_the_source`; `invalidate_all_makes_the_next_lookup_reload`; `a_failed_load_serves_the_old_entry_for_up_to_300s` (advance the clock to 299 s → `Ok`, to 301 s → `Err(RegistryUnavailable)`); `an_entry_idle_for_3600s_is_evicted`; `fan_out_flushes_both_targets`.
  - `tests/model_routes_nats.rs`: `a_message_on_iam_policy_models_changed_flushes_the_cache`; `a_reconnect_flushes_the_cache`; `the_subscriber_starts_with_tool_policy_disabled`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --lib model_routes` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-gateway --test model_routes_nats`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Replace `AppState.model_source` with `AppState.model_routes: Arc<ModelRouteCache>`.
- [ ] **Step 4: Run** the tests and `cargo nextest run --locked -p paigasus-observability --test drift`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): cache model routes for each org and flush them on IAM events`.

### Task 17: `SecretResolver`, `SealedResolver` and the opened-key cache

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/model_routes/secrets.rs`
- Modify: `src/application/model_routes/cache.rs` (after each successful load, call `resolver.retain(org, &routes)`), `rs/crates/libs/paigasus-observability/src/names.rs` (`GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL = "gateway_model_credential_open_failures_total"`), `main.rs`
- Test: unit tests in `secrets.rs`

**Interfaces — Produces:**

```rust
#[async_trait] pub trait SecretResolver: Send + Sync {
  async fn resolve(&self, org: Uuid, route: &ResolvedRoute, sealed: Option<&SealedSecret>) -> Result<Arc<Zeroizing<String>>, ResolveError>;
  fn retain(&self, org: Uuid, routes: &OrgRoutes);   // drop entries whose (credential id, generation) is gone
}
pub struct SealedResolver { ring: Arc<KeyRing>, opened: Mutex<HashMap<(Uuid, Uuid, i64), Arc<Zeroizing<String>>>> }
pub enum ResolveError { Missing, Open(OpenError) }   // Display names the reason class only
```

The AAD comes from the route: `CredentialAad { org, scope: credential.owner, credential_id, generation, provider, base_url }`. A failure increments `gateway_model_credential_open_failures_total{reason}` with `OpenError::as_reason()`, and logs `org`, `credential_id` and the reason, never the blob or the key.

- [ ] **Step 1: Write the failing tests:** `a_blob_is_opened_once_for_many_calls` (a counting wrapper over `open`); `a_new_generation_opens_again_and_retain_drops_the_old_entry`; `a_removed_route_is_dropped_by_retain`; `a_blob_of_an_unknown_key_counts_unknown_key_id`; `a_blob_copied_to_another_credential_counts_aad_mismatch`; `the_failure_log_has_no_blob_and_no_key` (`capture_logs`; assert that the base64 and the hex of the blob and the secret do not occur).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --lib secrets`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Keep the resolver in `AppState.secrets: Arc<dyn SecretResolver>`.
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): open sealed model credentials in the gateway`.

### Task 18: Upstream clients with a key for each request, and the client pool

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/adapters/upstream_pool.rs`
- Modify: `src/adapters/openai/client.rs` (l.68-118), `src/adapters/anthropic/client.rs` (l.69-140), `src/adapters/http/pipeline.rs` (l.129-134, 237-242), `src/adapters/http/anthropic_passthrough.rs`, `src/adapters/http/mod.rs` (`AppState.openai`, `.anthropic` l.62, l.94, the test helper l.584), `src/main.rs` (l.129, l.150)
- Test: unit tests in `upstream_pool.rs`; `tests/openai_egress.rs`, `tests/anthropic_egress.rs`

**Interfaces — Produces:**

```rust
pub struct UpstreamKey(Zeroizing<String>);   // Debug "<key>"
impl OpenAiClient  { pub fn new(base_url: &str, http: reqwest::Client, first_byte_timeout: Duration) -> Self;
                     pub async fn send(&self, route: UpstreamRoute, key: &UpstreamKey, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError>; }
impl AnthropicClient { pub fn new(base_url: &str, http: reqwest::Client, default_version: …, non_stream_timeout: Duration) -> Self;
                       pub async fn send(&self, route: AnthropicRoute, key: &UpstreamKey, method: Method, body: Bytes, read: Read, fwd: &Forward) -> Result<UpstreamResponse, UpstreamError>; }
pub enum AddressClass { Global, PrivateTarget(Uuid) }
pub struct ModelClients { /* lookup, deps, private targets, CA bundles, timeouts, pool: Mutex<HashMap<(String, ModelProvider, AddressClass, Scheme), Arc<ProviderClient>>> */ }
pub enum ProviderClient { OpenAi(OpenAiClient), Anthropic(AnthropicClient) }
impl ModelClients {
  pub fn build(cfg: &GatewayConfig, deps: Vec<IpAddr>, lookup: Arc<dyn Lookup>) -> Result<Self, ExtraCaError>;
  pub fn client_for(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>) -> Result<Arc<ProviderClient>, ClientRefused>;
}
pub enum ClientRefused { Scheme, Address }   // the pipeline maps both to 503 `model-credential-unavailable`; the log reason is "scheme" or "address"
```

Rules:
- The header value is built for each request from `key` and marked sensitive (`HeaderValue::set_sensitive(true)`). The pool never holds a key.
- Base URL: the route's `base_url`, else `upstream.openai.base_url` / `upstream.anthropic.base_url`. `openai_compatible` uses the OpenAI client type and `upstream.openai.extra_ca_bundle_path`.
- Address class: `PrivateTarget(org)` when `models.private_target` has the org, else `Global`. Copy `McpClients::build` and `policy_for(org, scheme)` (`adapters/mcp/client.rs:183`, l.257): a `Global` client is `https_only(true)` with `AddressPolicy::global()` minus `deps`; a private-target client allows the org's CIDRs, and `http` only to them (C20). Check a literal IP in the URL with `literal_ip` and `policy.permits`, as `send_checked` (l.273).
- In this task the pipeline still passes the configured `upstream.*.api_key` and the default base URL (`Global`). Task 19 replaces this.

- [ ] **Step 1: Write the failing tests:**
  - `the_pool_reuses_a_client_for_the_same_key_tuple`.
  - `org_b_does_not_get_the_private_client_of_org_a`: private target for org A on `10.20.0.0/16`; `client_for(B, OpenAiCompatible, Some("http://10.20.0.5"))` → `Err(ClientRefused::Scheme)`; with `https://10.20.0.5` → `Err(ClientRefused::Address)`; for org A both succeed.
  - `a_global_client_refuses_plain_http` and `refuses_a_loopback_literal`.
  - In `tests/openai_egress.rs`: `the_key_of_each_request_is_sent` (two calls with two keys; the mock records both `authorization` headers).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --lib upstream_pool` and `--test openai_egress`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** `AppState` gets `clients: Arc<ModelClients>` and loses `openai` and `anthropic`.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway`. Expected: PASS.
- [ ] **Step 5: Commit** `refactor(rs): give the gateway upstream clients a key for each request and a client pool`.

### Task 19: The per-call route, the model rewrite and the end of the operator key

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/model_routes/select.rs`, `src/adapters/http/model_rewrite.rs`
- Modify: `src/adapters/http/pipeline.rs` (after l.114; the client pick l.129-134; after the tool-policy block l.154-188; the send l.237-242), `src/adapters/http/error.rs` (6 `GatewayError` variants: status/code arms, `Retryable` l.515-543, l.917, the status table test l.931), `src/config.rs` (remove `OpenAiConfig.api_key` l.347, `AnthropicConfig.api_key` l.224, the checks l.296-303 and l.919-921, the defaults l.766-796), `rs/crates/libs/paigasus-gateway-core/src/decider.rs` (l.36-72), `rs/crates/libs/paigasus-observability/src/names.rs`
- Test: unit tests in `select.rs` and `model_rewrite.rs`; config tests

**Interfaces — Produces:**

```rust
pub enum EndpointFamily { Anthropic, OpenAi }      // /v1/messages, count_tokens → Anthropic; chat, responses → OpenAi
pub struct Selected { pub route: ResolvedRoute, pub org: Uuid, pub caller: CallerScope }
pub async fn select_route(cache: &ModelRouteCache, caller: &CallerContext, model: &str, family: EndpointFamily) -> Result<Selected, GatewayError>;
pub fn rewrite_model(body: &[u8], vendor_model: &str) -> Result<Bytes, RewriteError>;   // only the top-level "model" value
impl DecisionContext { pub fn with_model_route(self, vendor_model: String, credential_id: Uuid, generation: i64) -> Self; }   // fields vendor_model, model_credential_id, credential_generation
```

`select_route` does steps 1-5 of § 5.5 and counts `gateway_model_route_lookups_total{outcome}` (`hit`, `not_configured`, `disabled`, `protocol_mismatch`, `registry_unavailable`):
1. `caller_scope_of(&caller.scope_prn)`; `None` → 403 `ModelScopeInvalid`.
2. `cache.org(org)`; `Err` → 503 `ModelRegistryUnavailable`.
3. `view.for_caller(scope).get(model)`; `None` → 404 `ModelNotConfigured` (the message names the model, not the list).
4. Provider and family: `Anthropic` needs `anthropic`; `OpenAi` needs `openai` or `openai_compatible`; else 400 `ModelProtocolMismatch`.
5. Credential `Disabled` → 403 `ModelCredentialDisabled`.

In `proxy`: after the tool-policy block (C15), resolve the secret (step 6, `Err` → 503 `ModelCredentialUnavailable`), rewrite the body when `vendor_model != name` (step 7), then send with `clients.client_for(...)` and the key (steps 8-9). The decision context gets `with_model_route(...)` before the tool policy runs, and keeps `model` = the name the client sent. A `tracing::info!` per call logs `model_credential_id` and `credential_generation`.

`rewrite_model` algorithm: scan the JSON object at depth 1 with a small tokenizer (skip strings with escapes, track depth). Find the key `"model"` at depth 1, replace the byte range of its string value with the JSON encoding of `vendor_model`, and copy every other byte. Exactly one top-level `model` key, else `RewriteError` (500 `Internal`, which cannot occur after `parse` accepted the body, except for a duplicate key).

Config: remove the `api_key` fields. In `main.rs`, if `GATEWAY_UPSTREAM__OPENAI__API_KEY` or `GATEWAY_UPSTREAM__ANTHROPIC__API_KEY` is set, log `tracing::warn!(var = <name>, "the gateway ignores this variable; vendor keys come from IAM")`. Read the env with the `EnvReader` trait (`config.rs:1874-1888`). Add `figment` handling so that the env var does not fail `deny_unknown_fields`: filter the two keys out of the `Env` provider in `GatewayConfig::figment()` (l.865).

- [ ] **Step 1: Write the failing tests:**
  - `select.rs`: one test for each error and outcome above, with a fake `ModelRouteSource`; `a_root_key_gets_model_scope_invalid`; `an_oidc_caller_uses_the_org_scope`.
  - `model_rewrite.rs`: `the_model_value_is_replaced_and_every_other_byte_is_kept` (input `{"messages":[{"role":"user","content":"say \"model\": x"}],"model" : "fast","stream":true}` → only `"fast"` changes to `"claude-sonnet-4-5"`); `a_nested_model_key_is_not_touched` (`{"model":"a","metadata":{"model":"b"}}`); `a_duplicate_top_level_model_is_an_error`; `a_vendor_id_with_a_quote_is_json_escaped`.
  - Config: `an_api_key_env_var_is_ignored_and_does_not_fail_the_load` (`figment::Jail` sets `GATEWAY_UPSTREAM__OPENAI__API_KEY=sk-x`; `load()` is `Ok`; the warning list names the variable).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --lib`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Update the existing proxy tests (`tests/chat_proxy.rs`, `messages_proxy.rs`, `responses_proxy.rs`, …): give the test `AppState` a fake route source with the org of `ScopedIam` and a model whose name equals the vendor id, so the bytes stay the same.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway` and `python3 ci/error-registry/check.py --single-site`. Expected: PASS. `every_gateway_code_is_declared_in_the_canonical_registry` passes.
- [ ] **Step 5: Commit** `feat(rs): route each gateway call with the model and the key of the organization`.

### Task 20: `count_tokens` and `GET /v1/models`

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/adapters/http/models_list.rs`
- Modify: `src/adapters/http/anthropic_passthrough.rs` (`count_tokens`, `list_models` l.90, `pass_through` l.100), `src/adapters/http/mod.rs` (routes l.202-233)
- Test: `tests/anthropic_passthrough.rs`, `tests/models_list.rs` (new)

Rules:
- `count_tokens` parses only the top-level `model` string of its body (`serde_json::from_slice::<ModelOnly>` with `#[serde(default)]` on other fields ignored), calls `select_route(…, EndpointFamily::Anthropic)`, rewrites the body when the name differs, and sends with the route's client and key. Other bytes stay the same (C19).
- `GET /v1/models` is mounted always. With an `anthropic-version` header: the Anthropic auth and error layers, Anthropic format `{"data":[{"type":"model","id":<name>,"display_name":<name>,"created_at":<RouteModel.created_at, RFC 3339>}],"has_more":false,"first_id":…,"last_id":…}`. Without the header: `require_iam_auth`, OpenAI format `{"object":"list","data":[{"id":<name>,"object":"model","created":<unix secs>,"owned_by":<provider>}]}`. The list is the caller's resolved set with an active credential, sorted by name, from all providers. No upstream call.
- Remove the Anthropic pass-through of `/v1/models`.

- [ ] **Step 1: Write the failing tests:** `count_tokens_uses_the_route_key_and_rewrites_only_the_model`; `count_tokens_for_an_unconfigured_model_is_404_and_makes_no_upstream_call`; `models_with_anthropic_version_answers_in_the_anthropic_format`; `models_without_the_header_answers_in_the_openai_format`; `models_lists_the_team_resolved_set_and_not_ungranted_org_models`; `models_makes_no_upstream_call` (`MockOpenAi::request_count() == 0`).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --test models_list --test anthropic_passthrough`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): answer /v1/models from the org list and route count_tokens by model`.

### Task 21: Gateway integration suite and the proof that the tests bite

**Files:**
- Create: `rs/crates/services/paigasus-gateway/tests/byok_routing.rs`, `tests/support/model_iam.rs` (a fake IAM `ModelService` that a test can change, plus `seal_for(org, …)` with a test key pair)
- Test: those files

Each test starts the gateway with `axum::serve` on `127.0.0.1:0`, a `MockOpenAi` (or an Anthropic mock) for each org, and the fake IAM.

- [ ] **Step 1: Write the tests** (§ 7, gateway part):
  - `two_orgs_each_send_their_own_key` (A2): org A key `sk-a-…`, org B key `sk-b-…`; each mock records only its org's `authorization` header.
  - `an_org_key_calls_org_models`, `a_team_key_calls_team_models`, `a_project_key_calls_project_models`, `a_root_key_gets_403_model_scope_invalid` (the § 5.1a rows).
  - `a_team_key_cannot_call_an_org_model_until_it_is_granted` (404, then grant + flush, then 200).
  - `a_project_key_cannot_call_a_model_granted_only_to_its_team` (C22).
  - `the_own_level_wins_a_name_clash` (the team credential's key is sent).
  - `a_project_calling_a_granted_org_model_sends_the_org_key`.
  - `an_unconfigured_model_is_404_and_no_upstream_call` (A3).
  - `the_env_var_key_is_set_and_never_sent` (A3): set `GATEWAY_UPSTREAM__OPENAI__API_KEY=sk-env-…`; no recorded header holds it.
  - `a_key_change_and_a_flush_send_the_new_key` (G2): replace the secret in the fake, call `ModelRouteCache::invalidate_all` (the NATS path is covered by Task 16), the next call sends the new key.
  - `iam_down_for_more_than_300s_gives_503` (a manual clock).
  - `a_private_base_url_is_refused_without_a_private_target` (A4).
  - `the_vendor_model_is_rewritten` and `an_equal_name_leaves_the_body_byte_for_byte` (compare the recorded body with the sent body).
  - `no_key_and_no_blob_in_any_log_line` (A1): `capture_logs_at(Level::TRACE)` over a run that does every call above once, including a failing open; assert that `logs.text()` contains none of the secrets, the blob in base64, hex or debug-bytes form.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --test byok_routing`. Expected: PASS.
- [ ] **Step 3: Prove that the tests bite.** Make each change, run the named test, see it fail, and undo the change by deleting your inserted line (do not use `git checkout --` on a file with uncommitted work):
  - In `select_route`, use the org of the first cached entry for every caller → `two_orgs_each_send_their_own_key` fails.
  - In `resolve`, accept every org model for a team → `a_team_key_cannot_call_an_org_model_until_it_is_granted` fails.
  - Make `ModelRouteCache::invalidate_all` do nothing → `a_key_change_and_a_flush_send_the_new_key` fails.
  Record the three failing outputs in the PR description.
- [ ] **Step 4: Commit** `test(rs): prove BYOK routing in the gateway end to end`.

---

## Phase 6: Agent host

### Task 22: IAM client calls and error codes

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/iam/client.rs` (imports l.20-26, `trait Iam` l.83-110, `IamClient` l.114-200), every fake `impl Iam` (`adapters/permissions/{policy_source,probe,principal_check}.rs`, `adapters/http/auth.rs`, `application/{auth,approvals,agents/tests}.rs`, `application/{delivery,operator,credentials}`, `adapters/grpc/*_service.rs`, `tests/support/*`), `src/application/agents/error.rs` (l.40-80), `src/adapters/http/agents/error.rs` (l.40-110), `src/adapters/grpc/status.rs` (l.39)
- Test: unit tests in those files

**Interfaces — Produces:**

```rust
// trait Iam
async fn list_available_models(&self, caller: &CallerCredential) -> Result<Vec<AvailableModel>, IamError>;   // ModelServiceClient, bounded(call_timeout)
pub struct AvailableModel { pub name: String, pub provider: ModelProvider, pub max_output_tokens: u32, pub context_window_tokens: u32 }
// AdminError
ModelProviderUnsupported(String),   // HTTP 400 "model-provider-unsupported", gRPC ErrorReason::ModelProviderUnsupported
ModelRegistryUnavailable,           // HTTP 503 "model-registry-unavailable"
```

The org comes from the existing `introspect_api_key(token)`: `org_of(resp.scope_prn)`. Add `pub fn host_org(resp: &IntrospectApiKeyResponse) -> Option<Uuid>` next to the client.

- [ ] **Step 1: Write the failing tests:** the HTTP and gRPC error tables get the two rows; `list_available_models_sends_the_gateway_key_as_bearer` (a fake `ModelService`).
- [ ] **Step 2: Run** `cd rs && cargo nextest run --locked -p paigasus-agent-host --lib`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** The fakes return an empty list.
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): let the agent host list the available models of its key`.

### Task 23: The live model catalog and the 30 s poll

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/model_catalog.rs`
- Modify: `src/adapters/helikon/model_registry.rs` (l.48: interior `RwLock<Arc<Snapshot>>`), `src/adapters/helikon/gateway_model.rs` (`register` l.221-250 becomes `build_snapshot`), `src/adapters/helikon/capabilities.rs` (l.17-46), `src/adapters/persistence/lease_store/mod.rs` (`serving_models` l.194), `src/application/inbox_sampler.rs`, `src/application/agents/mod.rs` (`check_fields` l.210-230, `create` l.105, `update` l.136), `rs/crates/libs/paigasus-agent-host-core/src/registry.rs` (`GatewayModels`), `src/adapters/helikon/runner.rs` (l.129-134, l.225), `src/main.rs` (l.221-222, l.528-537, l.574-577, l.911)
- Test: unit tests in `model_catalog.rs`; `tests/gateway_model_pg.rs`, `tests/agents_gateway_pg.rs`, `tests/boot_pg.rs`

**Interfaces — Produces:**

```rust
pub struct ModelCatalog { iam: Arc<dyn Iam>, key: CallerCredential, host_org: RwLock<Option<Uuid>>, registry: Arc<ModelRegistry>, gateway: GatewayConfig }
impl ModelCatalog {
  pub async fn refresh_once(&self) -> Result<(), CatalogError>;            // introspect once (C13), then list, filter provider == anthropic, rebuild
  pub async fn run_poll(self: Arc<Self>, every: Duration, shutdown: watch::Receiver<()>) -> anyhow::Result<()>;   // copy run_inbox_sampler: interval, Delay, select!, warn and keep the old list
  pub fn host_org(&self) -> Option<Uuid>;
  pub fn is_ready(&self) -> bool;                                         // false until the first successful list
}
impl ModelRegistry { pub fn replace(&self, models: HashMap<String, (SharedModel, ModelLimits)>); pub fn served_names(&self) -> Arc<[String]>; }
pub trait ServedModels: Send + Sync { fn names(&self) -> Arc<[String]>; }   // ModelRegistry implements it
impl PgLeaseStore { pub fn serving_models(self, models: Arc<dyn ServedModels>) -> Self; }   // read at each acquire
impl PgInboxSampler { pub fn new(db, models: Arc<dyn ServedModels>, timeout) -> Self; }         // read at each tick
```

Rules:
- Each model is built as today (`gateway_model.rs:228-244`), but with `AnthropicModel::messages(&available.name)` (the org name, not a vendor id) and `ModelLimits` from IAM.
- The poll interval is 30 s (constant `MODEL_POLL_INTERVAL`). `main.rs` calls `refresh_once` once at boot. A failure logs a warning and the host starts with an empty list (C13).
- `AgentAdmin::check_fields`: when `catalog.is_ready()` is false → `ModelRegistryUnavailable`. When the agent's org is not `host_org` → `UnknownModel` (C13). A name in IAM's list with another provider → `ModelProviderUnsupported` (keep the unfiltered list for this check). Else, as today, `UnknownModel`.
- Run start (`runner.rs:129`, l.225): an unregistered model while the catalog is not ready gives `RunEnd::Transient { error: "model-registry-unavailable" }`; else the existing `MODEL_NOT_REGISTERED`.
- `GatewayModels::new(names)` at `main.rs:911` reads `registry.served_names()` at each call (`GatewayModels::from_served(Arc<dyn ServedModels>)`).
- `scripted` stays under the `test-model` feature (`main.rs:534-535`): `replace` keeps a model registered by `test_model::register`.

- [ ] **Step 1: Write the failing tests:**
  - `model_catalog.rs`: `an_openai_model_is_not_served`; `the_model_is_sent_by_its_org_name` (the fake gateway records `"model":"fast"` for an IAM model named `fast`); `a_failed_poll_keeps_the_old_list`; `iam_down_at_boot_gives_an_empty_list_and_the_next_poll_fills_it`.
  - `tests/agents_gateway_pg.rs`: `create_agent_with_an_openai_model_is_refused_with_model_provider_unsupported`; `create_agent_in_another_org_is_refused_with_unknown_model`.
  - `tests/boot_pg.rs`: `the_lease_store_takes_an_inbox_after_the_model_appears` (start with an empty list, add the model in the fake IAM, call `refresh_once`, the next `acquire_next` returns the inbox).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --lib model_catalog --test agents_gateway_pg --test boot_pg`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** In this task `config.models` still exists and is used when it is not empty, so the build stays green; Task 24 removes it.
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --profile agent-host`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): read the agent host models from IAM every 30 seconds`.

### Task 24: Remove `[[models]]` from the agent host

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/config.rs` (`Config.models` l.122, `ModelConfig` l.1203, `ModelProvider` l.1222, `validate_models` l.2107, `check_gateway_agents_org` l.2156, `GatewayMissing`/`GatewayUnused`/`GatewayAgentsOrgMismatch` l.1514, the tests l.3862-4145), `src/main.rs` (l.6, l.531, l.845-851), `src/adapters/helikon/gateway_model.rs` (tests l.350-440), `tests/support/session.rs` (l.11, l.58), `tests/gateway_e2e_pg.rs`, `tests/support/permissions.rs`, `agent-host.toml.example` (l.47-55), `README.md`
- Test: config unit tests

Rules:
- `Config` gets `#[serde(default)] models: Option<toml::Value>` kept only to detect the key. When it is `Some`, `validate` fails with: `"[[models]] is no longer read: make the models in IAM (ModelService) and remove [[models]] from agent-host.toml"`.
- `[gateway]` is now required when the host runs agents. The boot org check (`main.rs:845-848`) compares each active agent's org with `catalog.host_org()` and logs the existing error line for each agent outside it (`main.rs:761-766`).

- [ ] **Step 1: Write the failing tests:** `a_config_with_models_fails_with_the_iam_message`; `a_config_without_models_loads`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host --lib config`. Expected: FAIL.
- [ ] **Step 3: Implement** and delete the dead code and its tests. Update `tests/support/session.rs` to build the registry through `ModelCatalog` with a fake IAM.
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --profile agent-host` and `cargo clippy --locked -p paigasus-agent-host --all-targets -- -D warnings`. Expected: PASS, no warning.
- [ ] **Step 5: Commit** `feat(rs)!: remove the [[models]] config of the agent host`.

---

## Phase 7: Helm, operations and documentation

### Task 25: Helm chart

**Files:**
- Modify: `charts/paigasus/values.yaml` (IAM block; `agentHost.configToml` comment l.318-324), `charts/paigasus/templates/backend-deployment.yaml` (checksum l.62; volume, mount and env `IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE`), `charts/paigasus/templates/_agent-host.tpl` (l.203), `charts/paigasus/tests/refusals.sh` (l.451-459), `charts/paigasus/tests/agent-host/{agent-host.toml,agent-host-grpc.toml}`, goldens `tests/golden/{agent-host,agent-host-grpc,all-zones}.yaml`, `charts/paigasus/README.md` (l.177, 182, 523), `values.yaml:108`, `templates/_helpers.tpl:101`
- Test: `moon run repo:helm-render`

Values:

```yaml
iam:
  modelCredentials:
    # Existing Secret with key `public-key` (32 raw bytes, the gateway's X25519 public key).
    # Empty: IAM does not offer `iam.models`.
    recipientPublicKeySecret: ""
    secretVersion: ""
```

The value is optional, so it does not go into the required-value lists of `charts/CLAUDE.md`. Read it with `dig` (the `--reuse-values` case). Mount the key at `/run/secrets/paigasus/model-recipient/public-key` when the Secret name is set, and add `checksum/model-recipient-secret: {{ … secretVersion | sha256sum }}`. Change the agent-host refusal: refuse a `configToml` that contains `[[models]]`, and remove the refusal "apiKeySecret without models". Remove the gateway "empty OpenAI key" text.

- [ ] **Step 1: Write the failing checks:** in `refusals.sh`, a row that renders `configToml` with `[[models]]` and expects the new refusal text; a render with `iam.modelCredentials.recipientPublicKeySecret=k` that greps the mount and the env var.
- [ ] **Step 2: Run** `moon run repo:helm-render`. Expected: FAIL.
- [ ] **Step 3: Implement** and regenerate the goldens with the chart's own golden update step (`charts/paigasus/tests/render.sh`, see `charts/CLAUDE.md`).
- [ ] **Step 4: Run** `moon run repo:helm-render`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(charts): mount the model credential public key for IAM and refuse [[models]]`.

### Task 26: Runbook, examples and release notes

**Files:**
- Create: `docs/ops/RUNBOOK-model-credentials.md`
- Modify: `rs/crates/services/paigasus-gateway/gateway.toml.example` (l.68-91), `rs/crates/services/paigasus-iam/iam.toml.example`, `docs/ops/RUNBOOK-anthropic-messages.md` (l.20), `ops/nats/permissions.md` (l.93-96: add `iam.policy.models.changed`), `rs/crates/services/paigasus-{gateway,iam,agent-host}/CHANGELOG.md` (an "Unreleased" breaking-change entry), `rs/CLAUDE.md` (the CA-bundle entries l.104 and l.120: `openai_compatible` uses `upstream.openai.extra_ca_bundle_path`)

The runbook, in the style of `RUNBOOK-agent-host.md`, has these sections:
1. Make the key pair: `openssl genpkey -algorithm X25519 -out k.pem`; private key: `openssl pkey -in k.pem -outform DER | tail -c 32 > model-key-1`; public key: `openssl pkey -in k.pem -pubout -outform DER | tail -c 32 > public-key`. Check: both files are 32 bytes; the gateway boot log shows the key id.
2. Give IAM the public key (the Helm value of Task 25), and the gateways the private key (a Secret that only the gateway mounts, § 8).
3. The BYOK migration of § 6, with the warning that step 4 is breaking for every org that used the operator key, and the list of keys to check (decision log `api_key_id` and scope).
4. Rotation (§ 5.4), with the note that the re-seal command is a follow-up.
5. Private targets (`[[models.private_target]]`) and C20.
6. Each error code of Task 1 with its cause and the action.
7. The metrics `gateway_model_route_lookups_total{outcome}` and `gateway_model_credential_open_failures_total{reason}`.
8. Tool policies see the org model name (C15).

- [ ] **Step 1: Write the documents.**
- [ ] **Step 2: Check:** `grep -rn "UPSTREAM__OPENAI__API_KEY\|UPSTREAM__ANTHROPIC__API_KEY" --include='*.sh' --include='*.yml' --include='*.yaml' --include='*.toml' --include='*.ts' --include='*.rs' .` Expected: only the warning code of Task 19 and its tests. Fix any script, compose file or TS env allow-list that still sets the variables.
- [ ] **Step 3: Run** `moon run ts:fmt` (Prettier covers Markdown), and `moon run repo:actionlint` only if a workflow file changed. Expected: PASS.
- [ ] **Step 4: Commit** `docs(repo): add the model credentials runbook and the BYOK migration notes`.

### Task 27: Full gate graph

- [ ] **Step 1: Run** the command between the `ci-targets` markers of the root `CLAUDE.md`, with `--base origin/main --include-relations`. Run the bash-4+ gates again with `/opt/homebrew/bin/bash ci/<gate>/run.sh`, as the root `CLAUDE.md` says.
- [ ] **Step 2: Expected:** every target passes. A failure is diagnosed with the `moon-diagnosis` procedure of the root `CLAUDE.md` (Step 0 first).
- [ ] **Step 3: Commit** only fixes that the gates found, each with its own message.
