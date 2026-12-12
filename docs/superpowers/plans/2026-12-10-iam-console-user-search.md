# IAM console user search and user picker Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give Root a searchable user directory and give an org admin a user picker in "Add member", through two new `UserService` RPCs.

**Architecture:** IAM gets two RPCs, `SearchUsers` and `LookupUserForMembership`, with HTTP twins. One new application service, `UserDirectoryService`, authorizes, reads through a new `UserDirectory` port (Postgres `ILIKE` query, no extension) and writes one audit record per lookup in its own unit of work. The IAM console gets a Root-only Users page, a server-searched picker in the "Add member" form (Server Actions in the BFF), and one shared `Pager` in `@paigasus/ui`.

**Tech Stack:** protobuf and buf (ADR-0004), Rust 1.95 edition 2024 (tonic, axum, SeaORM raw `Statement`, Cedar), Next.js 16 App Router, React 19, cmdk, vitest 5, Playwright 1.63, Moon 2.6.6.

**Spec:** `docs/superpowers/specs/2026-12-10-iam-console-user-search-design.md` (approved 2026-12-10).

## Global Constraints

- Branch: `feature/sma-928-iam-user-search` off `main`. The coordinator gives the issue number.
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` in YAML and shell).
- Conventional commits with a workspace scope: `feat(contracts)`, `feat(rs)`, `feat(ts)`, `test(ts)`, `test(ci)`. End each message with the `Co-Authored-By` line from the session attribution.
- Put `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` at the start of every shell command.
- No migration, no new index, no Postgres extension (spec §3, §5.4).
- Proto: add messages and RPCs only. `buf breaking` must pass. Run `buf format -w` after each `.proto` edit.
- Generated bindings (Rust, Python, TS) are committed. Regenerate only with `moon run contracts:generate --force`, never with a bare `buf generate`.
- `SearchUsers`: `limit` 0 means 50, the server maximum is 200 (clamp, not an error). `next_cursor` is set only when the page is full.
- Match rule: `lower(email) LIKE '%q%' OR lower(display_name) LIKE '%q%'`, `q` trimmed and lowercased, `%`, `_` and `\` escaped. Empty `q` lists all users in scope. Users only, every principal status.
- Order: `lower(display_name)`, then `prn`. Both compared with `COLLATE "C"`, so Postgres and the fake give the same order.
- `UserSummary` has `prn`, `email`, `display_name`, `status`. It never carries external identities.
- Lookup audit record: `action` `LookupUserForMembership`, `resource_prn` the stored node PRN, `outcome` `Committed`, `detail` `{ "email": <parsed email>, "found": true|false, "user_prn": <PRN, only when found> }`. A failed audit write fails the RPC with `unavailable` and returns no user.
- Both new service methods authorize inside the service, with no `enforce_tenancy` gate (the same rule as `UserIdentityService`, SMA-712).
- Console copy for a lookup miss: `No user has this email.` Picker entry for an email: `Find <email>`.
- The browser never calls IAM. The picker calls Server Actions.
- `paigasus-iam` Docker-backed suites: a filtered run needs `PAIGASUS_REQUIRE_DOCKER=1`, else a skip looks like a pass.
- Moon project ids: `contracts`, `paigasus-iam-core-rs`, `paigasus-iam-rs`, `paigasus-ui-ts`, `paigasus-console-core-ts`, `iam-console-ts`, `gateway-console-ts`, `ts` (whole-tree `lint` and `fmt`).
- A fresh worktree needs `proto install`, `pnpm -C ts install`, `uv sync` in `py/` and `cargo fetch` in `rs/` before the first commit (root CLAUDE.md). Do not use `--no-verify`.

## Review Focus

1. A user with memberships on an org, a team and a project of that org appears ONCE in an org-scoped search, and the next page does not repeat that user. Test: Task 3 `a_user_with_three_memberships_appears_once`.
2. A query of only spaces acts as an empty query, and `"  anna  "` finds `Anna Berg`. Test: Task 4 `a_blank_query_lists_every_user_in_scope_and_the_query_is_trimmed`.
3. Letter case outside ASCII: `ÄNNA` finds `änna@x.io`, because Postgres lowers both sides. Test: Task 3 `the_match_ignores_case_outside_ascii`.
4. A cursor is not a scope. A cursor from a Root search, used in a scoped search, still returns only in-scope users. A garbage cursor gives `invalid-cursor`, not `internal`. Test: Task 4 `a_cursor_does_not_widen_the_scope` and `a_malformed_cursor_is_invalid_cursor`.
5. Out-of-order search answers in the picker: the answer for `an` arrives after the answer for `ann`. The picker must show the `ann` results. Test: Task 9 `a_late_answer_for_an_old_query_is_ignored`.

---

## File Structure

| File | Responsibility |
|---|---|
| `contracts/proto/paigasus/iam/v1/iam.proto` | `UserSummary`, `SearchUsers*`, `LookupUserForMembership*`, two RPCs |
| `rs/crates/libs/paigasus-iam-core/src/authz/{action,schema,roles}.rs` | `Action::SearchUsers`, schema entry, the grant-inheritance pins |
| `rs/crates/libs/paigasus-iam-core/src/ports.rs` | `UserDirectory` port and its value types |
| `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs` (new) | The `ILIKE` keyset query |
| `rs/crates/services/paigasus-iam/src/application/user_directory.rs` (new) | `UserDirectoryService`: search, lookup, cursor codec |
| `rs/crates/services/paigasus-iam/src/application/fakes.rs` | `InMemoryUserDirectory` |
| `rs/crates/services/paigasus-iam/src/application/error.rs` | `TenancyError::AuditStoreUnavailable` |
| `rs/crates/services/paigasus-iam/src/adapters/{grpc/users.rs,grpc/convert.rs,http/users.rs,http/dto.rs,http/mod.rs}` | Transports and wiring |
| `ts/packages/paigasus-ui/src/components/pager.tsx` (new) | The shared href-based `Pager` |
| `ts/packages/paigasus-console-core/src/{iam-clients,authorize}.ts`, `testing/fake-iam.ts` | `users` client, `SearchUsers` in `IAM_ACTIONS`, fake IAM |
| `ts/apps/iam-console/app/(console)/users/{page,load}.ts(x)` (new) | The Users page |
| `ts/apps/iam-console/app/_components/user-picker.tsx` (new) | The picker |
| `ts/apps/iam-console/app/(console)/orgs/{actions,members,members-section}.ts(x)` | Picker Server Actions and wiring |
| `ts/apps/iam-console/tests/cluster/phase-a/user-search.spec.ts` (new), `ci/kind/realm/paigasus-realm.json`, `ci/kind/values/a.yaml` | The kind e2e |

---

### Task 1: Proto messages and RPCs

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto:653-708` (after `ChangeUserEmailResponse`, and the `UserService` block)
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/`, `py/packages/paigasus-proto/src/paigasus_proto/generated/`, `ts/packages/paigasus-proto/src/generated/`

**Interfaces:**
- Produces (wire): `UserSummary { prn = 1; email = 2; display_name = 3; status = 4 }`; `SearchUsersRequest { query = 1; scope_prn = 2; cursor = 3; uint32 limit = 4 }`; `SearchUsersResponse { repeated UserSummary users = 1; next_cursor = 2 }`; `LookupUserForMembershipRequest { node_prn = 1; email = 2 }`; `LookupUserForMembershipResponse { UserSummary user = 1 }`; `rpc SearchUsers`, `rpc LookupUserForMembership` at the end of `service UserService`.
- Produces (Rust): `paigasus_proto::paigasus::iam::v1::{UserSummary, SearchUsersRequest, ...}`; the `UserService` server trait gains `search_users` and `lookup_user_for_membership`.
- Produces (TS): `UserService` from `@paigasus/proto/iam` gains `searchUsers` and `lookupUserForMembership`.

- [ ] **Step 1: Add the five messages and two RPCs**

Put a comment block above them in the style of the SMA-712 block: `SearchUsers` needs `SearchUsers` at Root when `scope_prn` is empty, else `ListMemberships` on the scope node; `LookupUserForMembership` needs `AttachMembership` on `node_prn` and writes one audit record. An empty `scope_prn` means unset (the file's sentinel rule). `limit` 0 means 50, clamped to 200. `next_cursor` is set only when the page came back full.

- [ ] **Step 2: Format and check**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; (cd contracts && buf format -w) && moon run contracts:fmt contracts:lint contracts:breaking`
Expected: three tasks pass. `breaking` reports nothing.

