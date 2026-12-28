# SMA-994 Reseal Model Credentials Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One operator command seals every stored vendor key to the new gateway key, and proves that no stored blob needs the old key.

**Architecture:** IAM gets two Root-only calls: a list of the blobs that are not sealed to the current key, and a compare-and-swap that replaces one blob. The gateway binary gets the subcommand `model-credentials reseal`, which opens each blob with its key ring, seals it to the new key and calls IAM. IAM never opens a blob.

**Tech Stack:** Rust (edition 2024), tonic, axum, sea-orm and Postgres, Cedar, `paigasus-model-seal` (HPKE), buf codegen, TypeScript (two label and copy maps), Markdown.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-994-reseal-model-credentials-design.md`

## Global Constraints

- Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-994-reseal`, branch `feature/sma-994-reseal-model-credentials`. Do not push. Do not use `git stash`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- Write all prose (documents, comments, commit messages) in ASD-STE100 Simplified Technical English: short sentences, active voice, no idiom.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- A clear vendor key, a private key, a service token or a blob is never in a log, an error, an audit entry, a metric, a `Debug` output or a command output.
- No new `unsafe` code. No change of the blob format or of the AAD. No database migration. No new dependency.
- The workspace denies warnings. Do not add private code that a later task will use.
- Before each Rust commit, in `rs/`: `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
- Commit header and body lines: at most 100 characters. No body line starts with `#NNN`. Do not use `--no-verify`. End each message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- The Postgres tests need Docker and can skip with no error. Report whether they ran.

## Review Focus

1. `--to-key-id` is the id of the OLD key, and IAM has the new key (or the reverse): stop with exit 2 before a write. (Task 6)
2. The credential file or stdin has a final newline, or is empty: the newline is ignored; an empty token is exit 1, with no call to IAM. (Task 7)
3. IAM returns a row that the command cannot read (an unknown provider, a bad PRN): the row counts as failed, the run continues, and there is no panic. (Tasks 6, 7)
4. The next cursor does not increase: the command stops with exit 2 and does not loop for ever. (Task 6)
5. The HTTP body has a blob that is not base64, or a key id that is not 16 hex characters: 400 `model-field-invalid` with the field name, not 500. (Task 5)

## File Structure

| File | Responsibility |
|---|---|
| `rs/crates/libs/paigasus-model-seal/src/{keys,blob,lib}.rs` | Public `KeyId` constructors, the public key of a ring key, `BLOB_OVERHEAD`, the rule of spec § 5.8 |
| `rs/crates/libs/paigasus-iam-core/src/authz/{action,roles,schema}.rs` | The action and the role |
| `rs/crates/libs/paigasus-iam-core/src/model_registry/ports.rs` | The port method `reseal_candidates` |
| `rs/crates/services/paigasus-iam/src/application/models/reseal.rs` (new) | The two IAM use cases |
| `contracts/proto/paigasus/{iam/v1/models,common/v1/error}.proto` | The two RPCs and the reason |
| `rs/crates/services/paigasus-iam/src/adapters/{grpc,http}/models.rs` | The two transports |
| `rs/crates/services/paigasus-gateway/src/application/model_reseal.rs` (new) | Arguments, the run loop, the summary, the exit codes. No I/O except the port. |
| `rs/crates/services/paigasus-gateway/src/adapters/model_reseal.rs` (new) | The gRPC client with retries, the token, the config, the entry point |
| `docs/ops/RUNBOOK-model-credentials.md` | The rotation procedure |

---

### Task 1: The seal library

**Files:**
- Modify: `rs/crates/libs/paigasus-model-seal/src/keys.rs`, `src/blob.rs`, `src/lib.rs`
- Test: the unit tests in `keys.rs` and `tests/seal_open.rs`

**Interfaces:**
- Produces:
  - `KeyId::from_bytes(bytes: [u8; 8]) -> KeyId` (now `pub`)
  - `KeyId::from_hex(text: &str) -> Option<KeyId>`: exactly 16 ASCII hex characters, upper or lower case
  - `KeyRing::public_key(&self, id: &KeyId) -> Option<&RecipientPublicKey>`
  - `pub const BLOB_OVERHEAD: usize` = 57, the size of a blob of an empty secret (the present private `MIN_BLOB_LEN`, renamed)
  - `KeyId` derives `PartialOrd, Ord`

- [ ] **Step 1: Write the failing tests** in `keys.rs`:

