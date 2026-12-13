# Last-admin guard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** IAM refuses a `RevokeRole` that removes the last active admin of a node, with the reason `last-admin`.

**Architecture:** A new core port `LastAdminGuard` runs inside the revoke transaction. Its Postgres adapter locks the node row, then counts the other active holders in a second statement. `RoleService::revoke` calls it after the authorization and before the delete.

**Tech Stack:** Rust (SeaORM, tonic, axum), protobuf + buf, TypeScript (vitest).

**Spec:** `docs/superpowers/specs/2026-12-12-sma-932-last-admin-guard-design.md`

## Global Constraints

- Admin roles: `org_admin` at an organization, `team_admin` at a team, `project_admin` at a project. No other role is guarded.
- Nobody bypasses the guard, also not a platform admin.
- Active means `principal.status = 'active'`. Users and service accounts both count.
- The lock and the count are two separate statements in the caller's transaction, lock first.
- The wire code is `last-admin`, proto number 70, class `Precondition`. Message: `this grant is the last admin of the node; grant the role to another principal first`
- Under `src/`, only `application/error.rs` spells `last-admin` as a literal (`repo:error-code-single-site`). Tests under `tests/` may spell it.
- No migration. No new dependency. Every new source file starts with the SPDX header.
- Prefix commands with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Work only in this worktree. Do not install host software. Do not amend or reset commits.
- Commits: conventional, with a scope, ending with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Doc comments and prose use short, plain sentences. Comments say why, not what.

## Review Focus

1. The org creator revokes their own owner grant through HTTP: 409, and the grant stays. (Task 3)
2. The replace flow: grant to a second principal, then revoke the first: both succeed. (Task 3)
3. The only other admin is an active service account: the revoke passes. (Task 2)
4. The guard query fails: the revoke returns `Internal` and deletes nothing. (Task 3)
5. The grant is revoked twice at the same time: the second call is a success with no second event. (Task 2 for the guard, Task 3 for the service)

---

### Task 1: The `last-admin` reason

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (after number 69), `contracts/proto/paigasus/iam/v1/iam.proto` (comment on `rpc RevokeRole`)
- Regenerate: the committed Rust, Python and TypeScript bindings
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`, count 125 to 126)
- Modify: `rs/crates/services/paigasus-iam/src/application/error.rs`
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts`, `ts/packages/paigasus-sdk/tests/presentation.test.ts` and `ts/packages/paigasus-proto/src/error.test.ts` (count 125 to 126)
- Modify: `ts/apps/iam-console/app/_components/error-copy.ts`
- Test: `rs/crates/services/paigasus-iam/src/application/error.rs`, `ts/apps/iam-console/tests/unit/error-copy.test.ts`

**Interfaces:**
- Produces: `TenancyError::LastAdmin` (unit variant), `ErrorReason.LAST_ADMIN` in TypeScript, `ERROR_REASON_LAST_ADMIN = 70`.

- [ ] **Step 1: Write the failing tests**

In the tests of `application/error.rs`:

```rust
#[test]
fn the_last_admin_error_is_a_precondition_with_its_own_code() {
    let err = TenancyError::LastAdmin;
    assert_eq!(err.code(), "last-admin");
    assert_eq!(err.class(), ErrorClass::Precondition);
    assert_eq!(err.field(), None);
    assert_eq!(err.to_string(), "this grant is the last admin of the node; grant the role to another principal first");
}
```

Also add the variant to the list that `every_tenancy_code_is_declared_in_the_canonical_registry` iterates.

In `error-copy.test.ts`:

```ts
it('tells the user how to continue when IAM refuses to remove the last admin', () => {
  expect(formMessage(errorWith('conflict', ErrorReason.LAST_ADMIN))).toBe('This is the only admin here. Give the admin role to someone else first.');
});
```

Change the three count assertions to 126.