- [ ] **Step 3: Regenerate**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run contracts:generate --force && git status --short`
Expected: changes only under the three `generated` trees. `ts/packages/paigasus-proto/src/generated/google/rpc/error_details_pb.ts` is NOT deleted (if it is, run the task again; see `contracts/CLAUDE.md`).

- [ ] **Step 4: Prove the Rust crate still builds**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo check --locked -p paigasus-proto`
Expected: PASS. (`paigasus-iam` does not compile yet: `UserGrpc` lacks the two new trait methods. Task 6 adds them. Do not run `paigasus-iam` checks in this task.)

- [ ] **Step 5: Commit**

```bash
git add contracts/proto/paigasus/iam/v1/iam.proto rs/crates/libs/paigasus-proto/src/generated py/packages/paigasus-proto/src/paigasus_proto/generated ts/packages/paigasus-proto/src/generated
git commit -m "feat(contracts): add SearchUsers and LookupUserForMembership to UserService"
```

Note for the executor: this commit leaves `paigasus-iam` without the two trait methods. Run Tasks 1 to 6 on the branch before you push. Do not push between them.

---

### Task 2: The `SearchUsers` action and the grant-inheritance pin

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (enum, `ALL`, `as_wire`, `parse`, `is_write`, `all_covers_every_variant`, the count `60` → `61`)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/schema.rs:19-32` (the `action` list) and its tests
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (the `starter_policy_table` cases)

**Interfaces:**
- Produces: `Action::SearchUsers`, wire `"SearchUsers"`, a read (`is_write() == false`, `audits_allow() == false`).
- Decision: `LookupUserForMembership` is NOT an `Action` variant. Its check is `AttachMembership`. Its name is only the audit `action` string, a constant in Task 5.
- `platform_admin`'s template has no action list, so it holds `SearchUsers` with no role change. `SearchUsers` is a read, so `forbid-archived-writes` does not change, and `STARTER_POLICY_REVISION` stays `11`. If `starter_policy_content_is_pinned_to_the_declared_revision` goes red, stop and report: that means the content changed, which this plan does not expect.

- [ ] **Step 1: Write the failing tests**

In `action.rs` tests:
```rust
#[test]
fn search_users_is_a_read_and_round_trips() {
    assert!(!Action::SearchUsers.is_write());
    assert!(!Action::SearchUsers.is_restore());
    assert_eq!(Action::parse("SearchUsers"), Some(Action::SearchUsers));
    assert_eq!(Action::SearchUsers.as_wire(), "SearchUsers");
}
```
In `schema.rs` tests: `the_search_users_action_validates_against_the_embedded_schema` (the same shape as `the_create_user_action_validates_against_the_embedded_schema`).

In `roles.rs` `starter_policy_table`, add these `Case` rows (next free grant ids):
- `platform_admin at Root allows SearchUsers at Root` → `Effect::Allow`.
- `org_admin at an org denies SearchUsers at Root` → `Effect::Deny`.
- `org_admin at an org allows ListMemberships at a team of that org (scoped SearchUsers covers child nodes on this ground)` → `Effect::Allow`.
- `org_admin at an org allows ListMemberships at a project of that org (same ground)` → `Effect::Allow`.
- `team_admin at a team allows ListMemberships at a project of that team (same ground)` → `Effect::Allow`.

Add a doc comment above the three `ListMemberships` rows: the scoped `SearchUsers` returns members of child nodes ONLY because these rows allow. If a change makes one of them `Deny`, change the scope filter in `pg_user_directory.rs` and `InMemoryUserDirectory` in the same commit (spec §5.1).

- [ ] **Step 2: Run the tests to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked -p paigasus-iam-core authz::`
Expected: compile error, `no variant named SearchUsers`.

- [ ] **Step 3: Add the variant**

Add `SearchUsers` after `ChangeUserEmail` in the enum, in `ALL`, in `as_wire`/`parse`, in the read arm of `is_write`, and in the `all_covers_every_variant` match. Change the count to `61` and add `+ 1 SearchUsers` to the message. Add `SearchUsers` to `SCHEMA_SRC` after `ChangeUserEmail`. Doc comment on the variant: "Search every user (directory search, spec §5.1). Authorized at Root only, by `UserDirectoryService`. A scoped search checks `ListMemberships` instead."

- [ ] **Step 4: Run the tests to see them pass**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run paigasus-iam-core-rs:test paigasus-iam-core-rs:lint`
Expected: PASS, with `starter_policy_content_is_pinned_to_the_declared_revision` still green.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/libs/paigasus-iam-core/src/authz/
git commit -m "feat(rs): add the SearchUsers action and pin ListMemberships on child nodes"
```

---

### Task 3: The `UserDirectory` port, its fake and the Postgres query

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/ports.rs` (after `IdentityLinkStore`), and the crate's re-exports in `lib.rs`
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_user_directory.rs`; register it in `adapters/persistence/mod.rs` and re-export `PgUserDirectory`
- Modify: `rs/crates/services/paigasus-iam/src/application/fakes.rs` (new `InMemoryUserDirectory`)
- Test: `rs/crates/services/paigasus-iam/tests/user_directory_pg.rs` (new)