```rust
#[test]
fn key_id_from_hex_accepts_16_hex_characters_only() {
    let id = KeyId::from_bytes([0, 1, 2, 3, 0xfc, 0xfd, 0xfe, 0xff]);
    assert_eq!(KeyId::from_hex("00010203fcfdfeff"), Some(id));
    assert_eq!(KeyId::from_hex("00010203FCFDFEFF"), Some(id));
    for bad in ["", "00010203fcfdfef", "00010203fcfdfeff0", "00010203fcfdfefg", "+0010203fcfdfeff", "0x010203fcfdfeff", "éééééééé"] {
        assert_eq!(KeyId::from_hex(bad), None, "{bad}");
    }
}

#[test]
fn public_key_returns_the_key_of_the_id() {
    let ring = KeyRing::new(vec![Zeroizing::new([1u8; 32]), Zeroizing::new([2u8; 32])]).expect("ring");
    for id in ring.ids() {
        assert_eq!(ring.public_key(&id).expect("in the ring").id(), id);
    }
    assert_eq!(ring.public_key(&KeyId::from_bytes([0; 8])), None);
}
```

And in `tests/seal_open.rs`, `a_ring_can_seal_to_its_own_public_key`: a ring with keys `[1; 32]` and `[2; 32]`; seal `"canary"` to `ring.public_key(&ids[1])`; a ring with only `[2; 32]` opens it; a ring with only `[1; 32]` gives `OpenError::UnknownKeyId`; the blob length is `BLOB_OVERHEAD + 6`.

- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-model-seal`. Expected: a compile error (`from_hex`, `public_key` not found).
- [ ] **Step 3: Implement.** `from_hex` checks that every byte is an ASCII hex digit before it parses (`u8::from_str_radix` alone accepts `+0`). The ring stores a `RecipientPublicKey` for each key in place of the `KeyId`, so `public_key` cannot fail.
- [ ] **Step 4: Write the rule of spec § 5.8** in the crate docs of `lib.rs`: before an operator removes an old private key, `paigasus-gateway model-credentials reseal --dry-run` proves that no blob in IAM needs it. A new type of blob that is sealed to the gateway key, also one outside IAM, must add its own proof, and the runbook must require it (SMA-1045 is the first).
- [ ] **Step 5: Run** the same command. Expected: PASS.
- [ ] **Step 6: Commit** `feat(rs): add key id parsing and ring public keys to the seal library (SMA-994)`.

---

### Task 2: The action and the role

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs`, `roles.rs`, `schema.rs`
- Modify: `rs/crates/services/paigasus-iam/src/application/roles.rs:98-107` (comment)
- Modify: `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts:31`, `ts/apps/iam-console/tests/unit/members-roles.test.ts:36`

**Interfaces:**
- Produces: `Action::ResealModelCredentials` (wire `"ResealModelCredentials"`); the role and policy id `"model_credential_resealer"`; `STARTER_POLICY_REVISION == 17`.

