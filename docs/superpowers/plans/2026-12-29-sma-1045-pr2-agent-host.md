<!-- moon-diagnosis:ok -->
# SMA-1045 PR 2: Sealed Agent Credential in the Agent Host Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The agent host stores one sealed bearer credential for each external agent, gives the blob only to a gateway that asks for it, and can never open it.

**Architecture:** `paigasus-model-seal` gets a second sealed context for agents. The application service of the agent host seals the clear value through a port, and the repository gets only the blob and checks two numbers under its row lock. Two operator RPCs, with a right of their own at Root, let the gateway command of PR 3 reseal the blobs.

**Tech Stack:** Rust (edition 2024), tonic/prost, sea-orm and Postgres test containers, axum, buf (Rust, Python, TypeScript output), vitest, Helm.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-1045-agent-credential-design.md`, sections 4, 5, 6.1, 8.2 and 8.3 (host side), and the agent host rows of 9 and 11. PR 1 is `docs/superpowers/plans/2026-12-29-sma-1045-pr1-iam-reseal-action.md`.

## Global Constraints

- PR 2 needs a branch of its own, for example `feature/sma-1045-agent-host-credential`. The caller makes it. The branch `feature/agent-credential-iam` belongs to PR 1. PR 2 can be built without PR 1, because the host uses only the word of the action.
- Work only in `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1045`, or in the worktree that the caller names. Then change the path in the script of Task 13. Do not push. Do not use bare `git stash`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- Regenerate code only with `moon run contracts:generate --force`. Never run `buf generate` by hand.
- Dependency injection through constructors and `Arc<dyn Port>`. Ports are in the core crate or in `application/`. Adapters are in `adapters/`.
- A filtered test run sets `PAIGASUS_REQUIRE_DOCKER=1`. Without it, a test that needs Docker is skipped and counts as passed when Docker does not run.
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`. Rust edition 2024, rust-version 1.95.
- All prose, comments and docs are in ASD-STE100 Simplified Technical English.
- Commits: conventional, with the scope `rs`, `contracts`, `ts` or `repo`. Lines have at most 100 characters. No `--no-verify`. End each message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- The clear value: 1 to 4096 bytes, each byte from `0x21` to `0x7E`. The host does not trim.
- The blob: 58 to 4153 bytes. The page size of the reseal list: 0 means 50, maximum 100. At most 3 seal tries for each cause: a changed generation, and a changed key file. So one write seals at most 9 times.
- Reason numbers: 949 `AGENT_CREDENTIAL_DECISION_REQUIRED`, 950 `AGENT_CREDENTIAL_NOT_CONFIGURED`, 951 `AGENT_CREDENTIAL_SEALING_FAILED`, 952 `AGENT_CREDENTIAL_CHANGED`. PR #768 takes 948. Capability number 22. Check the numbers against `main` before the merge.
- The names `AdminError::CredentialChanged`, `InvalidCredentialField` and `CredentialConflict` belong to the vault of the hosted agents. The new names start with `AgentCredential`.
- No log line, `Debug` text, error, metric or change row holds the clear value or the blob.
- The gateway of this PR sends `accepts_sealed_credentials: false`. Only PR 3 sets it to true.
- Do not edit `CHANGELOG.md`. The release pull request writes it.

## Decisions on points that the spec leaves open or contradicts

| # | Point | Decision |
|---|---|---|
| P1 | The spec names the wire key `agents.external-credential`. The transform in `capability.rs` turns each `_` into `.`, and its grammar has no `-`. | The key is `agents.external.credential`. PR 4 must use it. |
| P2 | Spec 5.7: the test fails when `src/` names `KeyRing`. But `src/application/credentials/tests.rs` uses the `KeyRing` of `paigasus-egress-core`. | The test looks only at names that come from `paigasus_model_seal`. |
| P3 | Spec 5.2: "a new gateway always sends true". | From PR 3 on. The gateway of PR 2 cannot send a credential, so true would break the first anti-goal. |
| P4 | 500 routes with the longest blob, URL and description need about 4.2 MB. The gRPC limit of the gateway client is 4 MiB. | PR 2 corrects the comment in `config.rs`. PR 3 must raise the limit of its client. |
| P5 | The proto comment says that `changed_fields` is empty for a registration. Spec 5.6 puts `credential` there. | Change the comments. |
| P6 | A blob with a different version byte has no key id. | The list shows it, and a reseal of it gives `agent-credential-changed`. An admin sets the credential again. |
| P7 | A reseal of an unknown agent. | `agent-credential-changed`, the same as for an archived agent. |
| P8 | A new blob in a reseal with a wrong length or a key id that is not the current one. | `invalid-agent-field` with the field `sealed_blob`. IAM does the same. |

**Archived organizations.** IAM refuses `ResealAgentCredentials` at an archived organization, also for `platform_admin` (PR 1). So the host asks only at Root, `prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000`. It never asks at the organization of the agent.

**Agent egress.** IAM does not protect these RPCs: the `IsAuthorized` self-query does not read `REFUSED_FOR_AGENT_EGRESS`. The agent host has three controls today:

- gRPC: `GrpcSlot::call` refuses a marked request, before the authentication, when its method is not in `AGENT_EGRESS_ALLOWED_METHODS`.
- REST: `refuses_marked_write` in the middleware refuses each marked method that is not GET or HEAD.
- `ReadSource::AgentEgress` only reduces the view of a marked read. It protects no write.

The four new RPCs go through `GrpcSlot::call` and do **not** get an entry in the list. The two REST routes go into the existing router. The reseal list is a read, but it is refused too, because it returns blobs of all organizations. Tasks 7 and 9 test each one.

## Review Focus

1. A row with a protocol word that this binary does not know, and with a blob: the reseal list still holds it. A skipped row would let an operator remove a key that is still needed. (Task 9)
2. A credential sent with a PATCH that has no `url`, or with `remove_credential = false`: refused, and treated as nothing. Neither is silently dropped or stored. (Task 8)
3. A public key file that changes between the seal and the write: the stored blob has the new key id. (Task 7)
4. A seal between the read and the write of an admin, with a different version: `agent-version-mismatch`, not a retry. A retry would send the credential to a URL that the admin did not see. (Task 7)
5. A process log longer than the 16 KiB cap of the test helper: the canary test fails and does not pass on a cut log. (Task 11)

---

## File structure

| File | Task | Responsibility |
|---|---|---|
| `rs/crates/libs/paigasus-model-seal/src/{aad,blob,keys,lib}.rs`, `Cargo.toml`, `tests/` | 1 | The second context |
| `contracts/proto/paigasus/agents/v1/agents.proto`, `common/v1/{error,service_info}.proto`, `contracts/buf.gen.yaml`, generated code | 2 | The contract |
| `rs/crates/libs/paigasus-proto/src/{lib,error,capability}.rs`, `ts/packages/{paigasus-proto,paigasus-sdk,paigasus-discovery}` | 2 | `Debug` texts, registries |
| `rs/crates/services/paigasus-gateway/src/adapters/agent_host/source.rs`, `tests/support/agent_host.rs` | 2 | The minimum for the build |
| `AH/src/adapters/persistence/migration/m0017_add_agent_credential.rs`, `paigasus-egress-core/src/control.rs` | 3 | Storage |
| `rs/crates/libs/paigasus-agent-host-core/src/{external_agent,ports,registry}.rs` | 4 | Domain types and the port |
| `AH/src/adapters/persistence/external_agents.rs` | 4, 9 | SQL and row lock rules |
| `AH/src/application/external_agents/sealer.rs` (new) | 5 | The port `AgentCredentialSealer` |
| `AH/src/adapters/agent_credential.rs` (new) | 5 | `FileSealer`, `UnconfiguredSealer` |
| `AH/src/application/external_agents/credential.rs` (new) | 7, 8 | Clear value, intent, seal loop, set and clear |
| `AH/src/application/external_agents/reseal.rs` (new) | 9 | Reseal list and write |
| `AH/src/adapters/{grpc/external_agent_service,http/external_agents}` | 2, 6 to 9 | Transports |
| `AH/tests/no_credential_open.rs` (new), `AH/tests/boot_pg.rs` | 11 | The two proofs |
| `charts/paigasus/` | 12 | The Secret mount |
| `AH/README.md`, `docs/ops/RUNBOOK-agent-host.md` | 3, 13 | Docs |

