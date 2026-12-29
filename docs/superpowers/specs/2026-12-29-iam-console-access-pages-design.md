# IAM console: roles, policies and user detail

- **Date:** 2026-12-29
- **Base:** `main` at `c2fcd4f3`
- **Status:** Draft for the owner. "Open decisions" at the end lists what only the owner can decide.
- **Position:** project 2 of the console work. The page frame of 2026-12-28
  (`2026-12-28-sma-1093-console-nav-frame-cards-design.md`) and the UI patterns of 2026-12-29
  (`2026-12-29-sma-1107-console-ui-patterns-design.md`) bind these pages.

Text marked **(owner)** is a decision of the owner. Each other choice is a call of the author, and the
owner can change it.

Path short forms: `CORE/` = `rs/crates/libs/paigasus-iam-core/src/`, `SVC/` =
`rs/crates/services/paigasus-iam/src/`, `IAM/` = `ts/apps/iam-console/`, `CC/` =
`ts/packages/paigasus-console-core/`, `PROTO` = `contracts/proto/paigasus/iam/v1/iam.proto`.

## Why

- The IAM console has organizations, users, audit and dead letters. The owner said: "IAM has only
  organizations and users and lacking roles" and "also iam admins should be able to manage policies".
- IAM has 17 system roles. No page says what a role permits. No page shows who is platform admin.
- An operator changes a Cedar policy with `curl` (`docs/ops/RUNBOOK-observability.md`, the policy
  `disable-identity-link-writes`).
- The Users page is a table with no link. Nobody can see the access of one person in one place.

## Goals

**Step 1 (owner): platform administrator only, with the IAM calls that exist today.**

1. A roles page: each system role, what it permits, where it can be granted.
2. A policies page: list, view, create, edit and delete.
3. A user detail page: profile, identities, memberships, role bindings.

**Step 2 (owner): changes in IAM.**

4. `ListRoles`, policy revisions with a lost-update guard, and organization-subtree filters.
5. The role pages and the user detail then open for organization administrators, inside their
   organization only.

## Non-goals

- **Policies owned by an organization (owner: a separate later issue).** It needs an owner column on
  the policy, a rule that such a policy acts only on resources in the subtree of its owner, a check that
  it cannot widen a right above that owner, and new actions for organization administrators. Today a
  policy is platform-wide, and nothing limits its scope. This document designs nothing for it.
- Custom Cedar policies for anyone but Root **(owner)**, in both steps.
- Custom roles. A role is code (`CORE/authz/roles.rs`), and `GrantRole` refuses an unknown key.
- Tool policy sets, floor, held versions and recompile. See "Tool policies".
- Sessions. IAM has no session object, and no call lists the sessions of a user.
- Disable, archive or delete a user. No call exists. The page shows the status and cannot change it.
- Audit filters in the console, and a list of the service accounts of all owners.

## Anti-goals

The work fails if one of these is true, also when all tests pass.

- A page shows a right that IAM does not enforce, or hides a part of the list with no notice.
- An organization administrator learns from a page that a person has access outside their organization,
  or that a principal exists there.
- A page makes one call for each role, grant, membership or node in a list.
- A page answers 200 where IAM refused the read. No `loading.tsx`, no Suspense boundary above a page.
- The console can save a policy that stops the policy reload of IAM (see the next section).
- A secret is on a page: no token, no API key, no key hash.

## Constraints from the code

| Fact | Source |
|---|---|
| 17 system roles. 18 system policies: one template for each role, and `forbid-archived-writes` | `CORE/authz/roles.rs` (`system_roles`, `STARTER_POLICY_IDS`) |
| Scope kinds are not on the wire. The description and the action list are, as template description and Cedar text | `ListPolicies` |
| `PutPolicy` is an upsert with no expected version. It refuses the 18 system ids | `SVC/adapters/persistence/pg_policies.rs` |
| `ListPolicies`, `PutPolicy`, `DeletePolicy`, `RetireSystemPolicy` check Root. All of them, and the grant calls, need `iam.authz.cedar` | `SVC/application/policies.rs`, `SVC/adapters/grpc/authz.rs` |
| `ListRoleGrants` needs a principal, a scope or `agent_org_prn`. The scope match is exact. A request with only a principal returns all rows | `SVC/application/roles.rs` |
| `BatchGetUsers` is the only read of a user by PRN. A PRN out of scope is left out with no error | `PROTO`, `UserService` |
| A project PRN has no team id, and the project page needs one | `CC/src/scopes.ts` |
| `FormError` never shows the message of IAM. It shows its own text for a reason | `IAM/app/_components/form-error.tsx` |

