# SMA-954: the approval client binding and the agent marker (implementation plan)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An agent cannot approve its own deferred tool call through a credential in the vault: the approval routes accept only a token of an approver client, the vault refuses `cookie`, and every request through the egress sidecar carries a marker that the approval routes, the policy routes and both consoles refuse.

**Architecture:** IAM computes the OAuth client of a proved access token and returns it in the new `IntrospectResponse.authorized_party` (field 9). The agent host compares the pair (issuer, client) with `approvals.approver_clients` in step 2a of `authorize`. `paigasus-egress-core` gets one shared header rule (with `cookie`) and the marker constant; `HeaderPolicy::prepare` inserts `paigasus-agent-egress: 1` last. The agent host, IAM and `@paigasus/auth` refuse a marked request on the approval routes, the policy-writing routes and the console routes.

**Tech Stack:** Rust 2024 (tonic, axum, tower, serde, figment, `metrics`), protobuf with buf, TypeScript (Next.js 16, vitest 5), Playwright (kind tier), Moon.

**Spec:** `docs/superpowers/specs/2026-12-17-sma-954-approval-client-binding-design.md` (approved 2026-12-17).

**Done before this plan:** the Linear comment on SMA-924 with the acceptance row of spec §6.8 (D7). No task here repeats it.

## Plan decisions and spec deviations

| Id | Spec text | Finding | Decision |
|---|---|---|---|
| P1 | §6.2, §10 "the IAM README" | `rs/crates/services/paigasus-iam` has no `README.md`. The IAM docs are `iam.toml.example`, `CHANGELOG.md` and `charts/paigasus/README.md` (the marker-claims row, line ~256). | The rule of §6.2 goes into the `[[oidc.issuers]]` comment of `iam.toml.example`, into the IAM `CHANGELOG.md` `[Unreleased]`, and one paragraph into `charts/paigasus/README.md` next to the marker-claims text. No new README. |
| P2 | §6.3 "rate-limited like the existing IAM refusal lines" | `application/approvals.rs` has no rate-limited line. The only limiter in the crate is `OverheadWarnings` (`src/adapters/helikon/context_metrics.rs:153`). | A new `RefusalWarnings` with the same shape: at most one `warn` line per `RefusalReason` per `REFUSAL_WARN_INTERVAL` (60 s). The counter counts every refusal. |
| P3 | §6.9 "`ManageCredentials`" on IAM | No IAM route enforces `ManageCredentials`. Only the agent host uses it, through an IAM self-query. | The action stays in the IAM list (a future IAM route gets the refusal). Its IAM proof is the unit test on `Authorize::check`. The agent host credential writes get the route refusal (Task 7). |
| P4 | §6.9 "One shared site" for IAM | `Authorize::check(actor, action, resource)` is the one enforcement entry (`application/authorize.rs:43`). It has no request context. `AuthContext` does not reach the use cases. | A `tokio::task_local!` flag `AGENT_EGRESS` (precedent: `paigasus-observability/src/correlation.rs:80`). `require_bearer` (REST) and `AuthEnforce::call` (gRPC) run the inner service in `agent_egress::scope(marked, …)`. `Authorize::check` refuses a listed action when the flag is set, before it calls the authorizer. |
| P5 | §6.9 "audited like any other authz deny, with the reason `agent_egress`" | The deny audit has no reason field. A deny event is `AuthzDecisionEvent` with `determining_policies`. `Authorize` holds no `AuditSink`. | `Authorize::with_egress_audit(sink)` adds the sink that the Cedar authorizer uses. The refusal records an `AuthzDecisionEvent` with `effect: Deny` and `determining_policies: ["agent_egress"]`. |
| P6 | §6.7 the marker name shared with IAM | IAM does not depend on `paigasus-egress-core`. | IAM keeps its own constant. A unit test in IAM compares it with `paigasus_egress_core::AGENT_EGRESS_HEADER`, through a new dev-dependency. |
| P7 | §6.7 "`createAuthMiddleware` returns a discriminated result" (an example) | Both `proxy.ts` files treat a decision as final only when it has `location`. `NextResponse.next()` sets the header `x-middleware-next`. | `createAuthMiddleware` keeps its return type. Both proxies treat every decision WITHOUT `x-middleware-next` as final. This is the smallest change that makes a 403 final. |
| P8 | §6.9 agent host "`CreateAgent`, `UpdateAgent`" on HTTP | The HTTP agent routes share one authenticate middleware. | The middleware refuses a marked request whose (method, `MatchedPath`) is in `AGENT_EGRESS_REFUSED_ROUTES` = `[(POST, "/v1/agents"), (PATCH, "/v1/agents/{agent}")]`, before it authenticates. Credentials have no HTTP route; gRPC refuses in `GrpcSlot::guarded`. |
| P9 | §11 IAM "for each action in the list", REST and gRPC | Eight actions, two transports. One site enforces all of them (P4). | The unit test covers all eight actions. The integration tests cover each REST route of a listed action and two gRPC writes (`PutAgentPolicySet`, `RetireSystemPolicy`). |
| P10 | §6.3 a missing `approver_clients` "is a boot error that names `approvals.approver_clients`" | A serde-required field gives a figment error with no stable key text. | The field has `#[serde(default)]`. `ApprovalsConfig::validate` refuses an empty list with `ConfigError::ApproverClients`, whose text starts with `approvals.approver_clients`. |

## Global Constraints

- Branch: `feature/sma-954-deferred-approvals-stop-self-approval` (exists). One PR.
- Every new source file opens with the SPDX header: `// SPDX-License-Identifier: Apache-2.0` (`#` for shell, TOML and YAML).
- Rust crates: edition 2024, `rust-version = "1.95"`. Do not change these values.
- Commits: conventional, with a scope from `rs`, `ts`, `contracts`, `ci`, `docs`, `repo`. Example: `feat(rs): …`. The header is 100 characters or less. Body lines are 100 characters or less. No body line holds `#NNN`. The last body line is exactly `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`. Never `--amend` and then `reset`.
- `cargo clippy --workspace -- -D warnings` is clean after each task. Dead code is a hard error: a task adds only code that the same task uses or tests.
- Run nextest from `rs/` with `--no-tests=pass`. A filtered Docker-backed test (`*_pg`, IAM integration tests, `keycloak_e2e`) runs with `PAIGASUS_REQUIRE_DOCKER=1`, so a missing Docker fails and does not skip.
- Log assertions use `paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN)` and `logs.text()`. Bind the guard to a named variable. Use a current-thread `#[tokio::test]`.
- A new Prometheus counter is primed at zero at boot. A test of a counter reads a number (`DebugValue::Counter(n)`), never `contains()` on a `# TYPE` line.
- A mutation proof must compile. Make the mutation, run the named test, see it fail, then delete the mutation by hand. Do not use `git checkout --` (it also reverts the fix). After any fix, run the whole mutation list of the task again.
- After a `.proto` edit: `buf format -w` in `contracts/`, then `moon run contracts:generate --force`. Commit the generated Rust, Python and TypeScript files.
- After a `ts/` change: `moon run :fmt` for the touched TS projects (the Prettier gate `ts:fmt`), and `moon run <project>:typecheck`.
- Shell setup for every command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` and `export PROTO_REPORTER=text`.
- `pnpm --filter <pkg> test` is a silent no-op. Use the Moon target, or `pnpm exec vitest run <file>` inside the package directory.
- Do not install host software.
- The marker name is exactly `paigasus-agent-egress`. The sidecar value is exactly `1`. A request is marked when the header is present with any value, the empty value included.
- No new error reason on the wire. A refusal is the existing 403 `approval-forbidden` (gRPC `PERMISSION_DENIED`) on the approval routes, and the existing `forbidden` answer elsewhere.
- No log line holds a token, a cookie, a secret or the approval token.

## Review Focus

1. **An issuer that differs only by a trailing slash** (`…/realms/paigasus` vs `…/realms/paigasus/`). The operator expects 403 and a warn line that shows the issuer IAM reports, so the fix is clear. Test: Task 3, `an_issuer_with_a_trailing_slash_is_refused_and_logged`.
2. **A marked request with an empty value or two copies at the agent host.** The operator expects 403, not a pass. Test: Task 5, `a_marked_request_is_refused_before_iam` over `["1", "", "0"]` and a two-copy request.
3. **A `cookie` credential sealed before the upgrade, in a live run.** The operator expects no injection, the host in `blocked` and the `invalid_binding` skip. Test: Task 4, `a_sealed_cookie_header_is_an_invalid_binding`.
4. **A server-action POST with the marker to a console page.** The operator expects 403 from the proxy and `relogin` from the action, never a decision. Tests: Task 8, the proxy action POST row and `a marked request returns relogin and calls nothing`.
5. **A request outside any marker scope in IAM** (the exempt `Introspect` RPC, the agent host self-query). The operator expects no refusal: the flag is `false` outside a scope. Test: Task 6, `is_marked_is_false_outside_a_scope`.

---

### Task 1: The contract field and the decision RPC comment

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto:259-269` (`IntrospectResponse`)
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto:659-663` (`ApprovalService`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/convert.rs:466-474` (the struct literal)
- Regenerated: `rs/crates/libs/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`, `ts/packages/paigasus-proto/src/generated/**`

