# Invite a person with a copyable link and an accept page (SMA-974) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An admin makes an invite and gets a one-time link. The person opens the link in the IAM console, logs in, sees the node and the role, and accepts. The first login never applies an invite.

**Architecture:** IAM stores an HMAC hash of a 32-byte token in the `invitation` row (m0023). `InvitationService` gets `RenewInvitationLink`, `PreviewInvitation` and `AcceptInvitation`. A new `InvitationAcceptService` holds the two authenticated calls of the person. The invite part of the first login goes away. The IAM console makes the link from its own public origin and serves the accept page in a new route group `(invite)`, behind the capability of § 8.6.

**Tech Stack:** Rust (SeaORM, tonic, axum, Cedar), Postgres, buf, Next.js 16, React 19, vitest, Playwright, Helm.

**Spec:** `docs/superpowers/specs/2026-12-21-sma-974-invite-link-design.md`. It replaces parts of `docs/superpowers/specs/2026-12-19-sma-930-invite-user-design.md`. Read both before each task. "§" in this plan is a section of the SMA-974 spec. "930 §" is a section of the SMA-930 spec.

## Global Constraints

- **Token:** 32 random bytes from `KeyEntropy` (`OsRngKeyEntropy`), base64url without padding, 43 characters.
- **Hash:** HMAC-SHA-256 with the API-key pepper (`HmacSecretHasher`) over the bytes `invitation-link:` followed by the 43 token characters. IAM stores only the hash, in `link_hash bytea`, with a partial unique index.
- **The token is returned one time**, in `CreateInvitation` and `RenewInvitationLink`. It goes only in a request body to IAM, never in an IAM URL path or query string.
- **No log line, audit record, metric label or error text holds the token or its hash.** No log line holds an email.
- An invite expires 14 days after its last link (`INVITATION_TTL_DAYS = 14`). `CreateInvitation` deletes rows that expired more than 30 days ago (`INVITATION_RETENTION_DAYS = 30`).
- The state is `expired` when `expires_at` is not after now, else `pending`. The column `failure` stays. New code writes `NULL` to it and never reads it.
- Invite roles: only `org_admin`/`org_member`, `team_admin`/`team_member`, `project_admin`/`project_member`, at their own level.
- Accept rule A: the link, an equal email (ASCII lower case), and `email_verified` that is not "not verified". `Verified` and `Unknown` are accepted.
- New reasons and their mapping:

| Reason | gRPC | HTTP |
|---|---|---|
| `invitation-invalid` | `NOT_FOUND` | 404 |
| `invitation-expired` | `FAILED_PRECONDITION` | 410 |
| `invitation-email-mismatch`, `invitation-email-not-verified`, `invitation-inviter-not-permitted`, `invitation-org-membership-required` | `PERMISSION_DENIED` | 403 |
| `invitation-node-archived` | `FAILED_PRECONDITION` | 409 |

- `user-already-exists` and `invitations-unavailable` stay in the registry. The invite calls no longer send them.
- Capabilities: `iam.invitations` is always on. The new capability is `iam.invitation.links` (see "Decisions" D1: the spec's `iam.invitation_links` cannot exist under the wire-key rule).
- Preview and accept: an authenticated human user with an OIDC token only. A service account or an API key gets `forbidden`.
- Audit actions: `CreateInvitation`, `RenewInvitationLink`, `CancelInvitation`, `AcceptInvitation`.
- Versions: IAM 0.8.0 and IAM console 0.10.0 (the release PR stamps them, see D8).
- `buf breaking` passes: the contracts only add fields, RPCs and values.
- Each new source file opens with the SPDX header (`// SPDX-License-Identifier: Apache-2.0`). Rust is edition 2024 with `warnings = deny`. Add code in the task that uses it.
- No permission check runs inside a transaction. No savepoint. No expected case makes a statement fail inside a transaction.
- The console is functional React. A Server Action follows `tests/unit/actions-structure.test.ts`: `iamClientsForAction()`, zod, no `mayI`, `revalidatePath`.
- Commits: conventional, with a workspace scope (`feat(contracts)`, `feat(rs)`, `feat(ts)`, `docs(repo)`). Each message ends with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `--no-verify`. No `git stash`, no `git reset HEAD~1`.
- Commands: first `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Work only in the worktree. Do not install host software.
- Postgres tests need Docker. Without Docker they skip and report a pass. For a filtered run set `PAIGASUS_REQUIRE_DOCKER=1`.

## Review Focus

1. **A pasted link has a character too many or too few** (a trailing `.` or `)` from a chat message, or a cut token). The page shows the "This link does not work" text and makes no IAM call. IAM answers `invitation-invalid`, never a 500. Tests: Task 2 (`parse`), Task 10 (page).
2. **The token email differs from the invite email only in letter case** (`Anna@X.io` against `anna@x.io`). Preview says `email_matches = true`, and accept works. Task 5.
3. **The access token has no `email` claim.** IAM compares the stored email of the user. A match accepts. A different stored email gives `invitation-email-mismatch`. Task 5.
4. **The person clicks Accept twice, or uses the back button and submits again.** The first click wins. The second gets `invitation-invalid`, and the page shows the text of that case. The button is disabled while the action runs. Tasks 5 and 10.
5. **The session ends between the page render and the click on Accept.** The action reports a missing session. The form reloads the page, which sends the person to the login and back to the same link. Task 10.

## Decisions of this plan (§ 13 left them open, or the code forced them)

- **D1. Capability key `iam.invitation.links`, value `CAPABILITY_IAM_INVITATION_LINKS = 15`.** `service_info.proto:45-52` and `Capability::as_wire_key` (`rs/crates/libs/paigasus-proto/src/capability.rs:21-27`) turn every `_` into `.`. The key `iam.invitation_links` of § 8.6 is not reachable and the file forbids it.
- **D2. The email of the token travels on the credential.** `Credential::Oidc` gets `email: TokenEmail` (`{ email: Option<String>, verification: EmailVerification }`, `Debug` redacts the email). `AuthenticateToken` fills it from `ValidatedClaims`. Accept reads it from `AuthContext.credential`. No other source of the claim exists after authentication.
- **D3. Two services.** `InvitationService` keeps the admin calls (create, renew, list, cancel). `InvitationAcceptService` (new file) holds preview and accept. Both are on `AppState`. One gRPC server and one HTTP router serve all six calls.
- **D4. `first_login.rs` is deleted.** `AuthenticateToken::jit_provision` calls `ExternalIdentityRepository::provision` again, as before SMA-930. `with_first_login`, `FirstLogin`, `FirstLoginWriter` and `lost_race` go away. `tests/first_login_pg.rs` goes away. Its one surviving fact becomes `an_open_invite_does_nothing_at_the_first_login` (Task 3).
- **D5. The role is sent as `role_key`.** IAM has no role display name (`authz/model.rs:133` `Role` has none). The console prints the label (table in Task 10).
- **D6. Create and renew over HTTP answer the invitation object with one more key `link_token`** (create 201, renew 200). The current create body is the flat `InvitationDto`, so this is additive.
- **D7. The accept action reads the token from a request header that `proxy.ts` sets** (`x-paigasus-invite-token`, taken from the URL path of a request to `/invite/<token>`; a value that the browser sends is deleted first). So the token is not in a bound action argument or a hidden field, and does not reach client JavaScript (§ 9.3).
- **D8. Versions.** Repo practice stamps versions in a separate release PR (`b43858b6`, PR 666). This PR writes the CHANGELOG entries under `## [Unreleased]` with the text of § 12. It does not change `Cargo.toml`, `package.json` or the chart tags.
- **D9. In-transaction refusals.** After the lock, an archived node gives `invitation-node-archived` and a changed or missing row gives `invitation-invalid`; an expiry that passed during the wait gives `invitation-expired`. The transaction is dropped. A refusal with a row (archived node) writes its `Denied` record in a new transaction, as `create` did for SMA-930.
- **D10. Console without the new capability.** With an IAM that does not report `iam.invitation.links`, the Members page shows the 0.9.0 "Add a member" dialog without any invite part, and no "Invited" section. The accept page shows "Invites are not available."