`AH` is `rs/crates/services/paigasus-agent-host`.

---

### Task 1: The second context of the seal library

**Files:**
- Modify: `rs/crates/libs/paigasus-model-seal/src/aad.rs`, `src/blob.rs`, `src/keys.rs:188-194`, `src/lib.rs`, `Cargo.toml` (description)
- Create: `rs/crates/libs/paigasus-model-seal/tests/fixtures/model-credential-v1.hex`
- Test: `rs/crates/libs/paigasus-model-seal/tests/seal_open.rs`

**Interfaces:**
- Consumes: `seal_base`, `open_base`, `push_field`, `KeyRing`, `RecipientPublicKey`.
- Produces, all public:
  - `struct AgentCredentialAad<'a> { pub org: Uuid, pub agent_id: Uuid, pub generation: i64, pub url: &'a str }` (`Debug, Clone, Copy, PartialEq, Eq`)
  - `trait SealContext: sealed::Sealed { const INFO: &'static [u8]; fn encode(&self) -> Vec<u8>; }`
  - `fn seal_agent_credential(pk: &RecipientPublicKey, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealError>`
  - `fn open_agent_credential(ring: &KeyRing, aad: &AgentCredentialAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError>`
  - `seal`, `open`, `INFO` and `CredentialAad::encode` keep their signatures.

- [ ] **Step 1: Make the fixed blob with the unchanged code**

Add a temporary test to `seal_open.rs`, run it, put the printed hex into the fixture as one line, and delete the test. `git diff --stat -- rs/crates/libs/paigasus-model-seal/src` must be empty in this step.

```rust
#[test]
fn print_fixture() {
    println!("{}", hex(&seal(&pk1(), &aad(), SECRET).unwrap()));
}
```

Run: `cd rs && cargo test -p paigasus-model-seal --test seal_open print_fixture -- --nocapture`

- [ ] **Step 2: Write the tests**

```rust
#[test]
fn a_model_blob_made_before_the_second_context_still_opens() {
    let blob = unhex(include_str!("fixtures/model-credential-v1.hex").trim());
    assert_eq!(open(&ring(&[SK1]), &aad(), &blob).unwrap().as_str(), SECRET);
}

fn agent_aad() -> AgentCredentialAad<'static> {
    AgentCredentialAad { org: org(), agent_id: cred(), generation: 3, url: "https://a.example.com/run" }
}

#[test]
fn an_agent_blob_opens_only_with_its_exact_context() {
    let blob = seal_agent_credential(&pk1(), &agent_aad(), SECRET).unwrap();
    assert_eq!(open_agent_credential(&ring(&[SK1]), &agent_aad(), &blob).unwrap().as_str(), SECRET);
    assert_eq!(blob_key_id(&blob), Some(pk1().id()));
    for (what, changed) in [
        ("org", AgentCredentialAad { org: team(), ..agent_aad() }),
        ("agent", AgentCredentialAad { agent_id: team(), ..agent_aad() }),
        ("generation", AgentCredentialAad { generation: 2, ..agent_aad() }),
        ("path of the url", AgentCredentialAad { url: "https://a.example.com/run2", ..agent_aad() }),
    ] {
        assert!(matches!(open_agent_credential(&ring(&[SK1]), &changed, &blob), Err(OpenError::AadMismatch)), "{what}");
    }
}

#[test]
fn neither_type_opens_as_the_other() {
    let model = seal(&pk1(), &aad(), SECRET).unwrap();
    let agent = seal_agent_credential(&pk1(), &agent_aad(), SECRET).unwrap();
    assert!(matches!(open_agent_credential(&ring(&[SK1]), &agent_aad(), &model), Err(OpenError::AadMismatch)));
    assert!(matches!(open(&ring(&[SK1]), &aad(), &agent), Err(OpenError::AadMismatch)));
}

#[test]
fn the_agent_context_is_pinned() {
    assert_eq!(<AgentCredentialAad<'_> as SealContext>::INFO, b"paigasus/agent-credential/v1");
    assert_eq!(<CredentialAad<'_> as SealContext>::INFO, b"paigasus/model-credential/v1");
    let e = agent_aad().encode();
    assert_eq!(&e[..20], b"\x00\x00\x00\x10agent-credential");
    assert_eq!(e.len(), 20 + 20 + 20 + 12 + 4 + agent_aad().url.len());
}

#[test]
fn the_error_texts_name_no_type() {
    for text in [SealError::Seal.to_string(), OpenError::UnknownKeyId.to_string(), OpenError::AadMismatch.to_string(), OpenError::Format.to_string(), OpenError::Internal.to_string()] {
        assert!(!text.contains("model"), "{text}");
    }
}
```

Add to `src/blob.rs` a unit test `the_info_alone_keeps_the_types_apart`: two private test contexts with the same `encode` bytes and the two real `INFO` values do not open each other. The test above changes `INFO` and the fields together, so it does not prove `INFO` alone.

- [ ] **Step 3: Run the tests**

Run: `cd rs && cargo nextest run -p paigasus-model-seal`
Expected: FAIL, `cannot find struct AgentCredentialAad`. Comment out all tests except the first one and run again. The first one passes on the old code. Then restore all tests. No test stays commented out in step 5 or in the commit.

- [ ] **Step 4: Implement**

Move the bodies of `seal` and `open` into private generic functions `seal_with<C: SealContext>` and `open_with<C: SealContext>`. The four public functions call them. The trait is sealed by a private module. The encoding of `AgentCredentialAad`: the tag, org, agent id, generation (8 bytes, big-endian), URL, each with `push_field`. In the texts of `blob.rs` and `keys.rs`, write "sealed credential" for "sealed model credential". Update the docs of `lib.rs` and the `description`.

- [ ] **Step 5: Run the tests of the crate and its two users**

Run: `cd rs && cargo nextest run -p paigasus-model-seal && cargo check -p paigasus-iam -p paigasus-gateway --all-targets && cargo clippy -p paigasus-model-seal --all-targets -- -D warnings`
Expected: PASS. No file of IAM or the gateway changes, except a test that compares an old text.

- [ ] **Step 6: Commit** `feat(rs): add the agent credential context to the seal library (SMA-1045)`

---

### Task 2: The contract and the minimum for a green workspace

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto` (service 1198, register and update messages 1348, change action 1387, `changed_fields`, `AgentRoute` 1458, `ListAgentRoutesRequest` 1474), `contracts/proto/paigasus/common/v1/error.proto` (after 947), `service_info.proto` (after 19), `contracts/buf.gen.yaml:42`
- Modify: `rs/crates/libs/paigasus-proto/src/lib.rs:64`, `src/error.rs` (`EXPECTED_REASONS`, 186 to 190), `src/capability.rs` (`ALL` 19 to 20)
- Modify: `ts/packages/paigasus-proto/src/error.test.ts:61`, `capability.test.ts`; `ts/packages/paigasus-sdk/tests/presentation.test.ts:13`, `src/errors/presentation.ts`; `ts/packages/paigasus-discovery/src/types.ts`, `tests/vocabulary.test.ts`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/agent_host/source.rs:84,165`, `tests/support/agent_host.rs:109`
- Modify: `AH/src/adapters/grpc/external_agent_service.rs`, `AH/tests/external_agents_grpc.rs` (full `pb` literals)
- Generated: `rs/`, `py/` and `ts/` output of `contracts:generate`

**Interfaces:**
- Produces: the messages of spec 5.2 with the field numbers given there, and these:

```proto
// in ExternalAgentService. Each comment names the errors, as the other RPCs do.
rpc SetExternalAgentCredential(SetExternalAgentCredentialRequest) returns (SetExternalAgentCredentialResponse);
rpc ClearExternalAgentCredential(ClearExternalAgentCredentialRequest) returns (ClearExternalAgentCredentialResponse);
rpc ListExternalAgentCredentialsToReseal(ListExternalAgentCredentialsToResealRequest) returns (ListExternalAgentCredentialsToResealResponse);
rpc ResealExternalAgentCredential(ResealExternalAgentCredentialRequest) returns (ResealExternalAgentCredentialResponse);

message SetExternalAgentCredentialResponse { ExternalAgent agent = 1; }
message ClearExternalAgentCredentialResponse { ExternalAgent agent = 1; }
message ListExternalAgentCredentialsToResealRequest { string cursor = 1; uint32 limit = 2; }
message ExternalAgentCredentialToReseal { string agent_prn = 1; string url = 2; SealedAgentCredential sealed = 3; }
message ListExternalAgentCredentialsToResealResponse {
  // 8 bytes. Empty when the host has no public key setting.
  bytes recipient_key_id = 1;
  repeated ExternalAgentCredentialToReseal credentials = 2;
  string next_cursor = 3;
}
message ResealExternalAgentCredentialRequest { string agent_prn = 1; int64 expected_generation = 2; bytes expected_key_id = 3; bytes sealed_blob = 4; }
message ResealExternalAgentCredentialResponse { int64 generation = 1; }
```