**Interfaces:**
- Produces: `pb::IntrospectResponse.authorized_party: String` (Rust), `authorizedParty: string` (TS), `authorized_party: str` (Python).

- [ ] **Step 1: Add field 9.** Insert after `role_grants = 8` the exact text of spec §6.1:

```proto
  // The OAuth client that the access token was issued to, as IAM verified it (SMA-954). Empty
  // when IAM cannot name the client with confidence: see the IAM docs. Compare it together
  // with `issuer`: a client id is unique only inside one issuer.
  string authorized_party = 9;
```

- [ ] **Step 2: Comment the decision RPCs.** Put this comment directly above `rpc GetApproval` and `rpc DecideApproval` (one comment per RPC, same text):

```proto
  // Only an OIDC access token of the inbox principal, issued to a client in the agent host's
  // `approvals.approver_clients`, is accepted (SMA-954). A request with the header
  // `paigasus-agent-egress` is refused. Both refusals are `approval-forbidden`.
```

- [ ] **Step 3: Format and generate.**
Run: `cd contracts && buf format -w && cd .. && moon run contracts:generate --force contracts:lint contracts:fmt contracts:breaking`
Expected: all green. `git status` shows the two protos and generated files in Rust, Python and TS.

- [ ] **Step 4: Keep IAM compiling.** `to_introspect_response` builds `IntrospectResponse` with no `..Default::default()`. Add `authorized_party: String::new(),` to the literal. Task 2 fills it.
Run: `cd rs && cargo build --workspace && cargo clippy --workspace -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add contracts rs/crates/libs/paigasus-proto py/packages/paigasus-proto ts/packages/paigasus-proto \
  rs/crates/services/paigasus-iam/src/adapters/grpc/convert.rs
git commit -m "feat(contracts): add IntrospectResponse.authorized_party (SMA-954)"
```

---

### Task 2: IAM computes the authorized party

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/oidc/validator.rs` (`WireClaims` :309, `authenticate` :462-561, tests)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authn.rs` (`ValidatedClaims` :90, `Credential::Oidc` ~:107, the test literal :360)
- Modify: `rs/crates/services/paigasus-iam/src/application/authenticate_token.rs` (:243, test literals :468, :1165, :2225)
- Modify: `rs/crates/services/paigasus-iam/src/application/dpop.rs:343`, `application/user_identities.rs:301`, `adapters/http/authz_middleware.rs:204`, `tests/user_identities_pg.rs:86` (literals)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/convert.rs` (:458, :466, test :1732)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/dto.rs` (`IntrospectResponseDto` :391, `From` :401-408, test :1093)
- Modify: `rs/crates/services/paigasus-iam/tests/keycloak_e2e.rs` (:291-316 and the refresh-grant token)
- Modify: `rs/crates/services/paigasus-iam/iam.toml.example:75-78`, `rs/crates/services/paigasus-iam/CHANGELOG.md`, `charts/paigasus/README.md` (~:256)

**Interfaces:**
- Consumes: `pb::IntrospectResponse.authorized_party` (Task 1).
- Produces:
  - `WireClaims` gets `azp: Option<serde_json::Value>`, `client_id: Option<serde_json::Value>`, `act: Option<serde_json::Value>`.
  - `fn authorized_party(claims: &WireClaims, rules: &ClaimRules) -> Option<String>` in `validator.rs`.
  - `const MAX_AUTHORIZED_PARTY_BYTES: usize = 256;`
  - `ValidatedClaims.authorized_party: Option<String>`.
  - `Credential::Oidc { issuer, subject, expires_at, authorized_party: Option<String> }`.
  - `IntrospectResponseDto.authorized_party: Option<String>` with `#[serde(skip_serializing_if = "Option::is_none")]`.

- [ ] **Step 1: Write the failing validator tests** in `validator.rs` `mod tests`. Use `claims_with`, `authenticate_json`, `authenticate_json_as`, `authenticate_zitadel`, `authenticate_raw` and the Zitadel fixtures. Each test asserts `claims.authorized_party`:
  - `a_bearer_token_names_its_azp`: `claims_with(json!({"typ":"Bearer","azp":"paigasus-console"}))` → `Some("paigasus-console")`. Also `"typ":"bearer"` (case) → `Some`.
  - `a_dpop_token_names_its_azp`: `authenticate_json_as` with `TokenScheme::DPoP` and the existing DPoP fixture plus `"azp":"paigasus-console"` → `Some`.
  - `a_zitadel_access_token_names_its_client_id_only_with_a_defence_list`: `authenticate_zitadel(&ZITADEL_MARKERS, &zitadel_human_access_token(..))` → `Some(ZITADEL_CLIENT_ID)` (read the fixture for the exact client claim); `authenticate_zitadel(&[], same)` → `None`.
  - `aud_is_never_read`: `{"typ":"Bearer","aud":"paigasus-console","azp":"paigasus-cli"}` (keep the configured audience in the `aud` array) → `Some("paigasus-cli")`; `{"typ":"Bearer"}` with `aud` `paigasus-console` and no `azp` → `None`.
  - `equal_azp_and_client_id_give_the_value_and_different_ones_give_none`.
  - `an_invalid_azp_gives_none_with_no_fallback`: for `azp` in `[json!(7), json!(""), json!("a".repeat(257)), json!("a\u{7}b")]` with `client_id: "paigasus-console"` → `Ok` and `None`. The token is not `Malformed`.
  - `a_256_byte_azp_is_valid`: `"a".repeat(256)` → `Some`.
  - `a_delegated_token_gives_none`: `{"typ":"Bearer","azp":"paigasus-console","act":{"sub":"x"}}` → `None`.
  - `no_client_claim_gives_none`: `{"typ":"Bearer"}` → `None`.
  - `a_repeated_azp_is_malformed_on_the_strict_path`: `authenticate_raw(&["at_hash"], r#""azp":"a","azp":"b""#)` → `Err(Malformed)` (the same assertion as `duplicate_member_is_malformed_on_the_strict_path`).
  - `an_untyped_token_on_an_issuer_with_no_lists_gives_none`: `claims_with(json!({"azp":"paigasus-console"}))` → `None`.

- [ ] **Step 2: Run them.**
Run: `cd rs && cargo nextest run -p paigasus-iam --no-tests=pass -E 'test(azp) | test(authorized) | test(client_id) | test(delegated) | test(no_client_claim) | test(untyped_token)'`
Expected: compile FAIL (`no field authorized_party on ValidatedClaims`).

- [ ] **Step 3: Implement.** Add the three `WireClaims` fields (`Option<serde_json::Value>`, like `typ`). Implement `authorized_party` with the rules of spec §6.2, in this order: (1) proved access token: payload `typ` is a string equal to `Bearer` or `DPoP` (ASCII case-insensitive), OR `rules.needs_strict_decode()`; else `None`. (2) `act` present → `None`. (3) a valid string is 1 to 256 bytes with no `char::is_control`; the four cases of §6.2 rule 3. (4) Never read `aud`. Set `authorized_party` in the `ValidatedClaims` literal at :551. Add the field to `ValidatedClaims` and `Credential::Oidc`. Copy it in `resolve_claims` (:243). Fix every literal and every pattern with no `..` listed under **Files**. No new log line prints the value.

- [ ] **Step 4: Run the validator tests.** Same command as Step 2. Expected: PASS.