### Finding: `returnTo` and request-path logging (§ 9.3, § 10)

- **`returnTo` does not reach the identity provider.** `handleLogin` (`ts/packages/paigasus-auth/src/http/routes.ts:170-229`) validates `returnTo` and stores it in the login transaction of the session store (Redis or memory, `TXN_TTL_MS` = 10 min, `routes.ts:52`). The IdP gets only `state` = the transaction id (`routes.ts:216-222`). The callback reads `tx.returnTo` (`routes.ts:397`). So the cookie fallback of § 9.3 is **not needed**, and no task builds it. The login logs (`login.started`, `session.created`) carry no URL.
- **One console log line holds the request path:** `callIam` logs `iam.call_failed` with `path` (`ts/packages/paigasus-console-core/src/errors.ts:51-59`). The path comes from the request header `x-paigasus-request-path`, which `proxy.ts:43` sets. Task 10 makes the proxy write `/iam/invite` (without the token) into that header for an invite path. The console has no other request log.
- **Outside the console:** the ingress controller's access log holds `/iam/invite/<token>` and `/iam/auth/login?returnTo=…`. The console cannot change that. Task 7 puts it in the runbook.

## File map

| File | Responsibility |
|---|---|
| `contracts/proto/paigasus/iam/v1/iam.proto`, `common/v1/{error,service_info}.proto` | New RPCs, fields, 7 reasons, 1 capability |
| `rs/crates/libs/paigasus-iam-core/src/invitation.rs` | `LinkToken`, `LinkHash`, `InvitationLink`, the state rule |
| `rs/crates/libs/paigasus-iam-core/src/ports.rs` | `InvitationStore` |
| `rs/crates/libs/paigasus-iam-core/src/authn.rs` | `TokenEmail` on `Credential::Oidc` |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0023_invitation_link.rs` (new) | The two columns, the index, the `failure` reset |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/{pg_invitations.rs,entities/invitation.rs}` | The store |
| `rs/crates/services/paigasus-iam/src/application/invitation_links.rs` (new) | `LinkIssuer`: mint and hash a token |
| `rs/crates/services/paigasus-iam/src/application/invitations.rs` | Create, renew, list, cancel |
| `rs/crates/services/paigasus-iam/src/application/invitation_accept.rs` (new) | Preview and accept |
| `rs/crates/services/paigasus-iam/src/adapters/{grpc,http}/invitations.rs` | Six calls on each transport |
| `ts/apps/iam-console/app/(console)/orgs/_members/{invites.ts,invited-section.tsx,invite-dialog.tsx,link-dialog.tsx}` | Members page parts |
| `ts/apps/iam-console/app/(invite)/` (new) | Layout and the accept page |
| `ts/apps/iam-console/lib/invite.ts` (new) | Link URL, token shape, invite header name |

---

### Task 1: Contracts, error reasons, error class and capability

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto` (around lines 1738-1815), `contracts/proto/paigasus/common/v1/error.proto`, `contracts/proto/paigasus/common/v1/service_info.proto`
- Regenerate: Rust, Python and TypeScript bindings (`moon run contracts:generate`)
- Modify: `rs/crates/libs/paigasus-proto/src/{error.rs,capability.rs}`, `rs/crates/services/paigasus-iam/src/application/error.rs`, `src/adapters/http/error.rs`, `src/adapters/grpc/{convert.rs,invitations.rs}`, `ts/packages/paigasus-sdk/src/errors/presentation.ts`, `ts/packages/paigasus-discovery/src/types.ts`
- Test: the registry tests in those files, `ts/packages/paigasus-proto/src/capability.test.ts`, `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`, `ts/packages/paigasus-sdk/tests/{http-surface,iam-factory}.test.ts`

**Interfaces — Produces:**

```proto
message Invitation { /* 1-9 as today */ bool has_link = 10; google.protobuf.Timestamp link_created_at = 11; }
message CreateInvitationResponse { Invitation invitation = 1; string link_token = 2; }
message RenewInvitationLinkRequest { string id = 1; }
message RenewInvitationLinkResponse { Invitation invitation = 1; string link_token = 2; }
message PreviewInvitationRequest { string link_token = 1; }
message PreviewInvitationResponse {
  string node_prn = 1; string node_name = 2; string org_name = 3;      // org_name empty for an org invite
  string role_key = 4; string inviter_name = 5;                       // inviter_name empty when unknown
  string email = 6; google.protobuf.Timestamp expires_at = 7; bool email_matches = 8;
}
message AcceptInvitationRequest { string link_token = 1; }
message AcceptInvitationResponse { string node_prn = 1; }
service InvitationService { /* 3 existing */
  rpc RenewInvitationLink(RenewInvitationLinkRequest) returns (RenewInvitationLinkResponse);
  rpc PreviewInvitation(PreviewInvitationRequest) returns (PreviewInvitationResponse);
  rpc AcceptInvitation(AcceptInvitationRequest) returns (AcceptInvitationResponse);
}
```

Mark `INVITATION_STATE_FAILED` and `enum InvitationFailure` in comments as "IAM 0.8.0 and later never send this".

| Reason | Number | `TenancyError` variant | `ErrorClass` |
|---|---|---|---|
| `invitation-invalid` | 79 | `InvitationInvalid` | `NotFound` |
| `invitation-expired` | 80 | `InvitationExpired` | `Gone` (new) |
| `invitation-email-mismatch` | 81 | `InvitationEmailMismatch` | `Forbidden` |
| `invitation-email-not-verified` | 82 | `InvitationEmailNotVerified` | `Forbidden` |
| `invitation-node-archived` | 83 | `InvitationNodeArchived` | `Precondition` |
| `invitation-inviter-not-permitted` | 84 | `InvitationInviterNotPermitted` | `Forbidden` |
| `invitation-org-membership-required` | 85 | `InvitationOrgMembershipRequired` | `Forbidden` |

`ErrorClass::Gone`: HTTP `StatusCode::GONE` (410) in `adapters/http/error.rs`, gRPC `Code::FailedPrecondition` in `grpc/convert.rs`. TS presentation of all seven: `'from-transport'`. Capability: `CAPABILITY_IAM_INVITATION_LINKS = 15`, comment opens with `"iam.invitation.links"`.

- [ ] **Step 1: Write the failing registry tests.** Seven `(ErrorReason::…, "<kebab>")` rows in `paigasus-proto/src/error.rs`; the seven rows `(TenancyError::…, "<kebab>", ErrorClass::…)` in the table test of `application/error.rs`; `assert_eq!(Capability::IamInvitationLinks.as_wire_key().unwrap(), "iam.invitation.links")` and the `ALL` array of `capability.rs` grows to 14; `'iam.invitation.links'` in the two TS vocabulary tests; the three RPCs in the SDK surface tests; an HTTP status test `gone_is_410` and a gRPC test `gone_is_failed_precondition`.
- [ ] **Step 2: Run** `cd $W/rs && cargo nextest run -p paigasus-proto`. Expected: FAIL to compile.
- [ ] **Step 3: Edit the three proto files.** Run `buf format -w` in `contracts/`, then `moon run contracts:generate`. If a BSR rate limit deletes `error_details_pb.ts`, restore it with `git checkout -- <path>` and run again later.
- [ ] **Step 4: Add the hand-written entries.** The three new methods of `InvitationGrpc` return `Err(Status::unimplemented("SMA-974"))` until Task 6. `CapabilityKey` gets `'iam.invitation.links'`.
- [ ] **Step 5: Run** `moon run contracts:lint contracts:fmt contracts:breaking`, `cd $W/rs && cargo nextest run -p paigasus-proto -p paigasus-iam --lib`, `moon run paigasus-proto-ts:test paigasus-sdk-ts:test paigasus-discovery-ts:test`, and `python3 ci/error-registry/check.py --self-test && python3 ci/error-registry/check.py --single-site`. Expected: PASS. If `check.py` asks for a new manifest row, add it with its membership test.
- [ ] **Step 6: Commit** `feat(contracts): add the invite link calls, seven error reasons and iam.invitation.links (SMA-974)`.

---

### Task 2: Link token, hash, m0023 and the store

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/{invitation.rs,ports.rs,lib.rs}`
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0023_invitation_link.rs`, `src/application/invitation_links.rs`
- Modify: `migration/mod.rs`, `entities/invitation.rs`, `pg_invitations.rs`, `application/{mod.rs,fakes.rs,invitations.rs,first_login.rs}` (only `link: None` in the row literals)
- Test: unit tests in `invitation.rs` and `invitation_links.rs`; `tests/invitations_pg.rs`

**Interfaces — Produces** (core):

```rust
pub const INVITATION_LINK_HASH_PREFIX: &[u8] = b"invitation-link:";
/// 43 base64url characters. `Debug` prints "<redacted>". Not `Display`, not `Serialize`.
pub struct LinkToken(String);
impl LinkToken {
    pub fn from_secret(secret: [u8; 32]) -> Self;           // URL_SAFE_NO_PAD
    pub fn parse(raw: &str) -> Option<Self>;                // exactly 43 chars, decodes to 32 bytes; no trim
    pub fn as_str(&self) -> &str;
    pub fn hash_input(&self) -> Vec<u8>;                    // PREFIX ++ as_str().as_bytes()
}
#[derive(Clone, PartialEq, Eq)] pub struct LinkHash(Vec<u8>); // `Debug` redacted
impl LinkHash { pub fn new(bytes: Vec<u8>) -> Self; pub fn as_bytes(&self) -> &[u8]; }
#[derive(Debug, Clone, PartialEq, Eq)] pub struct InvitationLink { pub hash: LinkHash, pub created_at: DateTime<Utc> }
// `Invitation` gets `pub link: Option<InvitationLink>`.

