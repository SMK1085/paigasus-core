# Invite a person before the first login (SMA-930) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An admin invites a person by email, and the first login with a verified email gives the membership and the role in the same request.

**Architecture:** A new `invitation` table and an `InvitationService` (gRPC and HTTP) in `paigasus-iam` hold pending access. A new `FirstLogin` port joins the just-in-time insert, the invites, the outbox and the audit records in one unit of work. The IAM console offers the invite in "Add a member" and lists the invites on the Members page, behind the capability `iam.invitations`.

**Tech Stack:** Rust (SeaORM, tonic, axum, Cedar), Postgres, buf, Next.js, React 19, vitest, Playwright, Helm.

**Spec:** `docs/superpowers/specs/2026-12-19-sma-930-invite-user-design.md`. Read it before each task. "§" in this plan is a section of the spec.

## Global Constraints

- IAM sends no email. IAM makes no account in the identity provider.
- An invite expires 14 days after `created_at`. Rows that expired more than 30 days ago are deleted by `CreateInvitation` and are not listed. Both values are constants.
- The match key is ASCII lower case: `to_ascii_lowercase()` in Rust, `lower(email COLLATE "C")` in SQL.
- An invite role is only the admin or member role of the level: `org_admin`/`org_member`, `team_admin`/`team_member`, `project_admin`/`project_member`.
- The email limit is 320 bytes. Inner whitespace and control characters are refused.
- No log line and no error text holds an email. The audit `detail` can hold it, as in `LookupUserForMembership`.
- No permission check runs inside a transaction. No savepoint is used.
- No new Cedar action. `enforce_tenancy = false` does not turn the invite checks off.
- `buf breaking` passes: the contracts only add.
- Each new source file opens with the SPDX header. Rust is edition 2024, with `warnings = deny`. Add code in the task that uses it.
- The console is functional React. A Server Action follows `tests/unit/actions-structure.test.ts`: `iamClientsForAction()`, zod, no `mayI`, `revalidatePath`.
- Commits: `feat(contracts): …`, `feat(rs): …`, `feat(ts): …`, `docs(repo): …`. Each message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `--no-verify`.
- Commands: first `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run everything in the worktree. Do not install host software. Do not use `git stash` or `git reset HEAD~1`.
- Postgres tests need Docker. Without Docker they skip and report a pass. For a filtered run, set `PAIGASUS_REQUIRE_DOCKER=1`. For a full run, confirm that `docker_preflight` passes.

## Review Focus

1. **A user with the same email in different letter case exists before the first login** (an operator made `Anna@x.io`, the person logs in as `anna@x.io`). The list already says "a user exists", so the login must not apply the invite. Task 5.
2. **The admin edits the email after the invite is offered.** The form must not post the old email. Task 8.
3. **One person has invites to two teams of one org, and no org invite.** The org membership is attached one time, and both teams work. Task 5.
4. **A failed invite is still there, and the user later got a different email.** A new invite for the old email replaces the failed row and does not answer `invitation-already-exists`. Task 4.
5. **A second admin cancels the invite, or the person accepts it, while the page is open.** "Cancel invite" shows the `not-found` text and the list refreshes. Task 7.

## Decisions of this plan (§ 13 left them open)

- **`FirstLogin` is an optional collaborator of `AuthenticateToken`**, set with `with_first_login(...)`, like `with_dpop(...)`. So the 31 calls of `AuthenticateToken::new` and the fakes of `ExternalIdentityRepository` do not change. `AppState::new` always sets it. The request-level test of Task 5 fails when it does not.
- **The email lock is taken at each first login**, also for an issuer that cannot accept invites. So `CreateInvitation` always sees the new user.
- **`role_key` has `ON DELETE CASCADE`.** Without it, an invite would block `RetireSystemPolicy` with a backend error for up to 44 days. An invite for a retired role can never give access.
- **The actor of an audit record for a failed invite is the new principal**, with the action `ApplyInvitation` and the outcome `Denied`. The inviter did nothing at that time.
- **`CreateInvitation` replaces an expired or a failed row.** Only a live row gives `invitation-already-exists`.

## File map

| File | Responsibility |
|---|---|
| `contracts/proto/paigasus/iam/v1/iam.proto`, `common/v1/{error,service_info}.proto` | The service, three reasons, one capability |
| `rs/crates/libs/paigasus-iam-core/src/invitation.rs` (new) | Domain types, state rule, the `InvitationStore` port |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0022_invitation.rs`, `entities/invitation.rs`, `pg_invitations.rs` (new) | Table and Postgres adapter |
| `rs/crates/services/paigasus-iam/src/application/invitations.rs` (new) | `InvitationService` and the shared permission rule |
| `rs/crates/services/paigasus-iam/src/application/first_login.rs` (new) | The `FirstLogin` port and `FirstLoginService` |
| `rs/crates/services/paigasus-iam/src/adapters/{grpc,http}/invitations.rs` (new) | Transports |
| `ts/apps/iam-console/app/(console)/orgs/_members/{invites.ts,invited-section.tsx}` (new) | Invite model, copy, and the section |

---

