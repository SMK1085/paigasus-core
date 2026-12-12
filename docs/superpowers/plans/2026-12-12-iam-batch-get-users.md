<!-- moon-diagnosis:ok -->
# IAM BatchGetUsers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `UserService.BatchGetUsers` (gRPC and `POST /v1/users/batch-get`). It returns the users for a list of principal PRNs, scoped like the scoped `SearchUsers`. Change the scope rule of both calls to "membership OR role grant", so that a grant-only admin is found.

**Architecture:** One new RPC and one HTTP twin. Both call a new method `UserDirectoryService::batch_get`. It authorizes first with the same helper as `search`, then checks the input, then reads through a new port method `UserDirectory::get_many`. The Postgres adapter gets one scope-predicate builder that both `search` and `get_many` use: `membership EXISTS OR role_grant EXISTS` over the same node set as today. `InMemoryUserDirectory` gets the same rule through one `in_scope` helper. No new `Action`, no migration, no new index, no capability.

**Tech Stack:** protobuf and buf (ADR-0004), Rust 1.95 edition 2024 (tonic, axum, SeaORM raw `Statement`, Cedar), cargo-nextest, Moon 2.6.6.

**Spec:** `docs/superpowers/specs/2026-12-12-iam-console-node-pages-members-design.md`, section 6 and the PR-1 part of section 8 (approved 2026-12-12). Linear: SMA-933 (a sub-issue of the console issue). Section 7 (console) is NOT in this plan. The 0.6.0 release (spec 6.5) is NOT in this plan. It is a separate manual step after the merge.

## Global Constraints

- Branch: `feature/sma-933-iam-batch-get-users` off `main`. PR 1 links to the spec by path (spec section 8).
- Every new source file starts with an SPDX header: `// SPDX-License-Identifier: Apache-2.0` (`#` for Python, YAML and shell).
- Rust crates use edition 2024 and rust-version 1.95.
- Conventional commits with a workspace scope, for example `feat(rs): …`, `feat(contracts): …`, `test(rs): …`, `docs(rs): …`.
- NEVER write the string "SMA-931" in any commit message (title, body or trailer). Linear would close the parent issue. Write "SMA-933" or no key.
- A commit body must not contain a line that starts with `#NNN` (commitlint `footer-leading-blank`).
- End every commit message with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Never use `--no-verify`. Never use `git commit --amend`.
- No new `Action`: `Action::ALL.len()` stays 66. The Cedar schema, `STARTER_POLICY_REVISION` and `EXPECTED_STARTER_CONTENT_HASH` do not change.
- Each `.proto` edit needs `buf format -w` (from `contracts/`).
- Regenerate the bindings with `moon run contracts:generate`. If it deletes `ts/packages/paigasus-proto/src/generated/google/rpc/error_details_pb.ts` (BSR rate limit), restore that file with `git checkout -- <path>` and run the task again.
- Start every shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Run cargo and clippy from `rs/` (`cd rs && cargo clippy --locked -p paigasus-iam --all-targets -- -D warnings`). A root `--manifest-path` run gives a false error.
- The IAM integration suites need Docker. A filtered run (`--test x`, `-E 'test(y)'`) needs `PAIGASUS_REQUIRE_DOCKER=1`, else a skip looks like a pass.
- `buf breaking` inside a worktree: pass `git rev-parse --git-common-dir` to `--against` if `contracts:breaking` fails on the gitlink (memory `buf-breaking-worktree-gitlink`).
- Limits: 1 to 200 PRNs, counted on the RAW list (before dedup). 0 or more than 200 is `InvalidPagination`. An entry that is not a parseable `iam` principal PRN is `InvalidPrn` for the whole request.
- Order of checks in `batch_get`: authorize, then the count, then parse each entry, then dedup, then the port call. Authorization is always first.
- Moon project ids: `contracts`, `paigasus-iam-core-rs`, `paigasus-iam-rs`.

## Decisions taken in this plan

- **D1. The limit counts the raw list.** `principal_prns.len() > 200` is `InvalidPagination`, even when the list has fewer than 200 distinct PRNs. Reasons: (a) the spec says "the request must have 1 to 200 PRNs", and the request is the raw list; (b) the bound then limits the parse work and the request size, which a count after dedup does not (a list of 100 000 copies of one PRN would pass and IAM would parse all of them); (c) the console sends a list that it already merged by PRN, so an honest caller never loses. IAM still removes duplicates before the query, so the SQL has at most 200 placeholders and the result has one row per user.
- **D2. "Parse" means the rule of `parse_principal_prn`** (`application/memberships.rs:47`, `application/roles.rs:67`): a valid PRN with service `iam` and type `principal`. Any other entry, an empty or blank one included, is `InvalidPrn`. Each entry is trimmed first, as `lookup_for_membership` trims `node_prn`.
- **D3. Match by the stored PRN text.** The port gets `PrincipalId` values, and the adapters compare `PrincipalId::canonical()` with the stored `principal.prn`. A PRN with a region or an org slot that names a real user by uuid is NOT equal to the stored PRN, so it is left out with no error (no `PrnMismatch`: the call never names one principal, and spec 6.2 says every other PRN is left out).
- **D4. A Root grant puts no user in a node scope.** A `role_grant` row with `scope_kind = 'root'` has all three scope ids NULL, so the predicate never matches it. A `platform_admin` is in an org scope only through a membership or a node grant there.
- **D5. Dynamic placeholders, not `= ANY($1)`.** The workspace `sea-orm` has no `postgres-array` feature (`rs/Cargo.toml:270-272`). The batch SQL uses `p.prn IN ($1, …, $n)` with n ≤ 200, and the scope uuid is `$n+1`. No dependency or feature change.
- **D6. The gRPC trait stub.** Task 1 adds a `batch_get_users` that returns `Status::unimplemented`, so `paigasus-iam` compiles after every commit. Task 5 replaces it.

