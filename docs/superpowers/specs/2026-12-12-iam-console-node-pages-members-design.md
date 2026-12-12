# IAM console: node pages, a Members page with roles, and BatchGetUsers (SMA-931)

Status: approved by Sven, 2026-12-12. Linear: SMA-931. Related: SMA-928 (user search, PR 608), SMA-930 (invite flow).

## 1. Intent

The org, team and project pages of the IAM console are hard to read. Each page puts the child
list, a create form, the member list and the manage forms on one long page. The member list shows
only the principal PRN.

A second problem came from the homelab test of 0.5.0. An admin added a new user with "Add member".
The new user then got "You do not have access". In IAM a membership gives no permission. Only a
role grant does. The console has no way to give a role, so an admin cannot fix this from the
console.

Sven wants the console to look like the team settings of Linear: a short overview with links, and a
separate Members page with the name, the email and the role of each member.

## 2. Goals

- G1. Each node page (org, team, project) becomes a short overview. It has a list of sections, and
  each section shows a short description, a count where one is known, and a link.
- G2. Each node has a Members page. It shows one row for each principal with a membership or a
  role grant at that node: the name, the email and the role badges.
- G3. The Members page has a search box (name or email), a role filter and "Add a member".
- G4. "Add a member" has a role menu. The default is "Member". The dialog makes the membership and
  gives the role.
- G5. Each row has a menu with "Change role" and "Remove".
- G6. A member with no role grant at the node shows "No role" with a warning sign. The role filter
  has a "No role" choice.
- G7. IAM gets a new call, `UserService.BatchGetUsers`, that returns users for a list of principal
  PRNs. It is scoped like the scoped `SearchUsers`.

## 3. Non-goals

- The CSV export of the Linear page.
- A view of the effective (inherited) access of a person.
- An invite flow or a user created before the first login (SMA-930).
- Names on the audit page, the dead-letter page or other pages. `BatchGetUsers` makes this
  possible later. It is a separate issue.
- A change to the Root "Users" directory page of SMA-928.

## 4. Anti-goals

- A removed member must not keep access through a grant at the same node (section 7.6).
- An org admin must not get the email of a user who is not in the scope of that admin (section 6).
- The page must not hide a principal that has access. A grant-only principal (for example the
  creator of an org, who gets `org_admin` and no membership) must appear on the Members page.

## 5. Approaches

The Members page needs the name and the email for each principal PRN. Two approaches were
considered (2026-12-12):

- **A. Add the name and the email to `ListMemberships`.** One SQL join, and the access rule of
  `ListMemberships` covers it. Only the member list gets better.
- **B. A new `BatchGetUsers` call.** Other pages (audit, grants, dead letters) can use it later.
  It needs its own access rule.

**Sven chose B**, because the other pages need it too, so it is built once now.

For the access rule of `BatchGetUsers`, two rules were considered:

- **(a) Scoped, like `SearchUsers`.** The caller names a scope and needs `ListMemberships` there.
  IAM returns only the users that are in that scope.
- **(b) A new `ReadUsers` action for `platform_admin` only.** An org admin then sees no names on
  their own Members page.

**Sven chose (a).**

For "Add a member", two choices were considered:

- **(1) The dialog has a role menu, with "Member" as the default.** It makes the membership and
  gives the role in one step.
- **(2) The dialog only adds the person.** The role is given later with "Change role".

**Sven chose (1)**, because with (2) every new member starts with no access.

## 6. IAM: `BatchGetUsers` (PR 1)

### 6.1 Contract

In `contracts/proto/paigasus/iam/v1/iam.proto`, `UserService`:

```proto
// Returns the users for a list of principal PRNs. Scoped like SearchUsers.
rpc BatchGetUsers(BatchGetUsersRequest) returns (BatchGetUsersResponse);

message BatchGetUsersRequest {
  string scope_prn = 1;                    // empty = Root
  repeated string principal_prns = 2;      // 1..200 entries
}
message BatchGetUsersResponse {
  repeated UserSummary users = 1;          // only the PRNs that resolve, in scope
}
```

`UserSummary` is the message of SMA-928 (`prn`, `email`, `display_name`, `status`).

### 6.2 Behaviour

- **Authorization comes first, before any other check**, as in `SearchUsers`
  (`application/user_directory.rs`):
  - An empty scope checks `SearchUsers` at Root. Only `platform_admin` holds it.
  - A set scope parses the PRN as a tenancy node and calls `resolve_and_authorize` with
    `ListMemberships` on the stored node. That check gives `NotFound`, `Forbidden` and
    `PrnMismatch`, as in `SearchUsers`.