### Task 1: Contracts, error reasons and capability

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto`, `contracts/proto/paigasus/common/v1/error.proto`, `contracts/proto/paigasus/common/v1/service_info.proto`
- Regenerate: the Rust, Python and TypeScript generated code
- Modify: `rs/crates/libs/paigasus-proto/src/{error.rs,capability.rs}`, `rs/crates/services/paigasus-iam/src/application/error.rs`, `rs/crates/services/paigasus-iam/src/adapters/grpc/convert.rs`, `ts/packages/paigasus-sdk/src/{iam.ts,index.ts}`, `ts/packages/paigasus-sdk/src/errors/presentation.ts`, `ts/packages/paigasus-discovery/src/types.ts`
- Test: the registry tests next to each of these files, `ts/packages/paigasus-proto/src/capability.test.ts`, `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`, `ts/packages/paigasus-sdk/tests/{http-surface,iam-factory}.test.ts`

**Interfaces — Produces:**

```proto
service InvitationService {
  rpc CreateInvitation(CreateInvitationRequest) returns (CreateInvitationResponse);
  rpc ListInvitations(ListInvitationsRequest) returns (ListInvitationsResponse);
  rpc CancelInvitation(CancelInvitationRequest) returns (CancelInvitationResponse);
}
enum InvitationState { INVITATION_STATE_UNSPECIFIED = 0; INVITATION_STATE_PENDING = 1; INVITATION_STATE_EXPIRED = 2; INVITATION_STATE_FAILED = 3; }
enum InvitationFailure {
  INVITATION_FAILURE_UNSPECIFIED = 0; INVITATION_FAILURE_EMAIL_NOT_VERIFIED = 1;
  INVITATION_FAILURE_EMAIL_VERIFICATION_UNKNOWN = 2; INVITATION_FAILURE_NODE_ARCHIVED = 3;
  INVITATION_FAILURE_INVITER_NOT_PERMITTED = 4; INVITATION_FAILURE_INTERNAL = 5; INVITATION_FAILURE_USER_EXISTS = 6;
}
message Invitation {
  string id = 1; string email = 2; string node_prn = 3; string role_key = 4; string invited_by_prn = 5;
  google.protobuf.Timestamp created_at = 6; google.protobuf.Timestamp expires_at = 7;
  InvitationState state = 8; InvitationFailure failure = 9;
}
message CreateInvitationRequest { string node_prn = 1; string email = 2; string role_key = 3; }
message CreateInvitationResponse { Invitation invitation = 1; }
message ListInvitationsRequest { string node_prn = 1; uint32 limit = 2; uint64 offset = 3; }
message ListInvitationsResponse { repeated Invitation invitations = 1; }
message CancelInvitationRequest { string id = 1; }
message CancelInvitationResponse {}
```

| Reason | Number | `TenancyError` variant | Class | TS presentation |
|---|---|---|---|---|
| `user-already-exists` | 76 | `UserAlreadyExists` | `Conflict` | `from-transport` |
| `invitation-already-exists` | 77 | `InvitationAlreadyExists` | `Conflict` | `from-transport` |
| `invitations-unavailable` | 78 | `InvitationsUnavailable` | `Precondition` | `from-transport` |

`CAPABILITY_IAM_INVITATIONS = 10`, wire key `iam.invitations`.

- [ ] **Step 1: Write the failing registry tests.** Add the three `(ErrorReason::…, "<kebab>")` rows to the table in `rs/crates/libs/paigasus-proto/src/error.rs`. Add `assert_eq!(Capability::IamInvitations.as_wire_key().unwrap(), "iam.invitations");` in `capability.rs`. Add the same key to the two TypeScript vocabulary tests, and `InvitationService` to the two SDK surface tests.
- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-proto`. Expected: FAIL to compile, because the enum values are missing.
- [ ] **Step 3: Edit the three proto files**, with a comment on each reason and on the capability in the style of its neighbours. Run `buf format -w` in `contracts/`, then `moon run contracts:generate`. If the run fails on a BSR rate limit, restore `error_details_pb.ts` with `git checkout -- <path>` and run again later.
- [ ] **Step 4: Add the hand-written entries** of the table above, the `CapabilityKey` member `'iam.invitations'`, and the SDK export of `InvitationService`. Each exhaustive `match` in `application/error.rs` and `grpc/convert.rs` then compiles.
- [ ] **Step 5: Run** `moon run contracts:lint contracts:fmt contracts:breaking`, `cd rs && cargo nextest run -p paigasus-proto -p paigasus-iam --lib`, the vitest suites of `paigasus-proto`, `paigasus-sdk` and `paigasus-discovery`, and the scripts of `ci/error-registry`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(contracts): add the invitation service, its error reasons and its capability (SMA-930)`.

---

### Task 2: Issuer settings and the verified-email value

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authn.rs`, `rs/crates/services/paigasus-iam/src/config.rs`, `src/adapters/oidc/validator.rs`, `src/service_info.rs`, `iam.toml.example`
- Test: the unit tests in these files, `tests/{grpc,http}_service_info.rs`

**Interfaces — Produces:**

```rust
// paigasus-iam-core, authn.rs. `ValidatedClaims` gets `pub email_verification: EmailVerification`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailVerification { Verified, NotVerified, Unknown }

// config.rs, IssuerConfig: both fields have #[serde(default)]
pub accept_invitations: Option<bool>,
pub assume_email_verified: bool,
impl AuthnConfig {
    /// The issuers whose first logins can accept an invite (§ 8.1).
    pub fn invitation_issuers(&self) -> Vec<&IssuerConfig>;
}
// service_info.rs: `Capabilities` gets `pub invitations: bool`, set in `from_config`.
```

- [ ] **Step 1: Write the failing tests.**

```rust
// validator.rs: one token per row, through the real validator
#[case(json!(true), false, EmailVerification::Verified)]
#[case(json!("true"), false, EmailVerification::Verified)]
#[case(json!(false), false, EmailVerification::NotVerified)]
#[case(json!(false), true, EmailVerification::NotVerified)]   // the setting never overrides the claim
#[case(json!("false"), false, EmailVerification::NotVerified)]
#[case(json!("TRUE"), false, EmailVerification::NotVerified)]
#[case(json!(1), false, EmailVerification::NotVerified)]
#[case(json!(null), true, EmailVerification::NotVerified)]
#[case(json!({"a": 1}), false, EmailVerification::NotVerified)]
// fn an_absent_claim_is_unknown()            -> Unknown  with assume_email_verified = false
// fn an_absent_claim_is_verified_if_assumed() -> Verified with assume_email_verified = true

// config.rs
fn one_issuer_accepts_invitations_by_default()      // [unset]             -> len 1
fn two_issuers_accept_none_by_default()             // [unset, unset]      -> len 0
fn an_explicit_true_accepts_with_two_issuers()      // [Some(true), unset] -> only the first
fn an_explicit_false_refuses_with_one_issuer()      // [Some(false)]       -> len 0
fn jit_off_never_accepts()                          // [Some(true), jit_provisioning: false] -> len 0
fn issuers_env_in_the_chart_form_parses_assume_email_verified() // `…,assume_email_verified=true}]`
```

If the crate has no parameterized-test dependency, use one `for` loop over a table. Do not add a dependency.