**Interfaces:**
- Produces (iam-core):
```rust
pub struct UserSortKey { pub name_key: String, pub prn: String }           // Debug, Clone, PartialEq, Eq
pub struct UserSummary { pub principal_id: PrincipalId, pub email: String, pub display_name: String, pub status: PrincipalStatus }
pub struct UserSearchHit { pub user: UserSummary, pub key: UserSortKey }
/// `scope` is a node the caller already resolved to its STORED form. `text` is trimmed, not escaped.
pub struct UserSearchQuery { pub text: String, pub scope: Option<TenancyNodeRef>, pub after: Option<UserSortKey>, pub limit: u64 }
#[async_trait]
pub trait UserDirectory: Send + Sync {
    async fn search(&self, query: &UserSearchQuery) -> Result<Vec<UserSearchHit>, RepositoryError>;
}
```
- `email` is a `String`, not `Email`: a hand-edited row with an email that does not parse must not break the list (the SMA-712 F6 rule).
- Produces (paigasus-iam): `PgUserDirectory::new(db: DatabaseConnection)`; `pub(crate) fn like_pattern(text: &str) -> String` (escapes `\` first, then `%` and `_`, then wraps in `%…%`); `InMemoryUserDirectory { pub store: TenancyStore, .. }` with `seed_user(&self, user: User, status: PrincipalStatus)` and `seed_service_account(&self, id: PrincipalId)`.

- [ ] **Step 1: Write the failing unit tests**

In `pg_user_directory.rs` (`#[cfg(test)]`):
```rust
#[test]
fn like_pattern_escapes_the_three_wildcards() {
    assert_eq!(like_pattern("a%b_c\\d"), r"%a\%b\_c\\d%");
    assert_eq!(like_pattern(""), "%%");
}
```
In `fakes.rs` tests, `the_fake_orders_by_name_key_then_prn_in_byte_order` and `the_fake_scope_covers_child_nodes` (seed org O, team T under O, project P under T; members at each; scope O returns all three, scope T returns T and P members, scope P returns P members).

- [ ] **Step 2: Write the failing Docker test**

`tests/user_directory_pg.rs`, using `support::start_migrated_postgres()` (return early on `None`, like `user_identities_pg.rs`). Seed principals, users, an org O1 with team T1 and project P1, a second org O2, and memberships with raw `INSERT` statements. Tests:
- `an_org_scope_returns_members_of_the_org_its_teams_and_its_projects`: members at O1, T1, P1 come back; the O2 member does not.
- `a_team_scope_returns_the_team_and_its_projects_only`.
- `a_user_with_three_memberships_appears_once` (Review Focus 1).
- `a_service_account_member_is_never_returned`.
- `percent_underscore_and_backslash_match_literally`: users `100% sure`, `a_b`, `back\slash`, `plain`. Text `%` returns only `100% sure`; `_` returns only `a_b`; `\` returns only `back\slash`.
- `the_match_ignores_case_outside_ascii` (Review Focus 3): user `änna@x.io`, text `ÄNNA` matches.
- `the_keyset_cursor_pages_without_gaps_or_repeats`: five users, two with the same display name; `limit 2` three times, feeding the last hit's `key` as `after`; the concatenation equals the one-page result of `limit 10`, in order `(lower(display_name), prn)`.
- `every_status_is_returned`: an `Active` and a `Disabled` user (`PrincipalStatus` has these two) both come back with their status.

- [ ] **Step 3: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test user_directory_pg`
Expected: compile error, `PgUserDirectory` not found.

- [ ] **Step 4: Implement the port, the fake and the adapter**

Adapter: one `Statement::from_sql_and_values` per scope kind, as `pg_memberships.rs` does with `LIST_BY_*_SQL`. Shape:
```sql
SELECT p.prn, u.email, u.display_name, p.status, lower(u.display_name) AS name_key
FROM "user" u JOIN "principal" p ON p.id = u.principal_id
WHERE (lower(u.email) LIKE lower($1) ESCAPE '\' OR lower(u.display_name) LIKE lower($1) ESCAPE '\')
  AND ($2::text IS NULL OR (lower(u.display_name) COLLATE "C", p.prn COLLATE "C") > ($2 COLLATE "C", $3 COLLATE "C"))
  AND <scope predicate>
ORDER BY lower(u.display_name) COLLATE "C", p.prn COLLATE "C"
LIMIT $4
```
`$1` is `like_pattern(text)`. The scope predicate is one `EXISTS (SELECT 1 FROM "membership" m WHERE m.principal_id = u.principal_id AND …)` with `$5` the node uuid: org → `m.org_id = $5 OR m.team_id IN (SELECT id FROM "team" WHERE org_id = $5) OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $5)`; team → `m.team_id = $5 OR m.project_id IN (SELECT id FROM "project" WHERE team_id = $5)`; project → `m.project_id = $5`; no scope → no predicate. `EXISTS` (not a join) is what keeps a user to one row. Build `PrincipalId` from the stored `prn` (as `stored_id` in `pg_identity_links.rs`); a stored PRN that does not parse is a `Backend` error with a static message.

Fake: filter with `to_lowercase().contains(..)` on email and display name, scope through `store.memberships`, `store.teams`, `store.projects`, skip principals seeded as service accounts, sort by `(name_key.as_bytes(), prn.as_bytes())`, skip up to and including `after`, take `limit`.

- [ ] **Step 5: Run the tests to see them pass**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test user_directory_pg && cargo nextest run --locked -p paigasus-iam --lib pg_user_directory fakes`
Expected: PASS. (The `--lib` run needs Task 6's trait methods only if `paigasus-iam` must compile; if it does not compile yet, add two `unimplemented!()` stubs for `search_users` and `lookup_user_for_membership` in `adapters/grpc/users.rs` in this task, with a `// Task 6 replaces this` comment. Task 6 removes them.)

- [ ] **Step 6: Commit**

```bash
git add rs/crates/libs/paigasus-iam-core/src rs/crates/services/paigasus-iam/src rs/crates/services/paigasus-iam/tests/user_directory_pg.rs
git commit -m "feat(rs): add the UserDirectory port and its Postgres ILIKE query"
```

---

### Task 4: `UserDirectoryService::search`

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/user_directory.rs`; add `pub mod user_directory;` to `application/mod.rs`

**Interfaces:**
- Consumes: `UserDirectory`, `UserSearchQuery`, `UserSortKey`, `UserSummary` (Task 3); `Action::SearchUsers` (Task 2); `TenancyNodes::resolve_and_authorize` (`application/tenancy_nodes.rs:69`); `Authorize::check`.
- Produces:
```rust
pub struct UserDirectoryDeps { pub authorize: Authorize, pub nodes: TenancyNodes, pub directory: Arc<dyn UserDirectory>,
    pub links: Arc<dyn IdentityLinkStore>, pub uow: Arc<dyn UnitOfWork>, pub audit: Arc<dyn AuditLog>,
    pub ids: Arc<dyn IdGenerator>, pub clock: Arc<dyn Clock> }
#[derive(Clone)] pub struct UserDirectoryService { .. }
pub struct UserSearchPage { pub users: Vec<UserSummary>, pub next_cursor: Option<String> }
impl UserDirectoryService {
    pub fn new(deps: UserDirectoryDeps) -> Self;
    pub async fn search(&self, actor: &Prn, query: &str, scope_prn: &str, cursor: &str, limit: u32) -> Result<UserSearchPage, TenancyError>;
}
pub(crate) fn encode_cursor(key: &UserSortKey) -> String;
pub(crate) fn decode_cursor(raw: &str) -> Result<Option<UserSortKey>, TenancyError>;   // "" -> Ok(None)
```
- Cursor encoding (spec §8 leaves it open): base64url without padding (`base64::engine::general_purpose::URL_SAFE_NO_PAD`, the crate is already a dependency) of the JSON `{"n": name_key, "p": prn}`. Any decode or JSON error is `TenancyError::InvalidCursor("cursor")`.
- Order inside `search`: (1) trim `scope_prn`; if not empty, parse it with `Prn::parse` and `TenancyNodeRef::from_prn` (syntax only, `invalid-prn`); (2) authorize: no scope → `authorize.check(actor, Action::SearchUsers, &root_prn())`; scope → `nodes.resolve_and_authorize(&authorize, actor, Action::ListMemberships, &node, "SearchUsers")`, which returns the STORED node; (3) `decode_cursor`; (4) limit: 0 → 50, above 200 → 200; (5) `directory.search` with the trimmed query; (6) `next_cursor` = `encode_cursor` of the last hit's key only when `hits.len() == limit`.
- Archived nodes: no extra gate (`resolve_and_authorize` adds none, spec §5.1).

- [ ] **Step 1: Write the failing tests**

In `user_directory.rs` `#[cfg(test)]`, with a fixture over `FakeAuthorizer`, `tenancy_nodes(&store)`, `InMemoryUserDirectory`, `InMemoryIdentityLinks`, `FakeUnitOfWork`, `FakeAuditLog`, `SeqIds`, `FixedClock` (copy the `fixture_with` shape of `user_identities.rs:323`):
- `an_unscoped_search_needs_search_users_at_root`: deny-all gives `Forbidden`, `authz.checks() == [(SearchUsers, root)]`, and the directory was not called.
- `a_scoped_search_needs_list_memberships_on_the_stored_node`: allow `ListMemberships` on org O; result holds O's members; `checks()` holds `(ListMemberships, O.canonical())`.
- `holding_list_memberships_does_not_open_the_directory_search`: allow `ListMemberships` on O only; an empty `scope_prn` gives `Forbidden`.
- `a_scoped_search_does_not_return_a_user_of_another_org` (spec §7 scope filter).
- `a_scope_that_is_not_a_tenancy_node_is_invalid_argument`: a principal PRN as scope → `TenancyError::InvalidPrn(_)`, no check made.
- `an_unknown_scope_node_is_not_found`.
- `a_blank_query_lists_every_user_in_scope_and_the_query_is_trimmed` (Review Focus 2).
- `percent_and_underscore_in_the_query_are_literal` (through the fake, so the service passes the text unchanged).
- `limit_zero_means_fifty_and_a_large_limit_is_clamped_to_two_hundred`: seed 210 users; `limit 0` → 50 users; `limit 500` → 200 users.
- `next_cursor_is_set_only_on_a_full_page_and_pages_in_order`.
- `a_malformed_cursor_is_invalid_cursor` (Review Focus 4): `"!!"` and base64 of `"{}"` both give `InvalidCursor("cursor")`.
- `a_cursor_does_not_widen_the_scope` (Review Focus 4): take a cursor from a Root search, pass it with `scope_prn = O`; every returned user is a member of O.
- `cursor_round_trip`: `decode_cursor(&encode_cursor(&k)) == Ok(Some(k))` for a key with a non-ASCII name and a `"` in it.

- [ ] **Step 2: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked -p paigasus-iam --lib application::user_directory`
Expected: compile error, `UserDirectoryService` not found.

- [ ] **Step 3: Implement `search`, `encode_cursor` and `decode_cursor`**

Module doc: the order above, and why the authorization runs before the cursor and the query are read (a denied caller learns nothing).

- [ ] **Step 4: Run them to see them pass**

Run: the Step 2 command.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-iam/src/application/
git commit -m "feat(rs): add UserDirectoryService::search with scoped authorization and a keyset cursor"
```

---

### Task 5: `UserDirectoryService::lookup_for_membership` and its audit record

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/application/user_directory.rs`
- Modify: `rs/crates/services/paigasus-iam/src/application/user_identities.rs:71` (`parse_email` becomes `pub(crate)`)
- Modify: `rs/crates/services/paigasus-iam/src/application/error.rs` (new variant, every exhaustive match, the code and class test tables)

**Interfaces:**
- Consumes: `IdentityLinkStore::find_user_by_email`, `UnitOfWork::begin`, `AuditLog::record`, `TenancyNodes::resolve_and_authorize`, `parse_email`.
- Produces:
```rust
pub const LOOKUP_AUDIT_ACTION: &str = "LookupUserForMembership";
impl UserDirectoryService {
    pub async fn lookup_for_membership(&self, actor: &Prn, node_prn: &str, email: &str) -> Result<UserSummary, TenancyError>;
}
// error.rs
TenancyError::AuditStoreUnavailable   // code "store-unavailable", class ErrorClass::Unavailable, message "the audit record could not be written"
```
- `"store-unavailable"` is already an `ErrorReason` (`contracts/proto/paigasus/common/v1/error.proto`), so `every_tenancy_code_is_declared_in_the_canonical_registry` stays green.
- Order: (1) parse `node_prn` (syntax only, `invalid-prn`); (2) `nodes.resolve_and_authorize(.., Action::AttachMembership, .., "LookupUserForMembership")`; (3) `parse_email` (`invalid-email`); (4) `links.find_user_by_email`; (5) begin a new unit of work, `audit.record`, `commit` — any error from these three becomes `AuditStoreUnavailable`; (6) return the summary, or `NotFound` for a miss. Steps 1 to 3 write no lookup record.
- Audit entry: `AuditEntry { action: LOOKUP_AUDIT_ACTION, resource_prn: Some(stored_node.canonical()), actor_prn: Some(actor.canonical()), outcome: AuditOutcome::Committed, determining_policies: vec![], detail, .. }` with `detail` per Global Constraints (`user_prn` key absent on a miss).
- No log line contains the email.

- [ ] **Step 1: Write the failing tests**
- `a_lookup_needs_attach_membership_on_the_node`: deny → `Forbidden`, `links.calls() == 0`, no audit entry.
- `list_memberships_alone_does_not_open_the_lookup`.
- `a_lookup_hit_returns_the_summary_and_writes_one_record`: entry fields as above, `detail == json!({"email": "anna@x.io", "found": true, "user_prn": <prn>})`, `uow.commits() == 1`.
- `a_lookup_miss_is_not_found_and_still_writes_one_record`: `detail == json!({"email": "nobody@x.io", "found": false})`.
- `a_malformed_email_is_invalid_and_writes_no_record`.
- `an_unknown_node_is_not_found_and_writes_no_record`.
- `a_failed_audit_write_fails_the_lookup_and_returns_no_user`: use a `FailingRecord`-style `AuditLog` (copy `user_identities.rs:353`) → `Err(TenancyError::AuditStoreUnavailable)`, `uow.commits() == 0`.
- `the_summary_has_no_external_identities` is a type fact (no test): `UserSummary` has no such field.
In `error.rs` tests: add `(TenancyError::AuditStoreUnavailable, "store-unavailable", ErrorClass::Unavailable)` to the code/class table.

- [ ] **Step 2: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked -p paigasus-iam --lib application::user_directory application::error`
Expected: compile error, `lookup_for_membership` and `AuditStoreUnavailable` not found.

- [ ] **Step 3: Implement the method and the variant**

- [ ] **Step 4: Run them to see them pass**

Run: the Step 2 command.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-iam/src/application/
git commit -m "feat(rs): add the audited LookupUserForMembership lookup"
```

---

### Task 6: gRPC and HTTP adapters, wiring, and transport tests

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/users.rs` (two trait methods, module doc), `adapters/grpc/convert.rs` (`to_proto_user_summary`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/users.rs` (two routes), `adapters/http/dto.rs` (bodies and DTOs), `adapters/http/mod.rs` (`AppState.user_directory`, built next to `user_identities` at ~line 911)
- Test: `tests/grpc_users.rs`, `tests/http_users.rs`, `tests/http_authn.rs:462` (route inventory), `tests/authz_enforce_toggle.rs:90` (closed with `enforce_tenancy = false`), `tests/user_directory_pg.rs` (one end-to-end audit row)

**Interfaces:**
- Consumes: `UserDirectoryService::{search, lookup_for_membership}` (Tasks 4, 5).
- Produces (gRPC): `search_users` → `SearchUsersResponse { users, next_cursor: page.next_cursor.unwrap_or_default() }`; `lookup_user_for_membership` → `LookupUserForMembershipResponse { user: Some(..) }`. Both record metrics with `record_grpc("User", "<Rpc>", ..)`. Errors go through `convert::status_to_grpc`.
- Produces (HTTP, snake_case JSON, POST so no email or query fragment is in a request line or an access log):
  - `POST /v1/users/search`, body `SearchUsersBody { query: Option<String>, scope_prn: Option<String>, cursor: Option<String>, limit: Option<u32> }` → 200 `UserSearchPageDto { users: Vec<UserSummaryDto>, next_cursor: Option<String> }` (`next_cursor` skipped when `None`, like `AuditListResponseDto`).
  - `POST /v1/users/lookup-for-membership`, body `LookupUserForMembershipBody { node_prn: Option<String>, email: Option<String> }` → 200 `UserSummaryDto { prn, email, display_name, status }`.
- Produces: `AppState.user_directory: UserDirectoryService`, built with `PgUserDirectory`, the shared `tenancy_nodes`, `PgIdentityLinkStore`, a `SeaOrmUnitOfWork`, `audit_log`, `KernelIdGenerator`, `SystemClock`.

- [ ] **Step 1: Write the failing transport tests**
- `grpc_users.rs`: `search_users_is_root_only_without_a_scope` (platform_admin OK; a provisioned principal with no grant gets `PermissionDenied`); `search_users_with_an_org_scope_works_for_the_org_admin` (the creator of an org is its `org_admin`; scope = that org; another org's member is absent); `lookup_user_for_membership_finds_by_exact_email_for_the_org_admin` and gives `NotFound` for a miss; `a_bad_cursor_is_invalid_argument_with_reason_invalid_cursor`; `the_lookup_response_has_only_the_four_summary_fields` (decode the response and assert the type is `UserSummary`).
- `http_users.rs`: the HTTP twins of the first three, with status codes 200, 403, 404.
- `http_authn.rs`: add `("POST", "/v1/users/search")` and `("POST", "/v1/users/lookup-for-membership")` to the inventory (401 with no bearer).
- `authz_enforce_toggle.rs`: add both routes to the list that stays 403 with `enforce_tenancy = false`.
- `user_directory_pg.rs`: `a_lookup_writes_one_audit_row_for_a_hit_and_one_for_a_miss` over the real `PgAuditLog`, read back with `AuditFilter { action: Some("LookupUserForMembership"), .. }`.

- [ ] **Step 2: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test grpc_users --test http_users --test http_authn --test authz_enforce_toggle --test user_directory_pg`
Expected: FAIL (`Unimplemented` or 404 for the new routes).

- [ ] **Step 3: Implement the adapters and the wiring**

The gRPC module doc gets a paragraph: both RPCs authorize inside `UserDirectoryService`, with no `enforce_tenancy` gate. Remove any Task 3 `unimplemented!()` stubs.

- [ ] **Step 4: Run them to see them pass, then the crate gates**

Run: the Step 2 command, then `moon run paigasus-iam-rs:test paigasus-iam-rs:lint paigasus-iam-rs:fmt`
Expected: PASS. `tests/docker_preflight.rs` passes (Docker is up).

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-iam/
git commit -m "feat(rs): serve SearchUsers and LookupUserForMembership over gRPC and HTTP"
```

---

### Task 7: The shared `Pager` in `@paigasus/ui`

**Files:**
- Create: `ts/packages/paigasus-ui/src/components/pager.tsx`, `ts/packages/paigasus-ui/tests/pager.test.tsx`
- Modify: `ts/packages/paigasus-ui/src/index.ts` (export), `ts/packages/paigasus-ui/src/nav/link.tsx` (`LinkProps.prefetch?: boolean`; `AnchorLink` ignores it)
- Modify: `ts/apps/iam-console/lib/paging.ts` (`offsetPagerHrefs`), `ts/apps/gateway-console/lib/paging.ts` (`offsetPagerHrefs`)
- Modify (call sites): `ts/apps/iam-console/app/(console)/orgs/{members-section.tsx,page.tsx,[org]/page.tsx,[org]/teams/[team]/page.tsx}`, `ts/apps/gateway-console/app/_components/{service-account-panel.tsx,service-account-section.tsx}`
- Delete: `ts/apps/iam-console/app/_components/pager.tsx`, `ts/apps/gateway-console/app/_components/pager.tsx`
- Move test: `ts/apps/gateway-console/tests/unit/pager.test.tsx` → keep it, retargeted at `offsetPagerHrefs` plus the ui `Pager` under `ZoneProvider` and `LinkProvider link={ZoneLink}`

**Interfaces:**
- Produces:
```ts
// @paigasus/ui ('use client')
export type PagerProps = {
  readonly label: string;                 // nav aria-label
  readonly previousHref: string | null;
  readonly nextHref: string | null;
  readonly previousLabel?: string;        // default 'Previous'
  readonly nextLabel?: string;            // default 'Next'
  readonly prefetch?: boolean;            // passed to the injected Link; undefined = the Link's default
};
export function Pager(props: PagerProps): ReactElement | null;   // null when both hrefs are null
// each console's lib/paging.ts
export function offsetPagerHrefs(path: string, param: string, offset: number, nextOffset: number | null,
  keep?: Readonly<Record<string, string | number | null>>): { previousHref: string | null; nextHref: string | null };
```
- The `Pager` renders `<nav aria-label={label} className="flex gap-4 text-sm">` and links with `className="hover:underline"`, through `useLinkComponent()`. Both consoles already wrap the tree in `<LinkProvider link={ZoneLink}>` (`app/providers.tsx:23`), so the links stay `ZoneLink`s.
- Behaviour kept from both copies (write this in the PR body): IAM's `keep` (numbers) and gateway's `keep` (strings, numbers, null) both fit the new `keep` type; gateway call sites pass `prefetch={false}` (as before), IAM call sites pass nothing (as before); the previous offset is `Math.max(0, offset - PAGE_SIZE)` in both; each app keeps its own `PAGE_SIZE` and href builder (`pageHref` in IAM, `linkHref` in gateway).

- [ ] **Step 1: Write the failing tests**

`ts/packages/paigasus-ui/tests/pager.test.tsx` (jsdom, `@testing-library/react`, `expectNoAxeViolations` from `./axe`):
- `renders nothing when both hrefs are null`.
- `renders only Next on the first page` and `renders Previous and Next in the middle`.
- `uses the custom labels`: `previousLabel="First page"` shows that text.
- `passes prefetch to the injected link`: a `LinkProvider` with a spy link component receives `prefetch: false`.
- `has no axe violations`.
In each console's `tests/unit/paging.test.ts`: `offsetPagerHrefs` returns `{ previousHref: null, nextHref: '/…?moffset=50' }` at offset 0, and keeps the `keep` values in both hrefs.

- [ ] **Step 2: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; pnpm -C ts/packages/paigasus-ui exec vitest run tests/pager.test.tsx`
Expected: FAIL, cannot resolve `../src/components/pager`.

- [ ] **Step 3: Implement, switch the six call sites, delete the two copies**

- [ ] **Step 4: Run the tests and the type checks**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run paigasus-ui-ts:test iam-console-ts:test iam-console-ts:typecheck gateway-console-ts:test gateway-console-ts:typecheck ts:lint ts:fmt`
Expected: PASS. `rg -n "_components/pager" ts/apps` prints nothing.

- [ ] **Step 5: Commit**

```bash
git add ts/packages/paigasus-ui ts/apps/iam-console ts/apps/gateway-console
git commit -m "feat(ts): move the pager into @paigasus/ui and use it from both consoles"
```

---

### Task 8: Console plumbing, the Users page and its nav entry

**Files:**
- Modify: `ts/packages/paigasus-console-core/src/iam-clients.ts` (`users: Client<typeof UserService>`), `src/authorize.ts:47` (`'SearchUsers'` in `IAM_ACTIONS`), `testing/fake-iam.ts:84` (`users: UserService` in `SERVICES`)
- Modify: `ts/apps/iam-console/lib/paging.ts` (`parseSearchText`), `ts/apps/iam-console/lib/nav.ts:21`, `ts/apps/iam-console/app/(console)/layout.tsx:29-33`
- Create: `ts/apps/iam-console/app/(console)/users/load.ts`, `ts/apps/iam-console/app/(console)/users/page.tsx`
- Test: `ts/apps/iam-console/tests/unit/nav.test.ts`, `tests/unit/paging.test.ts`, `tests/integration/users-page.test.ts` (new), `ts/packages/paigasus-console-core/tests/unit/action-names.test.ts` (runs as is)

**Interfaces:**
- Consumes: `UserService` from `@paigasus/sdk/iam` (Task 1), `Pager` (Task 7), `parseCursor`, `listHref`, `PAGE_SIZE` (`lib/paging.ts`), `callIam`, `PageError`.
- Produces:
```ts
// lib/paging.ts
export const MAX_SEARCH_TEXT = 200;
export function parseSearchText(raw: string | readonly string[] | undefined):
  { ok: true; text: string } | { ok: false; error: PaigasusError };    // trims; first value of an array; > 200 chars -> invalid-input error, built like cursorTooLong
// lib/nav.ts
export function buildNavEntries(input: { iam: ServiceState; auditAllowed: boolean; deadLettersAllowed: boolean; usersAllowed: boolean }): NavEntry[];
// users/load.ts
export type UserRow = { readonly prn: string; readonly email: string; readonly displayName: string; readonly status: string };
export type UserPage = { readonly users: readonly UserRow[]; readonly nextCursor: string | null };
export function loadUsersPage(deps: { users: Pick<IamClients['users'], 'searchUsers'> }, params: { text: string; cursor: string }): Promise<IamResult<UserPage>>;
```
- Nav: the Users entry is `{ zone: 'iam', href: `${IAM_BASE_PATH}/users`, label: 'Users', state: navStateOf(input.iam), group: 'Directory' }`, right after Organizations, only when `usersAllowed`. The layout asks `may('SearchUsers', ROOT_PRN)` in the same `Promise.all` as Audit.
- Page: a GET `<form>` with `<input name="q">` and a Search button; `?q=` and `?cursor=` are read with `parseSearchText` and `parseCursor`; a bad value renders `<PageError>`. `loadUsersPage` calls `searchUsers({ query: text, cursor, limit: PAGE_SIZE })` with no scope. A table (`Table*` from `@paigasus/ui`) with columns Name, Email, Status, PRN; no row link. Empty result: `<EmptyState title="No users found" />`. IAM error: `<PageError error={…} />`. Paging: `<Pager label="User pages" previousHref={cursor ? listHref('/users', { q: text }) : null} previousLabel="First page" nextHref={nextCursor ? listHref('/users', { q: text, cursor: nextCursor }) : null} />`. Hrefs follow the `/iam` prefix rule of the audit page (ZoneLink needs the full path; copy what `audit/page.tsx` passes).

- [ ] **Step 1: Write the failing tests**
- `nav.test.ts`: `shows Users in Directory only when usersAllowed`; update every existing `buildNavEntries` call with `usersAllowed: false`, and one case with `true` that expects `['Organizations', 'Users', …]`.
- `paging.test.ts`: `parseSearchText trims, takes the first array value, accepts 200 chars and refuses 201`.
- `users-page.test.ts` (copy `tests/integration/audit-page.test.ts`: `startFakeIam`, `clientsFor`, `callsSince`): `passes the query and the cursor and no scope`; `maps an empty next_cursor to null`; `returns the IAM error for a denial` (with `denial('PERMISSION_DENIED')` or the helper the audit test uses).

- [ ] **Step 2: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; pnpm -C ts/apps/iam-console exec vitest run tests/unit/nav.test.ts tests/unit/paging.test.ts tests/integration/users-page.test.ts`
Expected: FAIL (type error on `usersAllowed`, missing `parseSearchText`, missing `users/load`).

- [ ] **Step 3: Implement**

- [ ] **Step 4: Run the tests and the gates**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run paigasus-console-core-ts:test iam-console-ts:test iam-console-ts:typecheck ts:lint ts:fmt`
Expected: PASS. `action-names.test.ts` passes, because Task 2 added `SearchUsers` to the Rust catalog.

- [ ] **Step 5: Commit**

```bash
git add ts/packages/paigasus-console-core ts/apps/iam-console
git commit -m "feat(ts): add the Root Users page and its nav entry"
```

---

### Task 9: The user picker in "Add member"

**Files:**
- Modify: `ts/packages/paigasus-ui/src/components/combobox.tsx` (three optional props), `ts/packages/paigasus-ui/tests/combobox.test.tsx`
- Create: `ts/apps/iam-console/app/_components/user-picker.tsx` ('use client')
- Modify: `ts/apps/iam-console/app/_components/membership-form.tsx` (the `principalPrn` field), `app/(console)/orgs/actions.ts` (two actions), `app/(console)/orgs/commands.ts` (two commands), `app/(console)/orgs/members.ts` (`canSearchAll`), `app/(console)/orgs/members-section.tsx` (pass the actions and `canSearchAll`)
- Test: `ts/apps/iam-console/tests/unit/user-picker.test.tsx` (new, copy the harness of `tests/unit/rename-form.test.tsx`), `tests/integration/membership-commands.test.ts`, `tests/unit/actions-structure.test.ts` (runs as is)

**Interfaces:**
- Consumes: `users.searchUsers`, `users.lookupUserForMembership` (Task 8's client), `organizationPrn`, `parseTenancyPrn` (console-core), `formMessage` (`app/_components/error-copy.ts`), `ErrorReason`.
- Produces:
```ts
// combobox.tsx — new optional props; defaults keep today's behaviour
onSearchChange?: (search: string) => void;  // called with every typed draft
filter?: boolean;                           // default true; false = show `items` as given (server search)
inputId?: string;                           // id of the input, so <Field htmlFor> points at it
// orgs/commands.ts
export type PickerUser = { readonly prn: string; readonly email: string; readonly displayName: string; readonly status: string };
export function searchUsersForNode(deps: { users: Pick<IamClients['users'], 'searchUsers'> },
  input: { nodePrn: string; text: string; all: boolean }): Promise<IamResult<readonly PickerUser[]>>;
export function lookupUserForNode(deps: { users: Pick<IamClients['users'], 'lookupUserForMembership'> },
  input: { nodePrn: string; email: string }): Promise<IamResult<PickerUser>>;
// orgs/actions.ts ('use server', each calls iamClientsForAction() first, as the structure test demands)
export async function searchUsersAction(nodePrn: string, text: string, all: boolean): Promise<IamResult<readonly PickerUser[]>>;
export async function lookupUserAction(nodePrn: string, email: string): Promise<IamResult<PickerUser>>;
// members.ts
export type MembersData = { …; readonly canSearchAll: boolean };   // mayI('SearchUsers', ROOT_PRN)
// user-picker.tsx
export type UserPickerProps = { nodePrn: string; canSearchAll: boolean; search: typeof searchUsersAction; lookup: typeof lookupUserAction; inputId: string };
export function UserPicker(props: UserPickerProps): ReactElement;   // renders <input type="hidden" name="principalPrn">
```
- Scope rule (spec §6.2): `all === true` → `searchUsers({ query: text, limit: 20 })` with no scope. `all === false` → `scopePrn = organizationPrn(parseTenancyPrn(nodePrn).orgId)`. A `PERMISSION_DENIED` result from a scoped search shows no results and keeps the exact-email path. `canSearchAll` is cosmetic; IAM decides.
- Picker states: fewer than 2 typed characters → no call. Search runs 250 ms after the last keystroke. Each call carries a sequence number; an answer whose number is not the latest is dropped (Review Focus 5). When the text matches `/^[^\s@]+@[^\s@]+$/` and the search has no match, one item `Find <email>` appears. Choosing it calls `lookup`; a hit selects the user; a `NOT_FOUND` result shows `No user has this email.`; any other error shows `formMessage(error)`. A chosen user shows as `Display Name <email>` and sets the hidden `principalPrn`. The picker keeps the chosen user in its `items`, so the label survives the next search. An `Enter a PRN` toggle swaps the picker for today's `<Input name="principalPrn">` (for service accounts) and gives that input `id={inputId}`.
- `AttachMembershipForm` gets `canSearchAll`, `search`, `lookup` props. The attach action and `attachMembershipForm` do not change: the form still posts `principalPrn` and `nodePrn`.

- [ ] **Step 1: Write the failing tests**
- `combobox.test.tsx`: `calls onSearchChange with each draft`; `does not filter the items when filter is false`; `puts inputId on the input`; existing tests stay green unchanged.
- `user-picker.test.tsx` (jsdom, fake timers for the 250 ms debounce, `vi.fn()` for `search` and `lookup`):
  - `does not search for one character`.
  - `searches with all=true for a Root caller and all=false otherwise`.
  - `a_late_answer_for_an_old_query_is_ignored` (Review Focus 5): `search` for `an` resolves after `search` for `ann`; only `ann` results are shown.
  - `offers Find <email> when an email has no search match` and `selects the user on a lookup hit` (the hidden `principalPrn` holds the PRN).
  - `shows No user has this email. on a lookup miss`.
  - `a denied scoped search shows no results and still offers the email lookup`.
  - `the PRN toggle restores the text field with the label wired to it`.
- `membership-commands.test.ts`: `searchUsersForNode sends the org PRN of a team node as scope`; `searchUsersForNode sends no scope when all is true`; `lookupUserForNode sends the node and the email`.

- [ ] **Step 2: Run them to see them fail**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; pnpm -C ts/packages/paigasus-ui exec vitest run tests/combobox.test.tsx && pnpm -C ts/apps/iam-console exec vitest run tests/unit/user-picker.test.tsx tests/integration/membership-commands.test.ts`
Expected: FAIL (missing props, missing module, missing commands).

- [ ] **Step 3: Implement**

- [ ] **Step 4: Run the tests and the gates**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run paigasus-ui-ts:test iam-console-ts:test iam-console-ts:typecheck gateway-console-ts:test ts:lint ts:fmt`
Expected: PASS, `actions-structure.test.ts` included.

- [ ] **Step 5: Commit**

```bash
git add ts/packages/paigasus-ui ts/apps/iam-console
git commit -m "feat(ts): replace the principal PRN field with a user picker in Add member"
```

---

### Task 10: The kind e2e journeys

**Files:**
- Modify: `ci/kind/realm/paigasus-realm.json` (a second user, `paigasus-kind-root`, with a fixed `"id"` uuid, the same password placeholder `__PAIGASUS_KIND_USER_PASSWORD__`, email `paigasus-kind-root@paigasus.test`, first name `Root`, last name `Kind`)
- Modify: `ci/kind/values/a.yaml` (`zones.iam.backend.bootstrapAdmins: [{ issuer: https://idp.paigasus.test/realms/paigasus, subject: <that uuid> }]`)
- Modify: `ts/apps/iam-console/tests/cluster/support/login.ts` (`loginAt` takes an optional username; default stays `PAIGASUS_KIND_USERNAME`)
- Create: `ts/apps/iam-console/tests/cluster/phase-a/user-search.spec.ts`

**Interfaces:**
- Consumes: the Users page (Task 8) and the picker (Task 9), deployed by `ci/kind/run.sh`.
- Why phase A and not `journeys`: `run.sh` asserts that `journeys` holds exactly 2 tests (`ci/kind/run.sh:698`).
- Why a second realm user: the one kind user is not a bootstrap admin, so no Root caller exists in kind today. IAM creates a user at first login (JIT), so each journey logs in its target user first.

- [ ] **Step 1: Write the spec** (`test.describe.serial`)
1. `Root searches a user`: log in as `paigasus-kind-root`; log in as `paigasus-kind` in a second context, so that user exists; as Root open `/iam/users`; the nav shows `Users`; search `kind`; the table shows both emails; search `paigasus-kind@` shows one row.
2. `org admin adds a member by exact email`: as `paigasus-kind`, create an organization (copy the steps of an existing phase-a spec); open it; in "Add member" type `paigasus-kind-root@paigasus.test`; choose `Find paigasus-kind-root@paigasus.test`; submit; the member list shows that user. Then type `nobody@paigasus.test`, choose `Find …`, and expect `No user has this email.`
3. As Root, open `/iam/audit` and expect two `LookupUserForMembership` rows (one hit, one miss).

- [ ] **Step 2: Check the chart render and the spec list**

Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run repo:helm-render && pnpm -C ts/apps/iam-console exec playwright test -c tests/cluster/playwright.config.ts --project phase-a --list`
Expected: `helm-render` passes (row 7 renders `a.yaml`); the list shows the three new tests.

- [ ] **Step 3: Run the kind phase A**

Run: `ci/kind/run.sh up && ci/kind/run.sh images && ci/kind/run.sh install a && ci/kind/run.sh specs a`
Expected: every phase-a test passes, the three new ones included. If no kind host is available, say so in the PR and let CI's kind job run it; do not mark this step done.

- [ ] **Step 4: Commit**

```bash
git add ci/kind/realm/paigasus-realm.json ci/kind/values/a.yaml ts/apps/iam-console/tests/cluster
git commit -m "test(ci): add the user search and exact-email journeys to the kind phase A"
```

---

### Task 11: Mutation checks and the full gate graph

**Files:** none changed at the end. This task proves that the tests bite.

- [ ] **Step 1: Mutation M1, the scope filter**

In `pg_user_directory.rs`, replace each scope predicate with `TRUE`. In `fakes.rs`, make `InMemoryUserDirectory` ignore `scope`. Run the two commands below. They are separate because a test-name filter also filters the integration binaries, so a trailing `application::user_directory` would skip the Postgres tests. The first command runs the integration binaries, with no name filter:
`export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-fail-fast -p paigasus-iam --test user_directory_pg --test grpc_users`
The second command runs the filtered lib tests:
`export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked --no-fail-fast -p paigasus-iam --lib application::user_directory`
Expected: FAIL, at least `an_org_scope_returns_members_of_the_org_its_teams_and_its_projects` and `a_scoped_search_does_not_return_a_user_of_another_org`. The mutation must compile; a compile error proves nothing.
Restore: `git checkout -- rs/crates/services/paigasus-iam/src` (safe: every fix is committed). Confirm `git status --short` is empty.

- [ ] **Step 2: Mutation M2, the audit write**

In `lookup_for_membership`, delete the `audit.record` call (keep `begin` and `commit`). Run both Step 1 commands (the integration binaries and the filtered lib tests).
Expected: FAIL, at least `a_lookup_hit_returns_the_summary_and_writes_one_record`, `a_lookup_miss_is_not_found_and_still_writes_one_record` and `a_lookup_writes_one_audit_row_for_a_hit_and_one_for_a_miss`. Restore as in Step 1.

- [ ] **Step 3: Mutation M3, the grant-inheritance pin**

In `roles.rs` `template_source`, change `resource in ?resource` to `resource == ?resource` for non-platform roles. Run: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cd rs && cargo nextest run --locked --no-fail-fast -p paigasus-iam-core authz::roles`
Expected: the three `ListMemberships` child-node cases fail. Restore.

- [ ] **Step 4: Mutation M4, the stale-answer guard**

In `user-picker.tsx`, remove the sequence-number check. Run: `pnpm -C ts/apps/iam-console exec vitest run tests/unit/user-picker.test.tsx`
Expected: `a_late_answer_for_an_old_query_is_ignored` fails. Restore.

- [ ] **Step 5: The full gate graph**

Run the `moon ci … --base origin/main --include-relations` command from the gate block of the root `CLAUDE.md` ("Before you push: the full gate graph"). On this Mac, read the root `CLAUDE.md` section "This development Mac only" first: re-run the bash-4+ gates (`repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions`, `repo:version-lockstep`) directly under `/opt/homebrew/bin/bash` and read their result instead of the `moon ci` verdict.
Expected: every task passes; the codegen-drift check (`moon run contracts:generate` then `git diff --exit-code`) shows no diff.

- [ ] **Step 6: Record the results**

Put the four mutation results (the failing test names) and the pager behaviour notes from Task 7 in the PR body. No commit in this task.

---

## Self-review

- Spec coverage: §5.1 → Tasks 2, 3, 4, 6; §5.2 and §5.3 → Tasks 5, 6; §5.4 → Tasks 2, 3, 6; §6.1 → Task 8; §6.2 → Task 9; §6.3 → Task 7; §7 → Tasks 3 to 11 (the kind test in Task 10, the mutations in Task 11).
- Type names used across tasks: `UserDirectory`, `UserSearchQuery`, `UserSortKey`, `UserSummary`, `UserSearchHit`, `UserDirectoryService`, `UserSearchPage`, `LOOKUP_AUDIT_ACTION`, `TenancyError::AuditStoreUnavailable`, `PickerUser`, `searchUsersAction`, `lookupUserAction`, `offsetPagerHrefs`, `parseSearchText`.
- Proportion: the plan gives signatures, SQL shape and test names; it gives no function bodies.