// InvitationStore gets (the old methods stay until Tasks 3 and 4 remove their callers):
async fn find_by_link_hash(&self, hash: &LinkHash) -> Result<Option<Invitation>, RepositoryError>;
/// FOR UPDATE on the row. `None` when it is gone.
async fn lock_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Option<Invitation>, RepositoryError>;
/// Writes the link, `expires_at`, and `failure = NULL`. False when no row has the id.
async fn set_link_in(&self, tx: &dyn Transaction, id: Uuid, link: &InvitationLink, expires_at: DateTime<Utc>) -> Result<bool, RepositoryError>;
async fn is_member(&self, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError>;          // pool
async fn is_member_in(&self, tx: &dyn Transaction, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError>;
async fn has_grant_in(&self, tx: &dyn Transaction, principal: &PrincipalId, role_key: &str, node: &TenancyNodeRef) -> Result<bool, RepositoryError>;
```

```rust
// paigasus-iam, application/invitation_links.rs
#[derive(Clone)] pub struct LinkIssuer { /* entropy: Arc<dyn KeyEntropy>, hasher: Arc<dyn SecretHasher> */ }
impl LinkIssuer {
    pub fn new(entropy: Arc<dyn KeyEntropy>, hasher: Arc<dyn SecretHasher>) -> Self;
    pub fn issue(&self) -> (LinkToken, LinkHash);
    pub fn hash(&self, token: &LinkToken) -> LinkHash;   // hasher.hash(&token.hash_input())
}
```

m0023: `SET LOCAL lock_timeout = '5s'`; `ALTER TABLE invitation ADD COLUMN link_hash bytea NULL, ADD COLUMN link_created_at timestamptz NULL, ADD CONSTRAINT ck_invitation_link_pair CHECK ((link_hash IS NULL) = (link_created_at IS NULL))`; `CREATE UNIQUE INDEX uq_invitation_link_hash ON invitation (link_hash) WHERE link_hash IS NOT NULL`; `UPDATE invitation SET failure = NULL WHERE failure IS NOT NULL`. `down` drops the index, the check and the two columns. Module docs: the 0.7.0 rolling-update reason for keeping `failure` (§ 7).

- [ ] **Step 1: Write the failing unit tests.**

```rust
fn a_token_is_43_url_safe_characters()                 // from_secret([0xff; 32]).as_str().len() == 43, no '+', '/', '='
fn parse_accepts_its_own_output_and_nothing_else()      // round trip; 42 and 44 chars, "<token>.", " <token>", a '+' -> None (Review Focus 1)
fn the_hash_input_has_the_domain_prefix()               // starts_with(b"invitation-link:"), ends with the token bytes
fn the_debug_of_a_token_and_a_hash_holds_no_secret()    // format!("{:?}") does not contain the token or hex of the hash
// invitation_links.rs, with the real HmacSecretHasher and OsRngKeyEntropy
fn the_link_hash_differs_from_the_api_key_hash_of_the_same_bytes() // hasher.hash(token.as_str().as_bytes()) != issuer.hash(&token)
fn issue_uses_the_entropy_port()                        // a fixed-entropy fake gives LinkToken::from_secret(fixed)
fn two_issues_differ()
```

- [ ] **Step 2: Run** `cd $W/rs && cargo nextest run -p paigasus-iam-core invitation && cargo nextest run -p paigasus-iam --lib invitation_links`. Expected: FAIL. Implement. Expected: PASS.
- [ ] **Step 3: Write the failing Postgres tests** in `tests/invitations_pg.rs`:

```rust
async fn m0023_clears_the_failure_of_a_0_7_0_row()      // down to m0022, insert failure='email_not_verified', up: failure NULL, link NULL
async fn m0023_down_and_up_again()
async fn find_by_link_hash_finds_only_the_current_hash() // set_link_in twice: the first hash finds None
async fn a_second_row_with_the_same_link_hash_is_refused()
async fn set_link_in_reports_false_for_a_missing_row()
async fn set_link_in_moves_expires_at_and_clears_failure()
async fn lock_in_returns_none_for_a_deleted_row()
async fn is_member_and_has_grant_see_exactly_one_node() // an org membership is not a team membership
```

- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test invitations_pg`. Expected: FAIL.
- [ ] **Step 5: Implement** m0023 (register it in `migration/mod.rs`), the entity columns, the store and the fake (`InMemoryInvitations` gets `memberships`/`grants` seeds for `is_member*` and `has_grant_in`). `insert_in` writes the link columns and `failure = NULL`. Update each existing test that pins the migration list.
- [ ] **Step 6: Run** the commands of Steps 2 and 4, and `cargo nextest run -p paigasus-iam --test tenancy_schema --test roundtrip --test migration_lock_pg`. Expected: PASS.
- [ ] **Step 7: Commit** `feat(rs): add the invite link token, its hash and m0023 (SMA-974)`.

---

### Task 3: Remove the invite part of the first login and deprecate the issuer settings

**Files:**
- Delete: `rs/crates/services/paigasus-iam/src/application/first_login.rs`, `tests/first_login_pg.rs`
- Modify: `application/{mod.rs,authenticate_token.rs}`, `adapters/http/mod.rs`, `adapters/persistence/pg_external_identities.rs` (drop the `FirstLoginWriter` impl), `adapters/oidc/validator.rs`, `config.rs`, `service_info.rs`, `iam.toml.example`, `paigasus-iam-core/src/{authn.rs,ports.rs}`, `pg_invitations.rs`, `application/fakes.rs`
- Test: `tests/{invitations_pg,authn_identities,grpc_service_info,http_service_info}.rs`, unit tests in the modified files

**Interfaces:**
- Removes: `InvitationStore::{live, live_in, set_failure_in}`, `AuthenticateToken::with_first_login`, `AuthnConfig::invitation_issuers`.
- Produces:

```rust
// config.rs. The two IssuerConfig fields stay, with #[serde(default)], and are read only here.
impl AuthnConfig {
    /// (issuer, setting) for each deprecated setting that is set: `accept_invitations` when Some(_),
    /// `assume_email_verified` when true.
    pub fn deprecated_invitation_settings(&self) -> Vec<(&str, &'static str)>;
}
// service_info.rs: `iam.invitations` is always in the list. The `invitations` flag goes away.
```

The validator drops its `assume_email_verified` field: an absent claim is `EmailVerification::Unknown`. Update the docs of `EmailVerification` (no setting). `AppState::new` logs one `warn` per entry of `deprecated_invitation_settings()`: `issuer`, `setting`, message "this issuer setting has no effect since IAM 0.8.0 and a later release removes it".

- [ ] **Step 1: Write the failing tests.**

```rust
// validator.rs: replace the `assume` column of the table; add
fn an_absent_claim_is_unknown_with_or_without_the_old_setting()
// config.rs
fn the_deprecated_settings_still_parse()                       // TOML and the chart's IAM_AUTHN__ISSUERS form
fn deprecated_invitation_settings_lists_only_set_values()      // [Some(false), assume=false] -> [("…","accept_invitations")]; [None, true] -> [("…","assume_email_verified")]; [None,false] -> []
// service_info.rs
fn iam_invitations_is_present_with_accept_invitations_false()
// tests/invitations_pg.rs, through state.authn.resolve(token, Provisioning::Enabled) with email_verified true
async fn an_open_invite_does_nothing_at_the_first_login()      // no membership, no grant, the invite lists as pending, link unchanged
```

- [ ] **Step 2: Run** `cd $W/rs && cargo nextest run -p paigasus-iam --lib`. Expected: FAIL.
- [ ] **Step 3: Implement.** `jit_provision` calls `identities.provision`, and its conflict handling stays. Remove the `ConflictingFirstLogin` tests of `authenticate_token.rs`. Remove the three store methods from the port, the Postgres store and the fake. Update `iam.toml.example`: both settings are deprecated and have no effect.
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --lib --test invitations_pg --test authn_identities --test grpc_service_info --test http_service_info --test http_authn --test grpc_authn` and `cargo clippy -p paigasus-iam --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): stop applying invites at the first login and deprecate the invite issuer settings (SMA-974)`.

---

### Task 4: Create, renew, list and cancel with a link

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/application/{invitations.rs,fakes.rs}`, `paigasus-iam-core/src/{invitation.rs,ports.rs,lib.rs}`, `pg_invitations.rs`, `adapters/http/{mod.rs,dto.rs,invitations.rs}`, `adapters/grpc/{convert.rs,invitations.rs}`
- Test: unit tests in `invitations.rs`; `tests/{invitations_pg,grpc_invitations,http_invitations}.rs`

**Interfaces:**
- Consumes: `LinkIssuer`, `InvitationStore::{set_link_in, find_by_link_hash}` (Task 2).
- Removes: `InvitationFailure`, `InvitationState::Failed`, `InvitationView`, `Invitation::failure`, `InvitationStore::{lock_email_in, user_has_email_in}`, `InvitationDeps::available`, the `UserAlreadyExists` and `InvitationsUnavailable` paths of `create`.
- Produces:

```rust
// core
impl Invitation { pub fn state(&self, now: DateTime<Utc>) -> InvitationState; }   // Expired when expires_at <= now
pub enum InvitationState { Pending, Expired }
// InvitationStore::list returns Vec<Invitation>; delete_dead_in deletes only an expired row.

// application/invitations.rs
pub const RENEW_AUDIT_ACTION: &str = "RenewInvitationLink";
pub struct IssuedLink { pub invitation: Invitation, pub token: LinkToken }
// InvitationDeps gets `pub links: LinkIssuer`; loses `available`.
impl InvitationService {
    pub async fn create(&self, actor: &Prn, node_prn: &str, email: &str, role_key: &str) -> Result<IssuedLink, TenancyError>;
    pub async fn renew(&self, actor: &Prn, id: Uuid) -> Result<IssuedLink, TenancyError>;
    pub async fn list(&self, actor: &Prn, node_prn: &str, page: Page) -> Result<Vec<Invitation>, TenancyError>;
    pub async fn cancel(&self, actor: &Prn, id: Uuid) -> Result<(), TenancyError>;
}
/// 930 § 7.1 steps 1 and 2 only: attach at the node, and the rights to give the role there.
pub(crate) fn required_rights(node: &TenancyNodeRef, role_key: &str) -> Vec<(Action, Prn)>;
// convert.rs: to_proto_invitation(inv: &Invitation, now) sets state PENDING/EXPIRED, failure UNSPECIFIED, has_link, link_created_at.
// dto.rs: InvitationDto loses `failure`, gets `has_link: bool` and `link_created_at` (absent when none);
//         `IssuedLinkDto { #[serde(flatten)] invitation: InvitationDto, link_token: String }` (D6).
```

`create`: steps 1, 2 and 5 of 930 § 7.1, then one transaction: `lock_node_in` (archived → `Forbidden`, gone → `NotFound`), `delete_dead_in`, `purge_in`, `insert_in` with a fresh link and `expires_at = now + 14 d`, audit, commit. `renew`: `find` (`NotFound`), `resolve_and_authorize(AttachMembership)` on its node, the role checks, then one transaction: `set_link_in` with `now` and `now + 14 d` (false → `NotFound`, no audit), audit, commit. Audit `detail` of create, renew and cancel: `{invitation_id, email, role_key}`. Renew goes on both transports in this task: the gRPC `RenewInvitationLink` replaces its Task 1 stub, and HTTP `POST /v1/invitations/{id}/link` answers 200 with `IssuedLinkDto`. Create answers 201 with `IssuedLinkDto`.

- [ ] **Step 1: Write the failing unit tests** (replace the SMA-930 tests that the spec removes: org attach for a team, `invitations-unavailable`, `user-already-exists`, the lock order):

```rust
async fn a_team_admin_can_invite_into_a_team()            // checks() == [AttachMembership@team, GrantRole@team]; no org check
async fn create_answers_the_same_for_a_known_email()       // a user "anna@x.io" exists -> Ok, one audit record Committed
async fn create_returns_a_token_that_finds_the_row()       // find_by_link_hash(issuer.hash(&issued.token)) == Some(row)
async fn the_audit_records_hold_no_token_and_no_hash()     // create, renew, cancel: detail JSON does not contain the token or the hash hex
async fn a_live_invite_is_a_conflict()                     // InvitationAlreadyExists
async fn an_expired_invite_is_replaced()
async fn renew_writes_a_new_hash_and_fourteen_days()        // old token -> None; expires_at == now + 14 d; failure NULL; audit "RenewInvitationLink"
async fn renew_gives_a_0_7_0_row_its_first_link()           // link None -> Some
async fn renew_makes_an_expired_invite_pending()
async fn renew_needs_the_create_rights()                    // no GrantRole -> Forbidden, row unchanged
async fn a_renew_that_finds_no_row_is_not_found()           // row deleted between find and update -> NotFound, no audit
async fn the_state_is_expired_at_the_exact_time()           // core: state(expires_at) == Expired; -1 µs == Pending
```

- [ ] **Step 2: Run** `cd $W/rs && cargo nextest run -p paigasus-iam-core && cargo nextest run -p paigasus-iam --lib invitations`. Expected: FAIL. Implement. Expected: PASS.
- [ ] **Step 3: Update the transport tests** in `grpc_invitations.rs` and `http_invitations.rs`:

```rust
async fn create_renew_list_cancel_round_trip()   // link_token 43 chars; list: state PENDING, has_link true; renew: a new token; cancel; empty list
async fn renew_needs_a_bearer_and_the_rights()   // 401; 403
async fn an_unknown_invite_is_not_found()        // renew and cancel: 404
async fn a_known_email_gets_an_invite()          // replaces the old `user-already-exists` row: 201
```

Delete `a_failed_invite_carries_its_failure` and `create_is_refused_when_no_issuer_accepts_invitations`. Move `the_first_request_of_an_invited_person_is_authorized` to Task 6 (it needs accept). Add the renew route to the route lists of `tests/http_authn.rs` and `tests/authz_enforce_toggle.rs`.

- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --lib --test invitations_pg --test grpc_invitations --test http_invitations --test http_authn --test authz_enforce_toggle`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): make a link at create and renew, and drop the first-login states (SMA-974)`.

---

### Task 5: Preview and accept

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/invitation_accept.rs`
- Modify: `application/mod.rs`, `application/fakes.rs`, `paigasus-iam-core/src/authn.rs` (`TokenEmail`), `application/authenticate_token.rs` (fill it), every literal `Credential::Oidc { … }` (`adapters/grpc/convert.rs`, `adapters/http/dto.rs`, `application/user_identities.rs`, `tests/user_identities_pg.rs`, `paigasus-iam-core/src/authn.rs` tests)
- Test: unit tests in `invitation_accept.rs`; `tests/invitations_pg.rs`

**Interfaces:**
- Consumes: `LinkIssuer`, `LinkToken::parse`, `InvitationStore::{find_by_link_hash, lock_in, lock_node_in, is_member, is_member_in, has_grant_in, delete_in}`, `required_rights`, `parent_org`, `attach_records`, `grant_records`, `Authorize::decide_unaudited`.
- Produces:

```rust
// paigasus-iam-core, authn.rs. `Credential::Oidc` gets `email: TokenEmail`.
#[derive(Clone, PartialEq)] pub struct TokenEmail { pub email: Option<String>, pub verification: EmailVerification } // Debug redacts `email`

// application/invitation_accept.rs
pub const ACCEPT_AUDIT_ACTION: &str = "AcceptInvitation";
pub struct InvitationAcceptDeps {
    pub authorize: Authorize, pub nodes: TenancyNodes, pub invitations: Arc<dyn InvitationStore>,
    pub principals: Arc<dyn PrincipalRepository>, pub service_accounts: Arc<dyn ServiceAccountRepository>,
    pub memberships: Arc<dyn MembershipRepository>, pub grants: Arc<dyn RoleGrantStore>,
    pub links: LinkIssuer, pub uow: Arc<dyn UnitOfWork>, pub outbox: Arc<dyn Outbox>, pub audit: Arc<dyn AuditLog>,
    pub gen_bumper: Arc<dyn PolicyGenBumper>, pub ids: Arc<dyn IdGenerator>, pub clock: Arc<dyn Clock>,
}
pub struct InvitationPreview {
    pub node: TenancyNodeRef, pub node_name: String, pub org_name: Option<String>, pub role_key: String,
    pub inviter_name: Option<String>, pub email: Email, pub expires_at: DateTime<Utc>, pub email_matches: bool,
}
impl InvitationAcceptService {
    pub fn new(deps: InvitationAcceptDeps) -> Self;
    pub async fn preview(&self, caller: &AuthnPrincipal, token: &str) -> Result<InvitationPreview, TenancyError>;
    /// Ok: the node of the invite.
    pub async fn accept(&self, caller: &AuthnPrincipal, token: &str) -> Result<TenancyNodeRef, TenancyError>;
}
```

**The order** (§ 8.3, § 8.4 decide it; D9 fixes the in-transaction cases):

```
caller: kind User and Credential::Oidc, else Forbidden
token: LinkToken::parse, else InvitationInvalid (no store call)
row = find_by_link_hash(links.hash(token)): None -> InvitationInvalid; state(now) Expired -> InvitationExpired
email_key = ascii_lowercase(credential.email.email) or the stored user's email.match_key()
preview: names from TenancyNodes, inviter name (user display_name or service account name, None when gone), email_matches = email_key == row.email.match_key()
accept, before the transaction (each refusal: audit Denied in its own transaction, row unchanged):
  2 email_key != row key -> InvitationEmailMismatch
  3 verification == NotVerified -> InvitationEmailNotVerified
  4 lock-free read: node or a parent archived -> InvitationNodeArchived
  5 inviter missing, not Active, or a right of required_rights denied (decide_unaudited) -> InvitationInviterNotPermitted
  6 team/project: !is_member(person, org) and inviter denied AttachMembership@org -> InvitationOrgMembershipRequired
transaction: lock_in(id) None or link hash != row hash -> InvitationInvalid; state Expired -> InvitationExpired;
  lock_node_in archived/gone -> InvitationNodeArchived (drop tx, audit Denied in a new one);
  org: attach if !is_member_in; team/project: org attach if missing, node attach if missing; grant if !has_grant_in;
  delete_in; per write: outbox + audit (actor = person, detail + invitation_id, invited_by, source "invitation");
  one AcceptInvitation record, outcome Allowed; commit; gen_bumper.bump().await
```

Refusal `detail`: `{invitation_id, invited_by, role_key, reason}` with the kebab reason. A backend error is a backend error, not a refusal. No log line holds the email or the token.

- [ ] **Step 1: Write the failing unit tests** with the fakes:

```rust
async fn preview_answers_the_names_the_role_and_the_match()      // team invite: node_name "Platform", org_name Some("Acme"), role_key "team_member", inviter_name Some(display name); no audit record
async fn preview_of_a_malformed_or_unknown_token_is_invalid()    // "", 42 chars, "<token>." , an unknown token -> InvitationInvalid
async fn preview_of_an_expired_invite_is_expired()               // now == expires_at -> InvitationExpired
async fn a_service_account_and_an_api_key_are_forbidden()        // preview and accept: Forbidden, no audit record
async fn preview_with_a_missing_inviter_has_no_name()            // inviter_name None, Ok
async fn the_email_match_ignores_ascii_letter_case()             // Review Focus 2: claim "Anna@X.io", row "anna@x.io" -> email_matches true, accept Ok
async fn without_an_email_claim_the_stored_email_decides()       // Review Focus 3: match -> Ok; stored "b@x.io" -> InvitationEmailMismatch
async fn each_refusal_maps_to_its_reason_and_keeps_the_row()     // matrix of steps 2-6: reason; row still found by the hash; one record AcceptInvitation/Denied, detail.reason == kebab
async fn unknown_verification_is_accepted()                       // rule A
async fn an_org_invite_gives_membership_and_role()                // 1 membership, 1 grant, row deleted, events [MembershipAttached, RoleGranted]
async fn a_team_invite_attaches_the_org_without_an_org_role()
async fn a_team_admin_invite_for_an_org_member_needs_no_org_right()
async fn an_existing_membership_or_role_is_not_an_error()         // second membership / grant not written; Ok
async fn the_records_name_the_person_as_actor()                   // actor = person; detail invitation_id, invited_by, source == "invitation"; plus AcceptInvitation/Allowed
async fn no_record_holds_the_token_or_the_hash()
async fn a_hash_that_changed_before_the_lock_is_invalid()         // a fake that renews between find and lock_in
async fn an_archived_node_found_after_the_lock_is_refused()       // D9: InvitationNodeArchived, row kept, Denied record committed
async fn a_second_accept_after_success_is_invalid()               // Review Focus 4
async fn the_bump_runs_after_the_commit()                         // BumpSnapshotBumper
```

- [ ] **Step 2: Run** `cd $W/rs && cargo nextest run -p paigasus-iam-core -p paigasus-iam --lib`. Expected: FAIL.
- [ ] **Step 3: Implement** `TokenEmail`, its fill in `AuthenticateToken` (from `claims.email` and `claims.email_verification`), and the service. Put the attach and grant writes in private helpers of this file; `attach_records` and `grant_records` give the event and the audit entry.
- [ ] **Step 4: Write the failing Postgres tests** in `tests/invitations_pg.rs` (real store, fake authorizer allowed where the case needs it):

```rust
async fn accept_an_org_a_team_and_a_project_invite()
async fn an_org_admins_team_invite_attaches_the_org_membership()
async fn a_team_admins_invite_for_a_non_member_is_refused_and_kept() // InvitationOrgMembershipRequired; row stays
async fn a_team_admins_invite_for_an_org_member_works()
async fn accept_by_a_member_who_has_the_role_is_a_no_op_that_deletes_the_row()
async fn each_refusal_leaves_the_row_unchanged()
async fn renew_then_the_old_token_is_invalid()
async fn accept_and_cancel_at_once_agree()        // 20 rounds: accept Ok XOR cancel Ok
async fn accept_and_renew_at_once_agree()         // 20 rounds: accept Ok, or accept InvitationInvalid and renew Ok
async fn two_accepts_at_once_give_one_winner()    // the other: InvitationInvalid
async fn a_0_7_0_row_gets_a_link_and_can_be_accepted()
```

- [ ] **Step 5: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --lib --test invitations_pg --test user_identities_pg`. Expected: PASS.
- [ ] **Step 6: Prove that the tests bite.** Remove, one at a time: the email check, the `NotVerified` check, the hash compare after `lock_in`, the `is_member_in` guard, the bump. Each removal must compile and fail at least one test. Put each line back with the reverse edit, not with `git checkout`. Record the failing test of each removal in the task report.
- [ ] **Step 7: Commit** `feat(rs): add the preview and the accept of an invite link (SMA-974)`.

---

### Task 6: Transports for preview and accept, and the capability

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/invitations.rs`, `adapters/http/{invitations.rs,dto.rs,mod.rs}`, `src/service_info.rs`
- Test: `tests/{grpc_invitations,http_invitations,http_authn,grpc_service_info,http_service_info}.rs`

**Interfaces:**
- Consumes: `InvitationAcceptService::{preview, accept}` (Task 5). Renew is already on both transports (Task 4).
- Produces: `AppState` gets `pub invitation_accept: InvitationAcceptService`. HTTP: `POST /v1/invitations/preview` body `{"link_token": "…"}` (200, `PreviewDto { node_prn, node_name, org_name?, role_key, inviter_name?, email, expires_at, email_matches }`), `POST /v1/invitations/accept` body `{"link_token": "…"}` (200, `{"node_prn": "…"}`). The handlers rebuild `AuthnPrincipal` from `AuthContext`. `Capabilities` always adds `iam.invitation.links`.

- [ ] **Step 1: Write the failing tests** in both transport files:

```rust
async fn preview_and_accept_need_a_bearer()                     // 401
async fn a_service_account_and_an_api_key_get_forbidden()       // preview and accept: 403 / PERMISSION_DENIED, reason "forbidden"
async fn preview_then_accept_round_trip()                       // invited person: email_matches true; accept -> node_prn; invite list empty
async fn the_reasons_are_on_the_wire()                          // invalid 404/NOT_FOUND, expired 410/FAILED_PRECONDITION, mismatch 403, node archived 409/FAILED_PRECONDITION
async fn the_token_is_not_in_any_log_line_or_audit_record()     // capture tracing output for create, renew, preview, accept, and a refused accept; read audit_log rows: no token, no hash hex
async fn the_next_request_of_the_person_is_authorized()         // HTTP: accept as org_admin, then GET /v1/memberships?node_prn=<org> -> 200; warm the policy snapshot first
// service_info
fn iam_invitation_links_is_always_advertised()
```

Add the two routes to the 401 list of `tests/http_authn.rs`.

- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_invitations --test http_invitations`. Expected: FAIL.
- [ ] **Step 3: Implement** the handlers and the wiring in `AppState::new`: one `LinkIssuer` from `OsRngKeyEntropy` and the shared `api_key_hasher`; `InvitationAcceptService` shares `role_uow`, `role_outbox`, `audit_log`, `role_gen_bumper` and `role_grant_store` with `RoleService`, as the first login did. Use the existing request extractors (`EnvelopeJson`, `UuidPath`), because `repo:http-extractor-envelope` refuses the raw axum ones. Each gRPC method calls `record_grpc("Invitation", "<Rpc>", …)`.
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_invitations --test http_invitations --test http_authn --test authz_enforce_toggle --test grpc_service_info --test http_service_info` and `cargo clippy -p paigasus-iam --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): serve renew, preview and accept on both transports (SMA-974)`.

---

### Task 7: Chart, runbooks and the IAM changelog

**Files:**
- Modify: `charts/paigasus/values.yaml` (the `assumeEmailVerified` comment, line 255), `charts/paigasus/README.md` (section "Invitations before the first login"), `docs/ops/RUNBOOK-chart.md` (row at line 41 and the section at line 283), `docs/ops/RUNBOOK-observability.md`, `rs/crates/services/paigasus-iam/CHANGELOG.md`
- Test: `repo:helm-render`, `charts/paigasus/tests/{env.sh,refusals.sh}`

The chart keeps rendering `assume_email_verified=true`, so IAM logs its `warn` line. The golden files do not change.

- [ ] **Step 1: Write the documents.**
  - `values.yaml` and chart `README.md`: `oidc.assumeEmailVerified` is deprecated, has no effect since IAM 0.8.0, and a later release removes it.
  - `RUNBOOK-chart.md`: rewrite the invite section for the link flow (§ 1, § 6, § 8.4); the deprecated settings and their boot `warn` line; an issuer with JIT off cannot open the accept page (§ 8.5); the Zitadel steps of § 10 (an Action that sends `email_verified`, and `EMAIL_VERIFICATION=true` in Login V2); the ingress access log holds `/iam/invite/<token>` and `/iam/auth/login?returnTo=…`, so restrict who reads it; "upgrade IAM before the console, and send no link before every IAM replica runs 0.8.0".
  - `RUNBOOK-observability.md`: the audit actions `CreateInvitation`, `RenewInvitationLink`, `CancelInvitation`, `AcceptInvitation` (outcomes `allowed` and `denied`, `detail.reason`); `ApplyInvitation` is no longer written.
  - IAM `CHANGELOG.md` under `## [Unreleased]` (Added, Changed, Deprecated, Removed): the three calls, the capability, create no longer refuses a known email, the first login no longer applies invites, the deprecated settings, and the release note of § 12 with the version 0.8.0.
- [ ] **Step 2: Run** `moon run repo:helm-render --force`, and `/opt/homebrew/bin/bash charts/paigasus/tests/env.sh` and `refusals.sh`. Expected: PASS, golden files unchanged.
- [ ] **Step 3: Commit** `docs(repo): document the invite link and deprecate oidc.assumeEmailVerified (SMA-974)`.

---

### Task 8: The "Invited" list with links

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/link-dialog.tsx`, `tests/unit/link-dialog.test.tsx`
- Modify: `_members/{invites.ts,invited-section.tsx,load.ts,commands.ts,members-view.tsx}`, `app/(console)/orgs/actions.ts`, `ts/apps/iam-console/lib/invite.ts` (create), `ts/packages/paigasus-console-core/testing/fake-iam.ts`
- Test: `tests/unit/{members-invites.test.ts,invited-section.test.tsx,actions-structure.test.ts,actions-revalidate.test.ts}`, `tests/integration/{members-load,members-commands}.test.ts`

**Interfaces — Produces:**

```ts
// lib/invite.ts (server-only)
export const INVITE_PATH = '/invite';
export const INVITE_TOKEN_HEADER = 'x-paigasus-invite-token';
export function isInviteTokenShape(token: string): boolean;              // /^[A-Za-z0-9_-]{43}$/
export async function inviteLink(token: string): Promise<string>;        // `${(await authRuntime()).publicOrigin}${IAM_BASE_PATH}/invite/${token}`
// invites.ts (client-safe)
export type InviteRow = { readonly id: string; readonly email: string; readonly roleKey: string; readonly expiresAt: string; readonly status: 'pending' | 'expired'; readonly linkCreatedAt: string | null };
// InvitationLike gets `readonly hasLink: boolean; readonly linkCreatedAt?: { seconds: bigint; nanos: number } | undefined`, and loses `failure`
export function toInviteRow(invitation: InvitationLike): InviteRow;     // any state other than PENDING is 'expired'
export function inviteStatusText(row: InviteRow): string;               // "Expires 4 Jan 2027" | "Expired"
export function linkText(row: InviteRow, now: Date): string;            // "Made today" | "Made 1 day ago" | "Made 2 days ago" | "No link yet" | "—" (expired)
export function linkButtonText(row: InviteRow): 'Make link' | 'Make new link';
// load.ts: invite capability = iam available and capabilities include 'iam.invitation.links'; InvitesView gets `canRenew` (mayI AttachMembership at the node)
// commands.ts / actions.ts
export type InviteLinkState = { ok: true; link: string; email: string; expiresAt: string } | { ok: false; error: PaigasusError } | null;
export const renewLinkForm: z.ZodType<{ invitationId: string }>;
export async function renewLink(deps: { readonly invitations: Pick<IamClients['invitations'], 'renewInvitationLink'> }, input: { invitationId: string }): Promise<IamResult<{ token: string; email: string; expiresAt: string }>>;
export async function renewLinkAction(previous: InviteLinkState, form: FormData): Promise<InviteLinkState>;
// link-dialog.tsx (client)
export function LinkView({ link, email, expiresAt, onDone }: { readonly link: string; readonly email: string; readonly expiresAt: string; readonly onDone: () => void }): ReactElement;
```

**Copy** (§ 9.1, § 9.2): link view title `Invite made`; `Send this link to <email>. It works one time and expires on <date>.`; buttons `Copy` (then `Copied`) and `Done`; `You cannot see this link again. If you lose it, make a new link.`; the renew confirmation `The old link stops working.` (for `Make new link` only); row buttons `Make link` / `Make new link` and `Cancel` / `Remove`. Remove the SMA-930 failure texts and hints.

- [ ] **Step 1: Write the failing tests.**

```ts
it('maps_every_state_other_than_pending_to_expired')          // FAILED (an old IAM) -> 'expired'
it('prints_the_link_column_for_each_state')                    // the three rows of the § 9.2 table
it('counts_link_age_in_whole_UTC_days')                        // made 23:59 yesterday, now 00:01 -> "Made 1 day ago"
it('shows_make_link_for_a_row_without_a_link_and_no_confirmation')
it('asks_before_make_new_link_and_then_shows_the_link_view')   // confirm text; LinkView with the link
it('hides_the_link_buttons_without_AttachMembership')          // canRenew false
it('does_not_call_IAM_for_invites_without_iam.invitation.links') // only 'iam.invitations': invites === null
it('copies_the_link_with_the_clipboard_and_says_Copied')
it('renewLink_on_not_found_gives_the_gone_text_and_revalidates')
it('builds_the_link_from_the_public_origin_and_the_base_path') // https://console.example.com/iam/invite/<43 chars>
```

- [ ] **Step 2: Run** `moon run iam-console-ts:test`. Expected: FAIL on the new tests.
- [ ] **Step 3: Implement.** The fake IAM gets `renewInvitationLink`, `previewInvitation` and `acceptInvitation` handlers and the capability. `renewLinkAction` follows `actions-structure.test.ts` and calls `revalidatePath` after every run.
- [ ] **Step 4: Run** `moon run iam-console-ts:test iam-console-ts:typecheck paigasus-console-core-ts:test ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): show the link state of each invite and make a new link (SMA-974)`.

---

### Task 9: The invite dialog

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/invite-dialog.tsx`, `tests/unit/invite-dialog.test.tsx`
- Modify: `_members/{members-view.tsx,load.ts,commands.ts}`, `app/(console)/orgs/actions.ts`, `app/_components/{user-picker.tsx,membership-form.tsx,error-copy.ts}`, `_members/add-member-dialog.tsx`
- Test: `tests/unit/{user-picker,add-member-dialog,error-copy,actions-structure,actions-revalidate}.test.*`, `tests/integration/members-commands.test.ts`