### A policy that IAM accepts can stop IAM

This was not in the research. It decides the order of the work.

`PutPolicy` validates with `PolicySet::from_str` (`CORE/authz/schema.rs`). The policy load compiles with
`Policy::parse` or `Template::parse` (`CORE/authz/engine.rs`). The two do not accept the same text.
Measured on this base with a temporary test that called both functions:

| Source sent as | `validate_policy` | `PolicyEngine::compile` |
|---|---|---|
| `static`, one statement | accepts | accepts |
| `static`, two statements | accepts | **fails** |
| `static`, empty text or only a comment | accepts | **fails** |
| `static`, with `?principal` or `?resource` | accepts | **fails** |
| `template`, with no slot | accepts | **fails** |
| `static`, `forbid(principal, action, resource);` | accepts | accepts |

The effect of a failed compile, read from the code and not run:

- Each replica keeps its last snapshot (`SVC/adapters/authz/cedar_authorizer.rs`). No later grant,
  revoke or policy change has an effect, for all tenants.
- A restart of IAM fails, because the first load is fatal (`SVC/adapters/http/mod.rs`,
  `PolicySnapshot::new`). The repair is then SQL.

Two more hazards come from correct Cedar text:

- A wide `forbid` also refuses `DeletePolicy` for Root. Nobody can then delete it by API.
- A later release can add a role whose key is the id of a custom policy. IAM then refuses to boot
  (`StarterPolicyIdCollision`, `SVC/application/bootstrap.rs`).

So an IAM fix comes before the create and edit forms. See "IAM fix before the policy forms".

## Approaches

- **A. Console first, then IAM (selected, owner).** Root gets all three pages early. The cost is a small
  copied table of scope kinds, and a race that the console can only make smaller.
- **B. IAM first.** No copied table and no race, but no page until the proto, the store and a release
  exist. The page work would then also find the contract faults late.
- **C. All at once.** One large change across proto, Rust and console. It cannot be reviewed or tested in
  parts.

One exception to "console only" in step 1: the IAM fix above. It adds no call and no proto change.

## Design

### 1. Navigation

| Group | Label | Path | Shown when |
|---|---|---|---|
| Directory | Organizations, Users | as now | as now |
| **Access** (new) | Roles | `/iam/roles` | `iam.authz.cedar`, and `ListPolicies` at Root |
| **Access** | Policies | `/iam/policies` | the same |
| Administration | Audit, Dead letters | as now | as now |

- The two entries share one question, `mayI('ListPolicies', ROOT_PRN)`. That is one more IAM call for
  each console render. `ListPolicies` goes into `IAM_ACTIONS` (`CC/src/authorize.ts`).
- A user who is not Root sees neither entry in step 1. `mayI()` fails open, so during an IAM outage the
  entry can show, and IAM then refuses the page. That is the same as for Audit now.
- A typed URL is a user action. The page calls IAM, and a refusal gives 403. Without the capability the
  page is a 404. With a degraded IAM it shows the degraded view, as the Audit page does.
- These pages are platform level, so they do not use `orgSuffix`. In step 2 the organization gets a
  **tab** "Roles", because IAM shows the parts of an organization as tabs.
- Breadcrumbs: `Roles / Org admin`, `Policies / disable-identity-link-writes`,
  `Users / Ada Lovelace`.
- Tool policies get no entry.

| Page | Path |
|---|---|
| Role | `/iam/roles/[role]`, the role key |
| Policy: view, new, edit | `/iam/policies/detail?id=…`, `/iam/policies/new`, `/iam/policies/edit?id=…` |
| User | `/iam/users/[user]`, the principal UUID |

The policy id is in the query because IAM puts no limit on its characters. A `/` in a path segment is
not safe through the proxies.

### 2. Roles page (step 1)