## Review Focus

1. **A scope PRN that claims another org's node.** An org admin of O1 sends a team PRN with O1's org slot and the uuid of T2 (a team of O2). `resolve_and_authorize` loads the stored T2 and checks O2's PRN, so the answer is `Forbidden`, not O1's users. A caller who holds `ListMemberships` on the stored T2 gets `PrnMismatch`. Test: Task 4 `a_claimed_scope_of_another_orgs_team_is_forbidden_or_a_mismatch`.
2. **A grant-only user under an org scope, through a TEAM-level grant.** The user has no membership and one `team_admin` grant on T1 (a team of O1). Both `search` and `batch_get` scoped to O1 return the user. Scoped to O2, they do not. Tests: Task 2 `a_team_grant_puts_a_user_in_the_org_scope` (fake), Task 3 `a_team_grant_puts_a_user_in_the_org_scope` (Postgres).
3. **Duplicates and the 200 limit.** 150 distinct PRNs, each sent twice (300 entries) is `InvalidPagination`; 200 entries with 100 distinct PRNs pass and give each user once. Test: Task 4 `the_limit_counts_the_raw_list_and_duplicates_are_removed`; Task 3 `get_many_returns_each_user_once`.
4. **A service account with a membership.** Its PRN is in the request and it is a member of the scope node. The answer leaves it out, with no error. Tests: Task 2 `get_many_never_returns_a_service_account` (fake), Task 3 `get_many_never_returns_a_service_account` (Postgres).
5. **Authorization before input validation.** A denied caller with 0 PRNs, with 201 PRNs, or with a garbage PRN gets `Forbidden`, never `InvalidPagination` or `InvalidPrn`. Tests: Task 4 `a_denied_caller_with_bad_input_gets_forbidden`; Task 6 `batch_get_denied_caller_with_bad_input_gets_403_over_http`.

---

## File Structure

| File | Responsibility |
|---|---|
| `contracts/proto/paigasus/iam/v1/iam.proto` | `BatchGetUsersRequest`, `BatchGetUsersResponse`, `rpc BatchGetUsers` |
| `rs/crates/libs/paigasus-proto/src/generated/…`, `py/packages/paigasus-proto/src/paigasus_proto/generated/…`, `ts/packages/paigasus-proto/src/generated/…` | Regenerated bindings |
| `rs/crates/libs/paigasus-iam-core/src/ports.rs`, `lib.rs` | `UserBatchQuery`, `UserDirectory::get_many`, the new scope rule in the port doc |
| `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` | A pin test: every role with `ListMemberships` also has `ListRoleGrants` |
| `rs/crates/services/paigasus-iam/src/application/fakes.rs` | `InMemoryUserDirectory::in_scope`, `get_many` |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs` | `scope_predicate` builder, `get_many` SQL |
| `rs/crates/services/paigasus-iam/src/application/user_directory.rs` | `authorize_scope` helper, `batch_get`, unit tests |
| `rs/crates/services/paigasus-iam/src/adapters/grpc/users.rs` | `batch_get_users` handler, module doc |
| `rs/crates/services/paigasus-iam/src/adapters/http/{users.rs,dto.rs,mod.rs}` | `POST /v1/users/batch-get`, DTOs, `AppState` doc |
| `rs/crates/services/paigasus-iam/tests/{user_directory_pg,grpc_users,http_users,http_authn,authz_enforce_toggle}.rs` | Postgres and transport tests |
| `rs/crates/services/paigasus-iam/CHANGELOG.md` | The Unreleased entry |

---

### Task 1: Proto messages, the RPC and the generated code

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto` (after `LookupUserForMembershipResponse` near `:732`, and `service UserService` at `:735-743`)
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/paigasus/iam/v1/paigasus.iam.v1.rs`, `…/paigasus.iam.v1.tonic.rs`, `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/iam/v1/__init__.py`, `ts/packages/paigasus-proto/src/generated/paigasus/iam/v1/iam_pb.ts`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/users.rs` (stub only, D6)

**Interfaces:**
- Produces (wire):
  ```proto
  message BatchGetUsersRequest {
    string scope_prn = 1;
    repeated string principal_prns = 2;
  }
  message BatchGetUsersResponse {
    repeated UserSummary users = 1;
  }
  // in service UserService, last line:
  rpc BatchGetUsers(BatchGetUsersRequest) returns (BatchGetUsersResponse);
  ```
- Produces (Rust): `paigasus_proto::paigasus::iam::v1::{BatchGetUsersRequest, BatchGetUsersResponse}`; the `UserService` server trait gets `async fn batch_get_users(&self, Request<BatchGetUsersRequest>) -> Result<Response<BatchGetUsersResponse>, Status>`; the client gets `batch_get_users`.
- Produces (TS): `UserService.batchGetUsers` from `@paigasus/proto/iam`. The fake IAM dispatches by method name, so `testing/fake-iam.ts` needs no change.

- [ ] **Step 1: Add the messages and the RPC.** Above the messages, extend the SMA-928 comment block (`iam.proto:702-707`) with: "BatchGetUsers returns the users for 1 to 200 principal PRNs. Authorization is the same as SearchUsers (empty scope_prn = Root). IAM leaves out every PRN that is not a user in scope, with no error. The order of users is not defined. In scope means a membership or a role grant on the scope node or on a node below it. This rule also applies to the scoped SearchUsers."
- [ ] **Step 2: Format, lint, breaking.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; (cd contracts && buf format -w) && moon run contracts:fmt contracts:lint contracts:breaking`
  Expected: three tasks pass. Adding a message and an RPC is not a breaking change.
- [ ] **Step 3: Regenerate.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run contracts:generate --force && git status --short`
  Expected: changes only in the four generated files above. `error_details_pb.ts` is not deleted (see Global Constraints if it is).