**Interfaces:**
- Consumes: `LinkView`, `InviteLinkState`, `inviteLink` (Task 8).
- Removes: the picker's `canInvite`/`onInviteChange` and the form's `invite` prop (the SMA-930 invite after a lookup miss).
- Produces:

```ts
// MembersPageView.add: { allowed, withRole, invite: boolean /* capability && withRole */, orgPicker: boolean /* level !== 'organization' && mayI('ListMemberships', orgPrn) */ }
export function InviteDialog(props: {
  readonly nodePrn: string; readonly level: NodeLevel;
  readonly invite: (previous: InviteLinkState, form: FormData) => Promise<InviteLinkState>;
  readonly orgPicker: { readonly add: MembershipAction; readonly search: UserPickerProps['search']; readonly lookup: UserPickerProps['lookup'] } | null;
}): ReactElement;
// commands.ts / actions.ts: inviteMember now returns the token
export async function inviteMember(deps, input: InviteMemberInput): Promise<IamResult<{ token: string; email: string; expiresAt: string }>>;
export async function inviteMemberAction(previous: InviteLinkState, form: FormData): Promise<InviteLinkState>;
```

**Copy:** the trigger and title `Invite` / `Invite a person`; fields `Email` and `Role`; hint `Paigasus sends no email. You get a link to send to the person.`; button `Make invite`; second choice `Someone in this organization` (team and project only, `orgPicker` set). `invitation-already-exists`: `An invite for this email is open. Make a new link in the list.` Remove the SMA-930 texts for `user-already-exists`, `invitations-unavailable` and `invite-forbidden`.