```
Roles
┌ System roles ────────────────────────────────────────────────────────────┐
│ Paigasus defines these roles. You cannot change them.                    │
│ Role                Can be granted on          Actions   Description     │
│ Platform admin      Platform                   All       Full platform … │
│ Org admin           Organization               44        Manage an org … │
│ Gateway user        Organization, team, proj.  2         Invoke models … │
└──────────────────────────────────────────────────────────────────────────┘
```

The table loads completely, so its headers sort. The filter shows, because 17 is more than 10 rows.

```
Org admin                                                org_admin
┌ Details ─────────────────────────────────────────────────────────────────┐
│ Description · Can be granted on                                          │
└──────────────────────────────────────────────────────────────────────────┘
┌ Actions (44) ────────────────────────────────────────────────────────────┐
│ ArchiveOrganization   ArchiveProject   AttachMembership   …              │
│ A custom policy can permit or forbid more. See Policies.                 │
└──────────────────────────────────────────────────────────────────────────┘
┌ Who has this role ───────────────────────────────────────────────────────┐
│ Root roles: table  Name │ Email │ Principal                              │
│ Other roles: "Open the Members page of an organization, a team or a      │
│ project and filter by this role."                     [Organizations]    │
└──────────────────────────────────────────────────────────────────────────┘
```

**Source of the actions.** Two options:

| Option | Failure mode |
|---|---|
| Copy the action lists into the console, with a drift test | The console and IAM have different versions. The page then shows rights that this IAM does not enforce, with no sign. Each role change also needs a TypeScript change |
| **Parse the template text of `ListPolicies` (selected)** | The text has a new form. The parser sees it, and the page shows the Cedar text and "The console cannot read the action list." |

The second failure is visible, and the first is not. The text comes from one function
(`template_source`), so the parser accepts exactly its two forms: the whole text with one action list,
and the `platform_admin` text with no list. It is not a Cedar parser. A unit test reads `roles.rs` as
text and holds the parser to that format string, as `role-table.test.ts` does for the role table.

**Label and scope kinds** come from a console table, because no call gives them. The table extends
`ROLE_LABELS` and `GRANTABLE_ROLES` with Root and Agent. The test that holds it to `system_roles()`
exists and is extended. A role that the table does not know shows its key, "Unknown" for the scope, and
the rest from IAM.

**Who has this role.**

- Four roles have only Root as scope: `platform_admin`, `tool_policy_reader`,
  `model_credential_resealer` and `agent_gateway`. `ListRoleGrants(scope = Root, role_key)` gives the
  complete answer in one page of 50, and one `BatchGetUsers` gives the names. A principal that is not a
  user shows as "Service account" with its PRN.
- For the 13 other roles, no call gives a complete answer without one call for each node. This part
  moves to step 2.

**Grant and revoke.** The role page is read-only. The Members pages keep that work. No page grants or
revokes a Root role, and step 1 does not add it: IAM does not protect the last `platform_admin`
(`is_admin_role_at` covers only organization, team and project).

**Empty and error states.** No holder: `EmptyState` "Nobody has this role". A failed holders read is a
section error, and the page stays. A failed `ListPolicies` is a page error. An unknown role key is a 404.

### 3. Policies page (step 1)

```
Policies
┌ Custom policies ─────────────────────────────────────── [Create policy] ─┐
│ These policies change access on the whole platform.                      │
│ Id                              Kind     Description                     │
│ disable-identity-link-writes    Static   Identity-link writes are off    │
└──────────────────────────────────────────────────────────────────────────┘
┌ System policies ─────────────────────────────────────────────────────────┐
│ Paigasus maintains these policies. You cannot change them.               │
│ Id                              Kind      Description                    │
│ forbid-archived-writes          Static    Forbid every write action …    │
│ org_admin                       Template  Manage an organization …       │
└──────────────────────────────────────────────────────────────────────────┘
```

- One bounded read of `ListPolicies` (`lib/bounded-read.ts`, at most 1000 rows) fills both cards. Both
  tables sort. A cut list shows a notice, and the page then offers no create.
- No custom policy: `EmptyState` "No custom policies", with the create button in the card header.
- The page has one sentence on tool policies: "Tool policies control the tools of agents and models.
  They are separate."

**Detail page.** Header: the id, a badge "System" or "Custom", and for a custom policy the buttons "Edit"
and "Delete". Cards: "Details" (kind, description) and "Policy text", a `<pre>` that the keyboard can
scroll. A role template links to its role page. No page shows dates or an author, because the proto has
none.