- [ ] **Step 2: Run** `cd rs && cargo nextest run -p paigasus-iam --lib`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** `WireClaims` reads `email_verified` as an untyped value with the existing `keep_member` helper, so `null` stays different from absent. Add the two capability tests: the key is present with one issuer, and absent with `accept_invitations = false`, while the other keys stay.
- [ ] **Step 4: Add both settings to `iam.toml.example`**, with the rule "set `assume_email_verified` only for a provider where a person cannot choose their own email".
- [ ] **Step 5: Run** `cargo nextest run -p paigasus-iam-core -p paigasus-iam --lib --test grpc_service_info --test http_service_info` and `cargo clippy -p paigasus-iam --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(rs): read email_verified and add the issuer settings for invitations (SMA-930)`.

---

### Task 3: Domain type, table and Postgres store

**Files:**
- Create: `rs/crates/libs/paigasus-iam-core/src/invitation.rs`; in `paigasus-iam/src/adapters/persistence/`: `migration/m0022_invitation.rs`, `entities/invitation.rs`, `pg_invitations.rs`
- Modify: `paigasus-iam-core/src/{lib.rs,value.rs,ports.rs,authz/roles.rs}`, `migration/mod.rs`, `entities/mod.rs`, `persistence/mod.rs`, `application/{fakes.rs,error.rs}`
- Test: unit tests in `invitation.rs`; create `tests/invitations_pg.rs`

**Interfaces — Produces** (all in `paigasus-iam-core`):

```rust
pub const INVITATION_TTL_DAYS: i64 = 14;
pub const INVITATION_RETENTION_DAYS: i64 = 30;

pub enum InvitationFailure { EmailNotVerified, EmailVerificationUnknown, NodeArchived, InviterNotPermitted, Internal, UserExists }
impl InvitationFailure { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; } // the snake_case keys of § 8.3
pub enum InvitationState { Pending, Expired, Failed(InvitationFailure) }

pub struct Invitation {
    pub id: Uuid, pub email: Email, pub node: TenancyNodeRef, pub role_key: String,
    pub invited_by: PrincipalId, pub created_at: DateTime<Utc>, pub expires_at: DateTime<Utc>,
    pub failure: Option<InvitationFailure>,
}
impl Invitation { pub fn state(&self, user_exists: bool, now: DateTime<Utc>) -> InvitationState; }
pub struct InvitationView { pub invitation: Invitation, pub user_exists: bool }

impl Email { pub fn match_key(&self) -> String; }                       // value.rs
pub fn is_level_role(role_key: &str, kind: NodeKind) -> bool;           // authz/roles.rs
// ConflictKind gets `InvitationExists`; error.rs maps it to TenancyError::InvitationAlreadyExists.

#[async_trait]
pub trait InvitationStore: Send + Sync {
    async fn find(&self, id: Uuid) -> Result<Option<Invitation>, RepositoryError>;
    /// Every state, exactly this node, `(created_at, id)` order, without rows past the retention.
    async fn list(&self, node: &TenancyNodeRef, now: DateTime<Utc>, limit: u64, offset: u64) -> Result<Vec<InvitationView>, RepositoryError>;
    /// Live: `failure` is null and `expires_at > now`. Reads the pool.
    async fn live(&self, email_key: &str, now: DateTime<Utc>) -> Result<Vec<Invitation>, RepositoryError>;
    /// The advisory lock. Its own statement, the first one of the transaction.
    async fn lock_email_in(&self, tx: &dyn Transaction, email_key: &str) -> Result<(), RepositoryError>;
    /// `live`, with FOR UPDATE, in id order.
    async fn live_in(&self, tx: &dyn Transaction, email_key: &str, now: DateTime<Utc>) -> Result<Vec<Invitation>, RepositoryError>;
    async fn user_has_email_in(&self, tx: &dyn Transaction, email_key: &str) -> Result<bool, RepositoryError>;
    /// Locks the node and its parents FOR SHARE, parent first. `None` when the node is gone. Else the effective status.
    async fn lock_node_in(&self, tx: &dyn Transaction, node: &TenancyNodeRef) -> Result<Option<NodeStatus>, RepositoryError>;
    async fn insert_in(&self, tx: &dyn Transaction, invitation: &Invitation) -> Result<(), RepositoryError>;
    /// Deletes the row of this email and node when it is expired or failed.
    async fn delete_dead_in(&self, tx: &dyn Transaction, email_key: &str, node: &TenancyNodeRef, now: DateTime<Utc>) -> Result<(), RepositoryError>;
    /// Deletes rows past the retention. Skips rows that another transaction locks.
    async fn purge_in(&self, tx: &dyn Transaction, now: DateTime<Utc>) -> Result<(), RepositoryError>;
    async fn set_failure_in(&self, tx: &dyn Transaction, id: Uuid, failure: InvitationFailure) -> Result<(), RepositoryError>;
    /// Whether a row was deleted.
    async fn delete_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError>;
}
```

`PgInvitationStore::new(db: DatabaseConnection)`; `application::fakes::InMemoryInvitations` with `seed(Invitation)`, `all() -> Vec<Invitation>` and `seed_user_email(&str)`.

- [ ] **Step 1: Write the failing unit tests** for `state`, `match_key` and `is_level_role`:

```rust
assert_eq!(inv.state(false, inv.expires_at), InvitationState::Expired);                    // exact time
assert_eq!(inv.state(false, inv.expires_at - TimeDelta::microseconds(1)), InvitationState::Pending);
assert_eq!(expired.state(true, now), InvitationState::Failed(InvitationFailure::UserExists)); // before expired
assert_eq!(failed_not_verified.state(true, now), InvitationState::Failed(InvitationFailure::EmailNotVerified)); // stored first
assert_eq!(Email::parse("ÄNNA@X.io").unwrap().match_key(), "Änna@x.io");                    // ASCII only
assert!(is_level_role("team_member", NodeKind::Team) && !is_level_role("org_admin", NodeKind::Team) && !is_level_role("gateway_user", NodeKind::Organization));
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam-core`. Expected: FAIL. Implement the types. Expected: PASS.
- [ ] **Step 3: Write the failing Postgres tests** in `tests/invitations_pg.rs`:

```rust
async fn a_second_row_for_the_same_key_and_node_is_a_conflict()      // "A@x.io" then "a@X.io" -> Conflict(InvitationExists)
async fn the_same_email_on_two_nodes_is_allowed()
async fn list_returns_only_the_exact_node_in_created_order()         // an org invite is not in the team list
async fn list_reports_user_exists_for_a_different_letter_case()      // user "Anna@x.io", invite "anna@x.io" -> user_exists
async fn list_and_purge_drop_rows_past_the_retention()               // expired 30 d + 1 s: gone; 29 d: kept
async fn live_excludes_an_expired_and_a_failed_row()
async fn delete_in_reports_false_for_a_missing_row()
async fn lock_node_in_reports_an_archived_parent()                   // project active, org archived -> Some(Archived)
async fn deleting_a_node_deletes_its_invites()
async fn the_email_lookup_uses_the_expression_index()                // EXPLAIN with enable_seqscan = off names ix_user_email_lower
```

- [ ] **Step 4: Run** `cargo nextest run -p paigasus-iam --test invitations_pg`. Expected: FAIL to compile.
- [ ] **Step 5: Write m0022**, raw SQL in the style of `m0020_mcp_server.rs`, with `SET LOCAL lock_timeout = '5s'` and a working `down`. Columns and indexes as in § 6. Names: `uq_invitation_org`, `uq_invitation_team`, `uq_invitation_project`, `ix_invitation_email_key`, `ix_user_email_lower`, `ck_invitation_one_node`, `fk_invitation_role` (`ON DELETE CASCADE`).
- [ ] **Step 6: Implement `PgInvitationStore` and the fake.** Map `uq_invitation_` to `InvitationExists` in `conflict_kind`, and add the row to its test. The lock statement is `SELECT pg_advisory_xact_lock(hashtextextended('invitation:' || $1::text, 0))`. `purge_in` deletes through a `SELECT id … FOR UPDATE SKIP LOCKED`, and its caller runs `delete_dead_in` first, so two creates cannot deadlock. Update each test that pins the migration count or `steps_down_to`.
- [ ] **Step 7: Run** the two test commands again, and `cargo nextest run -p paigasus-iam --test tenancy_schema --test roundtrip --test migration_lock_pg`. Expected: PASS.
- [ ] **Step 8: Commit** `feat(rs): add the invitation table and its store (SMA-930)`.

---

### Task 4: `InvitationService`, both transports and the lookup

**Files:**
- Create: `paigasus-iam/src/application/invitations.rs`, `src/adapters/grpc/invitations.rs`, `src/adapters/http/invitations.rs`, `tests/grpc_invitations.rs`, `tests/http_invitations.rs`
- Modify: `application/{mod.rs,user_directory.rs,user_identities.rs}`, `paigasus-iam-core/src/ports.rs` (`IdentityLinkStore`), `adapters/persistence/pg_identity_links.rs`, `adapters/grpc/{mod.rs,convert.rs}`, `adapters/http/{mod.rs,dto.rs}`
- Test: also `tests/{user_directory_pg,http_authn,authz_enforce_toggle}.rs`

**Interfaces:**
- Consumes: `InvitationStore`, `is_level_role`, `AuthnConfig::invitation_issuers`, the `TenancyError` variants of Task 1.
- Produces:

```rust
pub struct InvitationDeps {
    pub authorize: Authorize, pub nodes: TenancyNodes, pub invitations: Arc<dyn InvitationStore>,
    pub uow: Arc<dyn UnitOfWork>, pub audit: Arc<dyn AuditLog>,
    pub ids: Arc<dyn IdGenerator>, pub clock: Arc<dyn Clock>,
    /// At least one issuer can accept invites (§ 8.1).
    pub available: bool,
}
impl InvitationService {
    pub fn new(deps: InvitationDeps) -> Self;
    pub async fn create(&self, actor: &Prn, node_prn: &str, email: &str, role_key: &str) -> Result<InvitationView, TenancyError>;
    pub async fn list(&self, actor: &Prn, node_prn: &str, page: Page) -> Result<Vec<InvitationView>, TenancyError>;
    pub async fn cancel(&self, actor: &Prn, id: Uuid) -> Result<(), TenancyError>;
    pub fn now(&self) -> DateTime<Utc>; // the adapters compute the wire state with it
}
// IdentityLinkStore: the users whose lower-case key matches, at most `limit`
async fn find_users_by_email_key(&self, email_key: &str, limit: u64) -> Result<Vec<UserWithIdentities>, RepositoryError>;
// AppState gets `pub invitations: InvitationService`.
```

- [ ] **Step 1: Write the failing unit tests** in `invitations.rs`, with `FakeAuthorizer`. Use `checks()` to pin the order of § 7.1:

```rust
async fn create_checks_attach_then_grant_then_org_attach()      // team node: [AttachMembership@team, GrantRole@team, AttachMembership@org]
async fn an_org_invite_checks_the_org_one_time()                // [AttachMembership@org, GrantRole@org]
async fn a_team_admin_cannot_invite_into_the_org()              // no AttachMembership@org -> Forbidden, no row
async fn a_role_of_another_level_is_refused()                   // "org_admin" at a team -> InvalidScope; "nope" -> UnknownRole; "gateway_user" at an org -> InvalidScope
async fn a_denied_caller_does_not_learn_that_invites_are_off()  // available = false, no permission -> Forbidden
async fn unavailable_comes_before_the_email_check()             // available = false, "bad" -> InvitationsUnavailable
async fn create_refuses_a_bad_email()                           // 321 bytes, "a b@x.io", "a\u{0}@x.io", "" -> InvalidEmail
async fn create_stores_fourteen_days_and_one_audit_record()     // expires_at - created_at == 14 d; action "CreateInvitation", Committed
async fn an_existing_user_is_refused_and_audited()              // "ANNA@x.io" vs user "anna@x.io" -> UserAlreadyExists; one record, outcome Denied; no row
async fn a_failed_refusal_audit_is_store_unavailable()          // FailingAuditLog -> AuditStoreUnavailable
async fn a_live_invite_is_a_conflict()                          // InvitationAlreadyExists, the row is unchanged
async fn an_expired_or_failed_invite_is_replaced()              // Review Focus 4: new id, failure None
async fn cancel_deletes_and_audits()                            // action "CancelInvitation"
async fn a_cancel_that_removes_no_row_is_not_found()            // the row goes between find and delete: NotFound, no audit record
async fn cancel_needs_detach_and_list_needs_list_memberships()
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --lib invitations`. Expected: FAIL. Implement the service in the step order of § 7.1. In the transaction: `lock_email_in`, `user_has_email_in`, `lock_node_in` (archived → `Forbidden`, gone → `NotFound`), `delete_dead_in`, `purge_in`, `insert_in`, audit, commit. Keep `delete_dead_in` before `purge_in`: in the other order two creates can deadlock. The refusal of an existing user drops this transaction first, and then writes its audit record in a new one. The audit `detail` is `{invitation_id, email, role_key}` for a create and a cancel, and `{email, role_key}` for a refusal. Expected: PASS.
- [ ] **Step 3: Write the failing lookup tests** in `user_directory.rs` and `tests/user_directory_pg.rs`: an exact match wins over a match in different case; one match in different case is returned; two matches in different case give `NotFound`. Implement with `find_users_by_email_key(key, 2)`. Run them. Expected: PASS.
- [ ] **Step 4: Write the failing transport tests.** In both `grpc_invitations.rs` and `http_invitations.rs`:

```rust
async fn create_list_cancel_round_trip()       // state PENDING, failure UNSPECIFIED; then an empty list
async fn no_bearer_is_unauthenticated()        // 401, three calls
async fn each_missing_permission_is_forbidden()// 403, three calls, also with enforce_tenancy = false
async fn an_archived_node_is_forbidden()       // create and cancel, as platform_admin
async fn an_unknown_invite_is_not_found()      // cancel
async fn a_failed_invite_carries_its_failure() // a user exists -> FAILED, USER_EXISTS
async fn the_error_reasons_are_on_the_wire()   // 409 user-already-exists, 409 invitation-already-exists
```

HTTP: `POST /v1/invitations` answers 201, `GET /v1/invitations?node_prn=&limit=&offset=` answers 200, `DELETE /v1/invitations/{id}` answers 204. The JSON `state` and `failure` are the lower-case keys (`pending`, `user_exists`). `failure` is absent when there is none. Add the three routes to the lists in `tests/http_authn.rs` and `tests/authz_enforce_toggle.rs`.

- [ ] **Step 5: Implement the adapters and the wiring.** `available` is `!cfg.authn.invitation_issuers().is_empty()`. Share `tenancy_nodes`, `authorize` and `audit_log`, as `user_directory` does. Extend the `enforce_tenancy` warning text with "invitations". Use the existing request extractors, because `repo:http-extractor-envelope` refuses the raw axum ones.
- [ ] **Step 6: Write the race test** `two_creates_at_once_give_one_invite` in `tests/invitations_pg.rs`: one `Ok`, one `InvitationAlreadyExists`.
- [ ] **Step 7: Run** `cargo nextest run -p paigasus-iam --lib --test grpc_invitations --test http_invitations --test invitations_pg --test user_directory_pg --test http_authn --test authz_enforce_toggle`. Expected: PASS.
- [ ] **Step 8: Commit** `feat(rs): add the invitation calls and the case-insensitive member lookup (SMA-930)`.

---

### Task 5: Apply the invites at the first login

**Files:**
- Create: `paigasus-iam/src/application/first_login.rs`, `tests/first_login_pg.rs`
- Modify: `application/{mod.rs,authenticate_token.rs,invitations.rs}`, `adapters/persistence/pg_external_identities.rs`, `adapters/http/mod.rs`
- Test: also `tests/http_invitations.rs`

**Interfaces:**
- Consumes: `InvitationStore`, `EmailVerification`, `MembershipRepository::attach_in`, `RoleGrantStore::grant_in`, `Outbox`, `AuditLog`, `PolicyGenBumper`, `Authorize::decide_unaudited`.
- Produces:

```rust
#[async_trait]
pub trait FirstLogin: Send + Sync {
    /// Writes the principal, the user and the identity, and applies the invites, in one transaction.
    /// The conflicts are those of `ExternalIdentityRepository::provision`.
    async fn provision(&self, principal: &Principal, user: &User, identity: &ExternalIdentity, email: EmailVerification) -> Result<(), RepositoryError>;
}
/// Txn-scoped identity write; `PgExternalIdentityRepository` implements it and its `provision` uses the same inserts.
#[async_trait]
pub trait FirstLoginWriter: Send + Sync {
    async fn provision_in(&self, tx: &dyn Transaction, principal: &Principal, user: &User, identity: &ExternalIdentity) -> Result<(), RepositoryError>;
}
pub struct FirstLoginDeps { /* writer, invitations, memberships, grants, authorize, uow, outbox, audit, gen_bumper, ids, clock: Arc<dyn …> */ pub issuers: HashSet<Issuer> }
impl FirstLoginService { pub fn new(deps: FirstLoginDeps) -> Self; }
impl<A, E, P, M, I, C> AuthenticateToken<A, E, P, M, I, C> { #[must_use] pub fn with_first_login(self, first_login: Arc<dyn FirstLogin>) -> Self; }
// invitations.rs: the one rule of § 7.1 steps 1 to 3, as (action, resource) pairs. `create` and the login both use it.
pub(crate) fn required_rights(node: &TenancyNodeRef) -> Vec<(Action, Prn)>;
```

**The algorithm** (§ 8.2 decides it; this fixes the order):

```
key = user.email.match_key(); accepts = issuers contains identity.issuer
repeat at most 3 times:
  decided = {}                                        // invitation id -> Option<InvitationFailure>
  if accepts and email == Verified: for inv in live(key): decided[inv.id] = decide(inv)   // pool reads, no transaction open
  tx = begin; lock_email_in(key)
  user_existed = user_has_email_in(key)               // before the insert (Review Focus 1)
  provision_in(...)  -> on Conflict(_): drop tx, bump and await, return the conflict
  if accepts and not user_existed:
    rows = live_in(key)
    if email != Verified: set_failure_in + audit for each row
    else if a row is not in decided: drop tx, continue the loop
    else apply each row, org rows first, then by id
  commit; if a role was given: bump and await; write one log line per invite; return Ok
return Err(Backend("the invitations changed during three tries"))
```