With the capability (D10), `members-view.tsx` renders `InviteDialog` in place of `AddMemberDialog`. The org-scoped picker calls `searchUsersAction(nodePrn, text, false)`, which already scopes to the parent org.

- [ ] **Step 1: Write the failing tests.**

```tsx
it('shows_only_the_invite_form_at_the_org_level')          // no picker, no "Enter a PRN"
it('offers_the_org_member_choice_only_with_orgPicker')     // team: orgPicker null -> invite form only
it('the_org_member_picker_never_searches_all_users')       // search called with all === false
it('shows_the_link_view_after_make_invite')                 // FormData inviteEmail, nodePrn, role; then "Invite made", the link, the date "4 Jan 2027"
it('keeps_the_email_and_the_role_after_a_refused_invite')
it('maps_invitation_already_exists_to_its_text')
it('without_the_capability_the_0_9_0_dialog_stays')        // AddMemberDialog with no invite part
```

- [ ] **Step 2: Run** `moon run iam-console-ts:test`. Expected: FAIL on the new tests.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `moon run iam-console-ts:test iam-console-ts:typecheck ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): invite a person with a link from the Members page (SMA-974)`.

---

### Task 10: The accept page and the empty-state hint

**Files:**
- Create: `ts/apps/iam-console/app/(invite)/layout.tsx`, `app/(invite)/invite/[token]/{page.tsx,load.ts,commands.ts,actions.ts,accept-form.tsx,copy.ts}`, `tests/unit/{invite-structure.test.ts,invite-page.test.tsx,accept-form.test.tsx}`, `tests/integration/invite-commands.test.ts`
- Modify: `ts/apps/iam-console/proxy.ts`, `app/(console)/orgs/page.tsx` (empty state at line 71), `tests/unit/{proxy.test.ts,proxy-carry-headers.test.ts,actions-structure.test.ts}`

