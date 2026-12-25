# Key test endpoint and named model grants (PR 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway tests a stored vendor key for a signed-in admin, and IAM tells a console the names behind model grants.

**Architecture:** IAM gets one more subject and one more response list on `ListModelGrants`, and `org_member` gets `ReadModels`. The gateway gets a use case `CredentialTest` in the application layer, with four ports: IAM, the route source, the credential opener and the vendor probe. It never uses the route cache or the cache of opened keys.

**Tech Stack:** Rust 2024 (axum, tonic, sea-orm, reqwest), protobuf with buf, TypeScript registries (`@paigasus/sdk`, `@paigasus/discovery`).

**Spec:** `docs/superpowers/specs/2026-12-22-sma-1019-models-page-design.md` (§ 4, § 6, § 7)

## Global Constraints

- Branch `feature/sma-995-credential-test`. No commit, PR title or PR body names the console issue. Its number is in the spec file name only.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commits: `type(scope): text`, scope from `contracts`, `rs`, `ts`, `repo`; body lines of 100 characters or less.
- New gateway codes: `model-credential-test-not-found` = 335, `model-credential-test-caller-unsupported` = 336. New capability: `CAPABILITY_GATEWAY_CREDENTIAL_TEST` = 18, key `gateway.credential.test`.
- The gateway never sends the IAM code `model-credential-not-found`.
- No clear key, sealed blob, base URL, key name or vendor text in a response, log line, metric or error.
- No key is opened and no route set is loaded before `ManageModels` and `ListModelCredentials` pass.
- Limits: 2 tests at the same time for each organization, 8 for each process, `Retry-After` 10 s, route load 5 s, vendor call 10 s, body 4096 bytes.
- `STARTER_POLICY_REVISION` becomes 16.
- Prefix commands with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run cargo in `rs/`. A failed `contracts:generate` can delete `error_details_pb.ts`; restore it with git.

## Review Focus

1. A redirect from the vendor: the person expects `unverified`, and the gateway must not follow it (Task 5).
2. A vendor that sends headers and then never ends the body: the test must end at once, because the status is known (Task 5).
3. A person who closes the page during a test: the slot must be free again (Task 6).
4. A PRN with an upper-case UUID: it must work like the lower-case one (Task 6).
5. A model that is granted to many teams: `models` holds it one time (Task 3).

---

### Task 1: Register the two codes and the capability

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (after 334), `contracts/proto/paigasus/common/v1/service_info.proto` (after 17)
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs`, `rs/crates/libs/paigasus-proto/src/capability.rs`
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts`, `ts/packages/paigasus-discovery/src/types.ts`
- Generated: all bindings that `moon run contracts:generate` changes (Rust, Python, TypeScript)
- Test: the current tests of these files, `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`, `ts/packages/paigasus-proto/src/capability.test.ts`

**Interfaces:**
- Produces: `ErrorReason::ModelCredentialTestNotFound`, `ErrorReason::ModelCredentialTestCallerUnsupported`, `Capability::GatewayCredentialTest`, TypeScript `CapabilityKey` member `'gateway.credential.test'`.

- [ ] **Step 1:** Add rows `("model-credential-test-not-found", ErrorReason::ModelCredentialTestNotFound, 335)` and `("model-credential-test-caller-unsupported", ErrorReason::ModelCredentialTestCallerUnsupported, 336)` to the table test in `error.rs`, the capability row to the test in `capability.rs`, and raise the registry size pins in Rust and in the SDK presentation test by 2.
- [ ] **Step 2:** Run `cargo nextest run -p paigasus-proto`. Expected: it does not compile, because the variants are missing.
- [ ] **Step 3:** Add the proto values. Comments, in the style of the neighbours:
  - 335: `"model-credential-test-not-found" — the vendor key does not exist in the scope of the test. HTTP 404.`
  - 336: `"model-credential-test-caller-unsupported" — only a signed-in person with a Bearer token can test a vendor key. HTTP 401 for DPoP, 403 for an API key.`
  - 18: `"gateway.credential.test" — the gateway can test a stored vendor key.`
- [ ] **Step 4:** Run `moon run contracts:generate`, then `buf format -w` in `contracts/`. Extend the Rust mirrors, `PRESENTATION` (both codes `from-transport`, as the other `MODEL_*` rows) and `CapabilityKey`.
- [ ] **Step 5:** Run `cargo nextest run -p paigasus-proto` and `moon run contracts:build contracts:fmt paigasus-sdk:test paigasus-discovery:test ts:typecheck` (get the exact project ids from `moon query projects`). Expected: PASS.
- [ ] **Step 6:** Commit: `feat(contracts): register the credential test codes and capability`.

