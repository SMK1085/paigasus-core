# SMA-932: IAM refuses to revoke the last admin of a node

Linear: SMA-932 (related: SMA-931, the console guard). Size: a small change.

## Intent

An org admin can revoke the last `org_admin` grant of an org. After that, only a platform admin
can manage the org. The same holds for `team_admin` and `project_admin`. The console guard of
SMA-931 does not cover a direct API call, and two admins that act at the same time can both pass
it. IAM must hold the rule itself.

## Goals

1. `RevokeRole` refuses to remove the last active admin of a node. The check and the delete are in
   one transaction, and two concurrent revokes cannot both pass.
2. The refusal has its own reason, `last-admin`, on gRPC and on HTTP.
3. The IAM console has a clear text for this reason.

## Non-goals

- No guard controls or Members page in the console. SMA-931 owns them.
- No guard for `platform_admin` or for any role that is not one of the three admin roles.
- No rule that a node must have an admin. A new team or project starts with no direct admin.
- No change to membership detach. It does not touch grants.

## Anti-goals

- The guard must not block the archive of a compromised service account.
- The refusal must not tell an unauthorized caller how many admins a node has.

## The rule

**Admin role of a node:** `org_admin` at an organization, `team_admin` at a team, `project_admin`
at a project. Each role can be granted only at its own node kind.

**Active admin:** a principal with `principal.status = 'active'` that holds the admin role at that
exact node. Users and service accounts both count. An inherited admin does not count: an org admin
is not a `team_admin` of the teams below.

`RevokeRole` of an admin-role grant returns `last-admin` when both are true:

- the holder of the grant is active, and
- no other active principal holds the same role at the same node.

So the grant of a disabled principal can always be revoked: it does not remove an active admin.