- [ ] **Step 4: Add the stub (D6).** In `impl UserService for UserGrpc`:
  ```rust
  async fn batch_get_users(&self, _request: Request<BatchGetUsersRequest>) -> Result<Response<BatchGetUsersResponse>, Status> {
      // Task 5 replaces this stub.
      Err(Status::unimplemented("BatchGetUsers"))
  }
  ```
- [ ] **Step 5: Build.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo check --locked -p paigasus-proto -p paigasus-iam --all-targets`
  Expected: PASS with no warning.
- [ ] **Step 6: Commit.**
  ```bash
  git add contracts/proto/paigasus/iam/v1/iam.proto \
    rs/crates/libs/paigasus-proto/src/generated/paigasus/iam/v1 \
    py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/iam/v1/__init__.py \
    ts/packages/paigasus-proto/src/generated/paigasus/iam/v1/iam_pb.ts \
    rs/crates/services/paigasus-iam/src/adapters/grpc/users.rs
  git commit -m "feat(contracts): add BatchGetUsers to UserService" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```
  Use `git status --short` before `git add`: if the generator changed another generated file, add it too and say so in the report.

---

### Task 2: The port method and the in-memory fake ("membership OR role grant")

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/ports.rs:205-217` (`UserSearchQuery` doc, `UserDirectory` trait)
- Modify: `rs/crates/libs/paigasus-iam-core/src/lib.rs:36` (re-export `UserBatchQuery`)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (one test in the test module)
- Modify: `rs/crates/services/paigasus-iam/src/application/fakes.rs:1805-1893` (`InMemoryUserDirectory`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs` (a temporary `get_many` that returns `Ok(Vec::new())` with `// Task 3 replaces this`, so the crate compiles)
- Test: `rs/crates/services/paigasus-iam/src/application/fakes.rs` test module (`mod tests` at `:1895`)

**Interfaces:**
- Produces (core):
  ```rust
  /// A batch read of users by PRN. `prns` holds 1..=200 distinct principal PRNs. `scope` is a
  /// node the caller already resolved to its STORED form, as in `UserSearchQuery`.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct UserBatchQuery {
      pub prns: Vec<PrincipalId>,
      pub scope: Option<TenancyNodeRef>,
  }

  #[async_trait]
  pub trait UserDirectory: Send + Sync {
      async fn search(&self, query: &UserSearchQuery) -> Result<Vec<UserSearchHit>, RepositoryError>;
      /// One `UserSummary` for each PRN in `query.prns` that is a USER (never a service account)
      /// in scope and whose stored `principal.prn` equals `PrincipalId::canonical()`. Every other
      /// PRN is left out with no error. The order is not defined.
      async fn get_many(&self, query: &UserBatchQuery) -> Result<Vec<UserSummary>, RepositoryError>;
  }
  ```
- Port doc (replace the scope sentence at `ports.rs:211`): "With a scope, a user matches when it holds a membership OR a node role grant on the scope node or on any node below it. A Root grant never matches a node scope."
- Produces (fake):
  ```rust
  impl InMemoryUserDirectory {
      /// True when `principal` has a membership, or a `GrantScope::Node` grant in
      /// `self.store.role_grants`, on a node that `covers(scope, node)`.
      fn in_scope(&self, scope: &TenancyNodeRef, principal: &PrincipalId) -> bool;
      pub fn seed_grant(&self, grant: RoleGrant); // inserts into self.store.role_grants
  }
  ```
  `search` replaces its membership-only filter (`fakes.rs:1852-1855`) with `in_scope`. `get_many` filters `self.users` by: not a service account, `u.principal_id.canonical()` is in the canonical set of `query.prns`, and `scope.is_none() || in_scope(...)`. It maps to `UserSummary` as `search` does.

- [ ] **Step 1: Failing tests (fake).** In the `fakes.rs` test module, build a tree with `seed_org`/`seed_team`/`seed_project` (O1 ⊃ T1 ⊃ P1, O2 ⊃ T2) on `dir.store`. Name the cases exactly as the Postgres twins in Task 3, so a reviewer can compare the two lists:
  ```rust
  #[tokio::test] async fn a_team_grant_puts_a_user_in_the_org_scope()
  // user 10: no membership, team_admin grant on T1.
  // search(scope O1) ids == [pid(10)]; search(scope T1) ids == [pid(10)]; search(scope O2) is empty;
  // get_many{prns:[pid(10)], scope:O1} == [user 10]; get_many(scope O2) is empty.

  #[tokio::test] async fn a_project_grant_puts_a_user_in_the_team_and_org_scope_only_above_it()
  // user 11: project_member grant on P1. In scope for O1, T1, P1. Not for T2, O2.

  #[tokio::test] async fn a_root_grant_puts_no_user_in_a_node_scope()
  // user 12: GrantScope::Root platform_admin. search(scope O1) is empty; search(None) has it (D4).

  #[tokio::test] async fn a_user_with_a_membership_and_a_grant_appears_once()
  // user 13: membership on O1 and org_admin on O1 and team_admin on T1. search(scope O1) ids == [pid(13)].

  #[tokio::test] async fn get_many_never_returns_a_service_account()
  // seed_service_account(pid(20)) also seeded as a user row; membership on O1.
  // get_many{prns:[pid(20), pid(10)], scope:O1}: ids == [pid(10)] only.

  #[tokio::test] async fn get_many_leaves_out_unknown_and_out_of_scope_prns()
  // prns: [member of O1, member of O2, pid(999) unknown]; scope O1 -> only the O1 member.
  // scope None -> the two known users, not pid(999).

  #[tokio::test] async fn get_many_leaves_out_a_prn_with_a_region_slot()
  // Prn::build("iam", "eu", None, "principal", uuid of user 10) -> same uuid, other canonical text. Result empty (D3).
  ```
  Grants use `RoleGrant { id, principal, role_key, scope: GrantScope::Node(..) | GrantScope::Root, linked_policy_id: format!("grant:{id}"), created_at }`. The `get_many` cases sort the result by PRN before they compare, because the order is not defined.
- [ ] **Step 2: Failing test (role pin).** In `roles.rs` tests:
  ```rust
  /// SMA-933 spec 6.2: BatchGetUsers and the scoped SearchUsers show grant-only principals to a
  /// holder of ListMemberships. That shows nothing new only while every such role also holds
  /// ListRoleGrants at the same node.
  #[test]
  fn every_role_that_lists_memberships_also_lists_role_grants() {
      for r in system_roles() {
          let src = template_source(&r.key);
          if src.contains(r#"Action::"ListMemberships""#) {
              assert!(src.contains(r#"Action::"ListRoleGrants""#), "{} holds ListMemberships but not ListRoleGrants", r.key);
          }
      }
  }
  ```
  Check the exact action spelling in `action_refs` output before you write the two literals (`roles.rs:462`). `platform_admin` has `action` (all actions) and contains neither literal, so the loop skips it. This test passes at once: it is a guard, not a red test. Prove it bites: remove `Action::ListRoleGrants` from `TEAM_ADMIN_ACTIONS` locally, run, see it fail, restore with an editor (not `git checkout`), run again.
- [ ] **Step 3: Run, expect failure.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked -p paigasus-iam --lib -E 'test(/in_the_org_scope|in_the_team_and_org|root_grant_puts|membership_and_a_grant|get_many/)'`
  Expected: does not compile (`get_many`, `seed_grant` missing).
- [ ] **Step 4: Implement** the port (`UserBatchQuery`, `get_many`, doc), the re-export, the fake (`in_scope`, `seed_grant`, `get_many`, `search` on `in_scope`), and the Postgres stub. Update the `InMemoryUserDirectory` doc: "Memberships, node grants and the node tree come from the shared `store`."
- [ ] **Step 5: Run, expect pass.** Same command, plus `cargo nextest run --locked -p paigasus-iam-core every_role_that_lists_memberships` and `cargo nextest run --locked -p paigasus-iam --lib user_directory` (the SMA-928 unit tests must stay green).
  Expected: PASS.
- [ ] **Step 6: Commit.**
  ```bash
  git add rs/crates/libs/paigasus-iam-core/src/ports.rs rs/crates/libs/paigasus-iam-core/src/lib.rs \
    rs/crates/libs/paigasus-iam-core/src/authz/roles.rs \
    rs/crates/services/paigasus-iam/src/application/fakes.rs \
    rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs
  git commit -m "feat(rs): add UserDirectory::get_many and count role grants in the directory scope" \
    -m "The in-memory directory finds a user through a membership or a node role grant. The Postgres adapter follows in the next commit." \
    -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

---

### Task 3: The Postgres adapter: one scope predicate, the batch query, the PG tests

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs` (`:1-18` module doc, `:49-67` SQL, `:69-112` impl)
- Modify: `rs/crates/services/paigasus-iam/tests/user_directory_pg.rs`

**Interfaces:**
- Consumes: `UserBatchQuery`, `UserDirectory::get_many` (Task 2).
- Produces:
  ```rust
  /// The scope filter for `u.principal_id`, with `$<param>` as the node uuid. It is
  /// `AND (EXISTS membership … OR EXISTS role_grant …)` over the same node set for both tables.
  fn scope_predicate(node: &TenancyNodeRef, param: usize) -> String;
  fn batch_sql(n_prns: usize, scope_predicate: &str) -> String; // `p.prn IN ($1..$n)`
  ```
- Pinned SQL (`$N` = the node uuid). Organization:
  ```sql
  AND (EXISTS (SELECT 1 FROM "membership" m WHERE m.principal_id = u.principal_id
         AND (m.org_id = $N OR m.team_id IN (SELECT id FROM "team" WHERE org_id = $N)
              OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $N)))
    OR EXISTS (SELECT 1 FROM "role_grant" g WHERE g.principal_id = u.principal_id
         AND (g.scope_org_id = $N OR g.scope_team_id IN (SELECT id FROM "team" WHERE org_id = $N)
              OR g.scope_project_id IN (SELECT id FROM "project" WHERE org_id = $N))))
  ```
  Team: `m.team_id = $N OR m.project_id IN (SELECT id FROM "project" WHERE team_id = $N)`, and the same with `g.scope_team_id` / `g.scope_project_id`. Project: `m.project_id = $N` / `g.scope_project_id = $N`. The three `ORG_SCOPE`/`TEAM_SCOPE`/`PROJECT_SCOPE` constants go away. `search` calls `scope_predicate(node, 5)`.
- Batch SQL:
  ```sql
  SELECT p.prn AS prn, u.email AS email, u.display_name AS display_name, p.status AS status
    FROM "user" u JOIN "principal" p ON p.id = u.principal_id
   WHERE p.prn IN ($1, …, $n)
     {scope_predicate}            -- param n+1
  ```
  Bind each `PrincipalId::canonical()` as a text value (D3, D5). An empty `prns` returns `Ok(Vec::new())` with no query (the service never sends one; this guards the SQL syntax). Row mapping is the same as `search` without `name_key`: share a small `fn summary_from_row(row) -> Result<UserSummary, RepositoryError>`.

- [ ] **Step 1: Failing PG tests.** Add a helper and the twins of Task 2:
  ```rust
  /// Seeds a node role grant with raw SQL. `role_grant.role_key` has a foreign key to `role`,
  /// so the test first calls `support::seed_org_admin_role_row(db)` and uses `org_admin` as the
  /// key at every node: the SQL checks only the scope columns, not the role's scope kinds.
  async fn grant(db: &DatabaseConnection, who: &PrincipalId, node: &TenancyNodeRef);
  async fn grant_root(db: &DatabaseConnection, who: &PrincipalId); // scope_kind 'root', scope_node_prn = root_prn().canonical()
  ```
  Columns: `id, principal_id, role_key, scope_kind, scope_node_prn, scope_org_id|scope_team_id|scope_project_id, linked_policy_id, created_at` (`entities/role_grant.rs`; `ck_role_grant_scope` needs exactly one scope id for a node kind). Tests:
  ```rust
  a_team_grant_puts_a_user_in_the_org_scope            // grant on t1 only: search(o1) == [u]; search(t1) == [u]; search(o2) == []; get_many(o1) == [u]; get_many(o2) == []
  a_project_grant_puts_a_user_in_the_team_and_org_scope_only_above_it // grant on p1: o1, t1, p1 yes; t1b, o2 no
  a_root_grant_puts_no_user_in_a_node_scope            // grant_root: search(o1) == []
  a_user_with_a_membership_and_a_grant_appears_once    // join o1 + grant o1 + grant t1: search(o1) == [u]
  get_many_never_returns_a_service_account             // reuse the principal::ActiveModel seed of a_service_account_member_is_never_returned (:245)
  get_many_leaves_out_unknown_and_out_of_scope_prns
  get_many_leaves_out_a_prn_with_a_region_slot         // D3
  get_many_returns_each_user_once                      // a user with 2 memberships and 2 grants in o1, prns = [u] -> exactly one row
  get_many_with_two_hundred_prns_binds_every_placeholder // 200 PRNs (3 real users + 197 unknown): exactly the 3 users
  every_status_is_returned_by_get_many                 // a 'suspended' user (see every_status_is_returned :337)
  ```
  Update the module doc (`:3-11`): Postgres coverage now includes `get_many` and the grant half of the scope, and these cases have the same names as the fake cases in `application/fakes.rs` (the fake is `#[cfg(test)]`, so an integration test cannot call it).