- [ ] **Step 2: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-iam --lib last_admin` — Expected: compile error, no variant `LastAdmin`.

- [ ] **Step 3: Add the registry entry and regenerate**

```proto
  // "last-admin" — the revoke would remove the last active org_admin, team_admin or project_admin of
  // a node. Grant the role to another principal first. gRPC FAILED_PRECONDITION, HTTP 409.
  ERROR_REASON_LAST_ADMIN = 70;
```

On `rpc RevokeRole`: `// Refuses with last-admin when the grant is the last active admin of its node (SMA-932).`

Run: `moon run contracts:fmt contracts:lint contracts:generate --force`. If a BSR error deletes
`ts/packages/paigasus-proto/src/generated/google/rpc/error_details_pb.ts`, run it again. Never commit that deletion.

- [ ] **Step 4: Add the variant, the `EXPECTED_REASONS` row, the presentation row and the console copy**

`LastAdmin` goes into `code()`, `class()` (Precondition) and `field()` (None). The presentation row is
`[ErrorReason.LAST_ADMIN]: 'from-transport'`. Add the revoke of a role to the header comment of `error-copy.ts`
that lists which forms use `FORM_REASON_COPY`.

- [ ] **Step 5: Run the checks**

Run: `(cd rs && cargo nextest run --locked -p paigasus-proto -p paigasus-iam --lib) && moon run paigasus-proto-ts:test paigasus-sdk-ts:test iam-console:test iam-console:typecheck ts:fmt repo:error-code-single-site`
(look up the exact project ids with `moon query projects` if one is unknown). Expected: all pass.

- [ ] **Step 6: Commit** — `feat(contracts): add the last-admin error reason (SMA-932)`

---

### Task 2: The guard port and its Postgres adapter

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs`, `authz/ports.rs`, `authz/mod.rs`, `lib.rs` (re-exports)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_role_grants.rs`
- Create: `rs/crates/services/paigasus-iam/tests/last_admin_guard_pg.rs`

**Interfaces:**
- Produces:
  - `pub fn is_admin_role_at(role_key: &str, kind: NodeKind) -> bool` in `paigasus_iam_core::authz::roles`
  - `paigasus_iam_core::LastAdminGuard`, object-safe, implemented by `PgRoleGrantStore`:

```rust
#[async_trait]
pub trait LastAdminGuard: Send + Sync {
    async fn removes_last_admin_in(&self, tx: &dyn Transaction, grant: &RoleGrant) -> Result<bool, AuthzError>;
}
```