**Create and edit.** One form: id (create only), description, policy text.

- The editor is a native `<textarea>` with a monospace font. The gateway playground and the agent memory
  editor use one already. No workspace has a code editor package. A policy is short, and an editor
  package adds a large client bundle for colour only.
- The console creates only the kind `static`. A custom template has no effect, because a grant links only
  role templates. An existing custom template can be viewed and deleted, not edited.
- A new id matches `custom-[a-z0-9-]{1,56}`. The prefix prevents a collision with a later role key. An
  existing custom policy with another id can still be edited.
- The command changes CRLF to LF before it compares or sends, because a browser form can send CRLF.
- The console refuses an empty text and a text with `?principal` or `?resource`. It does not try to
  count statements. IAM does that after the fix.
- Below the field: "One policy, one statement. IAM checks the text when you save."

**Known hazards, and how step 1 lives with them.** Before each write, the command reads `ListPolicies`
again:

| Write | Refused when | What stays open until step 2 |
|---|---|---|
| Create | the id exists: "A policy with this id exists." | A second create between the read and the write. `PutPolicy` then overwrites it |
| Edit | the policy is gone, or its text, description or kind is not what the form loaded: "The policy changed since you opened it." The typed text stays | A save by another person between the read and the write |
| Delete | the same comparison | The same |

The race is some milliseconds, not the time that a person edits. The documentation of the page says that
it exists. If the answer to a write is lost, the form says "IAM may have saved the policy" and offers a
link to the policy. It does not send the write again.

**Validation errors.** IAM sends one text. For the reason `policy-invalid` only, the form shows this text
in a `<pre>` below its own sentence. It is an exception to the rule that a form does not show the message
of IAM: the text describes what the user typed, and without it the user cannot correct it.

**Confirm.** Save and delete use `ConfirmDialog`.

- Save: "Save custom-x? The policy acts on the whole platform immediately." If the text has the word
  `forbid`, one more line: "A forbid also applies to platform admins. A wide forbid can lock out everyone,
  you included. The repair is then a change in the database."
- Delete: "Delete custom-x? Requests that only this policy permits are refused. Requests that this policy
  forbids can be permitted."
- After success: a toast, then the detail page (save) or the list (delete).

**Preview of the effect.** Not possible with the calls that exist. `IsAuthorized` answers one question
against the saved policies only. IAM has no dry run and no call that lists the affected requests. The page
does not show an estimate.

**Retire a system policy: out of step 1.** `RetireSystemPolicy` acts only on a system row that the code
does not define any more, and it refuses the 18 current ids. A usual platform has no such row. The console
marks a system policy that its own table does not know with the badge "Not known to this console". That
can also be a newer IAM, so the console offers no action. The runbook stays the way to do it.

### 4. IAM fix before the policy forms (Rust, no proto change)

1. `PutPolicy` compiles the document as the policy load does, with its kind and its id, before it writes.
   Each row in the table above that says "fails" becomes `policy-invalid`.
2. The schema validation error becomes readable text: one line for each error. Now it is the debug output
   of a Rust structure.
3. A write that would take away the caller's own right to `PutPolicy` or `DeletePolicy` at Root is refused.
   IAM compiles the policy set with the change and decides the two questions for the caller. The refusal
   uses `policy-invalid` with a clear text, so no new error reason is necessary. The rule applies to put
   and to delete. This part is an open decision.

The fix also protects `curl` and the HTTP twin. A bad row that already exists is not repaired by it. The
release note tells the operator how to find such a row before the upgrade.

### 5. User detail page (step 1)

```
Ada Lovelace                                                       Active
ada@example.com
┌ Profile ─────────────────────────────────────────────────────────────────┐
│ Name · Email · Status · Principal · Created                              │
└──────────────────────────────────────────────────────────────────────────┘
┌ External identities ─────────────────────────────────── [Link identity] ─┐
│ Issuer                     Subject        Linked           [Unlink]      │
└──────────────────────────────────────────────────────────────────────────┘
┌ Roles ───────────────────────────────────────────────────────────────────┐
│ Platform                 Platform admin                                  │
│ Acme                     Organization: Org admin               [Members] │
│                          Team 3f2a…: Team admin                [Members] │
│                          Agent 77c1…: Agent user                         │
└──────────────────────────────────────────────────────────────────────────┘
┌ Memberships ─────────────────────────────────────────────────────────────┐
│ Organization             Node                          Since             │
└──────────────────────────────────────────────────────────────────────────┘
```