`decide(inv)`: `is_level_role` is false → `Internal`. Then one of `required_rights` is denied by `decide_unaudited` for the inviter → `InviterNotPermitted`. An authorizer error is a backend error. `apply`: `lock_node_in` first; archived or gone → `NodeArchived`, which wins over the decided failure. Keep the set of orgs that this login attached, so the org membership is attached one time.

- [ ] **Step 1: Write the failing unit tests** in `first_login.rs` with the fakes:

```rust
async fn an_org_invite_gives_membership_and_role()          // 1 membership, 1 grant, events [MembershipAttached, RoleGranted], invite deleted
async fn a_team_invite_gives_the_org_membership_without_an_org_role() // memberships {org, team}; grants only at the team
async fn two_team_invites_of_one_org_attach_the_org_once()  // Review Focus 3: memberships {org, t1, t2}, 2 grants
async fn the_records_name_the_inviter_and_the_invite()      // actor = inviter; detail principal_prn, invitation_id, source == "invitation"; memberships.created_by = inviter
async fn the_failure_matrix()                               // NotVerified, Unknown, archived node, archived parent, inviter denied, unknown role -> the § 8.3 key, the user exists, 1 audit record "ApplyInvitation"/Denied with actor = new principal
async fn an_archived_node_wins_over_a_denied_inviter()
async fn one_failed_invite_does_not_stop_the_others()
async fn an_issuer_that_cannot_accept_leaves_the_invite()   // failure None, the row stays
async fn a_user_with_the_email_in_other_case_blocks_the_invite() // Review Focus 1: nothing attached, the row stays
async fn an_undecided_invite_starts_again()                 // a store that adds a row between `live` and `live_in`: applied on try 2; on each try -> Backend, 0 commits
async fn the_bump_runs_after_the_commit()                   // BumpSnapshotBumper
async fn a_login_without_invites_does_not_bump()
async fn a_lost_race_bumps_and_returns_the_conflict()
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --lib first_login`. Expected: FAIL. Implement. Expected: PASS.
- [ ] **Step 3: Wire it.** `jit_provision` calls `first_login` when it is set, else `identities.provision`. The conflict handling after the call does not change. For `Unknown` with at least one live invite, write a `warn` line through a new `LogRateLimiter<()>`, keyed by the issuer. The line names `assume_email_verified` and holds no email. `AppState::new` calls `with_first_login` in all cases, also with DPoP on.
- [ ] **Step 4: Write the failing Postgres tests** in `tests/first_login_pg.rs`, through `state.authn.resolve(token, Provisioning::Enabled)` with `idp.bearer_with(.., json!({"email_verified": true}))`:

```rust
async fn an_org_a_team_and_a_project_invite_are_applied_together()
async fn the_invite_matches_a_different_letter_case()
async fn an_expired_invite_gives_nothing()                  // the state is then FAILED / USER_EXISTS
async fn an_archived_parent_fails_the_invite()
async fn a_retired_role_fails_the_invite_as_internal()      // a `role` row whose key is not a level role
async fn a_backend_error_leaves_no_user()                   // a trigger on `role_grant` raises; then no principal, user, identity or membership row, and the invite is still live; drop the trigger, the next request succeeds
async fn two_first_requests_at_once_give_one_user_with_access()
async fn an_invite_and_a_first_login_at_once_never_miss()   // 20 rounds: access exists XOR create answered user-already-exists
async fn a_cancel_and_a_first_login_at_once_agree()         // 20 rounds: cancel Ok XOR access exists
async fn one_pool_connection_is_enough()                    // max_connections(1), inside tokio::time::timeout(30 s)
async fn introspect_does_not_apply_an_invite()
```

- [ ] **Step 5: Write the request-level test** `the_first_request_of_an_invited_person_is_authorized` in `tests/http_invitations.rs`. An admin invites the person as `org_admin`. The person's first request of all is `GET /v1/memberships` for the org node, and it answers 200. Use the real policy snapshot. Warm it with a request of the admin first, so that a stale policy is possible.
- [ ] **Step 6: Run** `cargo nextest run -p paigasus-iam --lib --test first_login_pg --test http_invitations --test authn_identities --test authz_bootstrap_admin --test http_authn --test grpc_authn`. Expected: PASS.
- [ ] **Step 7: Prove that the tests bite.** Remove, one at a time: the `with_first_login` call, the bump, the `lock_email_in` call, the `user_existed` guard. Each removal must compile and must fail at least one test. Put each line back with the same edit in reverse, not with `git checkout`. Record the failing test for each removal in the task report. For the lock, a race can pass by chance: raise the rounds until it fails.
- [ ] **Step 8: Commit** `feat(rs): apply pending invitations at the first login (SMA-930)`.

---

### Task 6: Chart and operator documents

**Files:**
- Modify: `charts/paigasus/values.yaml`, `charts/paigasus/templates/_iam-backend.tpl` and the place that joins the issuer suffixes, `charts/paigasus/tests/{env.sh,refusals.sh}`, `charts/paigasus/README.md`, `docs/ops/RUNBOOK-chart.md`, `docs/ops/RUNBOOK-observability.md`, `rs/crates/services/paigasus-iam/CHANGELOG.md`
- Test: `repo:helm-render`

**Interfaces — Consumes:** `assume_email_verified` in the issuer entry of `IAM_AUTHN__ISSUERS` (Task 2).