**Interfaces:**
- Consumes: `isInviteTokenShape`, `INVITE_TOKEN_HEADER`, `INVITE_PATH` (Task 8), `PreviewInvitation`, `AcceptInvitation`.
- Produces:

```ts
// load.ts
export type InvitePageState =
  | { kind: 'unavailable' }                               // no 'iam.invitation.links'
  | { kind: 'failure'; reason: InviteFailureReason }
  | { kind: 'preview'; preview: InvitePreviewView; signedInAs: string | null };
export type InvitePreviewView = { readonly level: NodeLevel; readonly nodePrn: string; readonly nodeName: string; readonly orgName: string | null; readonly roleKey: string; readonly inviterName: string | null; readonly email: string; readonly expiresAt: string; readonly emailMatches: boolean };
export async function loadInvitePage(deps: { readonly invitations: Pick<IamClients['invitations'], 'previewInvitation'>; readonly iam: ServiceState }, token: string): Promise<InvitePageState>;
// actions.ts: reads the token from headers().get(INVITE_TOKEN_HEADER), never from the client
export type AcceptState = { ok: true; href: string } | { ok: false; reason: InviteFailureReason | 'relogin' | 'generic' } | null;
export async function acceptInviteAction(previous: AcceptState, form: FormData): Promise<AcceptState>;
// copy.ts
export type InviteFailureReason = 'invitation-invalid' | 'invitation-expired' | 'invitation-email-not-verified' | 'invitation-node-archived' | 'invitation-inviter-not-permitted' | 'invitation-org-membership-required' | 'invitation-email-mismatch';
export function failureText(reason: InviteFailureReason, names: { readonly orgName: string | null }): string;
export function roleText(roleKey: string): string; // org_admin "Admin", org_member "Member", team_admin "Team admin", team_member "Team member", project_admin "Project admin", project_member "Project member", else the key
```