### Task 2: `org_member` can read models

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (`ORG_MEMBER_ACTIONS`, `STARTER_POLICY_REVISION`, `EXPECTED_STARTER_CONTENT_HASH`)
- Test: `roles.rs` unit tests, `rs/crates/services/paigasus-iam/tests/grpc_models.rs`

**Interfaces:**
- Produces: `org_member` holds `Action::ReadModels` at its organization and everything below it.

- [ ] **Step 1:** In `grpc_models.rs`, write `org_member_reads_models_at_each_level_and_writes_none`. An `org_member` calls `ListModels` and `ListAvailableModels` for the organization, a team and a project: each is OK. `PutModel`, `PutModelCredential` and `PutModelGrant` give `PermissionDenied`. `IsAuthorized` for `InvokeModel` gives `false`.
- [ ] **Step 2:** Run `cargo nextest run -p paigasus-iam --test grpc_models org_member`. Expected: FAIL with `PermissionDenied` on `ListModels`. The suite needs Docker; a skipped test is not a result.
- [ ] **Step 3:** Add `Action::ReadModels` to `ORG_MEMBER_ACTIONS`. Set the revision to 16, with the doc line `` `16`: `org_member` holds `ReadModels`, so a normal member can see the models of the organization. `` Update the pinned hash from the output of its test. Correct the doc comment of `org_member`.
- [ ] **Step 4:** Run `cargo nextest run -p paigasus-iam-core -p paigasus-iam`. Expected: PASS. A test that expected a denial for `org_member` on a model read must change to the new rule; name each one in the commit body.
- [ ] **Step 5:** Commit: `feat(rs): let organization members read models`.

### Task 3: `ListModelGrants` by owner, with the models

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/models.proto` and the generated bindings
- Modify: `rs/crates/libs/paigasus-iam-core/src/model_registry/ports.rs`
- Modify: `rs/crates/services/paigasus-iam/src/application/models/grants.rs`, `.../application/fakes.rs`, `.../adapters/persistence/pg_model_registry.rs`, `.../adapters/grpc/models.rs`, `.../adapters/http/models.rs`
- Test: `grants.rs` unit tests, `tests/model_registry_pg.rs`, `tests/grpc_models.rs`, `tests/http_models.rs`

**Interfaces:**
- Produces: the proto of spec § 4.1, unchanged (`owner_scope_prn = 3`, `GrantedModel`, `models = 2`), and:

```rust
// ports.rs
pub struct GrantedModelRow { pub id: Uuid, pub org: Uuid, pub owner: OwnerScope, pub name: String,
    pub provider: ModelProvider, pub state: RecordState, pub credential_state: RecordState }
pub enum GrantFilter { Model(Uuid), Grantee(Grantee), Owner { org: Uuid, owner: OwnerScope } }
// ModelRegistryRepository: grants oldest first, models by name, each model one time
async fn grants_with_models(&self, filter: GrantFilter) -> Result<(Vec<GrantRow>, Vec<GrantedModelRow>), RepositoryError>;
// grants.rs
pub enum GrantSubject { Model(Uuid), Grantee(Prn), Owner(Prn) }
pub struct GrantList { pub grants: Vec<GrantRow>, pub models: Vec<GrantedModelRow> }
pub async fn list_grants(&self, actor: &Prn, subject: GrantSubject) -> Result<GrantList, TenancyError>;
```

- [ ] **Step 1:** Write the Postgres test `grants_with_models_joins_each_filter`: one org model granted to two teams, one team model granted to a project, one disabled model, one model with a disabled key. Assert for each filter the grant order, that each model appears one time, and the fields `state` and `credential_state`.
- [ ] **Step 2:** Write the service tests `list_by_owner_authorizes_read_models_at_the_owner`, `list_by_owner_of_a_project_is_empty`, and `a_grantee_reader_sees_a_disabled_model_by_name`. Extend the current `list_grants` tests to the new return type.
- [ ] **Step 3:** Run both. Expected: they do not compile.
- [ ] **Step 4:** Change the proto and generate. Implement `grants_with_models` with one SQL statement that joins `model_grant`, `model` and `model_credential`, so one snapshot gives both lists. Remove `grants_to`, and `grants_of_model` if nothing else calls it. Keep `grants_of_model_in`. `check_grant_org` stays, and each `GrantedModelRow` gets the same organization check.
- [ ] **Step 5:** Add the mapper `granted_model_to_pb(&GrantedModelRow) -> pb::GrantedModel`. HTTP: both current grant lists get `"models": [...]` with the names `id`, `name`, `provider`, `owner_scope_prn`, `state`, `credential_state`. Add the owner twin as `GET .../model-grants/given` beside the current grantee list, at each of the three levels.
- [ ] **Step 6:** Write one gRPC and one HTTP test for `owner_scope_prn`. Assert that the answer holds no base URL, key name, hint or `vendor_model`.
- [ ] **Step 7:** Run `cargo nextest run -p paigasus-iam-core -p paigasus-iam`. Expected: PASS. Commit: `feat(rs): list model grants by owner and name the granted models`.

### Task 4: The gateway asks IAM for the keys of a scope

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/iam/client.rs`, and each fake of `Iam` that the compiler names
- Test: the tests of `client.rs`, or the file that tests `authorize_audited` today