- [ ] **Step 5: Write the failing mapping tests.**
  - `convert.rs`: `to_introspect_response_carries_the_authorized_party` (`Some("paigasus-console")` → `"paigasus-console"`; `None` → `""`).
  - `dto.rs`: `the_introspect_dto_carries_the_authorized_party` (`Some` → JSON `"authorized_party":"paigasus-console"`; `None` → the key is absent).
  - `authenticate_token.rs`: `introspect_dpop_carries_the_authorized_party`, with `bound_claims` set to `authorized_party: Some("paigasus-console".into())`, asserts the `PrincipalContext` credential holds it.
  - `keycloak_e2e.rs`: after the introspect of the password-grant token assert `body["authorized_party"] == "paigasus-cli"`. Introspect the refresh-grant access token with the same `send` call and assert the same value.

- [ ] **Step 6: Implement the mapping.** `to_introspect_response`: `authorized_party.clone().unwrap_or_default()`. DTO: the `Option<String>` field. Run:
`cd rs && cargo nextest run -p paigasus-iam -p paigasus-iam-core --no-tests=pass -E 'test(authorized_party)'`
then `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --no-tests=pass -E 'binary(keycloak_e2e)'`
Expected: PASS.

- [ ] **Step 7: Mutation proofs.** Each mutation must compile and fail a named test:
  - read `aud` as the fallback when both claims are absent → `aud_is_never_read` fails;
  - read `client_id` before `azp` (return `client_id` when both are present) → `equal_azp_and_client_id_give_the_value_and_different_ones_give_none` fails;
  - skip rule 1 (always proved) → `an_untyped_token_on_an_issuer_with_no_lists_gives_none` and the Zitadel test fail.

- [ ] **Step 8: Docs.** `iam.toml.example`: under the issuer marker-claims comment, add the rule of §6.2 in four lines (proved access token; `act` gives none; `azp` then `client_id`; `aud` is never read; supported: Keycloak, Zitadel with a defence list; any other IdP gives an empty field). `charts/paigasus/README.md`: one paragraph next to the marker-claims text with the same facts and "the agent host then refuses every approval". `CHANGELOG.md` `[Unreleased]` `### Added`: "`IntrospectResponse.authorized_party` (REST: `authorized_party`, absent when empty) (SMA-954)".

- [ ] **Step 9: Verify and commit.**
Run: `cd rs && cargo clippy --workspace -- -D warnings && cargo nextest run -p paigasus-iam -p paigasus-iam-core --no-tests=pass --lib`
Expected: PASS.

```bash
git add rs/crates/services/paigasus-iam rs/crates/libs/paigasus-iam-core charts/paigasus/README.md
git commit -m "feat(rs): IAM returns the authorized party of a proved access token (SMA-954)"
```

---

### Task 3: The agent host binds approvals to approver clients

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/application/approver_clients.rs`
- Modify: `src/application/mod.rs` (the module), `src/application/auth.rs:48-54` (`CallerKind`)
- Modify: `src/adapters/http/auth.rs:176-185` (`oidc_caller`), its test `user()` :407
- Modify: `src/application/approvals.rs` (`ApprovalDesk`, `new`, `authorize` step 2a, `RefusalWarnings`)
- Modify: `src/adapters/approvals/metrics.rs` (`RefusalReason`, `count_refusal`, `prime_approval_metrics`, `expected_series`)
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (:308, the `ALL` list ~:800, the test ~:964)
- Modify: `src/config.rs` (`ApprovalsConfig` :349, `validate` :401, `ConfigError`, tests :4318+, `approvals_cfg` :4324)
- Modify: `src/main.rs:792-795`
- Modify: the `CallerKind::Oidc` literals: `src/application/delivery/tests.rs:53`, `src/application/agents/tests.rs:440`, `src/application/credentials/tests.rs:54`, `tests/worker_pool_pg.rs:364`
- Modify: `tests/support/fake_iam.rs` (:212-221), `tests/support/approvals.rs`, `tests/approvals_http.rs`, `tests/approvals_grpc.rs`, `tests/approvals_reply_pg.rs`, and any other caller of `ApprovalDesk::new` (`rg 'ApprovalDesk::new' rs/crates/services/paigasus-agent-host`)
- Modify: `agent-host.toml.example:190-202`, `README.md` (`## Approvals` :1523, `### Residual risk: self-approval` :1664, `### Metrics`, `### Deploy order`), `CHANGELOG.md` `[Unreleased]`
- Modify: `docs/ops/RUNBOOK-agent-host.md` §2.10 (:236-247) (the metric row; `repo:observability-drift` reads it)

**Interfaces:**
- Consumes: `pb::IntrospectResponse.issuer`, `.authorized_party` (Task 1, Task 2).
- Produces:
  - `CallerKind::Oidc { member_orgs: Vec<Uuid>, issuer: String, authorized_party: Option<String> }`.
  - `pub struct ApproverClients` (private `Vec<(String, String)>`), `pub const MAX_APPROVER_CLIENTS: usize = 16;`
  - `impl ApproverClients { pub fn new(entries: Vec<(String, String)>) -> Result<Self, ApproverClientsError>; pub fn allows(&self, issuer: &str, client_id: &str) -> bool }` — exact, case-sensitive.
  - `#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)] pub enum ApproverClientsError { Empty, TooMany(usize), IssuerNotHttps(usize), IssuerTooLong(usize), BadClientId(usize), Duplicate(usize) }` (the `usize` is the entry index; the count for `TooMany`).
  - `ApprovalDesk::new(store: Arc<dyn ApprovalStore>, keys: Arc<TokenKeys>, iam: Arc<dyn Iam>, approvers: ApproverClients) -> Self`.
  - `config::ApproverClientConfig { issuer: String, client_id: String }` with `#[serde(deny_unknown_fields)]`; `ApprovalsConfig.approver_clients: Vec<ApproverClientConfig>` with `#[serde(default)]`; `ApprovalsConfig::approver_clients(&self) -> Result<ApproverClients, ApproverClientsError>`.
  - `ConfigError::ApproverClients(ApproverClientsError)` with `#[error("approvals.approver_clients: {0}")]`.
  - `names::AGENT_HOST_APPROVAL_REFUSALS_TOTAL = "agent_host_approval_refusals_total"`.
  - `pub enum RefusalReason { Client }` with `ALL` and `as_str()` (`"client"`); `pub(crate) fn count_refusal(reason: RefusalReason)`.
  - `pub(crate) struct RefusalWarnings` with `fn should_warn(&self, reason: RefusalReason, now: Instant) -> bool`; `const REFUSAL_WARN_INTERVAL: Duration = Duration::from_secs(60);`
  - Test support: `fake_iam::FAKE_ISSUER = "https://idp.test/realms/paigasus"`, `fake_iam::APPROVER_CLIENT = "paigasus-console"`; `FakeIam::add_oidc_user` now sets that issuer and client; new `FakeIam::add_oidc_user_from(&self, token: &str, principal: Uuid, orgs: &[Uuid], issuer: &str, authorized_party: &str)` (an empty `authorized_party` gives the empty field); `support::approvals::approver_clients() -> ApproverClients`.