**Proxy** (§ 9.3, Finding above): for a path that starts with `/invite/`: set `Referrer-Policy: no-referrer` and `Cache-Control: no-store` on the login redirect and on the pass-through (the `guardApprovalHeaders` pattern of `ts/apps/gateway-console/proxy.ts:35-47`); write `${basePath}/invite` into `x-paigasus-request-path`; delete any incoming `x-paigasus-invite-token`, then set it to the path segment after `/invite/`. Other paths: delete the incoming invite header too.

**Page:** `await connection()`; the layout reads `optionalSession()`, renders `Providers` with no shell and no org context, and never redirects. The page: token shape wrong → invalid text, no call; no session → `requireSession({ returnTo: '/iam/invite/<token>' })`; no capability → `Invites are not available.`; then the preview. `metadata = { title: 'Invite', referrer: 'no-referrer', robots: { index: false, follow: false } }`. Texts: the heading `Join <node name>`; `<inviter> invited you to the organization <org> as <role>.` or `…to the team <team> in the organization <org> as <role>.` (project likewise); `The invite is for <email>. It expires on <date>.`; an empty inviter name gives `You are invited to …`. The failure texts are the § 9.3 table, word for word. `email_matches` false: the mismatch text with the session email and a `Log out` form that posts to `${IAM_BASE_PATH}/auth/logout`, and no Accept button. Success: `window.location.assign(href)` to the node page (`/iam/orgs/<org>` or its team or project path). `relogin`: `window.location.reload()`.