- [ ] **Step 2: Run, expect failure.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test user_directory_pg`
  Expected: the grant cases fail (membership-only predicate), and the `get_many` cases fail (the Task 2 stub returns empty). The SMA-928 cases pass.
- [ ] **Step 3: Implement** `scope_predicate`, `batch_sql`, `summary_from_row`, `get_many`, and move `search` to the builder. Update the module doc: "The scope predicate is `EXISTS` over `"membership"` OR `EXISTS` over `"role_grant"`, not a join. A user with three memberships and two grants in scope is still one row. A Root grant never matches a node scope."
  Add a unit test in the module's `mod tests`: `scope_predicate_uses_the_given_param_and_both_tables` — for each node kind, the text contains `"membership"`, `"role_grant"` and `$5`, and not `$4`.
- [ ] **Step 4: Run, expect pass.** The Step 2 command, plus `cargo nextest run --locked -p paigasus-iam --lib pg_user_directory`.
  Expected: PASS, all old and new cases.
- [ ] **Step 5: Commit.**
  ```bash
  git add rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs rs/crates/services/paigasus-iam/tests/user_directory_pg.rs
  git commit -m "feat(rs): count role grants in the Postgres user directory scope and add get_many" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

---

### Task 4: `UserDirectoryService::batch_get`

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/application/user_directory.rs` (module doc `:1-32`, `search` `:128-142`, new method, tests)

**Interfaces:**
- Consumes: `UserDirectory::get_many`, `UserBatchQuery` (Task 2); `TenancyNodes::resolve_and_authorize` (`application/tenancy_nodes.rs:69`); `Authorize::check`; `Action::SearchUsers`, `Action::ListMemberships`.
- Produces:
  ```rust
  /// The most PRNs one `batch_get` accepts, counted on the raw list (D1).
  pub const MAX_BATCH_PRNS: usize = 200;

  /// Trims `scope_prn`, parses it as a tenancy node (syntax only), and authorizes:
  /// empty -> `SearchUsers` at Root; set -> `ListMemberships` on the STORED node.
  /// `operation` is the RPC name for the mismatch warning line.
  async fn authorize_scope(&self, actor: &Prn, scope_prn: &str, operation: &'static str) -> Result<Option<TenancyNodeRef>, TenancyError>;

  /// Returns the users among `principal_prns` that are users in scope. Order not defined.
  pub async fn batch_get(&self, actor: &Prn, scope_prn: &str, principal_prns: &[String]) -> Result<Vec<UserSummary>, TenancyError>;
  ```
- Steps of `batch_get`, in this order: (1) `authorize_scope(actor, scope_prn, "BatchGetUsers")`; (2) `principal_prns.is_empty() || principal_prns.len() > MAX_BATCH_PRNS` → `InvalidPagination`; (3) parse each trimmed entry with a local `parse_principal_prn` (D2; copy the five-line function, as `roles.rs:60-66` explains that this codebase duplicates it) → first failure is `InvalidPrn`; (4) dedup by `canonical()`, keep the first occurrence; (5) `directory.get_many(&UserBatchQuery { prns, scope })`. No audit record. `search` now calls `authorize_scope(actor, scope_prn, "SearchUsers")` with no behaviour change. Note: step (1) parses the scope before it authorizes, exactly as `search` does today, so a malformed SCOPE is `InvalidPrn` before the check (spec 6.2 keeps the `SearchUsers` order); the PRN LIST is read only after the check.
- Module doc: add a `batch_get` paragraph with the five steps, D1 with its reason, and "a caller cannot tell 'not a user' from 'not in your scope'".

- [ ] **Step 1: Failing tests.** Add a fixture helper `fn grant(&self, n: u128, role: &str, scope: GrantScope)` (calls `self.dir.seed_grant`). Tests:
  ```rust
  #[tokio::test] async fn an_unscoped_batch_get_needs_search_users_at_root()
  // denied: Err(Forbidden); checks() == [(SearchUsers, root)]; after allow_root(): Ok, 1 user.

  #[tokio::test] async fn a_scoped_batch_get_needs_list_memberships_on_the_stored_node()
  // allow ListMemberships on o1: Ok; checks() == [(ListMemberships, o1.canonical())].
  // holding ListMemberships on o1 does not open the unscoped call: Err(Forbidden).

  #[tokio::test] async fn a_denied_caller_with_bad_input_gets_forbidden()
  // no grants. For each input in [vec![], vec![p; 201], vec!["garbage"], vec![""]]:
  //   unscoped -> Err(Forbidden); scoped to o1 -> Err(Forbidden). Never InvalidPagination/InvalidPrn.

  #[tokio::test] async fn zero_or_more_than_two_hundred_prns_is_invalid_pagination()
  // allowed: [] -> InvalidPagination; 201 distinct -> InvalidPagination; 200 distinct -> Ok.

  #[tokio::test] async fn the_limit_counts_the_raw_list_and_duplicates_are_removed()
  // allowed: 150 distinct PRNs, each twice (300 entries) -> InvalidPagination (D1).
  // 200 entries = 100 distinct PRNs twice, 2 of them real users -> Ok, exactly 2 summaries, no repeat.

  #[tokio::test] async fn a_prn_that_is_not_an_iam_principal_is_invalid_prn()
  // allowed: ["not-a-prn"] -> InvalidPrn(_); [o1 org PRN] -> InvalidPrn(_); [valid, "  "] -> InvalidPrn(_).
  // ["  <valid prn>  "] -> Ok (entries are trimmed).

  #[tokio::test] async fn a_claimed_scope_of_another_orgs_team_is_forbidden_or_a_mismatch()
  // claimed = TeamId::from_parts(o1.uuid(), t2.uuid()) (O1 slot, T2 uuid).
  // allow ListMemberships on o1 only -> Err(Forbidden); checks() == [(ListMemberships, stored t2 prn)].
  // allow ListMemberships on stored t2 too -> Err(PrnMismatch). Never returns O1's users.

  #[tokio::test] async fn an_unknown_scope_node_is_not_found_for_batch_get()

  #[tokio::test] async fn batch_get_returns_grant_only_users_and_leaves_out_the_rest()
  // o1: user 10 member, user 11 team_admin grant on t1 only, user 12 member of o2, pid(999) unknown,
  // pid(20) service account member of o1. prns = all five, scope o1 -> {10, 11} (sorted compare).

  #[tokio::test] async fn a_scoped_search_finds_a_grant_only_user()
  // the SearchUsers side of spec 6.2: user 11 with only a team_admin grant on t1; search(scope o1) ids == [pid(11)].

  #[tokio::test] async fn batch_get_writes_no_audit_record()
  // after a successful call, f.audit records are empty.
  ```
- [ ] **Step 2: Run, expect failure.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked -p paigasus-iam --lib user_directory`
  Expected: does not compile (`batch_get` missing). `a_scoped_search_finds_a_grant_only_user` already passes after Task 2; keep it as the service-level pin.
- [ ] **Step 3: Implement** `MAX_BATCH_PRNS`, `authorize_scope`, the local `parse_principal_prn`, `batch_get`, and the module doc.
- [ ] **Step 4: Run, expect pass.** Same command. Expected: PASS, the SMA-928 tests included.
- [ ] **Step 5: Commit.**
  ```bash
  git add rs/crates/services/paigasus-iam/src/application/user_directory.rs
  git commit -m "feat(rs): add UserDirectoryService::batch_get, authorized before any input check" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

---

### Task 5: The gRPC handler and the gRPC tests

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/users.rs` (module doc `:34-36`, the Task 1 stub)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/mod.rs:282-285` (`AppState::user_directory` doc: three RPCs, three routes)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_users.rs` (SMA-928 section from `:748`)

**Interfaces:**
- Consumes: `UserDirectoryService::batch_get` (Task 4); `convert::to_proto_user_summary` (`grpc/convert.rs:551`); `convert::status_to_grpc`.
- Produces:
  ```rust
  /// `BatchGetUsers` (SMA-933): authorized in `UserDirectoryService`, like `SearchUsers`.
  async fn batch_get_users(&self, request: Request<BatchGetUsersRequest>) -> Result<Response<BatchGetUsersResponse>, Status>
  // actor from actor_context; state.user_directory.batch_get(&actor, &req.scope_prn, &req.principal_prns);
  // record_grpc("User", "BatchGetUsers", started, &result);
  ```
  Module doc: "The three directory RPCs (SMA-928, SMA-933) — `SearchUsers`, `LookupUserForMembership` and `BatchGetUsers` — …".

- [ ] **Step 1: Fix the two SMA-928 scoped-search tests first.** The spec change makes the grant-only actor visible in its own org scope. In `search_users_with_an_org_scope_works_for_the_org_admin` (`grpc_users.rs:792`) the assertion `prns == vec![in_a]` becomes: the sorted set equals `{actor_prn, in_a}` and does not contain `in_b`. Add one comment line: "The actor holds only an org_admin grant on org A, so it is in scope too (SMA-933)." Do the same in `tests/http_users.rs:609` (`search_with_an_org_scope_works_for_the_org_admin_over_http`, `found == vec![prns[0]]`) now, so Task 6 starts green.
- [ ] **Step 2: Failing tests.** Add a `batch_request(scope_prn: &str, prns: &[&str]) -> BatchGetUsersRequest` helper and:
  ```rust
  /// Unscoped: Root only. platform_admin gets both users; a provisioned principal with no grant
  /// gets PermissionDenied; no bearer is Unauthenticated.
  #[tokio::test] async fn batch_get_users_is_root_only_without_a_scope()

  /// R2 for BatchGetUsers: the org admin of org A (a grant, no membership). Scoped to A, the answer
  /// holds in_a, the admin itself and a user with only a team_admin grant on a team of A
  /// (support::seed_team_ref + support::seed_org_role(state, prn, team_prn, "team_admin")). It never
  /// holds in_b (member of B), an unknown PRN, or a service account that is a member of A.
  /// Unscoped and scoped to B: PermissionDenied.
  #[tokio::test] async fn batch_get_users_with_an_org_scope_returns_members_and_grant_holders()

  /// Authorization comes first: the org admin of A, scoped to B, with 0 PRNs and with 201 PRNs ->
  /// PermissionDenied both times. The platform admin with 0 and 201 PRNs -> InvalidArgument,
  /// reason "invalid-pagination"; with ["nope"] -> InvalidArgument, reason "invalid-prn".
  #[tokio::test] async fn batch_get_users_authorizes_before_it_checks_the_input()

  /// The response holds only the four summary fields (compare with the_lookup_response_has_only_the_four_summary_fields :897).
  #[tokio::test] async fn batch_get_users_returns_user_summaries()
  ```
  To make the service account, call `ServiceAccountService` over gRPC as the platform admin, or insert a `principal` row of kind `service_account` with raw SQL as `user_directory_pg.rs:255-266` does; then `support::seed_member`.
- [ ] **Step 3: Run, expect failure.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test grpc_users`
  Expected: the four new tests fail with `Unimplemented`. The two updated SMA-928 tests pass (Tasks 2-3 already changed the scope).
- [ ] **Step 4: Implement** the handler, the module doc and the `AppState` doc. Remove the stub.
- [ ] **Step 5: Run, expect pass.** Same command. Expected: PASS.
- [ ] **Step 6: Commit.**
  ```bash
  git add rs/crates/services/paigasus-iam/src/adapters/grpc/users.rs rs/crates/services/paigasus-iam/src/adapters/http/mod.rs \
    rs/crates/services/paigasus-iam/tests/grpc_users.rs rs/crates/services/paigasus-iam/tests/http_users.rs
  git commit -m "feat(rs): serve BatchGetUsers over gRPC" \
    -m "The scoped SearchUsers tests now expect the grant-only org admin in its own org scope." \
    -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

---

### Task 6: `POST /v1/users/batch-get` and the HTTP tests

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/users.rs:50-58` (router), new handler
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/dto.rs` (after `UserSearchPageDto`, `:274-277`)
- Test: `rs/crates/services/paigasus-iam/tests/http_users.rs`, `tests/http_authn.rs:466-467`, `tests/authz_enforce_toggle.rs:93-97`

**Interfaces:**
- Produces:
  ```rust
  /// Body of `POST /v1/users/batch-get` (SMA-933). An absent field is the same as an empty one.
  #[derive(Debug, Clone, Deserialize)]
  pub struct BatchGetUsersBody {
      pub scope_prn: Option<String>,
      pub principal_prns: Option<Vec<String>>,
  }
  /// `{ "users": [UserSummaryDto] }`. The order is not defined.
  #[derive(Debug, Clone, Serialize)]
  pub struct UserBatchDto {
      pub users: Vec<UserSummaryDto>,
  }
  // router: .route("/v1/users/batch-get", post(batch_get_users))  — next to /v1/users/search
  async fn batch_get_users(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, EnvelopeJson(b): EnvelopeJson<BatchGetUsersBody>) -> Result<Json<UserBatchDto>, ApiError>
  // s.user_directory.batch_get(&actor_prn(&ctx), scope or "", &principal_prns or empty vec)
  ```
  The route is literal, so it does not clash with `/v1/users/{id}/…` (those have a second segment after the id; `protected_router_merge_has_no_path_conflicts_in_any_capability_combination` at `http/mod.rs:1207` must stay green). No capability gate: `users::router()` is merged unconditionally (`http/mod.rs:1076-1085`).

- [ ] **Step 1: Failing tests.**
  - `tests/http_users.rs`:
    ```rust
    batch_get_is_root_only_without_a_scope_over_http          // 403 for a plain principal; 200 with both users for platform_admin
    batch_get_with_an_org_scope_returns_members_and_grant_holders_over_http
    // org admin of A: 200, users == {in_a, actor}; never in_b. scope B -> 403.
    batch_get_denied_caller_with_bad_input_gets_403_over_http
    // org admin of A, scope B: {"principal_prns": []} -> 403; 201 entries -> 403; body {} -> 403.
    batch_get_bad_input_gets_400_with_the_reason_over_http
    // platform_admin: {} -> 400, error.code "invalid-pagination"; 201 entries -> 400 "invalid-pagination";
    // ["nope"] -> 400 "invalid-prn".
    ```
  - `tests/http_authn.rs`: add `("POST", "/v1/users/batch-get".to_string()),` under a `// users.rs (SMA-933)` comment, after the SMA-928 lines (`:466-467`).
  - `tests/authz_enforce_toggle.rs`: add `("/v1/users/batch-get".to_string(), json!({"principal_prns": [<a valid principal PRN>]})),` to the loop (`:93-104`). With `enforce_tenancy = false` an ungranted caller still gets 403.
- [ ] **Step 2: Run, expect failure.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test http_users --test http_authn --test authz_enforce_toggle`
  Expected: the new `http_users` tests fail with 404 (no route). The `http_authn` route table fails for the new row (404, not 401). The `authz_enforce_toggle` loop fails (404, not 403).
- [ ] **Step 3: Implement** the DTOs, the route and the handler.
- [ ] **Step 4: Run, expect pass.** Same command, plus `cargo nextest run --locked -p paigasus-iam --lib adapters::http`. Expected: PASS.
- [ ] **Step 5: Commit.**
  ```bash
  git add rs/crates/services/paigasus-iam/src/adapters/http/users.rs rs/crates/services/paigasus-iam/src/adapters/http/dto.rs \
    rs/crates/services/paigasus-iam/tests/http_users.rs rs/crates/services/paigasus-iam/tests/http_authn.rs \
    rs/crates/services/paigasus-iam/tests/authz_enforce_toggle.rs
  git commit -m "feat(rs): add POST /v1/users/batch-get" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

---

### Task 7: CHANGELOG and the full local gate run

**Files:**
- Modify: `rs/crates/services/paigasus-iam/CHANGELOG.md` (the `## [Unreleased]` heading already exists at `:11` and is empty; fill it, do not add a second one)

- [ ] **Step 1: CHANGELOG.** Under `## [Unreleased]`:
  ```markdown
  ### Added

  - A gRPC call `UserService.BatchGetUsers` and its HTTP twin `POST /v1/users/batch-get`
    (SMA-933). It returns the users for 1 to 200 principal PRNs. It is authorized like
    `SearchUsers`: an empty scope needs `SearchUsers` at Root, and a scope needs
    `ListMemberships` on the node. IAM leaves out every PRN that is not a user in the scope,
    with no error. The call adds no action and writes no audit row.

  ### Changed

  - The scoped `SearchUsers` now also finds a user who has a role grant, and no membership, on
    the scope node or on a node below it (SMA-933). An example is the creator of an
    organization, who gets `org_admin` and no membership. A grant at Root does not count.
  ```
- [ ] **Step 2: Crate checks.**
  Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo fmt --check && cargo clippy --locked -p paigasus-iam -p paigasus-iam-core --all-targets -- -D warnings && cargo nextest run --locked -p paigasus-iam -p paigasus-iam-core --no-tests=pass`
  Expected: PASS. `tests/docker_preflight.rs` passes (Docker is up), so no suite skipped.
- [ ] **Step 3: Commit.**
  ```bash
  git add rs/crates/services/paigasus-iam/CHANGELOG.md
  git commit -m "docs(rs): record BatchGetUsers and the grant-aware user scope in the IAM changelog" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```
- [ ] **Step 4: The full gate graph.** Read the root `CLAUDE.md` section "This development Mac only" first. Then run the command between the `ci-targets` markers of the root `CLAUDE.md` ("Before you push: the full gate graph"), with `--base origin/main --include-relations`, after `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` and `git fetch origin main`. Then:
  - Run the bash-4+ gates directly under `/opt/homebrew/bin/bash` and read that result, not the `moon ci` verdict: `repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions` (both halves, see the root `CLAUDE.md`), `repo:version-lockstep`.
  - `repo:affected-smoke` needs system `/bin/bash` 3.2.
  - `repo:actionlint` gives a local verdict only when its pipe preflight reports a capacity of at least 8192 bytes. On a 512-byte pipe it exits rc 2 with a `small` message: that is a host state, not a finding (memory `small-pipe-linux-container-workaround`).
  - On a failure, follow the `moon-diagnosis` procedure of the root `CLAUDE.md` (Step 0: copy `.moon/cache/ciReport.json` and the task state directory before any re-run).
  - Expected: every gate passes. The codegen drift check passes because Task 1 committed the generated files. `Action::ALL.len()` is still 66.
- [ ] **Step 5: Report.** List the gates that passed, the gates run under another bash and their result, and any gate with no local verdict and why. Do not push. The coordinator opens the PR (title without "SMA-931").

---

## Self-check against the spec

| Spec item | Task |
|---|---|
| 6.1 contract | 1 |
| 6.2 authorization first; empty scope = `SearchUsers` at Root; set scope = `resolve_and_authorize` with `ListMemberships` | 4 (unit), 5 (gRPC), 6 (HTTP) |
| 6.2 limits 1..200, `InvalidPagination`, `InvalidPrn`, dedup | 4 (D1, D2) |
| 6.2 result: users in scope only; service accounts, unknown and out-of-scope PRNs left out | 2, 3, 4, 5 |
| 6.2 every status | 3 `every_status_is_returned_by_get_many` |
| 6.2 "membership OR role grant", the same node set, scoped `SearchUsers` changes too, both adapters | 2 (fake), 3 (Postgres), 4, 5 |
| 6.2 the `ListRoleGrants` argument | 2 (`every_role_that_lists_memberships_also_lists_role_grants`) |
| 6.2 no audit | 4 `batch_get_writes_no_audit_record` |
| 6.3 HTTP route, no capability | 6 |
| 6.4 surfaces, no new Action | 1-7 |
| 6.5 release 0.6.0 | not in this plan |