- [ ] **Step 1: Write the failing unit tests** in `approver_clients.rs`:
  - `a_valid_list_allows_only_its_exact_pairs`: `allows(ISS, "paigasus-console")` true; `allows(ISS, "Paigasus-Console")` false; `allows("https://other", "paigasus-console")` false; `allows(&format!("{ISS}/"), "paigasus-console")` false.
  - `each_bad_list_is_refused`: `vec![]` → `Empty`; 17 distinct entries → `TooMany(17)`; `http://…` → `IssuerNotHttps(0)`; an issuer of 2049 bytes → `IssuerTooLong(0)`; client ids `""`, `" x"`, `"x "`, `"a\u{1}b"`, 257 bytes → `BadClientId(0)`; two equal entries → `Duplicate(1)`. 16 entries → `Ok`.

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'test(approver_clients)'`. Expected: compile FAIL.

- [ ] **Step 3: Implement `ApproverClients`.** Parse the issuer with `url::Url::parse` (the parser of `link_base_url`), scheme `https`, at most 2048 bytes.

- [ ] **Step 4: Run.** Same command. Expected: PASS.

- [ ] **Step 5: Write the failing config tests** in `config.rs` (use `with_approvals`, `set`, `figment::Jail` as `approvals_defaults_hold` does). Update `approvals_cfg` with one valid entry.
  - `approvals_needs_approver_clients`: the key absent, and `approver_clients = []` → `Err(ConfigError::ApproverClients(Empty))`, and `err.to_string()` starts with `approvals.approver_clients`.
  - `approvals_refuses_bad_approver_clients`: a duplicate, an `http` issuer, a client id with white space and 17 entries → each `ConfigError::ApproverClients(_)` with the key text.
  - `approvals_refuses_an_unknown_approver_client_member`: a TOML entry with `audience = "x"` in a Jail → the load fails, and the error text contains `approver_clients`.

- [ ] **Step 6: Implement the config.** `ApprovalsConfig::validate` calls `self.approver_clients()` and maps the error. Run: `cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'test(approvals_)'`. Expected: PASS.

- [ ] **Step 7: Write the failing approval tests.** Set up `support::approvals` so that the desk gets `approver_clients()` and the owner token comes from `add_oidc_user` (approver pair). Register extra users with `add_oidc_user_from`:
  - `tests/approvals_http.rs`:
    - `the_owner_reads_and_approves` stays green (approver pair).
    - `another_client_of_the_owner_is_forbidden_for_read_and_decide`: the owner with client `paigasus-cli` on `FAKE_ISSUER` → GET and POST are 403 `approval-forbidden`; the row stays `open` (`store.row(..)`).
    - `the_approver_client_on_another_issuer_is_forbidden`: issuer `https://idp.other/realms/paigasus` → 403.
    - `an_empty_or_differently_cased_client_is_forbidden`: `""` and `Paigasus-Console` → 403.
    - `a_wrong_client_with_a_bad_token_is_403_not_404`: client `paigasus-cli`, path token `v1.` + garbage → 403.
    - `an_issuer_with_a_trailing_slash_is_refused_and_logged`: issuer `FAKE_ISSUER/` → 403; with `capture_logs_at(WARN)` the text contains `approval refused: the token is not from an approver client`, the owner PRN, `https://idp.test/realms/paigasus/` and `paigasus-console`.
    - `a_client_refusal_is_counted`: a `DebuggingRecorder` as `approvals_http.rs:285` uses it; after two refusals `agent_host_approval_refusals_total{reason="client"}` is `DebugValue::Counter(2)`.
  - `tests/approvals_grpc.rs`: `another_client_is_permission_denied`: `GetApproval` and `DecideApproval` with the `paigasus-cli` user → `Code::PermissionDenied` and reason `approval-forbidden` (`refusal(&status)`).
  - `tests/approvals_reply_pg.rs`: `another_client_is_forbidden_and_the_row_stays_open`: POST approve → 403; `state()` is `open`; `events()` is empty.
  - `metrics.rs`: add `(AGENT_HOST_APPROVAL_REFUSALS_TOTAL, [("reason","client")])` to `expected_series()`; `every_new_series_is_primed_at_zero` must fail first.
  - `approvals.rs` unit: `refusal_warnings_limit_one_line_per_reason_per_interval` with explicit `Instant`s: first `true`, at +59 s `false`, at +60 s `true`.

- [ ] **Step 8: Run.** `cd rs && cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'binary(approvals_http) | binary(approvals_grpc) | test(primed) | test(refusal_warnings)'` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'binary(approvals_reply_pg)'`. Expected: FAIL (compile, then assertions).

- [ ] **Step 9: Implement.** `CallerKind::Oidc` fields; `oidc_caller` sets `issuer: resp.issuer.clone()` and maps an empty `authorized_party` to `None`. `ApprovalDesk` holds `approvers` and a `RefusalWarnings`. In `authorize`, directly after step 2 and before step 3, add:

```rust
// 2a. The token was issued to an approver client (SMA-954). Before the token check, so a
// wrong client learns nothing about the token, the row or the MAC.
```

  On a refusal: `count_refusal(RefusalReason::Client)`; when `should_warn` is true, `tracing::warn!(principal = %prn, issuer = %issuer, client_id = %party.unwrap_or("none"), "approval refused: the token is not from an approver client")`; return `ReplyError::Forbidden`. Prime the new series in `prime_approval_metrics`. Add the name to `names.rs` (const, `ALL`, and `the_agent_host_approval_families_are_registered`). `main.rs`: build `a.approver_clients()?` (config validation already passed) and pass it to `ApprovalDesk::new`. Fix every other `CallerKind::Oidc` literal with `issuer: String::new(), authorized_party: None`.

- [ ] **Step 10: Run.** Same commands as Step 8, plus `cargo nextest run -p paigasus-observability --no-tests=pass`. Expected: PASS.

- [ ] **Step 11: Mutation proof.** Delete step 2a: `another_client_of_the_owner_is_forbidden_for_read_and_decide` and `the_approver_client_on_another_issuer_is_forbidden` fail. Restore by hand.

- [ ] **Step 12: Docs.**
  - `agent-host.toml.example`: in the commented `[approvals]` block add the `approver_clients` lines of spec §6.3, marked `# required. 1 to 16 entries`.
  - `README.md` `## Approvals`: replace `### Residual risk: self-approval` with `### The approver clients (SMA-954)`. It holds: step 2a; the table of preconditions I1 to I6 of spec §3.1 (I5 marked **Required**); the upgrade order of §6.8 (IAM first; until then every approval is 403); the rollback rule (remove `approver_clients` before the older binary starts); the troubleshooting row "every approval is 403 after the upgrade → check the IAM version, then the warn line's issuer and client id against `approver_clients`"; the residual risks R3, R9, R11 in one sentence each. Add the counter to `### Metrics`.
  - `CHANGELOG.md` `[Unreleased]`: under `### Added`, the SMA-795 entry (deferred tool call approvals: `[approvals]`, `ApprovalService`, the reply routes, the approval metrics) if it is not there, and the SMA-954 entry: "`approvals.approver_clients` (required), step 2a, `agent_host_approval_refusals_total`". Under `### Changed`: "A reply from a token of another client is 403 `approval-forbidden`".
  - `RUNBOOK-agent-host.md` §2.10: the row `| agent_host_approval_refusals_total | counter | reason (client) | Approval reads and decisions refused before the token check. Each reason starts at 0. |`.

- [ ] **Step 13: Verify and commit.**
Run: `cd rs && cargo clippy --workspace -- -D warnings && cargo nextest run -p paigasus-agent-host --no-tests=pass --lib` and `moon run repo:observability-drift`
Expected: PASS.

```bash
git add rs/crates/services/paigasus-agent-host rs/crates/libs/paigasus-observability docs/ops/RUNBOOK-agent-host.md
git commit -m "feat(rs): agent host accepts approvals only from approver clients (SMA-954)"
```

---

### Task 4: The egress header rule and the agent marker

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/marker.rs`
- Modify: `rs/crates/libs/paigasus-egress-core/src/lib.rs:26-28` (module and exports)
- Modify: `rs/crates/libs/paigasus-egress-core/src/validate.rs:138-157` (`DENIED_HEADERS`, the shared rule), tests :337
- Modify: `rs/crates/libs/paigasus-egress-core/src/policy.rs` (`Injection::for_static` :204, `HeaderPolicy::prepare` :302, tests :358+)
- Modify: `rs/crates/services/paigasus-egress-proxy/src/config.rs` (`ConfigError` ~:95, `validate` :223-227, tests :490)
- Modify: `rs/crates/services/paigasus-egress-proxy/src/bindings.rs` (tests ~:438)
- Modify: `rs/crates/services/paigasus-egress-proxy/tests/proxy_pg.rs`
- Modify: `rs/crates/services/paigasus-egress-proxy/README.md` (:115-117, :271, `## Residual risks` :192)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/credentials/tests.rs` (the write-time test)

**Interfaces:**
- Produces:
  - `paigasus_egress_core::AGENT_EGRESS_HEADER: &str = "paigasus-agent-egress"` (in `marker.rs`, exported from `lib.rs`).
  - `paigasus_egress_core::is_marked(headers: &http::HeaderMap) -> bool` (`contains_key`, any value).
  - `paigasus_egress_core::check_credential_header(name: &str) -> Result<(), FieldError>` (exported). `validate_header` is removed; `validate_draft` calls the new function.
  - `DENIED_HEADERS` gets `"cookie"` (11 names).
  - `ConfigError::StripHeaderIsMarker(usize)` with `#[error("strip_headers entry {0} names paigasus-agent-egress, which the sidecar always sets")]`.