- **Input limits.** The request must have 1 to 200 PRNs. Zero PRNs or more than 200 PRNs is
  `InvalidPagination`. A PRN that does not parse is `InvalidPrn` for the whole request. IAM
  removes duplicate PRNs before the query.
- **Result.** One `UserSummary` for each PRN that is a user in scope. IAM leaves out every other
  PRN with no error: an unknown principal, a service account, or a user outside the scope. So a
  caller cannot tell "not a user" from "not in your scope". The order of the result is not
  defined. The console joins by `prn`.
- **Status.** IAM returns users of every status, as `SearchUsers` does. The console shows a
  status other than active.
- **"In scope" means membership or role grant.** A user is in the scope of a node when that user
  has a membership **or a role grant** on the node or on a node below it. Section 4 requires
  this: a grant-only admin must show a name.
  - `ListMemberships` is the check. Every role that holds `ListMemberships` (`org_admin`,
    `team_admin`, `project_admin`) also holds `ListRoleGrants` at the same node. So the grant
    half shows the caller no principal that `ListRoleGrants` does not already show.
  - The SQL scope predicate becomes "membership EXISTS ... OR role_grant EXISTS ..." for the same
    node set. The grant table is `role_grant` (`adapters/persistence/pg_role_grants.rs`).
  - **The scoped `SearchUsers` changes to the same predicate in this PR** (builder call), so the
    picker finds a grant-only user too. `InMemoryUserDirectory` changes the same way. The
    parity tests cover both adapters.
- **No audit row**, as for `SearchUsers`.
- **Errors** use the existing `TenancyError` mapping of the user directory RPCs.

### 6.3 HTTP

`POST /v1/users/batch-get` with the body `{ "scope_prn"?, "principal_prns": [...] }`. The reply is
`{ "users": [UserSummaryDto] }`. Like `/v1/users/search`, it is not behind a capability.

### 6.4 Surfaces to update

- The proto and the generated Rust, Python and TS code (`moon run contracts:generate`).
- `adapters/grpc/users.rs`, `adapters/http/users.rs` and `dto.rs`.
- The port `UserDirectory` in `paigasus-iam-core/src/ports.rs`, `pg_user_directory.rs` and the
  in-memory fake in `application/fakes.rs`.
- Tests: `tests/http_authn.rs` (the new route returns 401 with no bearer),
  `tests/authz_enforce_toggle.rs` (the new route stays 403 when `enforce_tenancy=false`),
  `tests/grpc_users.rs`, `tests/http_users.rs`, and `tests/user_directory_pg.rs` (PG and parity).
- `CHANGELOG.md`. The call adds no `Action`, so the action count (66), the Cedar schema and
  `STARTER_POLICY_REVISION` do not change.

### 6.5 Release

PR 1 ends with an IAM release (0.6.0), with the manual steps of `docs/ops/RUNBOOK-containers.md`.
Sven tests it in the homelab before PR 2 merges. The console of PR 2 needs IAM 0.6.0.

## 7. Console (PR 2)

### 7.1 Routes

| Route | Content |
|---|---|
| `orgs/[org]` | Org overview |
| `orgs/[org]/general` | Rename, archive, restore (the content of `ManageSection`) |
| `orgs/[org]/members` | Members page |
| `orgs/[org]/teams` | Team list, "Create team" |
| `.../teams/[team]` | Team overview |
| `.../teams/[team]/general`, `/members`, `/projects` | as for the org |
| `.../projects/[project]` | Project overview |
| `.../projects/[project]/general`, `/members` | as for the org |

The overview is a list of rows, like Linear. Each row has an icon, a title, a one-line
description, a count on the right (when known) and a ">" link:

```
Paigasus                                     [Active]
paigasus
┌──────────────────────────────────────────────────────────┐
│ ⚙  General   Name, slug, archive                       > │
│ 👥 Members   Manage members and roles      3 members   > │
│ ▦  Teams     Teams in this organization    2 teams     > │
└──────────────────────────────────────────────────────────┘
```

- **Counts.** The members count comes from the Members loader (7.3). The children count comes
  from the first page of the list. If the page is full, the count shows "50+".
- **Hidden rows.** A row that the caller cannot open is not shown, from `mayI`: Members needs
  `ListMemberships` at the node. General is shown when the caller can rename, archive or restore.