**Empty state:** the description of "You have no organizations yet" becomes `Ask an administrator to add you to an organization. If you got an invite link, open it again.`

- [ ] **Step 1: Write the failing tests.**

```ts
// invite-structure.test.ts: under app/(invite)/ no identifier requestPath, logger, requestCorrelationId; no console.*; page and layout call connection(); negative control on an inline source
// proxy.test.ts
it('sets_no_referrer_and_no_store_on_an_invite_path_and_its_login_redirect')
it('writes_the_request_path_without_the_token')                // header === '/iam/invite'
it('sets_the_invite_token_header_from_the_path_and_drops_a_forged_one')
// invite-page.test.tsx and invite-commands.test.ts
it('a_malformed_token_shows_the_invalid_text_and_calls_no_IAM') // Review Focus 1: "<43>.", 42 chars
it('shows_each_failure_text_of_the_spec_table')                // one row per reason, exact text
it('shows_the_org_and_the_team_sentence')                      // "…to the team Platform in the organization Acme as Team member."
it('a_mismatch_shows_log_out_and_no_accept')
it('without_the_capability_says_invites_are_not_available')    // and makes no preview call
it('the_rendered_html_holds_the_token_only_in_no_script_or_attribute') // RSC payload/props of AcceptForm have no token
// accept-form.test.tsx / actions
it('the_action_reads_the_token_from_the_header')               // no header -> reason 'invitation-invalid', no call
it('disables_accept_while_the_action_runs')                    // Review Focus 4
it('a_second_accept_shows_the_invalid_text')                   // Review Focus 4
it('a_missing_session_reloads_the_page')                       // Review Focus 5: state relogin -> reload called
it('success_navigates_to_the_node_page')
// orgs-page
it('the_empty_state_says_to_open_the_invite_link_again')
```

- [ ] **Step 2: Run** `moon run iam-console-ts:test`. Expected: FAIL on the new tests.
- [ ] **Step 3: Implement.** `actions-structure.test.ts` must cover `app/(invite)/invite/[token]/actions.ts` too: `iamClientsForAction()`, zod over the (empty) form, no `mayI`. The action does not call `revalidatePath` for the node pages: the navigation is a full load.
- [ ] **Step 4: Run** `moon run iam-console-ts:test iam-console-ts:typecheck ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the invite accept page (SMA-974)`.

---

### Task 11: End-to-end, kind journey and the console changelog

**Files:**
- Modify: `ts/apps/iam-console/tests/e2e/invites.spec.ts`, `tests/e2e/support/world.ts`, `ts/packages/paigasus-console-core/testing/dev-world.ts`, `tests/e2e/token-leak.spec.ts` (if it lists calls), `tests/unit/e2e-read-only.test.ts` (if it lists calls), `tests/cluster/phase-a/invites.spec.ts`, `ts/apps/iam-console/CHANGELOG.md`

- [ ] **Step 1: Write the e2e spec** with stateful fake handlers: an admin opens Members, makes an invite, copies the link (read the input value), sees the row with `Made today`; the invited user opens the link in a new context, logs in, sees `Join <org>`, clicks Accept, and lands on the org page. Also: the link with one character removed shows the invalid text; the response of `/iam/invite/<token>` has `Referrer-Policy: no-referrer` and `Cache-Control: no-store`.
- [ ] **Step 2: Rewrite the kind journey** for the link: Root makes an org and an invite for `paigasus-kind-invited@paigasus.test`, reads the link, the invited user logs in through the link in a new browser context (never reuse a Keycloak page, SMA-652), accepts, and "Your organizations" shows the org. The journey no longer needs a fresh cluster: drop `ALREADY_LOGGED_IN` and the "runs once" note. It cannot run on this host without the kind cluster, so CI is the first run. Say so in the report.
- [ ] **Step 3: Write the console `CHANGELOG.md` entry** under `## [Unreleased]`: the invite dialog, the link view, the list columns, the accept page, the empty-state hint, "The invite controls and the accept page need an IAM with the capability `iam.invitation.links` (IAM 0.8.0). Upgrade IAM before the console." and the version 0.10.0.
- [ ] **Step 4: Run** `moon run iam-console-ts:test-e2e iam-console-ts:test ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `test(ts): cover the invite link from the dialog to the accept (SMA-974)`.

---

### Task 12: Full gate graph

- [ ] **Step 1: Run** `cd $W/rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run --workspace`. Expected: PASS. Confirm that `docker_preflight` passed, so the Postgres tests did not skip.
- [ ] **Step 2: Run the `moon ci` command** between the `ci-targets` markers of the root `CLAUDE.md`. Use system bash for `repo:affected-smoke`. Run the bash-4+ gates directly with `/opt/homebrew/bin/bash`, as `CLAUDE.md` says.
- [ ] **Step 3: For each failure,** follow the "moon-diagnosis" steps of `CLAUDE.md` before a re-run. Fix a failure of this branch. Report a host artifact with its evidence.
- [ ] **Step 4: Check** that `git status` is clean after `moon run contracts:generate`, and that `git diff origin/main --stat` shows no file outside this plan. Commit a fix with its own message.