| Section | Call | Right at Root |
|---|---|---|
| Profile | `BatchGetUsers(scope empty, [prn])` | `SearchUsers` |
| Identities, created | `FindUserByEmail(email of the profile)` | `GetUser` |
| Roles | `ListRoleGrants(principal)`, all rows | `ListRoleGrants` |
| Memberships | `ListMemberships(principal)`, bounded read | `ListMemberships` |
| Organization names | `ListOrganizations`, bounded read | `ListOrganizations` |

- `BatchGetUsers` runs first. No user in the answer gives a 404, also for the UUID of a service account.
  The four others run in parallel. Each failure is a section error, not a page error.
- `FindUserByEmail` finds by email, so the page compares the PRN of the answer with the PRN of the page.
  If they differ, the section shows "Not available".
- Roles are grouped by organization. The group comes from the PRN. A team, a project or an agent shows its
  type and the first characters of its id, with the full PRN in the title. Names need one call for each
  node, so they come in step 2.
- "Members" links to the Members page of the organization or the team. A project row links to its
  organization, because the PRN has no team id.
- The page has no grant and no revoke. The Members pages do that.
- One line under the roles: "Custom policies can also permit or forbid access."
- **Service accounts:** no section. An account belongs to a node, not to a user, and no call filters by
  creator.
- **Sessions:** no section. The page does not mention them.
- Empty states: "No external identity. This person cannot sign in.", "No roles", "No memberships".

**Identity writes.** All three (link, unlink, change email) are in step 1, as the last pull request.
The runbook needs link and unlink together to repair a sign-in. Each form has a required reason of 1 to 500
characters, which IAM stores in the audit log. Each write has a `ConfirmDialog`:

- Link: "Anyone who signs in with this identity becomes Ada Lovelace, with all of these roles." The
  issuer is a text field, and IAM refuses an issuer that is not configured.
- Unlink: for the last identity, "Ada Lovelace cannot sign in after this."
- IAM refuses to unlink the identity of the caller, and the form shows that text.
- Each button shows on `mayI` for its own action at Root. A platform with the custom policy
  `disable-identity-link-writes` then shows no button.

**Links to this page.** The name in the Users table. The name of a person in a member list, only when the
loader already knows that the caller can search all users (`canSearchAll`). It adds no call.

### 6. Tool policies

- What exists now: the tool grant panel, for a team and a project in the IAM console and for an API key in
  the gateway console. No console shows the policy set of an organization, its settings, the catalog, the
  platform floor, held versions or the recompile. Operators use HTTP or gRPC.
- This project adds nothing, apart from the sentence on the policies page. There is no page to link to.
- Reason: tool policies are another system, with their own language, versions and modes. They belong to
  the organization that owns the tools, and the gateway enforces them. A screen for them is a project of its
  own, in the gateway console beside Models. IAM has almost all the calls for it.

### 7. Step 2 contracts

All changes are additive. No field changes its number or type, so `buf breaking` passes. An older IAM
ignores an unknown field and can then answer a wider question than the console asked. So each group has a
**capability**, and the console sends the new fields only when IAM reports it. Without it, the console
keeps the step 1 behaviour.

No new Cedar action is necessary, so `STARTER_POLICY_REVISION` does not change.

| Call | Right | Who has it with the system roles |
|---|---|---|
| `ListRoles` | a valid bearer | everyone who is signed in |
| `ListRoleGrants` with `org_subtree_prn` | `ListRoleGrants` at that organization | Root, `org_admin` |
| `ListMemberships` with `org_subtree_prn` | `ListMemberships` at that organization | Root, `org_admin` |
| `GetPolicy`, `ListPolicyRevisions` | `ListPolicies` at Root | Root |
| `PutPolicy`, `DeletePolicy` | as now | Root |

`ListRoles` needs no action because the role catalogue is public source code and holds no data of a
tenant.

#### 7.1 Roles and access (capability `iam.authz.access`)