**Interfaces:**
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSummary { pub id: Uuid, pub state: RecordState, pub generation: i64 }
// trait Iam, no default body (the rule of that trait)
async fn list_model_credentials(&self, caller: &CallerCredential, scope_prn: &str) -> Result<Vec<CredentialSummary>, IamError>;
```

- [ ] **Step 1:** Write `list_model_credentials_sends_the_callers_token_and_the_scope` against the in-process tonic fake: `authorization` is the caller's token and not the service credential; `scope_prn` is unchanged; two rows map to two summaries. Write `a_malformed_credential_row_is_an_error`: a bad UUID or an unspecified state gives `IamError::Rpc` with `Code::Internal`.
- [ ] **Step 2:** Run them. Expected: they do not compile.
- [ ] **Step 3:** Implement with `ModelServiceClient<Channel>` on the same channel, inside `bounded`. Fakes that do not need the call return `Err(IamError::Rpc(Status::unimplemented("not scripted")))`.
- [ ] **Step 4:** Run `cargo nextest run -p paigasus-gateway`. Expected: PASS. Commit: `feat(rs): read the credentials of a scope with the caller's token`.

### Task 5: Open one key, probe one vendor

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/credential_test/mod.rs` (the ports and types below)
- Create: `rs/crates/services/paigasus-gateway/src/adapters/vendor_probe.rs`
- Modify: `application/model_routes/secrets.rs`, `adapters/anthropic/client.rs`, `adapters/openai/client.rs`, `adapters/upstream_pool.rs`
- Test: unit tests in `secrets.rs`; `rs/crates/services/paigasus-gateway/tests/vendor_probe.rs`

**Interfaces:**
- Produces:

```rust
/// Opens a sealed key for one use. It does not read or write the cache of opened keys.
pub trait CredentialOpener: Send + Sync {
    fn open_once(&self, org: Uuid, credential: &RouteCredential, sealed: &SealedSecret) -> Result<UpstreamKey, ResolveError>;
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    Answered { status: u16, vendor_address: bool },
    Unreachable { cause: &'static str },
    AddressRefused,
    ProviderOff,
    KeyInvalid,
}
#[async_trait]
pub trait VendorProbe: Send + Sync {
    async fn probe(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>, key: &UpstreamKey) -> ProbeResult;
}
```

`SealedResolver` implements `CredentialOpener`. `ModelClientsProbe { clients: Arc<ModelClients>, timeout: Duration }` implements `VendorProbe`.

- [ ] **Step 1:** Unit test `open_once_opens_an_unused_credential_and_caches_nothing`: the opened count stays 0. A blob with another AAD gives `ResolveError::Open(AadMismatch)` and increments the open-failure counter.
- [ ] **Step 2:** Implement `open_once`. `aad_of` takes `&RouteCredential`, and `resolve` uses it with `&route.credential`.
- [ ] **Step 3:** Write the probe tests against a local server:
  - `anthropic_sends_get_models_with_x_api_key_and_version`; `openai_sends_get_models_with_bearer`. Assert method `GET`, path `/v1/models`, `Accept: application/json`, an empty body.
  - `the_body_is_not_read`: the server sends the headers and then keeps the body open. The probe returns `Answered` in less than 1 s.
  - `a_redirect_is_reported_and_not_followed`: `Answered { status: 302, .. }`, and the target gets no request.
  - `no_answer_is_unreachable`: cause `"timeout"`, with a 200 ms timeout.
  - `a_private_ip_is_refused_and_a_private_name_is_unreachable`: an IP literal gives `AddressRefused`. A name that resolves to a private address gives `Unreachable { cause: "address_refused" }`.
  - `a_key_with_a_newline_is_key_invalid`.
- [ ] **Step 4:** Implement `pub async fn probe_models(&self, key: &UpstreamKey, timeout: Duration) -> Result<StatusCode, UpstreamError>` on both clients. It returns after the headers, drops the response, and returns a 3xx as a status. `ProviderClient` gets `probe_models` and `pub fn base_url(&self) -> &str`.
- [ ] **Step 5:** Implement `vendor_address(provider: ModelProvider, base: &str) -> bool`. It is true only for `Anthropic` with the origin `https://api.anthropic.com` or `OpenAi` with `https://api.openai.com`, and an empty path. Table test: a trailing slash and an upper-case host are true. `http`, another port, a path, `https://api.openai.com.evil.test` and each `OpenAiCompatible` are false.
- [ ] **Step 6:** Run `cargo nextest run -p paigasus-gateway`. Expected: PASS. Commit: `feat(rs): add a one-time key open and a vendor probe to the gateway`.

### Task 6: The use case

**Files:**
- Modify: `application/credential_test/mod.rs`, `adapters/http/error.rs`, `adapters/http/anthropic_error.rs`
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs`, `ci/error-registry/check.py` (only if the gate asks for it)
- Test: `rs/crates/services/paigasus-gateway/tests/credential_test_service.rs`

**Interfaces:**
- Consumes: Tasks 4 and 5, `ModelRouteSource::routes`, `caller_scope_of`.
- Produces:

```rust
pub struct Person { pub principal_prn: String, pub credential: CallerCredential }
pub struct TestRequest { pub scope_prn: String, pub credential_id: Uuid }
pub enum Outcome { Accepted, Answered, Rejected, Restricted, RateLimited, Unverified, VendorError,
    Unreachable, AddressRefused, ProviderOff, KeyUnreadable }        // as_str(): the snake_case names of the spec
pub struct TestReport { pub outcome: Outcome, pub vendor_status: Option<u16>, pub generation: i64 }
pub struct TestLimits { pub per_org: usize, pub total: usize, pub load_timeout: Duration }   // Default: 2, 8, 5 s
impl CredentialTest {
    pub fn new(iam: Arc<dyn Iam>, source: Arc<dyn ModelRouteSource>, opener: Arc<dyn CredentialOpener>,
               probe: Arc<dyn VendorProbe>, limits: TestLimits) -> Self;
    pub async fn run(&self, person: &Person, req: TestRequest) -> Result<TestReport, GatewayError>;
}
pub fn prime_credential_test_metrics();
// GatewayError: CredentialTestNotFound (404, 335), CredentialTestCallerUnsupported (403, 336),
//               CredentialTestDpopUnsupported (401, 336). All Retryable::No.
```

- [ ] **Step 1:** Write the table test `each_probe_result_maps_to_its_outcome`, one row for each line of the spec table, with the statuses 200 (vendor and not vendor), 401, 403, 429, 302, 404, 400, 500 and 503.
- [ ] **Step 2:** Write the order tests. The fakes count their calls:
  - `a_denied_person_causes_no_list_no_load_and_no_probe` → `AuthzDenied`.
  - `a_scope_with_the_org_of_another_tenant_is_refused`: IAM allows `ManageModels`, and the list call gives `InvalidArgument` → `AuthzDenied`, no load, no slot.
  - `a_key_of_another_scope_is_not_found` → `CredentialTestNotFound`, no load.
  - `a_disabled_key_is_refused_before_the_load` → `ModelCredentialDisabled`.
  - `a_failed_or_slow_load_is_503_and_never_404`; `a_load_that_lacks_the_listed_key_is_503`; `a_lower_generation_than_listed_is_503` → `ModelRegistryUnavailable`.
  - `a_key_that_no_model_uses_is_tested`.
  - `an_upper_case_uuid_in_the_scope_works`.
  - `a_root_or_foreign_prn_is_a_bad_request` → `InvalidRequestSchema`, no IAM call.
- [ ] **Step 3:** Write the slot tests: the third test at the same time for one organization gives `RateLimited { retry_after_secs: 10 }`, another organization still runs, the ninth in total is refused, and `a_dropped_run_frees_its_slot`.
- [ ] **Step 4:** Run them. Expected: they do not compile. Then implement in the order of spec § 4.2. Canonicalize the scope PRN from `caller_scope_of` before the IAM calls. IAM errors of the list call: `PermissionDenied`, `InvalidArgument` and `NotFound` → `AuthzDenied`; `Unimplemented` → `ModelRegistryUnavailable`; the others through the current `authz_error`.
- [ ] **Step 5:** Metric `gateway_model_credential_tests_total{provider, outcome}`, set to 0 for each pair at boot. One `info!` line with `principal_prn`, `scope_prn`, `credential_id`, `generation`, `outcome`, `cause`, `correlation_id`. Test `the_log_and_the_report_hold_no_key`: capture the logs of a run with the key `sk-LEAKMARK-123456` and assert that the marker is absent.
- [ ] **Step 6:** Run `cargo nextest run -p paigasus-gateway` and `moon run repo:error-code-single-site repo:observability-drift`. Expected: PASS. Commit: `feat(rs): add the credential test use case to the gateway`.

### Task 7: The route, the wiring and the capability

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/adapters/http/credential_test.rs`
- Modify: `adapters/http/mod.rs`, `adapters/http/auth.rs`, `service_info.rs`, `runtime.rs` or `main.rs` (where `ModelRouteCache` is built)
- Test: `rs/crates/services/paigasus-gateway/tests/credential_test_http.rs`, `tests/service_info.rs`

**Interfaces:**
- Consumes: `CredentialTest`, `Person`.
- Produces: `POST /v1/model-credentials/test`; `pub async fn authenticate_person(iam: &dyn Iam, headers: &HeaderMap, dpop_enabled: bool) -> Result<Person, GatewayError>`; `Capability::GatewayCredentialTest` is always in the service info.

- [ ] **Step 1:** Write the HTTP tests, with a real sealed key and a local vendor as in `byok_routing.rs`:
  - `a_person_tests_a_key`: 200, `cache-control: no-store`, body exactly `{"outcome":"answered","vendor_status":200,"generation":1}`.
  - `vendor_status_is_absent_with_no_answer`.
  - `an_api_key_is_403_and_dpop_is_401`, both with code `model-credential-test-caller-unsupported` and no DPoP challenge.
  - `no_bearer_is_401`; `an_unknown_field_is_400`; `a_body_over_4096_bytes_is_413`; `get_is_405`.
  - `the_paigasus_org_header_has_no_effect`.
  - `a_vendor_error_body_with_the_key_does_not_come_back`: the vendor answers 401 with the key and `BODYMARK`. The answer has neither.
  - `an_operator_default_that_is_not_the_vendor_is_answered`.
  - `a_rotated_key_is_tested_with_an_old_route_cache`: fill the cache with generation 1, rotate, test → `generation: 2`. Then assert that the cache entry did not change.
- [ ] **Step 2:** Run them. Expected: FAIL with 404.
- [ ] **Step 3:** Implement. The handler authenticates itself, as `decision_trace` does, and the route has no auth layer. Read the body with `EnvelopeBytes` after the authentication, with `DefaultBodyLimit::max(4096)`. Parse with `serde(deny_unknown_fields)`. Add the DPoP variant to the exemption in `dpop_challenge`.
- [ ] **Step 4:** Give `CredentialTest` the same `IamModelRouteSource`, `SealedResolver` and `ModelClients` as the model routes. Call `prime_credential_test_metrics()` at boot. Add the capability to `enabled()`, unconditional, and correct the current exact-list tests.
- [ ] **Step 5:** Run `cargo nextest run -p paigasus-gateway` and `moon run repo:http-extractor-envelope`. Expected: PASS. Commit: `feat(rs): test a stored vendor key with POST /v1/model-credentials/test`.

### Task 8: The runbook and the full gates

**Files:**
- Modify: `docs/ops/RUNBOOK-model-credentials.md`

- [ ] **Step 1:** Correct § 3.1: with no public key, IAM answers `capability-disabled`, not `internal`. Add a section "Test a key" with a `curl` example, the outcome table, and the log fields for an `unreachable` result. State that an organization member can now read models and key metadata, and never a key.
- [ ] **Step 2:** Run the `moon ci` command from the root `CLAUDE.md`. Pick the bash for each gate as that file says, and record each gate that needed a second bash.
- [ ] **Step 3:** Commit: `docs(repo): document the vendor key test`.