- [ ] **Step 1: Write the failing egress-core tests.**
  - `validate.rs`: `a_cookie_header_is_refused_in_any_case`: for `cookie`, `Cookie`, `COOKIE` a `StaticHeader` draft → `field(..) == "header"`. `check_credential_header_matches_the_draft_rule`: `check_credential_header("x-api-key")` is `Ok`; each name of `raw_header_rules` and `cookie` is `Err(FieldError("header"))`.
  - `policy.rs`:
    - `for_static_refuses_the_shared_rule`: `Injection::for_static(&raw_kind(n), &secret(..))` is `Err(InjectionError::InvalidName)` for `cookie`, `Cookie`, `proxy-x`, `x-forwarded-for`.
    - `prepare_marks_every_request`: with `bearer_inj()`, with `None`, on a WebSocket upgrade (the request of `a_websocket_upgrade_keeps_its_two_headers`), and on `Parts` with `Version::HTTP_2` → `parts.headers.get_all(AGENT_EGRESS_HEADER)` has exactly one value, `"1"`.
    - `the_agent_cannot_set_or_remove_the_marker`: agent values `"0"`, `""`, two copies, `Paigasus-Agent-Egress: 0`, and `Connection: paigasus-agent-egress` with `paigasus-agent-egress: 0` → after `prepare`, exactly one value `"1"`.
    - `is_marked_counts_any_value` in `marker.rs`: `"1"`, `""` → true; no header → false.

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-egress-core --no-tests=pass`. Expected: compile FAIL.

- [ ] **Step 3: Implement.** `check_credential_header` holds the old body of `validate_header` (lower-case, parse, `DENIED_HEADERS`, the three prefixes). `Injection::for_static` calls it for `StaticHeader` and maps `Err` to `InjectionError::InvalidName`. `prepare`, as its last step after the injection block: `parts.headers.remove(AGENT_EGRESS_HEADER)` then `insert(AGENT_EGRESS_HEADER, HeaderValue::from_static("1"))`. The marker has no setting.

- [ ] **Step 4: Run.** Same command. Expected: PASS.

- [ ] **Step 5: Write the failing proxy tests.**
  - `config.rs`: `a_strip_header_that_names_the_marker_is_refused`: `["x-ok","Paigasus-Agent-Egress"]` → `Err(ConfigError::StripHeaderIsMarker(1))`.
  - `bindings.rs`: `a_sealed_cookie_header_is_an_invalid_binding`: for `cookie` and `Cookie`, as `a_header_name_that_cannot_be_injected_is_skipped` does: `usable` is empty, `skipped == [(id, 1, Skip::InvalidBinding)]`, `blocked` holds `api.test:443`, and `run_bindings(..)` gives `Route::Unusable` for `api.test:443`. `a_sealed_forwarded_header_is_an_invalid_binding`: `proxy-x` and `x-forwarded-for` the same way. `another_static_header_is_still_usable`: `x-api-key` → `usable.len() == 1`.
  - `proxy_pg.rs` (Docker): add `assert_eq!(recorded.headers.get_all("paigasus-agent-egress").iter().collect::<Vec<_>>(), [&"1"])` to `an_egress_domain_passes_without_injection` (pass-through), `the_agent_authorization_is_replaced` (injected), the h2 leg of `injection_works_over_http1_and_http2`, and `a_websocket_handshake_gets_the_credential`. Add `an_agent_marker_is_replaced` (agent sends `paigasus-agent-egress: 0` to `pass.test` → upstream sees one `1`).
  - `paigasus-agent-host` `src/application/credentials/tests.rs`: `a_cookie_header_is_an_invalid_credential_field`: a `StaticHeader` draft with `Cookie` → `AdminError::InvalidCredentialField("header")`.

- [ ] **Step 6: Implement** `StripHeaderIsMarker` in `Config::validate` (`eq_ignore_ascii_case`). Run:
`cd rs && cargo nextest run -p paigasus-egress-proxy -p paigasus-agent-host --no-tests=pass --lib` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-egress-proxy --no-tests=pass -E 'binary(proxy_pg)'`
Expected: PASS.

- [ ] **Step 7: Mutation proofs.** Remove `"cookie"` from `DENIED_HEADERS`: `a_cookie_header_is_refused_in_any_case`, `a_sealed_cookie_header_is_an_invalid_binding` and `a_cookie_header_is_an_invalid_credential_field` fail. Remove the insert in `prepare`: `prepare_marks_every_request` and the `proxy_pg` assertions fail.