- **`IAM_ACTIONS`** in `paigasus-console-core/src/authorize.ts` gets `ListMemberships` and
  `ListRoleGrants`, so that `mayI` can ask for them. This reverses the recorded decision in the
  comment at `authorize.ts:34-36` ("no page shows a control that depends on it"). Update that
  comment, `tests/unit/action-names.test.ts` and `ALL_ACTIONS` in the e2e `world.ts` in the same
  change.
- **Old URLs.** The old query parameters (`offset`, `moffset`) on the overview do nothing. The
  list routes keep `offset` paging.

### 7.2 Members page

```
Members                                         /orgs/<id>/members
[🔍 Search by name or email] [Role: All ▾]            [Add a member]
Name ↓              Email               Role
Sven Maschek        sven@…              [Org admin] [Agent admin]  ⋯
New User            new@…               No role ⚠                  ⋯
ci-bot              Service account     [Org member]               ⋯
```

- **Name cell.** The display name. A row with no `UserSummary` shows its PRN.
- **Email cell.** The email of a user. A row of kind service account (known from the loader,
  7.3) says "Service account". A user row with no `UserSummary` (for example a deleted user)
  says "Unknown user". The console never guesses the kind.
- **Badges.** One badge for each grant of the principal at this node. The label is a short name
  ("Org admin", "Team member", "Agent admin"). An unknown `role_key` shows the key as it is.
- **Status.** A user with a status other than active also shows a user-status badge, made with
  the new `Badge` component (7.8). `status-badge.tsx` is not usable: it shows the lifecycle of a
  tenancy node, not the status of a user.
- **The role filter** has the choices: All, each role key present on the page, and "No role".
- **Search.** A case-insensitive substring match on the name and the email of the loaded rows.
  It is a `q` search parameter and works on the server, in the loader.
- **Sort.** By name, A to Z (byte order of the lower-case name, then the PRN, as in
  `SearchUsers`). Service accounts come after users.
- **Paging.** 50 rows a page, with `offset` and the `Pager` component.
- **Empty states.** "No members" with no data. "No member matches" when a filter hides all rows.

### 7.3 Members loader

For a node:

1. `ListMemberships{node}`, once with `principal_kind` = user and once with `principal_kind` =
   service account. All pages, up to a cap of 1000 rows for each call.
2. `ListRoleGrants{scope_prn=node}`, once for each kind in the same way. All pages, up to a cap
   of 1000 grants for each call. This call needs the `iam.authz.cedar` capability and
   `ListRoleGrants` at the node.
3. Merge the lists into one row per principal PRN. A row keeps its kind (from the call that
   returned it), its membership id, if any, and its grants. IAM gives no other source of the
   kind: a user PRN and a service-account PRN have the same form, and `Membership` and
   `RoleGrant` carry no kind.
4. `BatchGetUsers{scope=node, principal_prns}` for the user rows only, in chunks of 200.
5. Filter (search, role), sort, page.

- **Above a cap.** If either cap is hit, the page shows a notice: "This list shows the first 1000
  members." That is a builder call. A larger node needs server-side paging, which is not part of
  this work.
- **Partial failures.**
  - Step 2 fails, or the capability is absent: the page shows the members with no role column, a
    notice "Roles are not available", and no role controls.
  - Step 4 fails: the rows show PRNs, and the page shows a notice.
  - Step 1 fails: the page error.

### 7.4 "Add a member"

A button opens a `Dialog` with:
- The existing `UserPicker` (search, exact email, or PRN for a service account).
- A role menu with "Admin" and "Member" for the level (`org_admin`/`org_member`,
  `team_admin`/`team_member`, `project_admin`/`project_member`). The default is "Member".

The server action runs `AttachMembership`, then `GrantRole`.

- **The membership exists already.** If `AttachMembership` answers that the membership exists,
  the action goes on with `GrantRole`. `GrantRole` is idempotent.
- **`GrantRole` fails.** The dialog stays open and shows: "The member was added, but the role was
  not given," with the `FormError` reference. After the next load, the row shows "No role ⚠".
- **No org membership.** A team or project needs an org membership first (`MissingOrgMembership`).
  The dialog shows that error with a plain text.
- **No capability or no permission.** If the cedar capability is absent, or `mayI(GrantRole)` is
  false, the dialog has no role menu and makes only the membership. The page notice of 7.3
  explains why.

### 7.5 "Change role"

The row menu ("⋯", `DropdownMenu`) opens a dialog with the Admin/Member menu. The action runs
`GrantRole` for the new role first, then `RevokeRole` for the old Admin/Member grant at this node.
This order never leaves the member with no access during the change.