"Active" means `principal.status`. It does not mean that the principal can sign in (see "Other
paths").

**Two consequences of D1:**

- **The first direct admin of a team or project is permanent.** A new team has no direct admin. After
  somebody grants `team_admin`, the holder can be replaced, but the team cannot go back to zero.
- **Containment of a compromised last admin needs more than one step.** Stop the access first:
  archive the service account, or unlink every identity of the user. Then grant the role to another
  principal. Then revoke the compromised grant. Do not grant first: the compromised admin can revoke
  the new grant, and your revoke then gets `last-admin`. `docs/ops/RUNBOOK-observability.md` has the
  steps.

## Decisions

| # | Decision | By |
|---|---|---|
| D1 | Nobody bypasses the guard, also not a platform admin. To replace the last admin, grant the role to another principal first. To retire an org, archive it. | Sven, 2026-12-12 |
| D2 | Approach A: lock the node row. | Sven, 2026-12-12 |
| D3 | Archived nodes get no special case. The authorization policy already refuses `RevokeRole` there with `forbidden`. Only a race with an archive, or a stale cached decision, brings an archived node to the guard. The guard then applies as on an active node. | proposal, not disputed |
| D4 | Only active principals count. Users and service accounts both count, so one service account alone can satisfy the rule. | proposal, not disputed |
| D5 | Service-account archive is a recorded exception (below). | proposal, not disputed |
| D6 | The guard is a new port, not a method of `RoleGrantStore`. That trait has eleven implementations, ten of them test fakes. | builder |
| D7 | A refusal writes no event and no audit row, the same as `node-archived`. | builder |

## Other paths that remove an admin

| Path | Result |
|---|---|
| Service-account archive | **Exception.** It disables the principal and keeps the grant. It is the way to stop a compromised account, so it must always work. It can leave a node with no active admin. A platform admin, or an admin of a higher node, then grants the role again. |
| Service-account archive at the same time as a revoke | **Residual of the same exception.** The archive does not take the node lock. |
| Org, team or project archive | No grant is deleted. Restore brings the same admins back. |
| Membership detach | No grant is deleted. Grants do not depend on membership. |
| Unlink of a user's last sign-in identity | **Exception.** The principal stays active and still counts. Only a platform admin can do it. |
| Revoke or expiry of the last API key of a service account | **Exception.** The account stays active and still counts. A key must always be revocable. |
| `RoleGrantStore::revoke` (one-shot) | It has no production caller. Its doc gets a note that it does not run the guard. |
| User disable or delete | No such use case exists. A future one must decide this rule again. |
| Cascade delete through foreign keys | Only manual SQL can cause it. Out of scope. |

## Approaches

- **A. Lock the node row, then count, then delete (chosen).** Rename and archive already lock this
  row. It always exists, so there is always one thing to lock. Cost: a revoke of an admin role and
  any other transaction that locks or references the same node wait for each other for a short time.
  These are rename, archive, and inserts of grants, memberships, child nodes and service accounts.
  Benefit: a revoke waits for a grant that is not yet committed, and then counts it.
- **B. Lock the admin grant rows of the node.** It does not touch the node row. It is correct only
  with a fixed lock order, and it depends on how Postgres checks a row again after a wait. It is
  harder to prove.
- **C. A database trigger.** It also covers manual SQL. It puts a business rule in SQL, and it
  needs a special case for the cascade delete of a node.

## Design

**Order in `RoleService::revoke`:** find the grant, authorize (both as today), begin the
transaction, run the guard if the role is an admin role, delete, write the event and the audit
row, commit, bump. The guard runs after the authorization, so an unauthorized caller gets
`forbidden`. On a refusal the service drops the transaction and returns `TenancyError::LastAdmin`.

**Port** (`paigasus-iam-core`, `authz::ports`):

```rust
#[async_trait]
pub trait LastAdminGuard: Send + Sync {
    /// Locks the grant's node until `tx` ends. Then reports if the revoke of `grant` removes the
    /// last active holder of its role at that node. `false` for a role that is not the admin role
    /// of the grant's node kind, for a Root scope, and for a grant or node that no longer exists.
    /// Needs READ COMMITTED: under REPEATABLE READ the count uses the old snapshot.
    async fn removes_last_admin_in(&self, tx: &dyn Transaction, grant: &RoleGrant) -> Result<bool, AuthzError>;
}
```

A pure function beside the role catalog takes the role key and the node kind, and says if the role is
the admin role there. The store accepts an admin role at Root, so the kind matters. `RoleServiceDeps` gets
one new field for the port.

**Postgres adapter** (`PgRoleGrantStore`), two statements:

1. Lock the `organization`, `team` or `project` row with `lock_exclusive()`, as rename and archive do.
2. In a **new** statement, read whether the grant still exists with an active holder, and whether
   another grant with the same scope column (`scope_org_id`, `scope_team_id` or `scope_project_id`)
   and `role_key` has an active holder. The count and the lock then use the same node id.

The two statements must stay separate. In READ COMMITTED, a statement that waits for a lock keeps
its old snapshot for the count. The second statement sees the commit of the first revoke. This is
the rule in `rs/CLAUDE.md`, "Postgres fences". The scope columns have indexes (m0004). No migration is
necessary. IAM does not set an isolation level, so it uses the database default, READ COMMITTED. The
port doc records this assumption.

If the grant is already gone, the guard reports `false` and the revoke stays an idempotent success.

**No deadlock (from code reading, not measured):** a revoke locks one node row and then its own,
already committed, grant row. `GrantRole` inserts a grant row and then takes a key-share lock on the
node row, so it uses the opposite order. No cycle follows: the revoke never waits for the new row of
that insert. A duplicate insert that waits for the deleted row does not hold a node lock yet. A test
covers a concurrent grant and revoke.

**Error:** `TenancyError::LastAdmin`, code `last-admin`, class `Precondition`: gRPC
`FAILED_PRECONDITION`, HTTP 409, not retryable. Message: "this grant is the last admin of the node;
grant the role to another principal first".

**Reason registry:** `ERROR_REASON_LAST_ADMIN = 70` in `error.proto`, the generated Rust, Python and
TypeScript code, the `EXPECTED_REASONS` list, the SDK presentation table (`from-transport`), and the
three count assertions (125 becomes 126). A comment on `rpc RevokeRole` names the refusal.

**Console:** one `FORM_REASON_COPY` entry: "This is the only admin here. Give the admin role to
someone else first." No IAM console page calls `RevokeRole` yet, so a user sees the text only after
SMA-931. SMA-931 also owns the last-admin refusal in the shared fake IAM (`dev-world.ts`). The console
counts all grants, and IAM counts only active holders. If they disagree, IAM decides and the console
shows this text.

## Tests

Postgres (Docker):

- The last active admin is refused at an org, a team and a project. The grant, the outbox and the
  audit log do not change.
- With two active admins, the first revoke passes and the second is refused.
- **Race:** transaction A runs the guard and the delete for admin 1 and stays open. Task B calls
  `RoleService::revoke` for admin 2. The test waits until B is blocked by A
  (`expect_racer_blocked` in `tests/support/race.rs`), commits A, and expects `last-admin` from B.
  The test must fail for two mutations: the lock removed, and the two statements merged into one.
- A concurrent grant and revoke at one node both finish, with no deadlock.
- A second holder that is disabled does not count. The grant of a disabled holder can be revoked.
- A different role, or the same role at another node, does not count.
- A non-admin role can be revoked with no other holder.
- A revoke of a grant that is already gone stays a success.

Unit and transport:

- A seeded `platform_admin` as the actor is refused too (D1). This is a Postgres test with the real
  authorizer.
- An unauthorized actor gets `forbidden`, and the guard is not called.
- An admin role at Root gives `false`.
- gRPC gives `FAILED_PRECONDITION` with reason `last-admin`. HTTP gives 409 with code `last-admin`.
- `formMessage` gives the new text for `last-admin` (`tests/unit/error-copy.test.ts`).

The code `last-admin` is spelled only in `application/error.rs` under `src/`, or
`repo:error-code-single-site` fails. The two test builders of `RoleServiceDeps` (`roles.rs`,
`authz_bootstrap.rs`) get the new field.

## Rollout

During a rolling update, an old replica does not have the guard. No configuration and no migration
are necessary. An old console build shows its generic conflict text.

## Left to the builder

Names of private helpers, the exact SQL text, and how the tests are divided between files.