- `ErrorReason::{AgentCredentialDecisionRequired = 949, AgentCredentialNotConfigured = 950, AgentCredentialSealingFailed = 951, AgentCredentialChanged = 952}` and `Capability::AgentsExternalCredential = 22`.

- [ ] **Step 1: Write the failing Rust tests**

In `paigasus-proto/src/lib.rs`:

```rust
#[test]
fn no_debug_text_holds_an_agent_credential_or_a_blob() {
    let secret = AgentCredentialSecret { bearer: "CANARY-VALUE".into() };
    // The blob fields are `bytes::Bytes`. Its Debug prints ASCII as text.
    let blob = b"CANARY-BLOB".to_vec();
    let sealed = SealedAgentCredential { blob: blob.clone().into(), generation: 7 };
    let row = ExternalAgentCredentialToReseal { sealed: Some(sealed.clone()), ..Default::default() };
    let write = ResealExternalAgentCredentialRequest { sealed_blob: blob.into(), expected_generation: 7, ..Default::default() };
    let set = SetExternalAgentCredentialRequest { credential: Some(secret.clone()), ..Default::default() };
    for text in [format!("{secret:?}"), format!("{set:?}"), format!("{sealed:?}"), format!("{row:?}"), format!("{write:?}")] {
        assert!(!text.contains("CANARY"), "{text}");
    }
    assert!(format!("{sealed:?}").contains("generation: 7"));
}
```

In `capability.rs`: `assert_eq!(Capability::AgentsExternalCredential.as_wire_key().as_deref(), Some("agents.external.credential"));` In `capability.test.ts`: the same key, and 21 members. Set each count from the file list.

- [ ] **Step 2: Run them**

Run: `cd rs && cargo nextest run -p paigasus-proto`
Expected: FAIL, `AgentCredentialSecret` not found.

- [ ] **Step 3: Write the protos and generate**

Copy the comments of spec 5.2 and 5.3 as short rules. Change the comment of `changed_fields` to: "Empty for an archive, for the three credential actions, and for a registration with no credential." Add three `skip_debug` entries to `buf.gen.yaml`: `AgentCredentialSecret`, `SealedAgentCredential`, `ResealExternalAgentCredentialRequest`. The row message needs none, because its blob is in `SealedAgentCredential`.

Run: `moon run contracts:generate --force && moon run contracts:lint contracts:breaking`
Expected: PASS. If `buf breaking` fails with a git error in the worktree, see `contracts/CLAUDE.md`.

- [ ] **Step 4: Make the users compile, fail closed**

- The gateway sends `accepts_sealed_credentials: false`, with a comment that names PR 3. Its test `row()` and the fake `route()` set `sealed_credential: None`. `RoutesCall` of the fake records the flag. Add the assertion `assert!(!call.accepts_sealed_credentials)` to an existing test of `source.rs` that reads the recorded call.
- The four host RPCs return `Status::unimplemented`. A register or update request that holds a credential field returns `AdminError::InvalidField("credential")`. `agent_message` sets `credential_set: false`, and `route_message` sets `sealed_credential: None`.
- Add the four reasons to `code_of` in `AH/src/adapters/grpc/status.rs`. Its last arm is `_ => Code::Internal`, so the compiler does not find a missing one: decision required gives `InvalidArgument`, not configured `FailedPrecondition`, sealing failed `Unavailable`, changed `Aborted`.
- Add the reasons to `presentation.ts` as `'from-transport'`.

- [ ] **Step 5: Test the fail-closed state**

Add `a_credential_is_refused_and_not_dropped` to `external_agents_grpc.rs`. A registration with `credential` gives `InvalidArgument` and stores no agent. Tasks 7 and 8 replace this test.

Run: `cd rs && cargo check --workspace --all-targets && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-proto -p paigasus-gateway -p paigasus-agent-host --features paigasus-agent-host/test-model -E 'not binary(/_nats$/)'`
Run: `moon run paigasus-proto-ts:test paigasus-sdk-ts:test paigasus-discovery-ts:test paigasus-proto-py:test && moon run :typecheck`
Expected: PASS. Use `moon query projects` if a project id is different.

- [ ] **Step 6: Commit** `feat(contracts): add the sealed credential of external agents (SMA-1045)`

---

### Task 3: Migration m0017

**Files:**
- Create: `AH/src/adapters/persistence/migration/m0017_add_agent_credential.rs`
- Modify: `AH/src/adapters/persistence/migration/mod.rs:20,47`, `rs/crates/libs/paigasus-egress-core/src/control.rs:25,357`
- Modify: `AH/tests/schema_pg.rs`, `AH/tests/outbox_schema_pg.rs:151`, `AH/tests/memory_pg.rs:399`
- Modify: `AH/README.md` (m0016 section 936, m0015 note 992, sidecar 2313), `rs/crates/services/paigasus-egress-proxy/README.md:11`, `egress-proxy.toml.example:6`, `docs/ops/RUNBOOK-agent-host.md` (1213-1239, 1470-1475)

**Interfaces:**
- Produces: the columns `agent_external.credential_blob bytea NULL` and `credential_generation bigint NOT NULL DEFAULT 0`. `REQUIRED_MIGRATION = "m0017_add_agent_credential"`.

- [ ] **Step 1: Write the failing tests in `schema_pg.rs`**

- `m0017_limits_the_length_of_a_credential_blob`: with one external agent, `UPDATE agent_external SET credential_blob = decode(repeat('00', N), 'hex')` works for N 58 and 4153, and fails for 0, 57 and 4154. The error names `agent_external_credential_blob_length`. A new row has the generation 0 and a NULL blob.
- `the_manual_rollback_of_m0017_in_the_readme_works`: the form of the m0016 test at line 1624. Before the block, insert one change row for each of `register`, `set_credential`, `clear_credential` and `reseal_credential`. After it, only `register` stays, the two columns are gone, the agent stays, and `up` applies m0017 again.

- [ ] **Step 2: Correct the counts**

Each `Migrator::down(&db, Some(n))` becomes `Some(n + 1)`, and its message also names m0017: `schema_pg.rs` lines 168, 323, 361, 443, 524, 609, 773, 791, 1286, 1343, 1381, 1401 and 1522, `outbox_schema_pg.rs:151` and `memory_pg.rs:399`. The `up` counts do not change. `m0017_unknown` (631-645) becomes `m0018_unknown`. The m0016 README test first runs the m0017 block, because the section of m0016 now says that.

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test schema_pg --test outbox_schema_pg --test memory_pg`
Expected: FAIL. The two new tests fail, and the `down` tests go one migration too far.

- [ ] **Step 3: Implement**

`up` is one statement: `ALTER TABLE agent_external ADD COLUMN credential_blob bytea CONSTRAINT agent_external_credential_blob_length CHECK (octet_length(credential_blob) BETWEEN 58 AND 4153), ADD COLUMN credential_generation bigint NOT NULL DEFAULT 0`. `down` has two: delete the change rows with the three words, then drop the two columns.

The README section `#### m0017: the credentials of the external agents` says: the block loses the credentials, an admin must set them again, and the change rows with the three words go away because an older host cannot read a list that holds them. Its SQL block:

```sql
BEGIN;
DELETE FROM agent_change WHERE action IN ('set_credential', 'clear_credential', 'reseal_credential');
ALTER TABLE agent_external DROP COLUMN credential_blob, DROP COLUMN credential_generation;
DELETE FROM agent_host_migrations WHERE version = 'm0017_add_agent_credential';
COMMIT;
```

In the README and the runbook, each sentence that names m0016 as the last migration names m0017. Add the section "Upgrade order for migration m0017" to the runbook: IAM of PR 1 first, then the host, then the sidecar.

- [ ] **Step 4: Run**