```proto
enum RoleScopeKind { ROLE_SCOPE_KIND_UNSPECIFIED = 0; /* ROOT, ORGANIZATION, TEAM, PROJECT, AGENT */ }
message Role {
  string key = 1;
  string description = 2;
  repeated RoleScopeKind scope_kinds = 3;
  repeated string actions = 4;      // wire names; empty when all_actions is true
  bool all_actions = 5;             // platform_admin
  bool needs_platform_admin = 6;    // agent_host: a grant also needs GrantRole at Root
}
message ListRolesRequest {}
message ListRolesResponse { repeated Role roles = 1; }  // not paged: a small list from code

message NodeLabel {
  string name = 1;                  // empty for an agent: IAM stores no agent
  string parent_team_prn = 2;       // set for a project
}
// RoleGrant:              google.protobuf.Timestamp created_at = 5;  NodeLabel scope_label = 6;
// Membership:             NodeLabel node_label = (next free number);
// ListRoleGrantsRequest:  string org_subtree_prn = 8;
// ListMembershipsRequest: string org_subtree_prn = 6;   // outside the oneof
```

`org_subtree_prn` on `ListRoleGrants`:

- It matches a grant at the organization, at each team and project of it, and at each agent of it
  (`scope_agent_org_id`). It never matches a grant at Root.
- It excludes `scope_prn` and `agent_org_prn`. It is AND-ed with `principal_prn`, `role_key` and
  `principal_kind`. Paging is by offset, 50 by default and 200 at most, in the order that exists.
- A request with only `role_key` is an error now. It becomes a list of all grants of that role, with the
  check at Root. The role page of Root uses it.

`org_subtree_prn` on `ListMemberships`: it is AND-ed with the principal filter, and it is also valid
without the `oneof`. The check is then at the organization, not at Root. With `node_prn` it is an error.

**No leak.** These rules are part of the contract, and each has a test:

- A principal with no row in the subtree gives an empty list. An unknown principal gives the same empty
  list. `ListRoleGrants` answers `not-found` or `prn-mismatch` for a principal filter now. The subtree path
  must not, because the difference tells the caller that a principal exists.
- IAM resolves the organization from its stored row before the check, as `SearchUsers` with a scope does.
- `scope_label` is filled only when the check was at Root or at an organization, not when a caller lists
  its own grants. A caller can hold a role at a node that it cannot read.
- One limit stays. A custom policy can permit `ListRoleGrants` on an organization and not on its teams. The
  subtree list then shows the team grants. Only Root can write such a policy.
  `SVC/adapters/persistence/pg_user_directory.rs` records the same limit for the user search.

#### 7.2 Policy revisions (capability `iam.policy.revisions`)

```proto
// Policy (output only; IAM ignores them in a request):
//   uint64 version = 6;            // 0 for a system policy
//   paigasus.common.v1.AuditMetadata audit = 7;
// PutPolicyRequest:    optional uint64 expected_version = 2;
// DeletePolicyRequest: optional uint64 expected_version = 2;

message GetPolicyRequest  { string policy_id = 1; }
message GetPolicyResponse { Policy policy = 1; }

enum PolicyOperation { POLICY_OPERATION_UNSPECIFIED = 0; /* PUT, DELETE */ }
message PolicyRevision {
  string policy_id = 1;
  uint64 version = 2;
  PolicyOperation operation = 3;
  string kind = 4;
  string source = 5;
  string description = 6;
  string actor_prn = 7;             // empty for the first revision of an old policy
  google.protobuf.Timestamp occurred_at = 8;
}
message ListPolicyRevisionsRequest {
  string policy_id = 1;
  uint64 before_version = 2;        // 0 = from the newest
  uint32 limit = 3;                 // 0 = 20; at most 20, because each row holds the text
}
message ListPolicyRevisionsResponse { repeated PolicyRevision revisions = 1; }
```

**`expected_version`.**

| Value | `PutPolicy` | `DeletePolicy` |
|---|---|---|
| absent | as now: upsert, the last write wins | as now |
| 0 | create only; the id must not exist | invalid |
| n | the current version must be n | the same |

- A mismatch gives the new reason `policy-version-conflict`, `ABORTED` in gRPC and 409 in HTTP, as
  `tool-policy-version-conflict` does. IAM compares under the row lock that `put_in` takes now.