- [ ] **Step 1: Write the failing tests.**
  - `action.rs`: the action is a write, is not a restore, round-trips through `parse` and `as_wire`, and `refused_for_agent_egress()` is true. The pinned count goes from 72 to 73. Add the action to each pinned list in the tests.
  - `roles.rs`: `model_credential_resealer_is_root_only_and_holds_one_action`: `scope_kinds == [NodeKind::Root]` and the action list is exactly `[ResealModelCredentials]`. No other constant action list holds the action.
  - `roles.rs`, new rows in the decision table (the pattern of the SMA-775 rows at about line 972), all with the action `ResealModelCredentials` **at Root**: `model_credential_resealer` at Root allows; `platform_admin` at Root allows; `tool_policy_reader` at Root denies; `org_admin` at an organization denies. One more row: `model_credential_resealer` at Root denies `ReadModelRoutes` on an organization.
  - `schema.rs`: add the action to `the_model_actions_validate_against_the_embedded_schema`.
  - `members-roles.test.ts`: `model_credential_resealer: 'Model credential resealer'`.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam-core`. Expected: a compile error.
- [ ] **Step 3: Implement.** Add the action after `ReadModelRoutes` in every exhaustive list. Add the role after `mcp_user` in `STARTER_POLICY_IDS` and in the same order in `starter_policies()` and in the role list. Description of the role: `Seal the stored model credentials to a new gateway key (the operator's reseal command).` Add the doc line for revision 17. Set `EXPECTED_STARTER_CONTENT_HASH` to the value that the pin test prints, after you check that the only content changes are the new role and the new entry in the forbid list.
- [ ] **Step 4: Correct the comment** in `application/roles.rs`: the other Root roles are `tool_policy_reader` and `model_credential_resealer`, and neither holds `GrantRole`. Name the actions that each one holds.
- [ ] **Step 5: Add the label** to `roles.ts`. Do not add the role to `GRANTABLE_ROLES`.
- [ ] **Step 6: Run** `cargo nextest run -p paigasus-iam-core` and `cargo nextest run -p paigasus-iam -E 'test(role) or test(authz) or test(starter)'` in `rs/`, then `pnpm -C ts/apps/iam-console exec vitest run tests/unit/members-roles.test.ts`. Expected: PASS. Correct any other pinned role or action count that a test names.
- [ ] **Step 7: Commit** `feat(rs): add the reseal action and its Root role (SMA-994)`.

---

### Task 3: The error reason and the repository query

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (after reason 98), then the generated trees of `rs`, `py` and `ts`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (the pinned wire list, about line 259)
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts`, `ts/apps/gateway-console/app/_components/error-copy.ts`
- Modify: `rs/crates/services/paigasus-iam/src/application/error.rs`
- Modify: `rs/crates/libs/paigasus-iam-core/src/model_registry/ports.rs`
- Modify: the four implementers of `ModelRegistryRepository`: `adapters/persistence/pg_model_registry.rs`, `application/fakes.rs`, and the test fakes in `application/models/grants.rs` and `models.rs`
- Test: `rs/crates/services/paigasus-iam/tests/model_registry_pg.rs`

**Interfaces:**
- Produces:
  - `ERROR_REASON_MODEL_CREDENTIAL_CHANGED = 99`, wire `model-credential-changed`
  - `TenancyError::ModelCredentialChanged`, class `ErrorClass::Aborted`, no field, message `the vendor key changed after it was read`
  - on the port:

```rust
/// The sealed credentials of every organization whose blob does not start with `header` (the blob
/// version and the key id), by id, after the id `after`. At most `limit` rows. It includes disabled
/// credentials and credentials of archived scopes.
async fn reseal_candidates(&self, header: &[u8; 9], after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRow>, RepositoryError>;
```

- [ ] **Step 1: Write the failing tests.**
  - `application/error.rs`: a row in the table at about line 775: `(TenancyError::ModelCredentialChanged, "model-credential-changed", ErrorClass::Aborted, None)`. In `grpc/convert.rs` next to line 1161: `(TenancyError::ModelCredentialChanged, Code::Aborted, "false")`.
  - `model_registry_pg.rs`, `reseal_candidates_filters_on_the_header_and_pages_by_id`: two organizations; blobs with the header `H` (version 1, key id `[7; 8]`), with key id `[8; 8]`, with version 2 and key id `[7; 8]`, and a blob of 3 bytes. The result for `H` has every row except the first, in the order of the ids. With `limit` 1, a walk with `after` = the last id returns the same ids. 
  - `reseal_candidates_includes_disabled_and_archived`: a disabled credential, and one credential each in an archived organization, team and project, are all in the result.
- [ ] **Step 2: Add the reason to the proto** with the comment style of its neighbours, then run `(cd contracts && buf format -w)` and `moon run contracts:generate --force`. Check with `git status` that `ts/.../google/rpc/error_details_pb.ts` still exists.
- [ ] **Step 3: Run** `cd rs && cargo nextest run -p paigasus-iam --test model_registry_pg`. Expected: a compile error.
- [ ] **Step 4: Implement.** The Postgres query is one statement: `sealed_secret IS NOT NULL AND substring(sealed_secret from 1 for 9) <> $1`, `id > $2` when `after` is set, `ORDER BY id LIMIT $3`. The in-memory fake uses the same rule. TypeScript: `'from-transport'` in `presentation.ts`; `'This key changed at the same time. Load the page again.'` in `error-copy.ts`.
- [ ] **Step 5: Run** `cargo nextest run -p paigasus-proto -p paigasus-iam-core -p paigasus-iam` in `rs/`, then `moon run contracts:lint contracts:fmt ts:fmt ts:lint` and the vitest suites of `paigasus-sdk` and `gateway-console` that read the reasons. Expected: PASS.
- [ ] **Step 6: Commit** `feat(contracts): add the reason model-credential-changed (SMA-994)` for the proto, the generated files and TypeScript, and then `feat(rs): add the reseal candidate query (SMA-994)`. Each commit must build, so put `paigasus-proto/src/error.rs` in the first one.

---

### Task 4: The IAM use cases

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/models/reseal.rs` (with its unit tests)
- Modify: `application/models/{mod,sealer,credentials,events}.rs`

**Interfaces:**
- Consumes: Task 1 (`KeyId`, `BLOB_OVERHEAD`, `BLOB_VERSION`, `blob_key_id`), Task 2 (the action), Task 3 (the error and the port method).
- Produces:

```rust
pub const DEFAULT_RESEAL_PAGE: u32 = 50;
pub const MAX_RESEAL_PAGE: u32 = 100;

/// `Debug` must not show a blob; `CredentialRow` already hides it.
#[derive(Debug)]
pub struct ResealPage {
    pub recipient_key_id: KeyId,
    pub candidates: Vec<CredentialRow>,
    pub next_cursor: Option<Uuid>,
}

/// Implements `Debug` by hand: the length of the blob only.
pub struct ResealInput {
    pub scope: Prn,
    pub credential_id: Uuid,
    pub expected_generation: i64,
    pub expected_key_id: KeyId,
    pub sealed: Vec<u8>,
}

impl ModelRegistryService<I, C> {
    pub async fn list_reseal_candidates(&self, actor: &Prn, cursor: Option<Uuid>, limit: u32) -> Result<ResealPage, TenancyError>;
    /// Returns the new generation.
    pub async fn reseal_credential(&self, actor: &Prn, input: ResealInput) -> Result<i64, TenancyError>;
}
```

  - on `CredentialSealer`: `async fn recipient_key_id(&self) -> Result<KeyId, SealerError>`. `FileSealer` reads the file on each call, with the same log line as `seal` (share the read). `UnconfiguredSealer` returns `SealerError::KeyFile`.

- [ ] **Step 1: Write the failing tests** in `reseal.rs`. Use the harness pattern of `credentials.rs:355-510`, with two key pairs and a key file that the test rewrites to rotate.

| Test | Asserts |
|---|---|
| `the_list_needs_the_action_at_root` | An actor with `ReadModelRoutes` only and an `org_admin` get `Forbidden`. The repository is not read. |
| `the_list_returns_only_blobs_of_another_key_and_the_current_key_id` | Before the rotation: empty. After it: the credential. `recipient_key_id` is the new id. |
| `the_limit_is_50_by_default_and_100_at_most` | 101 candidates: limit 0 gives 50 and limit 500 gives 100, each with `next_cursor` = the last id. The last page has `next_cursor == None`. |
| `a_missing_key_file_is_internal` | Both calls return `Internal`. |
| `a_reseal_stores_the_blob_and_raises_the_generation_only` | Generation 1 becomes 2. `sealed`, `generation`, `updated_at` and `updated_by` change. Every other field is equal. A ring with only the new key opens the blob with the AAD of the stored row. |
| `a_reseal_keeps_a_disabled_credential_disabled` | The state stays `Disabled`. |
| `a_wrong_generation_or_a_wrong_old_key_id_is_changed_and_writes_nothing` | `ModelCredentialChanged` for each. The row is equal, with no audit entry. |
| `an_unknown_id_and_another_scope_are_not_found` | `ModelCredentialNotFound` for an unknown id, for another organization and for a team scope on an organization credential. |
| `a_blob_that_is_not_for_the_current_key_is_refused` | `ModelFieldInvalid { field: "sealed_blob" }` for: the old key, version 2, 56 bytes, and `MAX_SECRET_BYTES + BLOB_OVERHEAD + 1` bytes. A blob of exactly `MAX_SECRET_BYTES + BLOB_OVERHEAD` bytes is accepted. |
| `a_reseal_writes_one_audit_entry_and_no_event` | One entry: action `ResealModelCredential`, the stored scope PRN as resource, detail with `old_key_id` and `new_key_id` in hex. The JSON holds no blob, hint or canary. The outbox is empty. |
| `an_archived_scope_can_be_resealed` | An archived organization: `Ok(2)`. |

- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam -E 'test(reseal)'`. Expected: a compile error.
- [ ] **Step 3: Implement.** Both calls use `self.authorize.check(actor, Action::ResealModelCredentials, &root_prn())` first, not `owner_of`. Take the organization and the owner from `scope_of(&input.scope)` (make it `pub(super)` in `routes.rs`). The order is that of spec § 5.3: authorize, validate the blob, begin, `lock_org`, `credential_by_id_in`, compare, `upsert_credential_in`, audit, commit. Build the new row from the row that you read under the lock. Read one row more than the limit to know if there is a next page. The resource of the audit entry is the PRN built from the org and the owner of the stored row.
- [ ] **Step 4: Split `record_model_write`** into `record_model_audit` (the entry only) and the present function, which enqueues the event and then calls `record_model_audit`. Correct the docs in `mod.rs` and `events.rs`: each write sends one event, except a reseal, and why (spec § 5.4).
- [ ] **Step 5: Run** `cargo nextest run -p paigasus-iam -E 'test(models::)'`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(rs): add the reseal use cases to the model registry (SMA-994)`.

---

### Task 5: The two RPCs, the HTTP twins and the end-to-end test

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/models.proto` and the generated trees
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/models.rs`, `adapters/http/models.rs`, `adapters/http/dto.rs`
- Modify (two `unimplemented` stubs each): `paigasus-gateway/tests/support/model_iam.rs`, `paigasus-agent-host/tests/support/fake_iam.rs`, `paigasus-agent-host/src/adapters/iam/client.rs`
- Test: `rs/crates/services/paigasus-iam/tests/grpc_models.rs`, `tests/http_models.rs`; create `tests/model_reseal_e2e.rs`

**Interfaces:**
- Consumes: Task 4.
- Produces, in `ModelService`:

```proto
rpc ListResealCandidates(ListResealCandidatesRequest) returns (ListResealCandidatesResponse);
rpc ResealModelCredential(ResealModelCredentialRequest) returns (ResealModelCredentialResponse);

message ListResealCandidatesRequest {
  // The `next_cursor` of the last page. Empty for the first page.
  string cursor = 1;
  // 0 means 50. IAM uses 100 for a larger value.
  uint32 limit = 2;
}
message ResealCandidate {
  string credential_id = 1;
  string scope_prn = 2;
  ModelProvider provider = 3;
  optional string base_url = 4;
  int64 generation = 5;
  SealedSource sealed = 6;
}
message ListResealCandidatesResponse {
  // The first 8 bytes of the SHA-256 of the recipient public key that IAM seals to now.
  bytes recipient_key_id = 1;
  repeated ResealCandidate candidates = 2;
  // Empty on the last page.
  string next_cursor = 3;
}
message ResealModelCredentialRequest {
  string scope_prn = 1;
  string credential_id = 2;
  int64 expected_generation = 3;
  bytes expected_key_id = 4;
  bytes sealed_blob = 5;
}
message ResealModelCredentialResponse {
  int64 generation = 1;
}
```

- Produces, over HTTP: `GET /v1/model-credentials/reseal-candidates?cursor=&limit=` with `{recipient_key_id: hex, candidates: [{credential_id, scope_prn, provider, base_url, generation, sealed_blob: base64}], next_cursor: string|null}`; `PUT /v1/model-credentials/{credential_id}/sealed-secret` with `{scope_prn, expected_generation, expected_key_id: hex, sealed_blob: base64}` and the answer `{generation}`.

- [ ] **Step 1: Write the failing tests.**
  - `grpc_models.rs`, the descriptor walk: the method count goes from 14 to 16. `ListResealCandidates` joins the RPCs that can reach `SealedSource`. Permit exactly one more bytes field: `.paigasus.iam.v1.ListResealCandidatesResponse.recipient_key_id`, by its full name. Add a check that a bytes field with the same name in another message is still refused.
  - `grpc_models.rs`: `both_reseal_rpcs_deny_a_gateway_service_principal_and_an_org_admin` (`PermissionDenied` for `tool_policy_reader` at Root and for `org_admin`). Add both RPCs to the capability test: `Unimplemented` with `capability-disabled`.
  - `grpc_models.rs`: `a_reseal_with_a_bad_request_names_the_field`: an `expected_key_id` of 7 bytes gives `model-field-invalid` with the field `expected_key_id`; a cursor that is not a UUID gives the `InvalidUuid` error for `cursor`.
  - `http_models.rs`: a list and a reseal round trip with the exact JSON keys above; a stale generation gives 409 `model-credential-changed`; a blob that is not base64 gives 400 with the field `sealed_blob`; a key id of 15 characters gives 400 with the field `expected_key_id`; an `org_admin` gets 403.
  - In `grpc/models.rs`, `a_full_reseal_page_fits_the_tonic_default_decode_limit`: 100 candidates with a blob of 8249 bytes and the longest permitted base URL encode to less than 4 MiB (4 194 304 bytes).
  - `model_reseal_e2e.rs`, with Postgres and the real gRPC server (the `Env` harness of `grpc_models.rs`):
    1. `a_rotation_reseals_every_credential`: put five credentials with the canary keys `sk-canary-<n>` under key 1: active; disabled; and one each in an organization, a team and a project that the test then archives. Write the public key 2 into the key file. List with limit 2 until `next_cursor` is empty. For each candidate, open it with ring {1, 2}, seal it to key 2 with the generation plus 1, and call the reseal as a principal with `model_credential_resealer` at Root. Then the list is empty, and a ring with **only key 2** opens every stored blob to its canary. No audit row holds a canary.
    2. `a_replace_during_a_reseal_always_wins` (spec A3): 20 rounds of a `ReplaceModelCredentialSecret` with a new key and a reseal of the old blob at the same time. After each round, the stored blob opens to the NEW key. A reseal answers `Ok` or `Aborted` with `model-credential-changed` only.
- [ ] **Step 2: Change the proto** and correct the service comment: the RPCs that carry a sealed blob now include `ListResealCandidates`, and the two new RPCs need `ResealModelCredentials` at Root. Run `(cd contracts && buf format -w)` and `moon run contracts:generate --force`.
- [ ] **Step 3: Run** `cd rs && cargo nextest run -p paigasus-iam --test grpc_models`. Expected: a compile error (two trait methods are missing).
- [ ] **Step 4: Implement** both transports as thin adapters, with `record_grpc("Model", …)`. The HTTP JSON is built from the proto messages. Use `EnvelopeQuery` and `EnvelopeJson` for the inputs. `Debug` of the PUT body shows `<redacted>` for the blob. Correct the module docs of both files (the RPC count, and which responses carry a blob). Add the three stubs.
- [ ] **Step 5: Run** `cargo nextest run -p paigasus-iam -p paigasus-agent-host` and `cargo build --workspace --all-targets` in `rs/`, then `moon run contracts:lint contracts:fmt contracts:breaking`. Expected: PASS. If `contracts:breaking` fails only because of the worktree git directory, run buf with `--against` and `git rev-parse --git-common-dir`.
- [ ] **Step 6: Prove that the race test bites.** Remove the generation and key id comparison in `reseal.rs`, run the race test, see it fail, and restore the lines by hand.
- [ ] **Step 7: Commit** `feat(contracts): add the reseal RPCs of ModelService (SMA-994)`. The proto, the generated files, the stubs and the IAM adapters go into this one commit, because the Rust workspace does not build without them.

---

### Task 6: The run loop of the command

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/model_reseal.rs` (with its unit tests)
- Modify: `rs/crates/services/paigasus-gateway/src/application/mod.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces:

```rust
pub const USAGE: &str = "usage: paigasus-gateway model-credentials reseal --to-key-id <16 hex> --iam-credential-file <path|-> [--dry-run]";

pub enum Exit { Done, BadArgs, Stopped, Remain }          // code(): 0, 1, 2, 3
pub enum TokenSource { File(PathBuf), Stdin }
pub struct ResealArgs { pub to: KeyId, pub token: TokenSource, pub dry_run: bool }
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<ResealArgs, String>;

/// `Debug` hides the blob.
pub struct Candidate { pub scope_prn: String, pub org: Uuid, pub scope: ScopeRef, pub credential_id: Uuid,
                       pub provider: ModelProvider, pub base_url: Option<String>, pub generation: i64, pub blob: Vec<u8> }
/// A row that the adapter could not read.
pub struct BadRow { pub scope_prn: String, pub credential_id: String }
pub struct Page { pub recipient: KeyId, pub rows: Vec<Result<Candidate, BadRow>>, pub next: Option<Uuid> }
pub enum Written { Resealed, Changed, Gone }
/// Why the command stops. The text is safe to print.
pub struct Stop(pub String);

#[async_trait]
pub trait ResealIam: Send + Sync {
    async fn list(&self, cursor: Option<Uuid>) -> Result<Page, Stop>;
    async fn reseal(&self, c: &Candidate, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop>;
}

#[derive(Default)]
pub struct Summary { pub resealed: usize, pub changed: usize, pub gone: usize, pub failed: usize,
                     /// `None` when the run stopped before it knew the number.
                     pub remaining: Option<usize>,
                     /// By key id in hex; `unreadable` for a blob with a bad header.
                     pub by_old_key: BTreeMap<String, usize>, pub dry_run: bool }
impl fmt::Display for Summary;

/// Each problem goes to `err` when it occurs.
pub async fn reseal(iam: &dyn ResealIam, ring: &KeyRing, to: KeyId, dry_run: bool, err: &mut (dyn Write + Send)) -> (Summary, Exit);
```

- [ ] **Step 1: Write the failing tests** with an in-memory `ResealIam` that seals with the real library, applies the compare-and-swap, records each call, and can change its state between two calls.

| Test | Asserts |
|---|---|
| `parse_args_accepts_the_documented_forms` | A file, `-`, `--dry-run`, and an upper-case key id. |
| `parse_args_refuses_bad_input` | A missing `--to-key-id`, a missing `--iam-credential-file`, 15 hex characters, an unknown flag, a flag given two times, a flag with no value. No error text repeats the value of an unknown argument, because it can be a token. |
| `a_full_run_reseals_all_and_exits_0` | Three candidates on two pages, one disabled. `resealed == 3`, `remaining == Some(0)`, `Done`. A ring with only the new key opens each stored blob. |
| `a_second_run_finds_nothing` | All counts 0, `Done`, no write call. |
| `a_dry_run_writes_nothing` | No write call. `remaining == Some(3)`, `Remain`. With no candidate: `Done`. |
| `a_changed_and_a_deleted_credential_are_counted` | `changed == 1`, `gone == 1`, `Done` when the second list is empty. |
| `a_blob_that_does_not_open_is_reported_and_the_run_continues` | One corrupt blob and one with an unknown key id between two good ones: `resealed == 2`, `failed == 2`, `remaining == Some(2)`, `Remain`. `err` holds the scope PRN, the id, and `aad_mismatch` or `unknown_key_id`. |
| `a_bad_row_is_failed_and_does_not_panic` | A `BadRow` gives `failed == 1`; the next row is resealed. |
| `another_recipient_key_stops_the_run` | On page 1: no write call, `Stopped`, `remaining == None`. On page 2: only the rows of page 1 were written, `Stopped`. In the second list: `Stopped`. |
| `a_missing_target_key_is_bad_args` | The ring does not have `to`: `BadArgs`, with no call to IAM. |
| `a_stop_ends_the_run_and_keeps_the_counts` | A `Stop` from the second write: `resealed == 1`, `Stopped`. |
| `a_cursor_that_does_not_increase_stops_the_run` | `next` equal to the last cursor: `Stopped`. |
| `a_new_candidate_during_the_run_remains` | The fake adds an old-key blob after the first list: `remaining == Some(1)`, `Remain`. |
| `the_old_key_ids_are_counted` | Two blobs of key A and one of key B: the map holds `A: 2`, `B: 1`. |
| `no_output_holds_a_key_a_url_or_a_blob` | Canary secrets and a canary base URL in a run with every outcome above. The summary, `err` and the `Debug` of `Candidate` hold none of them. |

- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-gateway -E 'test(model_reseal)'`. Expected: a compile error.
- [ ] **Step 3: Implement** the loop of spec § 5.5. For each candidate: open, seal with the generation plus 1, open the new blob with the same ring and compare, then write. A seal failure or a different result counts as failed, with the reason `self_check`, and nothing is written. The expected key id is `blob_key_id` of the old blob. After the first pass, a non-dry run lists all pages again and sets `remaining`. A dry run sets `remaining` from its one pass. The exit is `Done` only when `remaining == Some(0)`.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the reseal loop of the gateway command (SMA-994)`.

---

### Task 7: The IAM client and the subcommand

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/adapters/model_reseal.rs`
- Modify: `adapters/mod.rs`, `adapters/policy_source/iam.rs:63-82`, `adapters/model_source/iam.rs` (visibility of `provider_of`), `src/main.rs`
- Modify: `tests/support/model_iam.rs`
- Test: create `rs/crates/services/paigasus-gateway/tests/model_reseal_cli.rs`

**Interfaces:**
- Consumes: Task 5 (the generated client), Task 6 (all), `build_channel(&IamClientConfig)`, `GatewayConfig::{load, validate}`.
- Produces:
  - `pub async fn run(args: Vec<String>, stdin: impl AsyncRead + Unpin, out: &mut (dyn Write + Send), err: &mut (dyn Write + Send)) -> Exit`
  - `pub(crate) async fn bearer_from(reader: impl AsyncRead + Unpin) -> Result<MetadataValue<Ascii>, String>`, split out of `read_service_bearer`, which keeps its behaviour
  - in the fake IAM: programmable answers for the two RPCs, and a record of each call with its `authorization` metadata

- [ ] **Step 1: Write the failing tests** in `model_reseal_cli.rs`. Each runs the **built binary** (`CARGO_BIN_EXE_paigasus-gateway`) against the fake IAM, with a config in a temporary directory and `iam.service_credential_file` set to a file with the text `gateway-credential`.

| Test | Asserts |
|---|---|
| `a_run_over_grpc_reseals_and_exits_0` | Exit 0. The summary is on stdout and stderr is empty. Each call has `Bearer operator-token`; none has `gateway-credential`. |
| `the_token_comes_from_stdin_with_a_dash` | The input `operator-token\n` gives the same header. |
| `an_empty_token_is_exit_1_with_no_call` | An empty file, and an empty stdin. |
| `a_missing_file_a_bad_config_and_a_missing_target_key_are_exit_1` | Each one, with no call to IAM. |
| `an_unavailable_iam_is_tried_three_times` | `UNAVAILABLE` for ever: 3 calls, exit 2. `UNAVAILABLE` two times and then an answer: exit 0. The same for `DEADLINE_EXCEEDED`, and for a call that hangs longer than `iam.call_timeout_ms`. |
| `other_answers_stop_at_once` | One call and exit 2 for `UNAUTHENTICATED`, `PERMISSION_DENIED`, `INTERNAL`, and `INVALID_ARGUMENT` with `model-field-invalid`. stderr has the code and the reason, and not the message of the status. |
| `unimplemented_separates_the_two_causes` | With the reason `capability-disabled`: the text names `iam.models`. Without a reason: the text says that IAM is too old. Both exit 2. |
| `changed_and_not_found_continue` | `ABORTED` with `model-credential-changed` and `NOT_FOUND` with `model-credential-not-found`: exit 0 when the second list is empty. `ABORTED` with another reason stops with 2. |
| `a_candidate_that_cannot_be_read_is_failed` | An unknown provider number, a bad scope PRN and an absent blob: `failed` is 3, exit 3. |
| `an_unknown_subcommand_prints_the_usage` | `model-credentials` alone and `model-credentials x`: exit 1 and the usage on stderr. |

- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-gateway --test model_reseal_cli`. Expected: a compile error or failed tests.
- [ ] **Step 3: Implement the adapter.** Each try has its own `tokio::time::timeout` of `iam.call_timeout_ms`; a timeout counts as `DEADLINE_EXCEEDED`. Wait 500 ms between two tries. Read the reason from the `ErrorInfo` details, as the other gateway clients do. Decide on the reason and not only on the code for `ABORTED` and `NOT_FOUND`.
- [ ] **Step 4: Implement `run`:** parse, load and validate the config, load the key ring, read the token, build the channel, call `reseal`, print the summary to `out`. A config that does not load prints a fixed text and not the error of figment, because that error can hold a value. Do not call `paigasus_logging::init`. Discard the validation warnings.
- [ ] **Step 5: Add the dispatch** to `main.rs` next to `decisions`, before `health::dispatch`, with a current-thread runtime. Update the doc comment of `main` with the exit codes.
- [ ] **Step 6: Run** `cargo nextest run -p paigasus-gateway` in `rs/`. Expected: PASS.
- [ ] **Step 7: Commit** `feat(rs): add the command model-credentials reseal to the gateway (SMA-994)`.

---

### Task 8: The runbook and the full gates

**Files:**
- Modify: `docs/ops/RUNBOOK-model-credentials.md` (sections 5, 7.1, 10 and 12.5)
- Modify: `rs/crates/services/paigasus-gateway/src/config.rs:107-108` and `gateway.toml.example`, only where the text says how a rotation ends

- [ ] **Step 1: Replace section 5** with the 8 steps of spec § 5.7, in that order. Remove the block "Step 3 has no command yet". Add:
  - the command, and this example. The token goes through stdin and is never an argument:

```sh
kubectl exec -i deploy/<gateway deployment> -- \
  /usr/local/bin/paigasus-service model-credentials reseal \
  --to-key-id <new key id> --iam-credential-file - --dry-run < ./reseal-token
```

  - the grant body with `"role_key": "model_credential_resealer"` and the Root PRN `prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000`, with a link to the service account steps of `RUNBOOK-tool-policies.md`;
  - the table of exit codes from spec § 5.5, with the sentence that exit 0 does not prove that each blob opens;
  - the warning of spec N5, the note on backups, the sentence for the admins, and the hard precondition that no IAM pod has the old key, with the command that checks it.
- [ ] **Step 2: Update the other sections.** 7.1: the row `model-credential-changed` | Aborted / 409 | the vendor key changed after the caller read it | run the command again. 10: the action `ResealModelCredentials` and its two roles in the list of callers that can read sealed blobs. 12.5: the link stays correct.
- [ ] **Step 3: Check the real deployment names** in `charts/paigasus/templates/` against each command that you wrote. Check the binary path in the Dockerfile of the services.
- [ ] **Step 4: Commit** `docs(repo): describe the reseal in the model credentials runbook (SMA-994)`.
- [ ] **Step 5: Run the full gate graph** with the exact command between the `ci-targets` markers in the root `CLAUDE.md`. Run the gates that need the other bash version directly, as that file says. Report each gate that did not run. Correct each finding, and commit.

After the PR is open, the coordinator (not a subagent) adds the comment about spec § 5.8 to SMA-1045.