- [ ] **Step 1: Write the failing render rows.** In `env.sh`: the default render has no `assume_email_verified`; `oidc.assumeEmailVerified=true` renders `,assume_email_verified=true` in the issuer entry; a chart copy without the key (the `--reuse-values` case, as row M8 does) renders the same as the default. In `refusals.sh`: the string `"true"` is refused with a message that names `oidc.assumeEmailVerified`.
- [ ] **Step 2: Run** `/opt/homebrew/bin/bash charts/paigasus/tests/env.sh` and `refusals.sh`. Expected: FAIL on the new rows only.
- [ ] **Step 3: Implement** the helper `paigasus.iamAssumeEmailVerified` with `dig "assumeEmailVerified" false .Values.oidc`, the boolean check, and the value `assumeEmailVerified: false` with its comment. The default render must not change, so the golden files stay as they are.
- [ ] **Step 4: Write the documents.**
  - `RUNBOOK-chart.md`: both settings; the default with one and with several issuers; the rule for `assume_email_verified`; an issuer with JIT off refuses the login and the invite stays pending until it expires; which providers are measured (§ 8.1).
  - `RUNBOOK-observability.md`, JIT section: the new `warn` line, the failure keys of § 8.3, and the audit actions `CreateInvitation`, `CancelInvitation` and `ApplyInvitation`.
  - `CHANGELOG.md` under `[Unreleased]`: the service, the settings, the capability, the changed `LookupUserForMembership`, and "Invite people only after every IAM replica has this version."
- [ ] **Step 5: Run** `moon run repo:helm-render --force`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(repo): expose oidc.assumeEmailVerified and document invitations (SMA-930)`.

---

### Task 7: The "Invited" section on the Members page

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/{invites.ts,invited-section.tsx}`, `tests/unit/{members-invites.test.ts,invited-section.test.tsx}`
- Modify: `_members/{load.ts,members-page.tsx,members-view.tsx,commands.ts}`, `orgs/actions.ts`, `ts/packages/paigasus-console-core/src/iam-clients.ts`, `ts/packages/paigasus-console-core/testing/fake-iam.ts`
- Test: also `tests/integration/{members-load,members-commands}.test.ts`, `tests/unit/{actions-structure,actions-revalidate,members-view}.test.*`, and each test that builds a `MembersPageView` or counts the IAM clients

**Interfaces — Produces:**

```ts
// console-core: IamClients gets `invitations: Client<typeof InvitationService>`
// invites.ts (client-safe)
export type InviteRow = { readonly id: string; readonly email: string; readonly roleKey: string; readonly expiresAt: string; readonly status: 'pending' | 'expired' | 'failed'; readonly failure: InviteFailure | null };
export type InviteFailure = 'email_not_verified' | 'email_verification_unknown' | 'node_archived' | 'inviter_not_permitted' | 'internal' | 'user_exists';
export function toInviteRow(invitation: Invitation): InviteRow;
export function filterInvites(rows: readonly InviteRow[], q: string, role: RoleFilter): InviteRow[];
export function inviteStatusText(row: InviteRow): string;
export function inviteHint(row: InviteRow): string | null;
// load.ts: MembersPageDeps gets `invitations: Pick<IamClients['invitations'], 'listInvitations'>`; MembersPageView gets
readonly invites: { readonly rows: readonly InviteRow[]; readonly unavailable: boolean; readonly truncated: boolean; readonly canCancel: boolean } | null; // null: no capability
// and `add` gets `readonly invite: boolean` (capability and withRole)
// commands.ts, actions.ts
export const cancelInviteForm: z.ZodType<{ invitationId: string }>;
export async function cancelInvite(deps: { readonly invitations: Pick<IamClients['invitations'], 'cancelInvitation'> }, input: { invitationId: string }): Promise<ActionResult>;
export async function cancelInviteAction(previous: ActionState, form: FormData): Promise<ActionState>;
```

**Copy:**

| Case | Status text | Hint |
|---|---|---|
| pending | `Expires 2 Jan 2027` (`Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC' })`) | none |
| expired | `Expired` | none |
| `email_not_verified` | `Not applied: email not verified` | the first special text of § 9.2, then `Add the person with 'Add a member'. Then remove this invite.` |
| `email_verification_unknown` | `Not applied: email verification unknown` | the second special text of § 9.2, then the same two sentences |
| `node_archived` | `Not applied: archived` | `The organization, team or project, or one above it, was archived when the person logged in. Restore it first, then add the person with 'Add a member'.` |
| `inviter_not_permitted` | `Not applied: the inviter lost the permission` | `Add the person with 'Add a member'. Then remove this invite.` |
| `internal` | `Not applied: internal error` | the same |
| `user_exists` | `Not applied: a user has this email` | the same |

The button is `Cancel invite` for a pending row and `Remove` for any other row. The confirmation is `Cancel the invite for <email>?` and `Remove the invite for <email>?`. The notices are `Invites are not available.` and `This list shows the first 1000 invites.`

- [ ] **Step 1: Write the failing model tests**: each row of the table; an unknown enum number gives `internal`; `filterInvites` matches the email without letter case, `{kind:'role'}` matches the role key, and `{kind:'none'}` gives no row.
- [ ] **Step 2: Write the failing loader tests** in `members-load.test.ts`:

```ts
it('does_not_call_IAM_for_invites_without_the_capability')   // invites === null; no 'invitations.listInvitations' call
it('reads_invites_to_the_cap_of_1000')                       // 5 pages and the probe; truncated true
it('keeps_the_member_table_when_the_invite_read_fails')      // unavailable true; rows still there
it('offers_a_role_filter_for_a_role_that_only_an_invite_has')// roleChoices contains it, and the filter is not reset
it('does_not_count_invites_in_the_total')
it('hides_the_actions_without_DetachMembership')             // canCancel false
```