- A put with the same content writes nothing and returns the current version.
- The absent value keeps the runbook commands valid. The HTTP twins get the same field.

**Store.** One migration:

- `policy` gets `version bigint NOT NULL DEFAULT 0`.
- A new table `policy_revision`: `policy_id`, `version`, `operation`, `kind`, `source`, `description`,
  `actor_prn` (null), `occurred_at`. The primary key is `(policy_id, version)`. It has no foreign key,
  because the history must stay after a delete.
- The put or the delete, its revision, its event and its audit entry commit in one transaction. The audit
  detail gets `version`.
- A delete writes a revision with the operation DELETE and the text that it removed. A later create of the
  same id continues the count, so an old `expected_version` can never match a new policy.
- Backfill: each custom policy that exists gets version 1, with no actor. System policies get no revision:
  their history is the source code.
- Retention: IAM keeps all revisions. The number is small, and they are the only record of an old text.
  To limit the size, `PutPolicy` refuses a text over 64 KiB. There is no such limit now.
- Rollback: an older IAM writes a policy without a revision. The chart runs one IAM replica with no
  overlap, so a normal rollout does not mix versions. The runbook says to check the table after a rollback.

### 8. Step 2 pages

**For Root.** The role page shows all holders, with where and since when. The role data comes from
`ListRoles`. The copied scope table stays for an older IAM. The user detail shows node names, and a
project links to its own page.

**For an organization administrator.**

- A tab "Roles" on the organization, `/iam/orgs/[org]/roles`, and a page
  `/iam/orgs/[org]/roles/[role]`. The tab shows when the caller can `ListRoleGrants` at the organization.
  The list leaves out the roles that have only Root as scope.
- "Who has this role" lists the holders in this organization: name, where, since. The two calls are
  `ListRoleGrants(org_subtree_prn, role_key)` and one `BatchGetUsers(scope = organization)`.
- A person page, `/iam/orgs/[org]/members/[user]`. It uses the same view as the Root page, with the
  sections Profile, Roles and Memberships. It has no identities section, because `GetUser` is at Root.
- The page says "This page shows the access in this organization only." It says that always, not only when
  the person has other access.
- A principal that is not a user in the scope gives a 404, the same as an unknown id. The member lists link
  here for a caller who cannot search all users.

**Policies (Root only).** A "History" card on the detail page: version, operation, author, time. A
revision opens its text and a comparison with the version before it. "Use this text" opens the edit form
with the old text; it is a normal save, so no restore call is necessary. The save confirm shows the
difference between the current text and the new text. The step 1 read before each write goes away.

### 9. Security review points

- **The policies page is equal to full control of the platform.** Only Root can use it, and IAM decides
  that at each call. The console adds guard rails, not a control: the confirm text, no write to a system id,
  the id prefix, the comparison before a write, and in step 2 the difference before the save.
- **No Server Action trusts the form** for `system` or `kind`. It sends `static` for a create, and for an
  edit the kind that it read from IAM.
- **Audit entries that exist:** `PutPolicy` and `DeletePolicy` (resource Root, the detail has only the
  policy id), `RetireSystemPolicy`, `GrantRole`, `RevokeRole`, and the three identity writes with their
  reason. In step 1 no record holds the old text of a policy. The Audit page does not show the detail, so
  it shows that a policy changed and not which one. Step 2 closes this with the revisions.
- **What the console never shows:** a token, an API key, a key hash or an invite link; the raw audit detail,
  which can hold emails; and, for an organization administrator, any fact from outside the organization.
- **Text from other people.** A policy text and a description are untrusted. They render as text children,
  never as HTML, left to right and isolated. The view marks control characters that change the text
  direction, because they can hide a part of a policy.
- An identity link is equal to `platform_admin` in power. The confirm says who gains what.

## Tests

- **Drift, unit:** the role table against `system_roles()`, the parser against the format of
  `template_source`, and the new `IAM_ACTIONS` names against `action.rs`. `roles.rs` is already an input
  of the `test` task of the IAM console.
- **Loaders, integration, with the fake IAM:** the exact list of calls for each page, which is the control
  on "no fan-out"; each section failure; a cut list. The fake has no answer for `ListPolicies`,
  `PutPolicy`, `DeletePolicy` or `FindUserByEmail`, so the tests script them.