- [ ] **Step 8: Docs** (`paigasus-egress-proxy/README.md`). In `## The proxy of a run`: the sidecar removes every agent copy of `paigasus-agent-egress` and sets `paigasus-agent-egress: 1` on every request, with no setting to turn it off; a WebSocket handshake gets it; the bytes after `101` do not. The `strip_headers` row: the marker name is refused. In `## Residual risks`: R10 (every outside host sees the header), and the scope of §6.7 (the sidecar's own `token_url` calls, relays). A credential with a `cookie` header is `invalid_binding` at run time; the operator signal is the `invalid_binding` skip label; the host answers 403 `credential_unusable`. One sentence on the optional IdP hardening of §6.7.

- [ ] **Step 9: Verify and commit.**
Run: `cd rs && cargo clippy --workspace -- -D warnings`. Expected: PASS.

```bash
git add rs/crates/libs/paigasus-egress-core rs/crates/services/paigasus-egress-proxy \
  rs/crates/services/paigasus-agent-host/src/application/credentials/tests.rs
git commit -m "feat(rs): egress refuses cookie credentials and marks every agent request (SMA-954)"
```

---

### Task 5: The agent host refuses a marked approval request

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/application/approvals.rs` (`get`, `decide`, `authorize`)
- Modify: `src/adapters/http/approvals.rs` (`get_approval`, `post_decision`), `src/adapters/grpc/approval_service.rs` (`get_approval`, `decide_approval`)
- Modify: `src/adapters/approvals/metrics.rs` (`RefusalReason::AgentMarker`, `expected_series`)
- Modify: every caller of `desk.get` / `desk.decide` in tests (`rg 'desk\.(get|decide)\(|\.decide\(None|\.get\(Some' tests src`)
- Modify: `README.md` (`### The approver clients (SMA-954)`), `docs/ops/RUNBOOK-agent-host.md` §2.10 (the row)

**Interfaces:**
- Consumes: `paigasus_egress_core::is_marked` (Task 4), `RefusalReason`, `count_refusal`, `RefusalWarnings` (Task 3).
- Produces:
  - `ApprovalDesk::get(&self, bearer: Option<&str>, token: &str, marked: bool) -> Result<ApprovalView, ReplyError>`.
  - `ApprovalDesk::decide(&self, bearer: Option<&str>, token: &str, decision: Option<Decision>, marked: bool) -> Result<ApprovalView, ReplyError>`.
  - `RefusalReason::AgentMarker` (`as_str()` = `"agent_marker"`).

- [ ] **Step 1: Write the failing tests.**
  - `tests/approvals_http.rs`: `a_marked_request_is_refused_before_iam`: for the values `["1", "", "0"]` and for a request with two copies, GET and POST with the owner token (an approver pair) → 403 `approval-forbidden`; `fake.introspections()` is unchanged (0 new calls); the row stays `open`. With `capture_logs_at(WARN)` the text contains `agent_marker`. With a `DebuggingRecorder`, `agent_host_approval_refusals_total{reason="agent_marker"}` equals the number of refused requests.
  - `tests/approvals_grpc.rs`: `a_marked_grpc_request_is_permission_denied`: `GetApproval` and `DecideApproval` with metadata `paigasus-agent-egress: 1` and with the empty value → `Code::PermissionDenied`, reason `approval-forbidden`; no new introspection.
  - `metrics.rs`: add `(AGENT_HOST_APPROVAL_REFUSALS_TOTAL, [("reason","agent_marker")])` to `expected_series()`.

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'binary(approvals_http) | binary(approvals_grpc) | test(primed)'`. Expected: FAIL.

- [ ] **Step 3: Implement.** Both adapters compute `marked` with `is_marked` (gRPC: `&request.metadata().clone().into_headers()`, before `into_inner`) and pass it. `authorize` gets `marked: bool` and checks it first, before step 1:

```rust
// 0. A request through the egress sidecar is never an approval (SMA-954, §6.7).
```

  On a refusal: `count_refusal(RefusalReason::AgentMarker)`; when `should_warn`, `tracing::warn!(reason = "agent_marker", "approval refused: the request came through the egress sidecar")`; return `ReplyError::Forbidden`. Add `AgentMarker` to `RefusalReason::ALL`.

- [ ] **Step 4: Run.** Same command, plus `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'binary(approvals_reply_pg) | binary(approvals_metrics_pg)'`. Expected: PASS.

- [ ] **Step 5: Mutation proof.** Delete step 0: `a_marked_request_is_refused_before_iam` and `a_marked_grpc_request_is_permission_denied` fail. Restore by hand.

- [ ] **Step 6: Docs.** README: one paragraph on the marker check (any value, before IAM, the reason label) and the post-deploy check of §6.8 (`curl -H 'paigasus-agent-egress: 1'` to the public approval route → 403; without the header → not 403). Runbook row: `reason` now `client`, `agent_marker`.

- [ ] **Step 7: Verify and commit.**
Run: `cd rs && cargo clippy --workspace -- -D warnings && moon run repo:observability-drift`. Expected: PASS.

```bash
git add rs/crates/services/paigasus-agent-host docs/ops/RUNBOOK-agent-host.md
git commit -m "feat(rs): agent host refuses approval requests that carry the agent marker (SMA-954)"
```

---

### Task 6: IAM refuses a marked request on the policy-writing actions

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/agent_egress.rs`
- Modify: `rs/crates/services/paigasus-iam/src/application/mod.rs` (the module)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (:132 area and tests :411+)
- Modify: `rs/crates/services/paigasus-iam/src/application/authorize.rs` (`Authorize`, `check`, tests)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/auth.rs` (the header helper)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/auth_middleware.rs:36` (`require_bearer`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/authn.rs:223` (`AuthEnforce::call`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/mod.rs:599` (`Authorize::new(..).with_egress_audit(..)`)
- Modify: `rs/crates/services/paigasus-iam/Cargo.toml` (`[dev-dependencies] paigasus-egress-core`)
- Test: `tests/http_authz.rs`, `tests/http_tool_policies.rs`, `tests/grpc_agent_policies.rs`, `tests/grpc_system_retirement.rs`, and the REST system-retirement test file (`rg -l system_retirement rs/crates/services/paigasus-iam/tests`)
- Modify: `rs/crates/services/paigasus-iam/CHANGELOG.md`

**Interfaces:**
- Produces:
  - `paigasus_iam_core::Action::REFUSED_FOR_AGENT_EGRESS: &[Action]` = `[PutPolicy, DeletePolicy, RetireSystemPolicy, ManageToolPolicies, ManageToolPolicyFloor, ManageToolPolicySettings, ManageCredentials, ManageToolCatalog]`, with a doc comment: these actions change what an agent may do or whether a tool call defers; a request through the egress sidecar must not perform them (SMA-954 §6.9); role grants are not here because a grant changes who may act.
  - `impl Action { pub fn refused_for_agent_egress(&self) -> bool }` — an exhaustive `match` with no wildcard, so a new variant must be classified to compile.
  - `application::agent_egress`: `pub const AGENT_EGRESS_HEADER: &str = "paigasus-agent-egress";` `pub async fn scope<F: Future>(marked: bool, f: F) -> F::Output;` `pub fn is_marked() -> bool` (false outside a scope).
  - `adapters::auth::is_agent_egress(headers: &http::HeaderMap) -> bool`.
  - `Authorize::with_egress_audit(self, sink: Arc<dyn AuditSink>) -> Self`.
  - The refusal event: `AuthzDecisionEvent { principal_prn: actor.canonical(), action: action.as_wire().to_owned(), resource_prn: resource.canonical(), effect: Effect::Deny, determining_policies: vec!["agent_egress".to_owned()], at: Utc::now() }`.

Note: the final review added `ManageToolCatalog` to the list, so the list now holds eight actions.

Note: `ManageToolPolicies` covers the tool policy sets and `PutAgentPolicySet`. `PutAgentPolicySet` is an RPC, not an `Action`.

- [ ] **Step 1: Write the failing unit tests.**
  - `action.rs`: `the_agent_egress_list_is_pinned`: `Action::REFUSED_FOR_AGENT_EGRESS` equals the eight variants above in that order; for every `a` in `Action::ALL`, `a.refused_for_agent_egress() == REFUSED_FOR_AGENT_EGRESS.contains(&a)`.
  - `agent_egress.rs`: `is_marked_is_false_outside_a_scope`; `is_marked_is_true_inside_a_marked_scope_and_false_inside_an_unmarked_one`; `the_header_name_equals_the_egress_core_name`: `assert_eq!(AGENT_EGRESS_HEADER, paigasus_egress_core::AGENT_EGRESS_HEADER)`.
  - `authorize.rs`: `a_marked_check_refuses_every_listed_action_and_audits_it`: a `FakeAuthorizer` that allows everything at `root_prn()`, a recording `AuditSink` fake; inside `agent_egress::scope(true, ..)` each listed action → `Err(TenancyError::Forbidden)`, and the sink holds one event per action with `determining_policies == ["agent_egress"]`; `ReadToolPolicies` → `Ok`. `an_unmarked_check_is_unchanged`: the same calls in `scope(false, ..)` → `Ok`, and the sink is empty.

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-iam -p paigasus-iam-core --no-tests=pass -E 'test(agent_egress) | test(is_marked) | test(marked_check)'`. Expected: compile FAIL.

- [ ] **Step 3: Implement** the list, the task-local (`tokio::task_local! { static AGENT_EGRESS: bool; }`, `is_marked` uses `try_with(..).unwrap_or(false)`), `with_egress_audit`, and the check at the start of `Authorize::check`: when `agent_egress::is_marked() && action.refused_for_agent_egress()`, record the event (when a sink is set) and return `Err(TenancyError::Forbidden)` before the authorizer is called. Wire `with_egress_audit` at `http/mod.rs:599` with the `Arc<dyn AuditSink>` that the Cedar authorizer gets there.

- [ ] **Step 4: Run.** Same command. Expected: PASS.

- [ ] **Step 5: Write the failing integration tests.** Use `support::app`, `support::send_raw_parts` (or `send` plus a header variant) and `MockIdp::bearer`. Each test sends the same request twice, with `paigasus-agent-egress: 1` and without; with the marker → 403 and no change (read the resource back), without → success.
  - `http_authz.rs`: `a_marked_put_policy_and_delete_policy_are_forbidden`.
  - `http_tool_policies.rs`: `marked_tool_policy_writes_are_forbidden` (PUT `/v1/organizations/{id}/tool-policy-set`, PUT `/v1/tool-policy-floor`, PUT `/v1/organizations/{id}/tool-policy-settings`); `a_marked_tool_policy_read_succeeds`.
  - The REST system-retirement test file: `a_marked_retirement_is_forbidden`.
  - `grpc_agent_policies.rs`: `a_marked_put_agent_policy_set_is_permission_denied` (metadata `paigasus-agent-egress: ""`).
  - `grpc_system_retirement.rs`: `a_marked_retirement_is_permission_denied`.

- [ ] **Step 6: Implement the adapters.** `require_bearer`: compute `is_agent_egress(request.headers())` first, then run the whole body inside `agent_egress::scope(marked, async move { .. })`. `AuthEnforce::call`: the same, around the boxed future body. Run:
`PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --no-tests=pass -E 'test(marked)'`
Expected: PASS.

- [ ] **Step 7: Mutation proof.** Delete the check in `Authorize::check`: `a_marked_check_refuses_every_listed_action_and_audits_it` and every Step 5 test fail. Delete the `scope` wrapper in `require_bearer` only: the REST tests fail and the gRPC tests pass.

- [ ] **Step 8: Docs.** IAM `CHANGELOG.md` `[Unreleased]` `### Changed`: "A request with the header `paigasus-agent-egress` is refused (403 / `PERMISSION_DENIED`) for `PutPolicy`, `DeletePolicy`, `RetireSystemPolicy`, `ManageToolPolicies`, `ManageToolPolicyFloor`, `ManageToolPolicySettings` and `ManageCredentials`. The deny audit names `agent_egress` (SMA-954)."

- [ ] **Step 9: Verify and commit.**
Run: `cd rs && cargo clippy --workspace -- -D warnings && moon run :deny :machete`. Expected: PASS.

```bash
git add rs/crates/services/paigasus-iam rs/crates/libs/paigasus-iam-core rs/Cargo.lock
git commit -m "feat(rs): IAM refuses policy writes that carry the agent marker (SMA-954)"
```

---

### Task 7: The agent host refuses a marked agent or credential write

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/http/agents/mod.rs` (:40-60, `authenticate_middleware`)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/grpc/slot.rs` (:60-83, `call`, `guarded`)
- Test: `tests/agents_http.rs`, `tests/agents_grpc.rs`, `tests/credentials_grpc.rs`
- Modify: `README.md` (the agents and credentials sections: one sentence each), `CHANGELOG.md` `[Unreleased]`

**Interfaces:**
- Consumes: `paigasus_egress_core::is_marked` (Task 4).
- Produces:
  - `const AGENT_EGRESS_REFUSED_ROUTES: [(Method, &str); 2] = [(Method::POST, "/v1/agents"), (Method::PATCH, "/v1/agents/{agent}")];` in `http/agents/mod.rs`.
  - `const AGENT_EGRESS_REFUSED_METHODS: [&str; 6] = ["CreateAgent", "UpdateAgent", "CreateCredential", "UpdateCredential", "ReplaceCredentialSecret", "DeleteCredential"];` in `grpc/slot.rs`.
  - `GrpcSlot::guarded` takes `method: &'static str`.

- [ ] **Step 1: Write the failing tests.** Each test checks that no IAM call happened (the `StubIam` call count, or no `IsAuthorized` record) and that nothing was written (a read back, or the row count).
  - `agents_http.rs`: `marked_create_and_update_are_forbidden`: POST `/v1/agents` and PATCH `/v1/agents/{id}` with `paigasus-agent-egress: 1` → 403 with the existing `forbidden` body; `marked_reads_succeed`: GET `/v1/agents` and GET `/v1/agents/{id}` with the marker → 200.
  - `agents_grpc.rs`: `marked_create_and_update_are_permission_denied`; `a_marked_list_succeeds`.
  - `credentials_grpc.rs` (Docker): `marked_credential_writes_are_permission_denied` (create, update, replace secret, delete; with the values `1` and the empty value); `marked_credential_reads_succeed` (get, list).

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'test(marked)'` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --no-tests=pass -E 'binary(credentials_grpc) and test(marked)'`. Expected: FAIL.

- [ ] **Step 3: Implement.** HTTP: in `authenticate_middleware`, before `authenticate_request`, refuse when `is_marked(req.headers())` and `(req.method(), req.extensions().get::<MatchedPath>())` matches an entry of `AGENT_EGRESS_REFUSED_ROUTES`; answer `AgentApiError(AdminError::Forbidden).into_response()`. gRPC: `call` passes `method` to `guarded`; `guarded` refuses after `self.admin()?` and before the bearer read when `AGENT_EGRESS_REFUSED_METHODS.contains(&method)` and `is_marked(&request.metadata().clone().into_headers())`, with `to_status(&AdminError::Forbidden)`.

- [ ] **Step 4: Run.** Same commands. Expected: PASS.

- [ ] **Step 5: Mutation proof.** Delete the HTTP check: `marked_create_and_update_are_forbidden` fails. Delete the gRPC check: `marked_create_and_update_are_permission_denied` and `marked_credential_writes_are_permission_denied` fail.

- [ ] **Step 6: Docs and commit.** README: "A request with `paigasus-agent-egress` cannot create or update an agent, or write a credential (SMA-954)." CHANGELOG `[Unreleased]` `### Changed`: the same fact.
Run: `cd rs && cargo clippy --workspace -- -D warnings`. Expected: PASS.

```bash
git add rs/crates/services/paigasus-agent-host
git commit -m "feat(rs): agent host refuses agent and credential writes with the agent marker (SMA-954)"
```

---

### Task 8: The consoles refuse a marked request

**Files:**
- Create: `ts/packages/paigasus-auth/src/core/agent-egress.ts`
- Modify: `ts/packages/paigasus-auth/src/next/get-session.ts` (`getSession`)
- Modify: `ts/packages/paigasus-auth/src/server.ts:108` (`createAuthRouteHandler`), and export `AGENT_EGRESS_HEADER` from `src/server.ts`
- Modify: `ts/packages/paigasus-auth/src/middleware.ts` (`createAuthMiddleware`)
- Modify: `ts/packages/paigasus-auth/moon.yml` (`tasks.test.inputs`: add `/rs/crates/libs/paigasus-egress-core/src/marker.rs`)
- Test: `ts/packages/paigasus-auth/tests/next/get-session.test.ts`, `tests/middleware.test.ts`, `tests/http/route-handler.test.ts`, new `tests/core/agent-egress.test.ts`; `tests/structure/exports.test.ts` only if the server export list is pinned there
- Modify: `ts/apps/gateway-console/proxy.ts`, `ts/apps/iam-console/proxy.ts` (the `location` rule)
- Test: `ts/apps/gateway-console/tests/unit/proxy.test.ts`, `ts/apps/iam-console/tests/unit/proxy.test.ts`, `ts/apps/gateway-console/tests/integration/approval-action.test.ts`

**Interfaces:**
- Consumes: the Rust constant in `rs/crates/libs/paigasus-egress-core/src/marker.rs` (Task 4), read as text.
- Produces:
  - `export const AGENT_EGRESS_HEADER = 'paigasus-agent-egress';` and `export function isAgentEgress(headers: Headers): boolean` (`headers.has(..)`) in `src/core/agent-egress.ts`.
  - `getSession(runtime)` returns `null` when `(await headers())` is marked, before it reads the cookie.
  - `createAuthRouteHandler(runtime)` answers a marked request to `/auth/login` or `/auth/callback` with `new Response(null, { status: 403, headers: { 'cache-control': 'no-store' } })`, before any IdP call.
  - `createAuthMiddleware(options)` answers a marked request (any path, public paths included) with `new NextResponse(null, { status: 403, headers: { 'cache-control': 'no-store' } })` as its first check.
  - Both proxies: a decision is final unless `decision.headers.has('x-middleware-next')`.

- [ ] **Step 1: Write the failing package tests.**
  - `tests/core/agent-egress.test.ts`: `'the TS marker name equals the Rust constant'`: read `rs/crates/libs/paigasus-egress-core/src/marker.rs` with the `REPO_ROOT` + `readFileSync` pattern of `ts/packages/paigasus-console-core/tests/unit/bulk-replay-ceiling.test.ts`; match `/^pub const AGENT_EGRESS_HEADER: &str = "([a-z-]+)";$/m`; expect the capture to equal `AGENT_EGRESS_HEADER`. `'the empty value counts as marked'`: `isAgentEgress(new Headers({ 'paigasus-agent-egress': '' }))` is `true`; an empty `Headers` is `false`.
  - `tests/next/get-session.test.ts`: mock `headers` next to `cookies` in the `vi.mock('next/headers', ..)` block. `'returns null for a marked request with a valid session cookie, and reads no session'`: values `'1'` and `''`; expect `null` and no store read. Existing tests set unmarked headers and stay green.
  - `tests/http/route-handler.test.ts`: `'refuses a marked login and callback with 403, an empty body and no-store, and calls no IdP'`: the IdP fake records no request; `await res.text()` is `''`; `cache-control` is `no-store`. `'an unmarked login still redirects'`.
  - `tests/middleware.test.ts`: `'answers a marked request with 403 and no-store, on a guarded and on a public path'`: `/orgs` with a cookie, `/auth/login`; values `'1'` and `''`; `res.headers.has('x-middleware-next')` is `false`. If the import-graph test there pins the module list of `middleware.ts`, add `src/core/agent-egress.ts` to it (the module imports nothing).

- [ ] **Step 2: Run.** `cd ts/packages/paigasus-auth && pnpm exec vitest run tests/core/agent-egress.test.ts tests/next/get-session.test.ts tests/http/route-handler.test.ts tests/middleware.test.ts`. Expected: FAIL.

- [ ] **Step 3: Implement** the four package changes and the `moon.yml` input. Run the same command. Expected: PASS.

- [ ] **Step 4: Write the failing app tests.**
  - Both `tests/unit/proxy.test.ts`, in a new `describe('the agent marker (SMA-954)')`: `proxy()` with `paigasus-agent-egress: 1` on `/auth/login`, `/auth/callback`, a guarded page with a cookie (gateway: `/approvals/v1.<43 A>.<43 A>`; iam: `/orgs`), and a POST with `next-action: x` and a cookie → `status` 403 and no `x-middleware-next` header. `'an unmarked request with a cookie still continues'`.
  - `gateway-console/tests/integration/approval-action.test.ts`: `'a marked request returns relogin and calls nothing'`: a valid session cookie and the marker in the mocked request headers (`tests/support/next-headers.ts`); expect `{ kind: 'failure', failure: 'relogin', correlationId: null }` and zero calls on the fake agent host.

- [ ] **Step 5: Run.** `moon run gateway-console-ts:test iam-console-ts:test`. Expected: FAIL.

- [ ] **Step 6: Implement** the proxy rule in both files: replace `if (decision.headers.has('location'))` with `if (!decision.headers.has('x-middleware-next'))`. Keep `guardApprovalHeaders` on the gateway branch. Update the comment above it.

- [ ] **Step 7: Run.** `moon run paigasus-auth-ts:test gateway-console-ts:test iam-console-ts:test paigasus-auth-ts:typecheck gateway-console-ts:typecheck iam-console-ts:typecheck ts:fmt ts:lint`. Expected: PASS.

- [ ] **Step 8: Mutation proofs.** Each must fail a test: remove the `getSession` check; remove the middleware check; put back the `location`-only rule in `gateway-console/proxy.ts`, then in `iam-console/proxy.ts`; change the TS constant to `paigasus-agent-egres`.

- [ ] **Step 9: Commit.**

```bash
git add ts/packages/paigasus-auth ts/apps/gateway-console ts/apps/iam-console
git commit -m "feat(ts): consoles refuse requests that carry the agent marker (SMA-954)"
```

---

### Task 9: The kind journey J3

**Files:**
- Create: `ts/apps/iam-console/tests/cluster/journeys/agent-marker.spec.ts`
- Modify: `ci/kind/run.sh:698-700`, `ci/kind/journeys-report.mjs` (header comment, `EXPECTED_STEPS` :37, the count :123), `ci/kind/journeys-report.test.mjs`, `ci/kind/README.md` (:18, :47)

**Interfaces:**
- Consumes: `loginAt`, `CONSOLE_HOST`, `SESSION_COOKIE` from `tests/cluster/support/login.ts`; the console behaviour of Task 8.
- Produces: one Playwright test, title `'J3: a request with the agent marker is refused by both consoles through the ingress (SMA-954)'`, with these five `test.step` titles, exactly:
  1. `'log in at /iam/orgs'`
  2. `'a marked /gateway/auth/login is 403 with an empty body and no-store'`
  3. `'the same login without the marker is the login redirect'`
  4. `'a marked approval page with a session is 403'`
  5. `'a marked IAM console page with a session is 403'`

- [ ] **Step 1: Write the checker change first.** `journeys-report.mjs`: the count `3`, the message `want exactly 3 (SMA-514 AC 3, SMA-954)`, and the key `'agent-marker.spec.ts'` with the five titles. `journeys-report.test.mjs`: update the fixtures to three files.
Run: `node --test ci/kind/journeys-report.test.mjs ci/kind/stub-check.test.mjs`
Expected: FAIL until the fixtures match, then PASS.

- [ ] **Step 2: Write the journey.** Steps 2 to 5 use `context.request.get(url, { headers: { 'paigasus-agent-egress': '1' }, maxRedirects: 0 })` against `https://console.paigasus.test`. Step 2: status 403, `await res.text()` is `''`, `cache-control` contains `no-store`. Step 3: no marker, status 302 and `location` starts with `https://idp.paigasus.test/`. Step 4: `/gateway/approvals/v1.${'A'.repeat(43)}.${'A'.repeat(43)}` with the session cookie of step 1 → 403. Step 5: `/iam/orgs` → 403.

- [ ] **Step 3: Change the run script and the README.** `run.sh`: `[ "$total" != 3 ]` and the message `journeys must hold exactly 3 tests (SMA-514 AC 3, SMA-954)`. README line 18: add "J3 agent marker"; line 47: "any count other than 3".
Run: `bash -n ci/kind/run.sh && moon run repo:actionlint` (the gate reads shell scripts; on this Mac see the root `CLAUDE.md` bash notes).
Expected: PASS.

- [ ] **Step 4: Run the journey when a kind cluster is available.**
Run: `bash ci/kind/run.sh up && bash ci/kind/run.sh images && bash ci/kind/run.sh install a && bash ci/kind/run.sh specs a && bash ci/kind/run.sh stub up && bash ci/kind/run.sh specs journeys`
Expected: three tests pass and the report check is green. The kind job is not a required check. If no cluster can run here, record that in the PR body.

- [ ] **Step 5: Commit.**

```bash
git add ts/apps/iam-console/tests/cluster/journeys/agent-marker.spec.ts ci/kind
git commit -m "test(ci): add the kind journey J3 for the agent marker (SMA-954)"
```

---

### Task 10: Deployment documentation

**Files:**
- Modify: `charts/paigasus/README.md` (`## The agent host (agentHost)` :397-431)
- Modify: `charts/paigasus/values.yaml` (`agentHost.configToml` comment, ~:292)
- Modify: `docs/ops/RUNBOOK-agent-host.md` (`#### Keys and settings` :941-950, `#### Rollout order` :987-1011)
- Modify: `docs/superpowers/specs/2026-12-15-sma-795-deferred-approvals-design.md` (R9, :1371-1379)

- [ ] **Step 1: Chart README.** In the approvals paragraph: `[approvals]` needs `approver_clients` (the gateway-console client and its issuer, byte for byte as IAM reports it). Add the upgrade order of spec §6.8 (IAM, agent host with `approver_clients` in the same roll, egress sidecar, consoles), the rollback rule, and the post-deploy `curl` check.

- [ ] **Step 2: values.yaml.** Extend the `configToml` comment: "[approvals] needs approver_clients, for example [{ issuer = "https://idp.example.com/realms/paigasus", client_id = "paigasus-console" }]." Keep it a comment. Run: `moon run repo:helm-render`. Expected: PASS.

- [ ] **Step 3: Runbook.** Key table row: `| approvals.approver_clients | required | 1 to 16 entries of issuer (https, the issuer that IAM reports) and client_id. A token of another client gets 403. |`. Rollout order: IAM before the agent host (an older IAM sends an empty `authorized_party`, so every approval is 403); add `approver_clients` in step 4; add the post-deploy check (`curl -H 'paigasus-agent-egress: 1'` to each console login URL and the approval route → 403, without the header → not 403); the troubleshooting line of spec §6.8.

- [ ] **Step 4: SMA-795 R9 note.** Append to R9: "SMA-954 builds option (b) and closes the cookie path. See `2026-12-17-sma-954-approval-client-binding-design.md`."

- [ ] **Step 5: Commit.**

```bash
git add charts/paigasus docs/ops/RUNBOOK-agent-host.md docs/superpowers/specs/2026-12-15-sma-795-deferred-approvals-design.md
git commit -m "docs(repo): document approver clients and the agent marker for deployments (SMA-954)"
```

---

### Task 11: The full gate graph

**Files:** none (a fix goes into a new commit with the scope of the task that owns the file).

- [ ] **Step 1: Run the graph of the root `CLAUDE.md` marker block.**
Run, from the repository root:

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; export PROTO_REPORTER=text
moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
  :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
  :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
  :http-extractor-envelope :input-liveness :promtool :observability-drift \
  :nats-permissions :release-parity :release-parity-py :release-parity-ts \
  :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
  :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :test-e2e \
  --base origin/main --include-relations
```

Expected: every task passes. On this Mac, re-run the gates that need another bash directly, as the root `CLAUDE.md` says (`repo:affected-smoke` under `/bin/bash`; `repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions`, `repo:version-lockstep` under `/opt/homebrew/bin/bash`; `repo:actionlint` only when its pipe preflight passes). On a failure, follow "Diagnosing an unattributed `moon ci` failure" in the root `CLAUDE.md`, Step 0 first.

- [ ] **Step 2: Codegen drift.** Run: `moon run contracts:generate --force && git status --porcelain`. Expected: no change.

- [ ] **Step 3: Record the result** (the commands, the verdicts, and any gate that has no local verdict) for the PR body. Do not push in this task.