- If the revoke fails, the member holds both roles. The dialog shows the error, and the badges
  show both roles.
- Other roles (for example `agent_admin`) do not change. Their badges are read-only.
- The item is shown only when `mayI(GrantRole)` and `mayI(RevokeRole)` are true at the node.

### 7.6 "Remove"

A confirmation dialog: "Remove <name> from <node>? This removes the membership and the roles at
this <level>. Roles on teams or projects below stay."

**Sven's decision (2026-12-12): "Remove" revokes every role at the node**, not only Admin and
Member, so that no access stays at the node. Roles such as `agent_admin`, `agent_host`,
`gateway_user` and `mcp_user` are revoked too.

- **`agent_host` is special.** An org admin can revoke it, but only a platform admin can give it
  again (`application/roles.rs:107`). So "Remove" is shown on a row with an `agent_host` grant
  only to a platform admin. The console finds a platform admin with `mayI(SearchUsers, ROOT)`.
  This is the `canSearchAll` signal of SMA-928, because only `platform_admin` holds `SearchUsers`
  at Root.
- **The dialog lists every role that it revokes**, by its badge label.

The action does these steps in order:
1. `RevokeRole` for every grant of the principal at this node.
2. `DetachMembership`, if the row has a membership. For an org, IAM also removes the team and
   project memberships below, as it does today.

If a step fails, the dialog shows the error, and the next load shows what is left. Grants on child
nodes are not removed (non-goal: inherited access). The dialog text says so.

### 7.6a Last-admin guard

**Sven's decision (2026-12-12): the console blocks an action that leaves a node with no Admin.**
IAM has no such guard. Adding one to IAM is not part of this work.

- **The Admin role of a level** is `org_admin`, `team_admin` or `project_admin`.
- **"Remove" is disabled** on a row that is the only holder of the Admin role at the node.
- **"Change role" to Member is disabled** for the same row.
- **The disabled item shows the reason:** "This is the only admin of this <level>. Make another
  member admin first."
- **The count comes from the grants that the loader got (7.3).** If the loader has no grant data
  (7.3, partial failures), the console has no role controls at all, so the guard has nothing to
  protect.
- **The server action checks again before it writes.** It calls `ListRoleGrants{scope_prn=node,
  role_key=<admin>}` and refuses with a form error when the target is the only holder. A race
  between two admins can still pass both checks. IAM does not prevent it yet. SMA-932 closes it in IAM. It is a known
  residual.
- **Own row.** When the caller changes or removes their own row, the dialog shows a warning: "You
  will lose your access to this <level>." The action is not blocked, unless the guard above
  applies.

### 7.7 Server actions and tests

- **Server actions** follow the existing rules: `iamClientsForAction()`, zod input, no `mayI`, and
  `revalidatePath`. `tests/unit/actions-structure.test.ts` enforces them.
- **Unit tests.** The members merge, filter, sort and page logic, as pure functions. The dialogs.
  The badge labels.
- **Integration tests** (fake IAM). Each loader path, the partial failures of 7.3, and the two-step
  actions with a failing second step.
- **E2E.** One spec for the overview, the members page and "Add a member" with a role.
- **The kind cluster.** It cannot test the non-Root scoped path (SMA-928 ruling R12). The cluster
  specs keep the Root path.

### 7.8 UI components

- `@paigasus/ui` has `Dialog`, `DropdownMenu`, `Table`, `Pager`, `EmptyState` and `Combobox`. It
  has no badge and no card.
- PR 2 adds a `Badge` component and a settings-list component (the overview rows) to
  `@paigasus/ui`, written by hand (the shadcn CLI is not usable, see `ts/CLAUDE.md`).

## 8. Constraints

- Every source file has the SPDX header. Copy in the console uses ASD-STE100 style.
- `forbidden()`, `mayI` (fails open, cosmetic only) and the correlation reference work as now.
- The Tailwind `@source` rule for `@paigasus/ui` (ts/CLAUDE.md) covers new components.
- Two PRs. Linear closes an issue when the first PR that names it merges. So PR 1 gets its own
  Linear sub-issue of SMA-931 (SMA-933), with its own branch `feature/sma-933-...`. PR 2 uses the SMA-931
  branch. This spec is committed on the SMA-931 branch and merges with PR 2. PR 1 links to it
  by path.

## 9. Left to the builder

- The icon set and the exact Tailwind classes of the overview rows and badges.
- The names of the new functions and files.
- Whether the merge and page logic lives in `orgs/members.ts` or in a new shared module for the
  three levels (one module is preferred).