- [ ] **Step 3: Write the failing component and command tests**: the section is absent for `null` and for no rows with no notice; with a filter that hides every invite it is absent too; the button asks for a confirmation and posts `invitationId`; without `canCancel` no button is there. `cancelInvite` on `not-found` gives the text `This invite no longer exists. It was cancelled, or the person has logged in.`, and the action still calls `revalidatePath` (Review Focus 5).
- [ ] **Step 4: Run** the iam-console vitest suite. Expected: FAIL on the new tests.
- [ ] **Step 5: Implement.** Read the invites in the existing `Promise.all` with `readBounded`. The capability is on when `iam.state === 'available'` and `capabilities` includes `'iam.invitations'`. Use the confirmation pattern of `member-row-actions.tsx`. Place the section above the member table in `members-view.tsx`. Add the service to the fake IAM.
- [ ] **Step 6: Run** the iam-console and console-core suites through Moon (`:test`, `:typecheck`), then `moon run ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 7: Commit** `feat(ts): list and cancel invites on the Members page (SMA-930)`.

---

### Task 8: Invite from "Add a member"

**Files:**
- Modify: `ts/apps/iam-console/app/_components/{user-picker.tsx,membership-form.tsx,error-copy.ts}`, `app/(console)/orgs/_members/{add-member-dialog.tsx,members-view.tsx,commands.ts}`, `app/(console)/orgs/actions.ts`, `tests/e2e/support/world.ts`, `ts/packages/paigasus-console-core/testing/dev-world.ts`, `ts/apps/iam-console/CHANGELOG.md`
- Create: `tests/e2e/invites.spec.ts`, `tests/cluster/phase-a/invites.spec.ts`
- Modify for kind: `ci/kind/realm/paigasus-realm.json`
- Test: `tests/unit/{user-picker,add-member-dialog,error-copy,actions-structure,actions-revalidate}.test.*`, `tests/integration/members-commands.test.ts`

**Interfaces:**
- Consumes: `MembersPageView.add.invite`, `LEVEL_ROLE_KEYS`, `IamClients['invitations']` (Task 7).
- Produces:

```ts
// UserPickerProps gets
readonly canInvite?: boolean;                                  // default false: today's behaviour
readonly onInviteChange?: (email: string | null) => void;
// The picker posts the hidden field `inviteEmail` in the invite state. `principalPrn` is then not in the form.
// AttachMembershipForm and AddMemberDialog get
readonly invite?: FormAction | null;                           // null or absent: no invite
// commands.ts, actions.ts
export const inviteMemberForm: z.ZodType<{ inviteEmail: string; nodePrn: string; role: 'admin' | 'member' }>; // email: trim, 3 to 320
export async function inviteMember(deps: { readonly invitations: Pick<IamClients['invitations'], 'createInvitation'> }, input): Promise<ActionResult>;
export async function inviteMemberAction(previous: ActionState, form: FormData): Promise<ActionState>;
```

The form keeps one `useActionState`. Its action calls `invite` when the form data has `inviteEmail`, else `action`.

**Copy:** the miss text with an invite is `No user has this email.` The choice is a checked radio `Invite <email>`. The hint is `The person gets access at the first login. Paigasus sends no email, so tell them to log in. The invite expires in 14 days.` The button is `Invite`. Error texts: `user-already-exists` is the text of § 9.1; `invitation-already-exists` is `This email already has an invite here. To change the role, cancel the invite and invite again.`; `invitations-unavailable` is `Invites are turned off in the IAM settings.`; `forbidden` on an invite to a team or project is `You cannot invite this person. An organization admin must invite a person from outside the organization.`

- [ ] **Step 1: Write the failing picker and dialog tests:**

```tsx
it('offers_the_invite_after_a_lookup_miss')                 // radio checked, inviteEmail = the email, button "Invite", hint shown
it('does_not_offer_the_invite_without_canInvite')           // today's text, button "Add member" disabled
it('does_not_offer_the_invite_for_another_lookup_error')    // forbidden, and a thrown lookup
it('drops_the_invite_when_the_email_is_edited')             // Review Focus 2: inviteEmail is gone, the button is "Add member" and disabled
it('drops_the_invite_for_a_chosen_user_and_for_the_PRN_mode')
it('ignores_a_late_lookup_miss_after_a_new_draft')
it('posts_the_invite_with_the_chosen_role_and_closes')      // FormData: inviteEmail, nodePrn, role = "admin"; no principalPrn; the add action is not called
it('keeps_the_role_and_the_email_after_a_refused_invite')
it('has_no_invite_without_the_role_menu')                   // withRole false
```

- [ ] **Step 2: Write the failing command tests**: `inviteMember` maps `admin` at a team to `team_admin`; a PRN that does not parse gives `invalidFormInput()` with no IAM call; each error text above; the action refuses an absent email and calls `revalidatePath` after each run of the command.
- [ ] **Step 3: Run** the iam-console vitest suite. Expected: FAIL on the new tests.
- [ ] **Step 4: Implement.** Set the invite state in the `not-found` branch of the lookup, behind the existing `intentRef` guard. Clear it in `onSearchChange`, on a selection and on a mode change.
- [ ] **Step 5: Write the e2e spec** `invites.spec.ts` with stateful fake handlers through `overrides`: look up a missing email, invite, see the row with `Expires`, cancel, see no section. Add the calls to `world.ts` and the capability to the dev world. Update `e2e-read-only.test.ts` or `token-leak.spec.ts` if they list the calls.
- [ ] **Step 6: Write the kind journey.** Add a realm user `paigasus-kind-invited` with a verified email, a copy of the `paigasus-kind` entry with its own id and email. No other spec may log in as this user, because the first login happens one time. The journey: Root makes an org, invites the email as `org_member`, the invited user logs in in a new browser context, and "Your organizations" shows the org. It cannot run on this host without the kind cluster, so CI is the first run. Say so in the report.
- [ ] **Step 7: Write the console `CHANGELOG.md` entry**, with "The invite controls need an IAM with the capability `iam.invitations`."
- [ ] **Step 8: Run** the iam-console `:test`, `:typecheck` and e2e targets, then `moon run ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 9: Commit** `feat(ts): invite a person from "Add a member" (SMA-930)`.

---

### Task 9: Full gate graph

- [ ] **Step 1: Run** `cd rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run --workspace`. Expected: PASS.
- [ ] **Step 2: Run the `moon ci` command** between the `ci-targets` markers of the root `CLAUDE.md`. Use system bash for `repo:affected-smoke`. Run the bash-4+ gates directly with `/opt/homebrew/bin/bash`, as `CLAUDE.md` describes.
- [ ] **Step 3: For each failure,** follow the "moon-diagnosis" steps before a re-run. Fix a failure of this branch. Report a host artifact with its evidence.
- [ ] **Step 4: Check** that `git status` is clean after `moon run contracts:generate`, and that `git diff origin/main --stat` shows no file outside this plan. Commit any fix with its own message.