The trait doc states: the lock lasts until `tx` ends; the cases that return `false` (a role that is not the admin
role of the grant's node kind, a Root scope, a grant or node that is gone, a holder that is not active); and the
READ COMMITTED assumption (under REPEATABLE READ the count uses the old snapshot).

- [ ] **Step 1: Write the failing unit test** in `authz/roles.rs`

```rust
#[test]
fn each_admin_role_is_an_admin_role_at_its_own_node_kind_only() {
    let kinds = [NodeKind::Root, NodeKind::Organization, NodeKind::Team, NodeKind::Project];
    for role in system_roles() {
        for kind in kinds {
            let expected = matches!(
                (role.key.as_str(), kind),
                ("org_admin", NodeKind::Organization) | ("team_admin", NodeKind::Team) | ("project_admin", NodeKind::Project)
            );
            assert_eq!(is_admin_role_at(&role.key, kind), expected, "{} at {kind:?}", role.key);
        }
    }
}
```

- [ ] **Step 2: Write the failing Postgres tests** in `tests/last_admin_guard_pg.rs`

Start each test with `support::start_migrated_postgres()`. Build an `AppState` (as `tests/grpc_authz.rs` does), so
that the starter roles exist. Seed principals and nodes directly, as `tests/authz_role_grants.rs` does. Each test
calls the guard on a `SeaOrmUnitOfWork` transaction.

| Test | Assertion |
|---|---|
| `the_only_active_admin_is_the_last_admin_at_every_node_kind` | `true` for `org_admin` at an org, `team_admin` at a team, `project_admin` at a project |
| `a_second_active_admin_makes_the_guard_pass` | `false`; once with a user and once with a service account as the second holder |
| `a_disabled_second_admin_does_not_count` | `true` |
| `the_grant_of_a_disabled_holder_is_never_the_last_admin` | `false` |
| `another_role_or_another_node_does_not_count` | `true` with an `org_member` at the same org, an `org_admin` at a second org, and a `team_admin` at a team of the org |
| `a_role_that_is_not_guarded_is_never_the_last_admin` | `false` for a sole `org_member` at an org, and for an `org_admin` grant at Root |
| `a_grant_that_is_gone_is_never_the_last_admin` | `false` after the row is deleted |

- [ ] **Step 3: Run them and see them fail**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test last_admin_guard_pg`
Expected: compile error, `LastAdminGuard` is not defined.

- [ ] **Step 4: Implement the port, the function and the adapter**

The adapter returns `false` early when `is_admin_role_at` is false. Then:

1. Lock: `organization|team|project::Entity::find_by_id(id).lock_exclusive().one(txn)`. `None` returns `false`.
2. Read, in a second statement with bound values. `<col>` is a fixed identifier (`scope_org_id`, `scope_team_id` or `scope_project_id`), never input:

```sql
SELECT EXISTS (SELECT 1 FROM "role_grant" g JOIN "principal" p ON p.id = g.principal_id
                WHERE g.id = $1 AND p.status = 'active')
   AND NOT EXISTS (SELECT 1 FROM "role_grant" g JOIN "principal" p ON p.id = g.principal_id
                WHERE g.<col> = $2 AND g.role_key = $3 AND g.id <> $1 AND p.status = 'active') AS last
```

A comment at the second statement says why the two must stay separate (the fence rule in `rs/CLAUDE.md`).
Add a note to the docs of `RoleGrantStore::revoke` and `RoleGrantStore::revoke_in`: they do not run the guard, and
a production caller must run `LastAdminGuard` first.

- [ ] **Step 5: Run the checks**

Run the Step 3 command, then `cargo nextest run --locked -p paigasus-iam-core`, `cargo fmt --check` and
`cargo clippy --locked -p paigasus-iam -p paigasus-iam-core --all-targets -- -D warnings`. Expected: all pass.

- [ ] **Step 6: Commit** — `feat(iam): add the last-admin guard port and its Postgres adapter (SMA-932)`

---

### Task 3: `RevokeRole` uses the guard

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/application/roles.rs` (`RoleService`, `RoleServiceDeps`, `revoke`, unit tests)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/mod.rs` (composition root), `tests/authz_bootstrap.rs` (builder)
- Test: `tests/last_admin_guard_pg.rs`, `tests/grpc_authz.rs`, `tests/http_authz.rs`

**Interfaces:**
- Consumes: `TenancyError::LastAdmin`, `LastAdminGuard::removes_last_admin_in`, `is_admin_role_at`, `support::race::{backend_pid, expect_racer_blocked}`, `support::reason_of`.
- Produces: `RoleServiceDeps.last_admin: Arc<dyn LastAdminGuard>`.

- [ ] **Step 1: Write the failing unit tests** in `roles.rs`

Add a fake guard that holds a scripted `Result<bool, _>` and counts its calls. `new_service_with_fakes` uses one that
returns `false` by default.

| Test | Assertion |
|---|---|
| `revoke_of_the_last_admin_is_refused_and_emits_nothing` | guard `true`: `Err(LastAdmin)`; the grant is still in the store; no event, no audit row, no bump |
| `an_unauthorized_revoke_never_reaches_the_guard` | `Err(Forbidden)`, guard calls = 0 |
| `a_failing_guard_stops_the_revoke` | guard error: `Err(Internal)`; the grant is still in the store; no event, no audit row, no bump |
| `a_role_that_is_not_an_admin_role_does_not_take_the_guard` | revoke of `org_member` succeeds, guard calls = 0 |

- [ ] **Step 2: Write the failing Postgres and transport tests**

In `last_admin_guard_pg.rs`, through `state.roles` with the real authorizer:

| Test | Assertion |
|---|---|
| `a_platform_admin_cannot_revoke_the_last_admin` | actor has a seeded `platform_admin` grant: `LastAdmin`; the grant row, `event_outbox` count and `audit_log` count (rows with action `RevokeRole`) do not change |
| `the_last_admin_can_be_replaced` | grant `org_admin` to a second principal, revoke the first: both `Ok`; one `org_admin` row stays |
| `a_second_revoke_of_the_same_grant_emits_nothing` | transaction A deletes the grant with `revoke_in` after the guard and stays open; task B revokes the same grant and blocks; commit A; B returns `Ok` and adds no `RoleRevoked` event |
| `two_admins_cannot_revoke_each_other_at_the_same_time` | see below |
| `a_revoke_waits_for_an_uncommitted_grant_and_counts_it` | transaction A inserts a second `org_admin` with `grant_in` and stays open; task B revokes the first admin and blocks on `select%for update%`; commit A; B returns `Ok` |
| `a_grant_waits_for_an_uncommitted_revoke_and_then_succeeds` | two admins; transaction A runs the guard and `revoke_in`; task B calls `grant` for a third principal and blocks on `insert%`; commit A; B returns `Ok` |

The race test: two `org_admin` principals. Transaction A runs `removes_last_admin_in` (asserts `false`) and
`revoke_in` for admin 1, and stays open. Task B calls `state.roles.revoke` for admin 2. Then
`expect_racer_blocked(&db, pid_a, &mut b, "select%for update%", …)`, commit A, and B returns `Err(LastAdmin)`. One
`org_admin` row stays.

In `grpc_authz.rs`: the creator of an org revokes their own `org_admin` grant. Assert `Code::FailedPrecondition` and
`reason_of(&err) == "last-admin"`. In `http_authz.rs`: the same over
`DELETE /v1/authz/role-grants/{id}`. Assert `StatusCode::CONFLICT`, `body["error"]["code"] == "last-admin"`, and that
the list still holds the grant.

- [ ] **Step 3: Run them and see them fail**

Run: `cd rs && cargo nextest run --locked -p paigasus-iam --lib roles` — Expected: compile error, no field `last_admin`.

- [ ] **Step 4: Implement**

In `revoke`, after `self.uow.begin()` and before `revoke_in`: when `is_admin_role_at(&grant.role_key,
grant.scope.kind())` and the guard returns `true`, return `TenancyError::LastAdmin`. The transaction drops, which is a
rollback. Update the docs of `revoke` and the module. In the composition root, pass a `PgRoleGrantStore` over the same
`db` and `gens`.

- [ ] **Step 5: Run the checks**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam`, then fmt and clippy as in Task 2.
Expected: all pass.

- [ ] **Step 6: Prove that the race test finds the defect**

Make each mutation, run `two_admins_cannot_revoke_each_other_at_the_same_time`, record the failure text, and undo the
mutation by hand (not with `git checkout`). Each mutation must compile.

1. Remove `.lock_exclusive()` from the lock statement. Expected: FAIL, the racer finished before it blocked.
2. Merge the lock and the count into one statement. Expected: FAIL, B returns `Ok`.

Then run the test again without a mutation. Expected: PASS. Write the two results in the doc comment of the test.

- [ ] **Step 7: Commit** — `feat(iam): refuse to revoke the last admin of a node (SMA-932)`

---

### Task 4: The full gate graph

**Files:** only what a red gate needs.

- [ ] **Step 1:** Run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md`. Choose the bash as that file describes, and run the gates that need the other bash directly.
- [ ] **Step 2:** For each red target, read the cause with the diagnosis procedure in the root `CLAUDE.md`. Fix a real defect. Report a host artifact with its evidence, and do not change a gate for it.
- [ ] **Step 3:** Run the codegen drift check: `moon run contracts:generate --force && git status --short`. Expected: no change.
- [ ] **Step 4:** Commit fixes, if any.