Run the command of step 2, then `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-egress-core -p paigasus-egress-proxy`.
Expected: PASS.

- [ ] **Step 5: Commit** `feat(rs): add the credential columns of external agents (SMA-1045)`

---

### Task 4: Domain types and the repository rules

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/external_agent.rs`, `ports.rs:291`, `registry.rs:229`
- Modify: `AH/src/adapters/persistence/external_agents.rs`, `AH/src/application/agents/error.rs`, `AH/src/adapters/http/agents/error.rs`, `AH/src/adapters/grpc/status.rs`, `AH/src/application/external_agents/mod.rs`, `AH/src/adapters/grpc/external_agent_service.rs`
- Test: `AH/tests/external_agents_pg.rs`, `AH/tests/support/external.rs`

**Interfaces:**
- Consumes: the columns of Task 3, the reasons of Task 2.
- Produces, in `external_agent.rs`:

```rust
/// A sealed credential. `Debug` shows the length only.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedBlob(Vec<u8>);            // new(Vec<u8>), as_bytes(&self) -> &[u8]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCredential { pub blob: SealedBlob, pub expected_generation: i64 }
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CredentialChange { #[default] Keep, Set(NewCredential), Remove }
// ExternalAgentRecord gets: pub credential_blob: Option<SealedBlob>, pub credential_generation: i64
// ChangeAction gets: SetCredential "set_credential", ClearCredential "clear_credential", ResealCredential "reseal_credential"
```

- Produces, in the port `ExternalAgentRegistry`:

```rust
async fn register(&self, id: &AgentId, label: &str, fields: &ExternalAgentFields, credential: Option<&SealedBlob>, max_active: u32, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError>;
async fn update(&self, id: &AgentId, version: Option<u64>, patch: &ExternalAgentPatch, credential: &CredentialChange, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError>;
async fn set_credential(&self, id: &AgentId, version: u64, credential: &NewCredential, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError>;
async fn clear_credential(&self, id: &AgentId, version: u64, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError>;
```

- Produces: `RegistryError::{AgentCredentialDecisionRequired, AgentCredentialChanged}`, and `AdminError::{AgentCredentialDecisionRequired, AgentCredentialNotConfigured, AgentCredentialSealingFailed, AgentCredentialChanged}`.
- Produces: `ExternalAgentView { record, address_redacted, credential_set: bool }`. `ExternalAgentView::new` takes the blob out of `record`, so no transport can show it.

- [ ] **Step 1: Write the failing repository tests**

In `external_agents_pg.rs`. `blob(n: u8)` is `SealedBlob::new(vec![n; 58])`. `numbers(&r)` is `(r.version, r.route_generation, r.credential_generation, r.credential_blob.is_some())`.

| Test | Assertions |
|---|---|
| `a_credential_write_changes_the_numbers_of_the_spec` | register with a blob `(1,1,1,true)`; set `(2,2,2,true)`; clear `(3,3,2,false)`; set again with expected generation 2 `(4,4,3,true)`; archive `(4,4,3,false)` |
| `a_clear_with_no_credential_changes_nothing` | the record is equal, and no change row is added |
| `a_url_change_needs_a_decision_when_a_credential_is_stored` | each row of the table of spec 5.3 with a URL in the patch, as `(stored, new url, change) -> result and numbers`. Include a change of only the path. |
| `set_and_clear_check_archived_then_version_then_generation` | archived gives `Archived` also with a wrong version; a wrong version gives `VersionMismatch` also with a wrong generation; a wrong generation alone gives `AgentCredentialChanged`. Nothing is written. |
| `a_disable_keeps_the_blob` | the blob and `credential_generation` are equal before and after |
| `a_credential_change_keeps_the_last_health_result` | the observation row does not change with set or clear |
| `the_change_rows_of_a_credential` | the actions and `changed_fields` below. `SELECT row_to_json(c)::text FROM agent_change c` holds neither the hex of a blob nor of a key id. |

The change rows: set `set_credential` with `[]`; clear `clear_credential` with `[]`; register with a blob `register` with `["credential"]`; URL and new credential `update` with `["credential", "url"]`; the same URL and a new credential `update` with `["credential"]`; URL change with no stored credential and `Remove` `update` with `["url"]`; archive `archive` with `[]`.

- [ ] **Step 2: Run**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test external_agents_pg`
Expected: FAIL to compile, `SealedBlob` not found.

- [ ] **Step 3: Implement**

- `external_select!` also reads the two columns. `INSERT_EXTERNAL_SQL` gets the blob and the generation (1 with a blob, else 0).
- `ARCHIVE_SQL` stays. A second statement sets `credential_blob = NULL` in the same transaction.
- `update` decides in this order under the lock: archived, version, then the change. `url_changes = new.url != current.fields.url`:

```rust
let had = current.credential_blob.is_some();
let touched = match credential {
    CredentialChange::Keep if had && url_changes => return Err(RegistryError::AgentCredentialDecisionRequired),
    CredentialChange::Keep => false,
    CredentialChange::Set(new) if new.expected_generation != current.credential_generation => return Err(RegistryError::AgentCredentialChanged),
    CredentialChange::Set(_) => true,
    CredentialChange::Remove => had,
};
```

- When `touched`, add `credential` to the sorted `changed` list. `route_generation` rises by 1 when `diff.route || touched`, never by 2. The write ends with no change only when `changed` is empty.
- One private function writes the two columns for set, clear, update and archive, so the number rules are in one place. `set_credential` and `clear_credential` use `lock`, `BUMP_VERSION_SQL` and `record_change`.
- Map the registry errors in `From<RegistryError>`. In `parts()` of `http/agents/error.rs`: 400 `agent-credential-decision-required`, 400 `agent-credential-not-configured`, 503 `agent-credential-sealing-failed`, 409 `agent-credential-changed`, each with a fixed text. Extend `all_errors()` with its `expected` list, the registry test and the table test.
- The service passes `None` and `CredentialChange::Keep` for now. Map the three change actions in the `change_message` match.

- [ ] **Step 4: Run**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host -E 'binary(external_agents_pg) or binary(agent_kind_pg) or binary(external_agents_grpc) or binary(external_agents_http) or kind(lib)'`
Expected: PASS. A new statement that reads `agent` names the kind and has a case in `agent_kind_pg.rs`.

- [ ] **Step 5: Commit** `feat(rs): store the sealed credential of an external agent (SMA-1045)`

---

### Task 5: The setting and the sealer

**Files:**
- Create: `AH/src/application/external_agents/sealer.rs`, `AH/src/adapters/agent_credential.rs`
- Modify: `AH/src/adapters/mod.rs`, `AH/src/config.rs:181-194,1501,1925`, `AH/agent-host.toml.example:73`, `AH/README.md` (config table)
- Modify: `AH/Cargo.toml`, `rs/Cargo.lock`, `AH/moon.yml`, `rs/crates/services/paigasus-egress-proxy/moon.yml`

**Interfaces:**
- Consumes: `AgentCredentialAad`, `seal_agent_credential`, `RecipientPublicKey::read_file`, `KeyId`.
- Produces:

```rust
// application/external_agents/sealer.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealerError { NotConfigured, KeyFile, Seal }        // each with a fixed text
#[async_trait]
pub trait AgentCredentialSealer: Send + Sync {
    async fn seal(&self, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError>;
    async fn recipient_key_id(&self) -> Result<KeyId, SealerError>;
}
// adapters/agent_credential.rs
pub struct FileSealer { /* path: PathBuf */ }                 // new(PathBuf)
pub struct UnconfiguredSealer;
pub fn sealer_of(config: &ExternalAgentsConfig) -> Arc<dyn AgentCredentialSealer>;
// config.rs
pub struct ExternalAgentsConfig { pub max_per_org: u32, pub recipient_public_key_file: Option<PathBuf> }  // no longer Copy
```

- `From<SealerError> for AdminError`: `NotConfigured` gives `AgentCredentialNotConfigured`, the other two give `AgentCredentialSealingFailed`.

- [ ] **Step 1: Write the failing tests**

In `adapters/agent_credential.rs`, follow the four tests of `rs/crates/services/paigasus-iam/src/application/models/sealer.rs`. They hold only the public keys of RFC 7748, never a private key:

- `the_file_is_read_again_for_each_seal`: seal, write the second key into the file, seal; `blob_key_id` is the first key and then the second key. `recipient_key_id` follows too.
- `a_missing_file_and_a_31_byte_file_give_key_file`: both give `SealerError::KeyFile`. The log holds the path and `kind="io"` or `kind="length"`, and not the secret.
- `no_setting_refuses_a_seal_and_a_key_id`: both give `SealerError::NotConfigured`.
- `sealer_of_follows_the_setting`.

In `config.rs`: `the_recipient_public_key_file_must_be_absolute`. `Some("relative.pub")` and `Some("")` give an error whose text names `external_agents.recipient_public_key_file` and not the value. An absolute path to a missing file is valid. The environment variable `AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE` sets the field.

- [ ] **Step 2: Run**

Run: `cd rs && cargo nextest run -p paigasus-agent-host --lib agent_credential recipient_public_key`
Expected: FAIL to compile.

- [ ] **Step 3: Implement**

- `cargo add` is not necessary: put `paigasus-model-seal = { workspace = true }` into `[dependencies]`.
- `AH/moon.yml`: add `'paigasus-model-seal-rs'` to `dependsOn` and the two lines `/rs/crates/libs/paigasus-model-seal/src/**/*` and `/rs/crates/libs/paigasus-model-seal/Cargo.toml` to `upstreams`. Add the same two `upstreams` lines to the egress proxy, because its closure holds the agent host.
- A wrong path stops the start. A missing file does not: hosted agents do not need it.
- The comment of `max_per_org` says today that 500 routes stay below 4 MiB. Write instead that 500 routes with the longest credential, URL and description can exceed 4 MiB, and that the client must permit more.

- [ ] **Step 4: Run**

Run: `cd rs && cargo nextest run -p paigasus-agent-host --lib && cargo machete && /bin/bash ../ci/affected-graph/run.sh`
Expected: PASS. No expected set names only the users of the seal crate, so `run.sh` needs no change. If a row fails, read its diff and correct that set only.

- [ ] **Step 5: Commit** `feat(rs): add the public key setting of agent credentials (SMA-1045)`

---

### Task 6: The routes with and without the flag

This task comes before each write path. So no commit gives an old gateway the route of an agent that has a stored credential. A route that the gateway already has stays for 30 s, or 300 s when it cannot load (spec 5.2).

**Files:**
- Modify: `AH/src/application/external_agents/mod.rs` (`AgentRoutes::list`), `AH/src/adapters/grpc/external_agent_service.rs` (`route_message`), `AH/src/main.rs:1295`, `rs/crates/libs/paigasus-observability/src/names.rs:233`, `docs/ops/RUNBOOK-agent-host.md:282`, `AH/README.md:921-925`
- Test: `AH/tests/external_agents_grpc.rs`

**Interfaces:**
- Produces: `AgentRoutes::list(&self, caller: &Caller, org: Uuid, accepts_sealed: bool) -> Result<Vec<ExternalAgentRecord>, AdminError>`.

- [ ] **Step 1: Write the failing test**

`a_route_with_a_credential_needs_the_flag`. Store agent `plain` and agent `sealed` (blob `vec![9; 58]`) through the registry. Use the metrics recorder of the test in `external_agents_pg.rs:337` for the counter.

```rust
let old = routes(&mut c, false).await;
assert_eq!(labels(&old), ["plain"]);
assert_eq!(skipped(), 1, "one agent, one answer");
let new = routes(&mut c, true).await;
assert_eq!(labels(&new), ["plain", "sealed"]);
assert_eq!(new[0].sealed_credential, None);
assert_eq!(new[1].sealed_credential, Some(pb::SealedAgentCredential { blob: vec![9; 58].into(), generation: 1 }));
assert_eq!(skipped(), 1, "the new gateway loses no route");
```

- [ ] **Step 2: Run**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test external_agents_grpc a_route_with`
Expected: FAIL, the first list holds `sealed`.

- [ ] **Step 3: Implement**

The service filters the records after `registry.routes`. For each agent that it leaves out, it adds 1 to `AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL` and logs a warning with the org and the agent id. The help text and the docs of the metric name the two causes.

- [ ] **Step 4: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test external_agents_grpc --test external_agents_pg`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(rs): give a sealed credential only to a gateway that asks for it (SMA-1045)`

---

### Task 7: Set and clear

**Files:**
- Create: `AH/src/application/external_agents/credential.rs`
- Modify: `AH/src/application/external_agents/mod.rs`, `AH/src/main.rs:1049-1058`, `AH/src/adapters/grpc/external_agent_service.rs`, `AH/src/adapters/http/external_agents/{mod,dto}.rs`
- Test: `AH/tests/external_agents_grpc.rs`, `external_agents_http.rs`, unit tests in `credential.rs`

**Interfaces:**
- Consumes: `AgentCredentialSealer` (Task 5), `set_credential` and `clear_credential` (Task 4).
- Produces:

```rust
/// The clear value. `Debug` shows no value.
pub struct ClearCredential(Zeroizing<String>);
impl ClearCredential { pub fn parse(raw: String) -> Result<Self, AdminError>; pub(crate) fn expose(&self) -> &str }
const MAX_SEAL_TRIES: usize = 3;
impl ExternalAgentAdmin {
    pub fn new(registry: Arc<dyn ExternalAgentRegistry>, iam: Arc<dyn Iam>, ids: Arc<dyn IdSource>, sealer: Arc<dyn AgentCredentialSealer>, max_per_org: u32) -> Self;
    pub async fn set_credential(&self, caller: &Caller, agent: ResourceKey, version: u64, raw: String) -> Result<ExternalAgentView, AdminError>;
    pub async fn clear_credential(&self, caller: &Caller, agent: ResourceKey, version: u64) -> Result<ExternalAgentView, AdminError>;
    /// Seals for the generation after `stored_generation`, to the key that the file holds now.
    async fn seal_for(&self, id: &AgentId, url: &str, stored_generation: i64, secret: &ClearCredential) -> Result<NewCredential, AdminError>;
}
```

- `writable` returns the `ExternalAgentRecord`, not only the id.
- REST: `PUT /v1/external-agents/{agent}/credential` with `CredentialBody { version: u64, credential: String }`, and `DELETE` with `?version=`. Answers get `credential_set`.

- [ ] **Step 1: Write the failing tests**

Unit test of the value, in `credential.rs`:

```rust
#[test]
fn the_value_has_1_to_4096_visible_ascii_bytes() {
    for ok in ["a", "!~", &"x".repeat(4096)] {
        assert_eq!(ClearCredential::parse(ok.to_owned()).unwrap().expose(), ok);
    }
    for bad in ["", " a", "a ", "Bearer x", "a\n", "a\u{7f}", "é", &"x".repeat(4097)] {
        assert_eq!(ClearCredential::parse(bad.to_owned()).err(), Some(AdminError::InvalidField("credential")), "{bad:?}");
    }
    assert!(!format!("{:?}", ClearCredential::parse("CANARY".into()).unwrap()).contains("CANARY"));
}
```

Service tests in `external_agents_grpc.rs`. `serve` gets a sealer argument. `OpenSealer` is a test sealer that holds a `KeyRing`, so a test can open the stored blob. The host gets a sealer with public keys only. The `KeyRing` stays in a separate object of the test (spec 5.7).

- `a_set_credential_opens_with_the_context_of_the_agent`: the stored blob opens with org, agent id, generation 1 and the stored form of the URL. Register the URL as `HTTPS://Agent.Example.com:443/run`, to prove the stored form. A second set has generation 2, and the first blob does not open with generation 2. The answer has `credential_set = true`.
- `a_blob_of_one_agent_does_not_open_for_a_second_agent`: the second agent has the same URL.
- `a_reseal_between_the_read_and_the_write_is_not_lost`: a sealer double raises `credential_generation` with SQL during its first `seal`. The set succeeds with one more seal, and the final generation is the raised one plus 1. A double that raises it in each `seal` gives `Aborted` with `agent-credential-changed` after 3 seals.
- `a_url_change_during_a_set_is_a_version_mismatch`: a double changes the URL and the version during `seal`. The answer is `agent-version-mismatch`, with 1 seal.
- `a_key_that_changes_after_the_seal_is_used`: a double gives a new key id after the first seal. The stored blob has the new key id.
- `a_set_needs_the_setting_and_a_clear_does_not`: with `UnconfiguredSealer`, set gives `FailedPrecondition` with `agent-credential-not-configured`; clear works. An archived agent gives `agent-archived` for both. A key file that is missing gives `Unavailable` with `agent-credential-sealing-failed`.
- Extend `call_all` with set and clear, marked as writes.
- `a_marked_credential_write_is_refused_before_iam`: marked `SetExternalAgentCredential` and `ClearExternalAgentCredential` give `PermissionDenied`. The stub IAM has no call, and the row does not change.

HTTP tests in `external_agents_http.rs`:

- `put_and_delete_of_the_credential`: 200 with `credential_set` true, then false. `DELETE` with no `version` gives 400 and changes nothing.
- `a_marked_credential_write_is_refused`: `PUT` and `DELETE` with the marker give 403 and change nothing.
- `a_refused_body_does_not_repeat_the_value`: send `{"version":1,"credential":["CANARY-1045"]}`, `{"version":1,"credentialx":"CANARY-1045"}` and `{"version":"CANARY-1045","credential":"x"}`. Each answer is 400 and holds no `CANARY-1045`. Capture the log at TRACE level and search it too.

- [ ] **Step 2: Run**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --lib --test external_agents_grpc --test external_agents_http`
Expected: FAIL to compile, `ExternalAgentAdmin::new` takes 4 arguments.

- [ ] **Step 3: Implement**

The order of a set: right, value, archived, version, seal, write. The archived and version checks before the seal give the correct answer on a host with no setting. The two loops:

```rust
// set_credential, after the right and the value
for _ in 0..MAX_SEAL_TRIES {
    let new = self.seal_for(&row.id, &row.fields.url, row.credential_generation, &secret).await?;
    match self.registry.set_credential(&row.id, version, &new, &author).await {
        Err(RegistryError::AgentCredentialChanged) => row = self.current(&row.id).await?,   // reads the row again
        done => return Ok(written("SetExternalAgentCredential", caller, done?)),
    }
}
Err(AdminError::AgentCredentialChanged)

// seal_for
for _ in 0..MAX_SEAL_TRIES {
    let blob = self.sealer.seal(&aad, secret.expose()).await?;
    if blob_key_id(&blob) == Some(self.sealer.recipient_key_id().await?) {
        return Ok(NewCredential { blob: SealedBlob::new(blob), expected_generation: stored_generation });
    }
}
Err(AdminError::AgentCredentialChanged)
```

The write sends the `version` of the caller and never the version of the row that was read again. The two RPCs use `GrpcSlot::call`. Do not add them to `AGENT_EGRESS_ALLOWED_METHODS`. `CredentialBody` has a hand-written `Debug`. A set request with no `credential` message gives `invalid-agent-field` with the field `credential`. `written` gets the field `credential_generation`. `main.rs` passes `sealer_of(&config.external_agents)`.

- [ ] **Step 4: Run** the command of step 2. Expected: PASS.

- [ ] **Step 5: Commit** `feat(rs): set and clear the credential of an external agent (SMA-1045)`

---

### Task 8: Register and update with a credential

**Files:**
- Modify: `AH/src/application/external_agents/{mod,credential}.rs`, `AH/src/adapters/grpc/external_agent_service.rs`, `AH/src/adapters/http/external_agents/{mod,dto}.rs`
- Test: `AH/tests/external_agents_grpc.rs`, `external_agents_http.rs`

**Interfaces:**
- Consumes: `seal_for`, `CredentialChange`.
- Produces:

```rust
/// What an update says about the credential. A hand-written `Debug` shows no value.
#[derive(Default)]
pub enum CredentialIntent { #[default] Nothing, Set(String), Remove }
pub async fn register(&self, caller: &Caller, org: Uuid, label: &str, fields: ExternalAgentFields, credential: Option<String>) -> Result<ExternalAgentView, AdminError>;
pub async fn update(&self, caller: &Caller, agent: ResourceKey, version: u64, patch: ExternalAgentPatch, credential: CredentialIntent) -> Result<ExternalAgentView, AdminError>;
```

- [ ] **Step 1: Write the failing tests**

- gRPC `each_row_of_the_url_change_table`: the seven rows of spec 5.3 through the RPC, with `OpenSealer`. For "new credential", the stored blob opens with the **new** URL and not with the old one. The refused rows change nothing: compare the complete agent before and after.
- gRPC `the_same_url_in_a_different_case_is_a_set`: `HTTPS://AGENT.example.com:8443/run` with a new credential. The answer has version 2, route generation 2, the same URL, and one `update` row with `["credential"]`.
- gRPC `an_update_with_no_url_does_not_take_a_credential`: a new credential, and `remove_credential = true`, each with only a `description`. Both give `invalid-agent-field` with the field `credential`, and the description does not change. `remove_credential = false` with only a `description` changes the description and keeps the credential.
- gRPC `a_register_with_a_credential`: the blob opens with generation 1, and the numbers are 1 and 1. With `UnconfiguredSealer`, the answer is `agent-credential-not-configured`, and no agent exists. An empty message gives `invalid-agent-field`.
- HTTP `the_patch_body_has_three_credential_states`: a string sets, `null` removes, an absent field on a URL change gives 400 `agent-credential-decision-required`.
- HTTP: repeat the canary bodies of Task 7 for `POST` and `PATCH`.
- Remove `a_credential_is_refused_and_not_dropped` of Task 2.

- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test external_agents_grpc --test external_agents_http`. Expected: FAIL.

- [ ] **Step 3: Implement**

The order of an update: right, `checked_patch`, the `url` rule for the intent, the value, archived, version, seal, write. The seal uses the checked URL of the patch, not the stored one. The retry loop is the one of Task 7: move it into one private function with a closure for the write, so the two paths share it. The repository makes the decision check, because only it sees the row under the lock.

In the PATCH body, `credential` is `Option<Option<String>>` with `#[serde(default, deserialize_with = "present")]`. `present` maps each value that is present to `Some(..)`. In the register body, `null` is the same as absent. `RegisterBody` and `UpdateBody` get a hand-written `Debug`.

- [ ] **Step 4: Run** the command of step 2 and `cargo nextest run -p paigasus-agent-host --lib`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(rs): take a credential in the registration and the URL change (SMA-1045)`

---

### Task 9: The two reseal RPCs

**Files:**
- Create: `AH/src/application/external_agents/reseal.rs`
- Modify: `AH/src/application/auth.rs`, `rs/crates/libs/paigasus-agent-host-core/src/{external_agent,ports}.rs`, `AH/src/adapters/persistence/external_agents.rs`, `AH/src/adapters/grpc/external_agent_service.rs`, `AH/tests/support/stub_iam.rs:210`
- Test: `AH/tests/external_agents_grpc.rs`, `external_agents_pg.rs`, `agent_kind_pg.rs`, unit tests in `auth.rs`

**Interfaces:**
- Consumes: `recipient_key_id` (Task 5). IAM must know `ResealAgentCredentials` (PR 1); this task needs only the word.
- Produces:

```rust
// core
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealCandidate { pub agent: AgentId, pub url: String, pub blob: SealedBlob, pub generation: i64 }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealWrite { pub agent: AgentId, pub expected_generation: i64, pub expected_key_id: [u8; 8], pub blob: SealedBlob }
// port. `header` is the version byte and the current key id. `None` selects each blob.
async fn reseal_candidates(&self, header: Option<[u8; 9]>, after: Option<Uuid>, limit: u32) -> Result<Vec<ResealCandidate>, RegistryError>;
async fn reseal_credential(&self, write: &ResealWrite, author: &ChangeAuthor) -> Result<i64, RegistryError>;
// auth.rs
pub(crate) const RESEAL_AGENT_CREDENTIALS_ACTION: &str = "ResealAgentCredentials";
/// Asks IAM about the Root node. The scope of an API key is not a rule here.
pub(crate) async fn authorize_root(iam: &dyn Iam, caller: &Caller, action: &'static str) -> Result<(), AuthError>;
// reseal.rs
pub struct ResealPage { pub recipient_key_id: Option<KeyId>, pub candidates: Vec<ResealCandidate>, pub next_cursor: Option<Uuid> }
impl ExternalAgentAdmin {
    pub async fn reseal_candidates(&self, caller: &Caller, cursor: Option<Uuid>, limit: u32) -> Result<ResealPage, AdminError>;
    pub async fn reseal_credential(&self, caller: &Caller, write: ResealWrite) -> Result<i64, AdminError>;
}
```

- Test helper: `StubIam::granting_at_root(self, actions: &'static [&'static str]) -> Self`. It permits the actions only for the Root PRN and answers false for each organization. This is the answer of IAM when the organization is archived.

- [ ] **Step 1: Write the failing tests**

gRPC, each with a caller key whose scope is one organization:

- `the_reseal_asks_only_at_root`: a stub with `granting_at_root(&["ResealAgentCredentials"])`. The agents are in two organizations, and IAM refuses the question at both, as for an **archived organization**. The list holds both blobs, and a write to each one succeeds. Then assert on the recorded questions:

```rust
let asked: Vec<_> = c.iam.self_query_args().into_iter().map(|(_, action, node)| (action, node)).collect();
assert!(!asked.is_empty());
assert!(asked.iter().all(|q| *q == ("ResealAgentCredentials".into(), "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".into())), "{asked:?}");
```

- `the_reseal_needs_its_own_right`: a caller with `ManageExternalAgents` on the organization, and a caller with `ResealModelCredentials` at Root, get `PermissionDenied` from both RPCs. The list gives no blob.
- `an_iam_that_does_not_know_the_action_stops_only_the_reseal`: the self-query fails with the reason `InvalidAction`. Both RPCs give `Unavailable`, as for the other new actions.
- `a_marked_reseal_call_is_refused_before_iam`: both RPCs with the marker give `PermissionDenied`, and the stub IAM has no call.
- `the_reseal_list_holds_each_blob_that_is_not_for_the_current_key`: agents with the old key id, the current key id, version byte 2 with the current key id, a disabled agent with the old key id, an archived agent and an agent with no credential. The list holds exactly the first, third and fourth, in the order of the ids. `recipient_key_id` is the current one.
- `the_reseal_list_holds_a_row_with_an_unknown_word`: remove the CHECK of `protocol`, store `protocol = 'new'` with an old blob. The list holds it.
- `the_reseal_list_has_pages`: 3 rows with `limit` 2 give 2 and 1 rows with a cursor and then an empty cursor. A bad cursor gives `invalid-cursor`. Unit test: limit 0 is 50, and 101 is 100.
- `with_no_setting_each_blob_is_a_row`: an empty `recipient_key_id` and each blob. A write gives `agent-credential-not-configured`. With no blob, the list is empty. A missing key file gives `agent-credential-sealing-failed`, never an empty list.
- `a_reseal_changes_only_the_blob_and_its_generation`: version, route generation, `updated_at`, URL and observation stay. The generation is +1. The change row is `reseal_credential`, with the principal of the operator, the unchanged version and no key id.
- `a_reseal_refuses_an_old_view`: a wrong generation, a wrong key id, an archived agent, a cleared credential and an unknown agent each give `Aborted` with `agent-credential-changed`. A new blob of 57 or 4154 bytes, or with a key id that is not the current one, gives `invalid-agent-field` with the field `sealed_blob`. An `expected_key_id` that has not 8 bytes gives the field `expected_key_id`. Nothing is written.
- `a_set_and_a_reseal_in_each_order`: set and then a reseal with the old view gives `agent-credential-changed`, and the value of the admin stays. A reseal and then a set with the version from before the reseal succeeds.

- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test external_agents_grpc --test agent_kind_pg reseal`. Expected: FAIL to compile.

- [ ] **Step 3: Implement**

- `reseal_candidates` reads only `org_id`, `agent_id`, `url`, `credential_blob` and `credential_generation`, joined with `agent` for the kind. It parses no word. The condition is `x.credential_blob IS NOT NULL AND ($1::bytea IS NULL OR substring(x.credential_blob FROM 1 FOR 9) <> $1) AND ($2::uuid IS NULL OR x.agent_id > $2) ORDER BY x.agent_id LIMIT $3`. The service asks for one row more than the page.
- `reseal_credential` runs `LOCK_SQL`, then a small SELECT of the blob, the generation and the version. It compares the generation and `blob_key_id(stored) == Some(expected)`. No row, a NULL blob or a difference gives `AgentCredentialChanged`. It does not run `BUMP_VERSION_SQL` and does not touch `route_generation`. `record_change` must take the id and the version, not a complete record.
- `authorize_root` is `self_query` with the Root PRN. Take the common part of `self_query` into one function with a resource PRN. Say in the comment why the organization is never asked: IAM refuses this write at an archived organization.
- The two RPCs use `GrpcSlot::call`, and are not in `AGENT_EGRESS_ALLOWED_METHODS`. They have no REST route. Extend `call_all`.
- Replace the last `Status::unimplemented`.

- [ ] **Step 4: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --lib --test external_agents_grpc --test external_agents_pg --test external_agents_http --test agent_kind_pg`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(rs): add the reseal calls for agent credentials (SMA-1045)`

---

### Task 10: The capability

**Files:**
- Modify: `AH/src/adapters/http/service_info.rs`, `AH/tests/ingress_http.rs:461-486`, `AH/tests/boot_pg.rs:745,803,884`, `docs/ops/RUNBOOK-agent-host.md:1425-1454`, `AH/README.md:666,1570`

**Interfaces:**
- Produces: `Served { grpc, approvals, memory, external_credential: bool }`. `from_config` sets it from `external_agents.recipient_public_key_file.is_some()`.

- [ ] **Step 1: Write the failing test** in `service_info.rs`:

```rust
#[test]
fn the_credential_capability_needs_the_setting_and_the_listener() {
    let served = |grpc, external_credential| Served { grpc, approvals: false, memory: false, external_credential };
    assert_eq!(enabled(served(true, true)).last(), Some(&Capability::AgentsExternalCredential));
    assert!(!enabled(served(true, false)).contains(&Capability::AgentsExternalCredential));
    assert!(enabled(served(false, true)).is_empty());
}
```

- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-agent-host --lib service_info`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** The host reports it when the setting is present, also when the file is missing. The two boot tests with no setting keep their lists. Add the row `agents.external.credential`, 22 to the table in the runbook, and the meaning of its absence.
- [ ] **Step 4: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --lib --test ingress_http --test boot_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): report the credential capability of external agents (SMA-1045)`

---

### Task 11: The canary and the proof that the host cannot open a blob

**Files:**
- Create: `AH/tests/no_credential_open.rs`
- Modify: `AH/tests/docker_inventory.rs` (`NON_DOCKER`), `AH/tests/boot_pg.rs`, `AH/tests/support/fake_iam.rs:245`

**Interfaces:**
- Consumes: `leak_scan::{Secret, scan}`, `support::spawn_service_with`, `Child::tail`.
- Produces: `FakeIam::grant_action_at_root(&self, principal: Uuid, action: &str)`.

- [ ] **Step 1: Write the source test**

`the_agent_host_never_names_the_open_side_of_the_seal_library` walks `src/**/*.rs`. A private function `violations(text: &str) -> Vec<String>` finds each place with `paigasus_model_seal`, takes the text to the next `;`, and reports these words: `KeyRing`, `open`, `open_agent_credential`, `*` and `as`. It also reports `open_agent_credential` anywhere in the file. A test of `violations` proves that it works:

```rust
for bad in [
    "use paigasus_model_seal::KeyRing;",
    "use paigasus_model_seal::{\n    KeyId,\n    open,\n};",
    "use paigasus_model_seal::*;",
    "use paigasus_model_seal as s;",
    "let x = paigasus_model_seal::open_agent_credential(&r, &a, b);",
] {
    assert!(!violations(bad).is_empty(), "{bad}");
}
// The KeyRing of the vault, and a file open.
assert!(violations("use paigasus_egress_core::{KeyRing, OpenError};\nstd::fs::File::open(p);\nuse paigasus_model_seal::{KeyId, seal_agent_credential};").is_empty());
```

The test also asserts that it read more than 50 files and found at least one use of `paigasus_model_seal`.

Run: `cd rs && cargo nextest run -p paigasus-agent-host --test no_credential_open --test docker_inventory`
Expected: PASS. Then put `use paigasus_model_seal::KeyRing;` into `src/adapters/agent_credential.rs`, run again, see it fail, and remove the line.

- [ ] **Step 2: Write the canary test in `boot_pg.rs`**

`the_credential_canary_is_nowhere` starts the real binary with a public key file, `grpc_addr` and the fake IAM. The operator and the admin are two users. The canary is `CANARY-sma1045-` and 24 random hex characters. It makes these calls and keeps each answer as text (`{:?}` of the message or of the `Status` with its details, and the JSON body):

1. Each RPC of `ExternalAgentService` and `ListAgentRoutes` with both flag values. Register, update and set carry the canary.
2. Each REST route. `POST`, `PATCH` and `PUT` carry the canary.
3. Refused calls that carry the canary: a wrong version, a value with a space, a wrong JSON type, an unknown field, and an unknown agent.
4. A set after the key file is deleted.

Then it scans these places with `leak_scan::scan`: all answers, `SELECT row_to_json(c)::text FROM agent_change c`, `SELECT row_to_json(x)::text FROM agent_external x`, the text of `/metrics`, and the output of the process. The controls, so that a green result means something:

```rust
let log = child.tail();
assert!(log.len() < 16 * 1024, "the log is cut at the cap, so the scan proves nothing");
assert!(log.contains("the registry of external agents answered a write") && log.contains("SetExternalAgentCredential"), "{log}");
assert!(metrics.contains("agent_host_agent_routes_skipped_total"));
assert_eq!(stored_blobs, 1, "a credential was stored");
let secret = Secret { label: "the credential", value: canary.clone() };
assert!(!scan(&[secret.clone()], &[("control", &format!("x{canary}x"))]).is_empty(), "the scan finds the canary");
assert_eq!(scan(&[secret], &places), Vec::new());
```

- [ ] **Step 3: Run**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --test boot_pg the_credential_canary`
Expected: PASS. Prove that it can fail: add `credential = %secret.expose()` to the log line in `set_credential`, run, see it fail on the process output, and remove the field.

- [ ] **Step 4: Commit** `test(rs): prove that an agent credential does not leave the host (SMA-1045)`

---

### Task 12: The chart

**Files:**
- Modify: `charts/paigasus/values.yaml` (`agentHost`, after `gateway`), `templates/_agent-host.tpl` (R0 maps, new R13), `templates/agent-host-deployment.yaml`, `tests/refusals.sh` (after the model recipient rows), `README.md` (`agentHost`)

**Interfaces:**
- Produces: `agentHost.externalAgents.recipientPublicKeySecret` and `agentHost.externalAgents.secretVersion`, both `""`. Mount `/etc/paigasus/agent-credential-recipient`, volume `agent-credential-recipient`, annotation `checksum/agent-credential-recipient-secret`.

- [ ] **Step 1: Write the failing rows in `refusals.sh`**

Use the shape of the `MC_OUT` rows, with `"${AH[@]}"`:

- The render with `recipientPublicKeySecret=k` and `secretVersion=v1` holds `AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE`, `/etc/paigasus/agent-credential-recipient/public-key`, `secretName: "k"` and `checksum/agent-credential-recipient-secret`. It holds no `subPath`.
- The render with `"${AH[@]}"` alone, and the one with `iam.modelCredentials.recipientPublicKeySecret=k`, hold no `agent-credential-recipient`. The second one proves that the value does not follow IAM.
- `expect_render "agentHost.externalAgents null (reuse-values)" "${AH[@]}" --set agentHost.externalAgents=null`
- `expect_fail "externalAgents a string" "agentHost.externalAgents must be a map" --set-string agentHost.externalAgents=x`
- `expect_fail "R13 the key file also in configToml" "also sets external_agents.recipient_public_key_file" "${AH[@]}" --set agentHost.externalAgents.recipientPublicKeySecret=k --set-json 'agentHost.configToml="[external_agents]\nrecipient_public_key_file = \"/k\"\n"'`
- `expect_render` for the same `configToml` with no Secret value: the operator can use `secretFiles`.

- [ ] **Step 2: Run** `moon run repo:helm-render`. Expected: FAIL on the new rows only.

- [ ] **Step 3: Implement**

Follow `iam.modelCredentials` in `backend-deployment.yaml` for the annotation, the variable, the mount and the volume. The volume has `defaultMode: 0440` and one item, `public-key`. Put each comment inside its `{{- if }}` block, so the goldens do not change. Read the values with `paigasus.agentHostWalk`. R13 follows R6. The map check gets its own text, because the R0 text names a key `enabled` that does not exist here. The comment in `values.yaml` and the README say three things: the value is separate from the IAM value, an agent host up to 0.11.0 does not start with it, and `secretVersion` rolls the pod.

- [ ] **Step 4: Run** `moon run repo:helm-render && git diff --stat -- charts/paigasus/tests`. Expected: PASS. Only `refusals.sh` changes, and no golden file.

- [ ] **Step 5: Commit** `feat(repo): mount the public key for agent credentials (SMA-1045)`

---

### Task 13: Docs and the full gate graph

**Files:**
- Modify: `AH/README.md` (External agents, 872-927), `docs/ops/RUNBOOK-agent-host.md`
- Create, not in the repository: `/private/tmp/claude-501/s/620192250333/scratchpad/sma1045-gates.sh`

- [ ] **Step 1: Write the docs**

README: the two REST rows, the body of `PATCH`, the value rules, the table of spec 5.3, the four errors, `credential_set`, the three change actions, the reseal RPCs with the right at Root, and the flag of the routes. Say that a gateway older than PR 3 answers 404 for an agent with a credential. Runbook: how an operator finds each of the four errors, and the order IAM, agent host, gateway, public key setting, console. The rotation runbook and `RUNBOOK-external-agents.md` belong to PR 3. Say also that a removal is not a revocation: a person who can write in the database can put back an old blob, so an operator must revoke the credential at the agent. Say also that a write of a credential reaches the gateway after 30 s, or 300 s when the gateway cannot load the routes (spec 5.2).

- [ ] **Step 2: Commit** `docs(repo): describe the credential of external agents (SMA-1045)`

- [ ] **Step 3: Run the graph**

Compare the target list with the block between the `ci-targets` markers in the root `CLAUDE.md`. That block is the source.

```bash
#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
set -uo pipefail
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text
cd /Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1045 || exit 2
git fetch origin main
moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
  :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
  :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
  :http-extractor-envelope :input-liveness :promtool :observability-drift \
  :nats-permissions :release-parity :release-parity-py :release-parity-ts \
  :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
  :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :sandbox-e2e :test-e2e \
  --base origin/main --include-relations
echo "moon ci rc=$?"
for gate in ruff next-public publish-metadata version-lockstep; do
  /opt/homebrew/bin/bash "ci/$gate/run.sh"; echo "$gate rc=$?"
done
/opt/homebrew/bin/bash ops/nats/check-subjects.sh; echo "nats subjects rc=$?"
( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats )
echo "nats tests rc=$?"
/bin/bash ci/affected-graph/run.sh; echo "affected-graph rc=$?"
```

Run: `/bin/bash /private/tmp/claude-501/s/620192250333/scratchpad/sma1045-gates.sh`
Expected: each `rc` is 0. `moon ci` runs under one bash, so it can fail for the gates that the loop runs again. Read the loop for those gates. Copy `.moon/cache/ciReport.json` before each new run.

- [ ] **Step 4: Check the numbers against `main`**

Run: `git fetch origin main && git show origin/main:contracts/proto/paigasus/common/v1/error.proto | grep -E "= 9(4[7-9]|5[0-9]);"`
Expected: no reason with 949 to 952. If #768 is merged, merge `main`, regenerate, and set the reason counts to 191.

Run: `git ls-tree --name-only origin/main rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/`
Expected: no migration file after `m0016_create_external_agent.rs`.

Run: `git show origin/main:contracts/proto/paigasus/common/v1/service_info.proto | grep -E "= 22;"`
Expected: no output. Capability 22 is not used.

If a later migration or capability 22 is there, stop and report it.

- [ ] **Step 5: Text for the PR body**

Give the caller this text: IAM of PR 1 first; the migration m0017 and its rollback; the four errors; `accepts_sealed_credentials` is false in this gateway; PR 3 must set it to true, raise the decode limit above 4 MiB, and use the seal functions; PR 4 must use the key `agents.external.credential`. End the PR body with the attribution line for pull requests.

## Not in this plan

- The Root check with a real IAM (spec 11) is in PR 1, Task 2. This plan pins the question that the host asks.
- "A reseal does not end an open stream" needs the stream code of #768. This plan proves the cause: `route_generation` does not change. PR 3 tests the stream.
- The gateway command, the alert, the rotation runbook and the console.