- **Commands:** create on an existing id, edit after a change, delete after a change, a lost answer, CRLF,
  a slot in the text, a client that sends `kind` or `system`.
- **Structure:** each new `actions.ts` path in `unit/actions-structure.test.ts`; the tab titles.
- **e2e:** the menu for Root and for a user who is not Root, 403 and 404 for each new page, one complete
  create, edit and delete, and an axe check of each page. `ALL_ACTIONS` gets the new names.
- **Rust, IAM fix:** each row of the table in "A policy that IAM accepts can stop IAM", and one property:
  each document that `PutPolicy` accepts compiles.
- **Rust, step 2:** the no-leak rules, with two organizations and one person in both; the conflict cases of
  `expected_version`; two writers at the same time; a delete and a new create; the migration on a database
  that has custom policies.

**Not possible on a developer machine.** The complete e2e run: this host needs a temporary Playwright
configuration, and CI gives the verdict. The kind cluster suite runs only in `chart.yml`. The Postgres
suites need Docker, and without it they skip with no failure. A lockout by a wide `forbid` must be tested
only in a test database. No test proves the text of a real identity provider error after a link.

## Delivery

One Linear sub-issue and one pull request each. The parent key is in no title, body or commit of a
sub-issue, because Linear closes an issue on the first pull request that names it.

| # | Step | Issue | Where | After |
|---|---|---|---|---|
| 1 | 1 | Roles pages, the "Access" menu group, the holders of Root roles | console | UI patterns in the IAM console |
| 2 | 1 | User detail, read-only, with links from Users and Members | console | UI patterns in the IAM console |
| 3 | 1 | Policies list and detail, read-only | console | 1 |
| 4 | 1 | IAM fix: `PutPolicy` compiles as the load does; readable error; own-lockout guard | Rust | none |
| 5 | 1 | Create, edit and delete a custom policy | console | 3, and 4 **released** |
| 6 | 1 | Link, unlink, change email | console | 2 |
| 7 | 2 | `ListRoles`, subtree filters, labels | proto + Rust | none |
| 8 | 2 | Policy versions, revisions, `GetPolicy` | proto + Rust | 4, 7 |
| 9 | 2 | Organization "Roles" tab, person page, complete holders | console | 1, 2, 7 |
| 10 | 2 | Policy history, difference, `expected_version` | console | 5, 8 |

- Parallel: 1, 2 and 4 from the start; 3 and 6 after that; 7 beside all of step 1.
- 8 waits for 7 only because both change `iam.proto` and the generated files.
- The IAM console adoption of the UI patterns (SMA-1112) changes the Users page and the member lists. 1
  and 2 start after it.
- 5 must not reach a platform with an older IAM. The chart pins the console tag and the IAM tag, and one
  release moves both.
- Issue 4 is worth a release of its own. The fault exists today for `curl`.

## Left to the builder

- File names, component split, classes and the exact words of a toast.
- The layout of the action list on the role page, and whether it groups by the object of the action.
- The function that finds the difference between two texts. It is small, and it needs no dependency.
- The exact names of the capabilities, and the next free numbers for the error reason and the fields.
- Whether the subtree query needs a new index. Measure the plan on a seeded database.

## Open decisions for the owner

1. **The IAM fix (issue 4) in step 1.** You selected console-only work for step 1. Recommendation: accept
   this one Rust change, and block the create and edit forms until it is released. Without it, one wrong
   save in the console can stop all access changes and the next start of IAM. The alternative is a step 1
   with view and delete only.
2. **The own-lockout guard (part 3 of issue 4).** IAM would refuse a policy that takes away your own right
   to delete policies. Recommendation: yes. It changes what `curl` can do, and it protects only the caller,
   not other admins.
3. **Identity writes in the console (issue 6).** They are in the runbook now, and a link is equal to
   `platform_admin` in power. Recommendation: include all three, last in step 1.
4. **Grant and revoke of `platform_admin` in the console.** Recommendation: not in this project. First, IAM
   needs a guard for the last platform admin.
5. **Retention of policy revisions.** Recommendation: keep all, with a limit of 64 KiB for each text.
6. **A project for tool policy screens** (policy set, settings, floor, held versions). Recommendation: a
   separate project in the gateway console, after this one.
