# IAM console: roles, policies and user detail

- **Date:** 2026-12-29
- **Parent issue:** SMA-1116. No pull request title, body or commit may name this key: Linear closes an issue on
  the first pull request that names it. The keys of the sub-issues are in "Delivery".
- **Base:** `main` at `c2fcd4f3`. The last check was against `a54f0970`; no Rust file and no proto file
  differs.
- **Status:** Accepted on 2026-12-29. The owner decided the six open points of the first draft ("Decisions of
  the owner") and accepted the two that were left ("Accepted limits"). No point is open.
- **Position:** project 2 of the console work. The page frame of 2026-12-28
  (`2026-12-28-sma-1093-console-nav-frame-cards-design.md`) and the UI patterns of 2026-12-29
  (`2026-12-29-sma-1107-console-ui-patterns-design.md`) bind these pages.

Text marked **(owner)** is a decision of the owner. Each other choice is a call of the author, and the
owner can change it.

Path short forms: `CORE/` = `rs/crates/libs/paigasus-iam-core/src/`, `SVC/` =
`rs/crates/services/paigasus-iam/src/`, `IAM/` = `ts/apps/iam-console/`, `CC/` =
`ts/packages/paigasus-console-core/`, `PROTO` = `contracts/proto/paigasus/iam/v1/iam.proto`.

## Decisions of the owner (2026-12-29)

| # | Decision | Where |
|---|---|---|
| 1 | **Rust fix first.** `PutPolicy` refuses a text that the policy load cannot compile. Roles, user detail and the read-only policies page do not wait for it. Create and edit do | 4.1, 4.4 |
| 2 | **IAM refuses a self-lockout** on `PutPolicy` and `DeletePolicy` | 4.2 |
| 3 | **All three identity writes** (link, unlink, change email) are in the console, last in step 1 | 5 |
| 4 | **The console grants and revokes `platform_admin`.** IAM refuses the revoke of the last platform administrator | 2, 4.3 |
| 5 | **IAM keeps all policy revisions**, with a limit of 64 KiB for each text | 7.2 |
| 6 | **Tool policy screens are a separate project** in the gateway console | 6 |

An earlier decision stays: custom Cedar policies are for Root only. Policies that an organization owns are
a separate later issue.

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
- **Tool policy screens (owner: a separate project in the gateway console).** That project gets the policy
  set, the settings, the platform floor, held versions and the recompile. This project adds none of them and
  only links to what exists. See "Tool policies".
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
- The console shows a policy form, or a `platform_admin` control, on an IAM that has no guards.
- Two revokes at the same time can remove the last two platform administrators.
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
| `RevokeRole` refuses the last admin of an organization, a team or a project (`last-admin`). It does not cover Root | `is_admin_role_at`, `LastAdminGuard` |
| IAM gives `platform_admin` again to each identity in `authz.bootstrap_admins`, at its next request with a sign-in token | `SVC/application/bootstrap_admin.rs` |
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
| `static`, correct text, with the **id** `grant:<id of an existing grant>` | accepts | **fails** (template link) |

The last row was measured for the revision, also with a temporary test. The load links each role grant with
the id `grant:<uuid>`. A custom policy with that id takes the place, and the link then fails.

The effect of a failed compile, read from the code and not run:

- Each replica keeps its last snapshot (`SVC/adapters/authz/cedar_authorizer.rs`). No later grant,
  revoke or policy change has an effect, for all tenants.
- A restart of IAM fails, because the first load is fatal (`SVC/adapters/http/mod.rs`,
  `PolicySnapshot::new`). The repair is then SQL.

Two more hazards come from correct Cedar text:

- A wide `forbid` also refuses `DeletePolicy` for Root. Nobody can then delete it by API.
- A later release can add a role whose key is the id of a custom policy. IAM then refuses to boot
  (`StarterPolicyIdCollision`, `SVC/application/bootstrap.rs`).

So an IAM fix comes before the create and edit forms (owner). See "IAM guards".

## Approaches

- **A. Console first, then IAM (selected, owner).** Root gets all three pages early. The cost is a small
  copied table of scope kinds, and a race that the console can only make smaller.
- **B. IAM first.** No copied table and no race, but no page until the proto, the store and a release
  exist. The page work would then also find the contract faults late.
- **C. All at once.** One large change across proto, Rust and console. It cannot be reviewed or tested in
  parts.

One exception to "console only" in step 1 (owner): the IAM guards of section 4. They add no call and no
message. They add one error reason and one capability key to the registries in `contracts/`.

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

**Grant and revoke.** For each role except `platform_admin` the role page is read-only. The Members pages
keep that work. The three other Root roles are for services, and an operator grants them as now.

**Grant and revoke of `platform_admin` (owner).** The page of this role gets the two
actions, in its own sub-issue:

```
┌ Who has this role ─────────────────────────────────── [Add platform admin] ─┐
│ Name                  Email                 Principal             [Revoke]   │
└─────────────────────────────────────────────────────────────────────────────┘
```

- Both controls show only when IAM reports the capability `iam.authz.guards` (section 4.4) and `mayI` permits
  `GrantRole` or `RevokeRole` at Root. Without the capability, one line says "This IAM version cannot protect
  the last platform admin. Update IAM to change this role here."
- **Grant.** The dialog uses the user picker of the Members pages, with the search over all users. Only a
  user can be selected, not a service account. Then a `ConfirmDialog`: "Make Ada Lovelace a platform admin?
  They get every right in every organization, and they can remove your access." A repeated grant returns the
  existing one, so a lost answer is safe to repeat.
- **Revoke.** `ConfirmDialog`: "Remove the platform admin role from Ada Lovelace? They keep their other
  roles." One more line: "If IAM lists this person as a bootstrap admin, they get the role again at their next
  sign-in." The console cannot see that list, so the line is always there.
- **Your own role.** The title is "Remove your own platform admin role?", with the line "You lose access to
  this page. Another platform admin must give the role back." After the success the console goes to
  `/iam`, because this page would answer 403.
- **Refusal.** `last-admin` shows inline in the open dialog (the `error` of `ConfirmDialog`): "No other person
  with this role can sign in. Give the role to another person first." The console does not count the admins
  itself. Its list can be old, and IAM decides under a lock.
- `not-found` on a revoke means that another admin was faster. The dialog closes, and the list loads again.
- A service account that holds the role is in the table, and it can be revoked.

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

- "Create policy", "Edit" and "Delete" show only with the capability `iam.authz.guards` (section 4.4). Until
  then both pages are read-only, and one line says "This IAM version does not check policies before it saves
  them. Update IAM to change policies here."
  That line comes with the forms (issue 5). Before that, no IAM version gives a form, so the line would be wrong.
- One bounded read of `ListPolicies` (`lib/bounded-read.ts`, at most 1000 rows) fills both cards. Both
  tables sort. A cut list shows a notice, and the page then offers no create.
- No custom policy: `EmptyState` "No custom policies", with the create button in the card header.
- The page has one sentence on tool policies: "Tool policies control the tools of agents and models.
  They are separate." There is no platform page to link to. The tool grant pages of a team and a project stay
  where they are.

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
- The path `/iam/policies/new` or `/edit` without the capability is a 404, as for each missing capability.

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
  `forbid`, one more line: "A forbid also applies to platform admins. IAM refuses a policy that takes away
  your own right to manage policies. It does not check the rights of other people."
- Delete: "Delete custom-x? Requests that only this policy permits are refused. Requests that this policy
  forbids can be permitted."
- After success: a toast, then the detail page (save) or the list (delete).
- `policy-self-lockout` shows inline, for a save and for a delete: "This change takes away your own right to
  manage policies. Change the text, or ask another platform admin."

**Preview of the effect.** Not possible with the calls that exist. `IsAuthorized` answers one question
against the saved policies only. IAM has no dry run and no call that lists the affected requests. The page
does not show an estimate.

**Retire a system policy: out of step 1.** `RetireSystemPolicy` acts only on a system row that the code
does not define any more, and it refuses the 18 current ids. A usual platform has no such row. The console
marks a system policy that its own table does not know with the badge "Not known to this console". That
can also be a newer IAM, so the console offers no action. The runbook stays the way to do it.

### 4. IAM guards (Rust, one sub-issue) (owner)

Three guards ship together. They use the same lock, and one capability tells the console that all of them
exist. A split would need two capabilities and two releases.

#### 4.1 `PutPolicy` compiles as the load does

1. `PutPolicy` parses the document with its kind and its id, as `PolicyEngine::compile` does, before it
   writes. Each row in the table above that says "fails" becomes `policy-invalid`.
2. An id that starts with `grant:` is refused with `policy-invalid`. IAM uses these ids for role grants.
   The parse of one document cannot find this case.
3. The schema validation error becomes readable text: one line for each error. Now it is the debug output
   of a Rust structure.

A bad row that already exists is not repaired by the fix. The release note tells the operator how to find
such a row before the upgrade.

#### 4.2 IAM refuses a self-lockout

**Rule.** The caller of `PutPolicy` or `DeletePolicy` must still be permitted both `PutPolicy` and
`DeletePolicy` at Root after the change. A right that the caller did not have before is not a loss.

**The caller** is the principal that IAM authenticated for the request, the same PRN that the normal
permission check uses. For an API key it is the service account, not the person who made the key. The guard
then protects the right of the service account and of nobody else.

**The check**, in `PolicyService`, after the normal permission check:

| Step | Action |
|---|---|
| 1 | Load the entity slice for (Root, caller), before the transaction starts. A load inside it would hold two database connections |
| 2 | Begin the transaction, and take the **platform access lock** (below) |
| 3 | In a new statement, read all policies and all role grants of the caller, on this transaction |
| 4 | Compile the set as it is now, and decide the two actions for the caller |
| 5 | If the action of this request is denied now, answer `forbidden`. A revoke was faster |
| 6 | Make the candidate set in memory: the document added, replaced or removed. Compile it, and decide again |
| 7 | If a permitted action of step 4 is denied in step 6, answer `policy-self-lockout`. The transaction rolls back: no row, no event, no audit entry of a commit |
| 8 | Else write, record the event and the audit entry, and commit, as now |

- Steps 4 and 6 use `PolicyEngine::compile` and `PolicyEngine::decide`, with the empty context that
  `Authorize::check` uses. They read no snapshot and no decision cache, because both can be old.
- The grants of the caller are sufficient. A role template permits only its own `?principal`.
- An existing row that does not compile is left out, with a warning in the log. Without this rule nobody could
  delete a bad row, because step 4 would fail.
- The check decides for the state of now. A policy with a condition that changes later can still lock the
  caller out later.

**Error.** A new reason, `policy-self-lockout`, in the class `Precondition`: gRPC `FAILED_PRECONDITION`,
HTTP 409. Text: "this change takes away your own right to put or delete policies; change it, or ask another
platform administrator". The first draft used `policy-invalid`. That is wrong for a delete, and the console
could not show the correct sentence.

#### 4.3 IAM refuses the revoke of the last platform administrator

IAM has such a guard for organizations, teams and projects (`LastAdminGuard`). It gets a case for
`platform_admin` at Root. `is_admin_role_at` returns true for this pair, so `RoleService::revoke` asks the
guard with no new call site.

**Who counts.** A principal counts when all of these are true:

| Condition | Reason |
|---|---|
| It has a grant of `platform_admin` at Root | A custom policy can permit everything too, but IAM cannot count that |
| It is a user, not a service account | A service account cannot sign in to a console. Its keys expire, and an admin of its owner node can archive it. If it counted, the archive and the end of a key would also need this guard |
| Its status is active | A disabled principal can do nothing |
| It has at least one external identity | `CreateUser` makes a user that cannot sign in until an identity is linked |

**Rule.** The revoke is refused when the principal of the grant is active and no **other** principal counts.
A grant of a disabled principal can always be revoked. If only a service account holds the role, its revoke
is refused until a person holds the role.

This is stricter than the guard for organizations, teams and projects. There, a service account and a user
with no identity count. That behaviour does not change.

**Concurrency: the platform access lock.** Root has no row to lock. So the guard takes one transaction-level
advisory lock with a fixed key, `platform_access`, as `lock_agent_grants` does for agent grants.

- The lock is the first lock of the transaction. The count is a **new statement** after it. In READ
  COMMITTED, one statement for both would use the snapshot from before the wait, and two revokes could pass.
- Takers: `PutPolicy`, `DeletePolicy`, and `RevokeRole` for `platform_admin` at Root. A second one waits for
  the first, and then sees its result.
- So a policy change and a revoke of the caller at the same time cannot both pass on old data. Two policy
  deletes of the same caller cannot remove its two permits together.
- `GrantRole` and the bootstrap grant do not take it. They can only add a right.
- A serializable transaction was not selected. It needs a retry in each caller, and IAM has none here.

**Error.** The existing reason `last-admin` (`FAILED_PRECONDITION`, HTTP 409), with its own text for Root: "no
other active user with a linked identity holds platform_admin; grant it to one first". The comment of the
reason in `error.proto` gets the case.

**Other ways to lose the last platform administrator:**

| Path | Covered | Reason |
|---|---|---|
| `RevokeRole` of `platform_admin` at Root, own grant included | yes | This guard |
| Disable, archive or delete a user | no path | No call exists. A future call must use the guard. The issue adds this sentence to the documentation of `LastAdminGuard` |
| `ArchiveServiceAccount` | not necessary | A service account does not count |
| End of a membership | not necessary | It deletes only grants at agents of that organization. An organization cannot hold a Root grant |
| `RetireSystemPolicy` | not necessary | It refuses the 18 current ids, and `platform_admin` is one of them. It also refuses while a grant of the role exists |
| `PutPolicy`, `DeletePolicy` | by 4.2, for the caller | The caller can still repair the policy. A policy can lock out all **other** admins. See the next row |
| A policy that locks out the others, and then a revoke of its author | **no** | The count does not evaluate policies. See "Accepted limits" |
| `UnlinkExternalIdentity` of the last identity of an admin | **no** | See "Accepted limits" |
| The issuer of the identity is removed from the configuration, or the identity provider blocks the person | no | IAM cannot see this at the time of a revoke |
| A change in the database | no | No service code runs |

**Recovery.** With no platform administrator, the operator adds an identity to `authz.bootstrap_admins` and
restarts IAM. The next sign-in gives the role. This does not help against a `forbid` that stops everyone. That
repair is SQL, and 4.2 is the control.

#### 4.4 How the console knows

A new capability key, **`iam.authz.guards`**, in the registry of `service_info.proto` (ADR-0020). It means:
"this build refuses a policy that the load cannot compile, a self-lockout, and the revoke of the last
platform administrator." IAM reports it when `iam.authz.cedar` is on. It has no switch of its own.

- **Not a version check.** `service_info.proto` forbids a feature decision that uses the version.
- **Not a new signal in an answer.** The console must know before it shows the form.
- An older IAM does not report the key, and an absent key means "off". So the pages stay read-only there.
  With a degraded IAM the controls are off too.
- The Server Action also asks for the key before it writes. In general a capability only controls what the
  page shows, and the server refuses. Here the older IAM does **not** refuse, so a hidden button is not
  sufficient. IAM stays the control for rights.
- `iam.authz.cedar` stays the gate of the menu and of the read-only pages.

#### 4.5 Tests of the guards

- **Compile:** each row of the table in "A policy that IAM accepts can stop IAM", the `grant:` id, and one
  property: each document that `PutPolicy` accepts compiles together with the system policies and a grant.
- **Self-lockout, refused:** a wide `forbid`; a `forbid` of only `DeletePolicy`; a `forbid` that names the
  caller; an edit of a harmless policy into a wide `forbid`; the delete of the only custom permit that gives
  the caller the right; the same for a service account with an API key. After each: no row, no outbox event,
  no committed audit entry, and the next decision is as before.
- **Self-lockout, permitted:** `disable-identity-link-writes`; a `forbid` for another principal; the delete of
  a `forbid`; a caller that never had `DeletePolicy`; the delete of one bad row while a second bad row exists.
- **Last administrator, table test:** the other holder is an active user with an identity (permitted); a user
  with no identity, a disabled user, a service account, nobody (refused); the grant of a disabled principal
  (permitted); an `org_admin` elsewhere (does not count); own grant.
- **Races, on Postgres, with one transaction held open:** two revokes of the last two administrators, one
  passes and one gets `last-admin`; a revoke of the caller against its `PutPolicy`; two deletes of the two
  permits of one caller. A mutation that puts the lock and the count in one statement must fail the test.
- **Order of refusals:** a caller with no right gets `forbidden`, never `last-admin` or
  `policy-self-lockout`.
- **Transports:** the reason and the status on gRPC and on HTTP. The capability is present with
  `iam.authz.cedar` and absent without it.
- The runbook sections "Replace or contain the last admin of a node" and the identity links get the case of
  Root.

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
- The page has no grant and no revoke. The Members pages do that, and the role page for `platform_admin`. The
  row "Platform admin" links to that page.
- One line under the roles: "Custom policies can also permit or forbid access."
- **Service accounts:** no section. An account belongs to a node, not to a user, and no call filters by
  creator.
- **Sessions:** no section. The page does not mention them.
- Empty states: "No external identity. This person cannot sign in.", "No roles", "No memberships".

**Identity writes (owner).** All three (link, unlink, change email) are in step 1, as its last sub-issue.
The runbook needs link and unlink together to repair a sign-in. Each form has a required reason of 1 to 500
characters, which IAM stores in the audit log. Each write has a `ConfirmDialog` that names the person. The
reason field is empty at the start, and the confirm button needs it:

- Link: "Anyone who signs in with this identity becomes Ada Lovelace, with all of these roles." The
  issuer is a text field, and IAM refuses an issuer that is not configured.
- Unlink: "Ada Lovelace cannot sign in with this identity any more." For the last identity: "Ada Lovelace
  cannot sign in after this."
- Change email: "Change the email of Ada Lovelace from ada@example.com to …? Their sign-in does not change."
- IAM refuses to unlink the identity of the caller, and the form shows that text.
- Each button shows on `mayI` for its own action at Root. A platform with the custom policy
  `disable-identity-link-writes` then shows no button.

**Links to this page.** The name in the Users table. The name of a person in a member list, only when the
loader already knows that the caller can search all users (`canSearchAll`). It adds no call.

### 6. Tool policies

- What exists now: the tool grant panel, for a team and a project in the IAM console and for an API key in
  the gateway console. No console shows the policy set of an organization, its settings, the catalog, the
  platform floor, held versions or the recompile. Operators use HTTP or gRPC.
- This project adds no screen (owner), only the sentence on the policies page and the links that exist.
- Reason: tool policies are another system, with their own language, versions and modes. They belong to
  the organization that owns the tools, and the gateway enforces them. A screen for them is a project of its
  own, in the gateway console beside Models (owner). IAM has almost all the calls for it.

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
  `tool-policy-version-conflict` does. IAM compares under the row lock that `put_in`
  takes now, after the platform access lock.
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
- Retention (owner): IAM keeps all revisions, with no cleanup job. The number is small, and they are the only
  record of an old text.
- Limit (owner): `PutPolicy` refuses a `source` over 64 KiB (65536 bytes in UTF-8) with `policy-invalid`. There
  is no such limit now. An existing longer policy stays valid and gets its revision 1. Only a new save of it
  is refused.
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

- **The policies page and the grant of `platform_admin` are equal to full control of the platform.** Only Root can
  use them, and IAM decides that at each call. The console adds guard rails, not a control: the confirm text, no write to a system id,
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
- **The IAM guards prevent an accident, not an attack.** A platform administrator who wants to lock out
  the others can do it, for example with two calls. The guards stop the last step by mistake.
- **A compromised last administrator** cannot be revoked until another person has the role. The runbook gives
  the order: remove a bootstrap key, stop the sign-in, grant, then revoke.

## Tests

- **Drift, unit:** the role table against `system_roles()`, the parser against the format of
  `template_source`, and the new `IAM_ACTIONS` names against `action.rs`. `roles.rs` is already an input
  of the `test` task of the IAM console.
- **Loaders, integration, with the fake IAM:** the exact list of calls for each page, which is the control
  on "no fan-out"; each section failure; a cut list. The fake has no answer for `ListPolicies`,
  `PutPolicy`, `DeletePolicy` or `FindUserByEmail`, so the tests script them.
- **Commands:** create on an existing id, edit after a change, delete after a change, a lost answer, CRLF,
  a slot in the text, a client that sends `kind` or `system`.
- **Capability:** for the policy forms and the `platform_admin` controls: with the key, without it and with a
  degraded IAM. Without it, the Server Action makes no write call.
- **`platform_admin`:** a grant, a repeated grant, a revoke, the own grant, `last-admin` in the open dialog,
  `not-found`.
- **Structure:** each new `actions.ts` path in `unit/actions-structure.test.ts`; the tab titles.
- **e2e:** the menu for Root and for a user who is not Root, 403 and 404 for each new page, one complete
  create, edit and delete. `ALL_ACTIONS` gets the new names.
- **Accessibility:** an axe check of each page as a vitest case. The IAM console has no axe package now. Issue 1
  adds `axe-core` from the workspace catalog as a development dependency.
- **Rust, IAM guards:** the list in section 4.5.
- **Rust, step 2:** the no-leak rules, with two organizations and one person in both; the conflict cases of
  `expected_version`; two writers at the same time; a delete and a new create; the migration on a database
  that has custom policies.

**Not possible on a developer machine.** The complete e2e run: this host needs a temporary Playwright
configuration, and CI gives the verdict. The kind cluster suite runs only in `chart.yml`. The Postgres
suites need Docker, and without it they skip with no failure. A lockout by a wide `forbid` must be tested
only in a test database. No test proves the text of a real identity provider error after a link.

## Delivery

One Linear sub-issue and one pull request each. The parent key is in no title, body or commit of a
sub-issue, because Linear closes an issue on the first pull request that names it. Issues 5 to 11 have no
Linear key yet.

| # | Key | Step | Issue | Where | After |
|---|---|---|---|---|---|
| 1 | SMA-1117 | 1 | Roles pages, the "Access" menu group, the holders of Root roles | console | none |
| 2 | SMA-1118 | 1 | User detail, read-only, with links from Users and Members | console | the page: none; the links: SMA-1112 |
| 3 | SMA-1119 | 1 | Policies list and detail, read-only | console | 1 |
| 4 | SMA-1120 | 1 | IAM guards: compile check, self-lockout, last platform administrator, the capability | contracts + Rust | none |
| 5 | none yet | 1 | Create, edit and delete a custom policy | console | 3, 4, SMA-1111 |
| 6 | none yet | 1 | Grant and revoke `platform_admin` | console | 1, 4, SMA-1111 |
| 7 | none yet | 1 | Link, unlink, change email (last of step 1) | console | 2, 5, 6 |
| 8 | none yet | 2 | `ListRoles`, subtree filters, labels | proto + Rust | 4 |
| 9 | none yet | 2 | Policy versions, revisions, `GetPolicy`, the 64 KiB limit | proto + Rust | 8 |
| 10 | none yet | 2 | Organization "Roles" tab, person page, complete holders | console | 1, 2, 8 |
| 11 | none yet | 2 | Policy history, difference, `expected_version` | console | 5, 9 |

**Parallel groups:**

1. Now: 1, 2 (without the links) and 4.
2. Then: 3 after 1, and 8 after 4.
3. Then: 5 and 6 beside each other. 9 after 8.
4. Then: 7, which ends step 1. 10 can start when 8 is merged.
5. Last: 11.

**What 1 and 2 wait for.** The first draft said that they wait for SMA-1112, the IAM console adoption of the
UI patterns. That is not necessary for the new pages:

- `@paigasus/ui` on `main` has `Button`, `SubmitButton`, `ConfirmDialog`, `DateTime`, the toast parts and the
  table tools (SMA-1110, merged).
- The shared error views of `@paigasus/app-shell` are on `main` too (SMA-1111, pull request 778, merged). The
  new pages use the `page-error.tsx` and `section-error.tsx` of the app, which are short adapters over them.
- `AppShell` mounts the `ToastProvider` (SMA-1111). Only the pages that write need a toast: 5, 6 and 7.
- The links of 2 change the Users table and the member lists. SMA-1112 rewrites these files, so the links
  come after it, as the last commit of 2.
- 1 and 2 must merge `main` after SMA-1112. Its test `titles.test.ts` needs a row for each new page.
- 1 and 2 run in parallel. 1 owns the menu, the list of actions, the fake IAM of the e2e tier and the e2e row
  list. 2 adds its lines to shared files, and its link to the role page, in its last tasks, after 1 is merged.

**Other rules for the order:**

- 5 and 6 need the capability key in the registry, so they start when 4 is merged. A platform gets the forms
  only when it runs an IAM **release** that has the guards. The capability makes this sure, so the order of the
  releases of the console and of IAM cannot cause harm.
- 7 needs no Rust change. It is last because the owner wants it last. A link has the power of
  `platform_admin`.
- 8 waits for 4, and 9 for 8, because all three change `contracts/` and the generated files.
- Issue 4 is worth a release of its own. The faults exist today for `curl`.

## Left to the builder

- File names, component split, classes and the exact words of a toast.
- The layout of the action list on the role page, and whether it groups by the object of the action.
- The function that finds the difference between two texts. It is small, and it needs no dependency.
- The exact names of the capabilities, and the next free numbers for the error reason and the fields.
- Whether the subtree query needs a new index. Measure the plan on a seeded database.

## Accepted limits

The owner accepted both points on 2026-12-29 as known limits of the last-administrator guard. Each one needs two
unusual steps.

1. **The count of the last platform administrator does not evaluate custom policies.** Example: A saves a wide
   `forbid` for everyone but A. The self-lockout check permits it. Then A removes the own role. The count
   finds B, but the policy stops B. The way back is the bootstrap configuration with the identity of A,
   because the policy does not stop A. The save confirm says that IAM does not check the rights of other
   people. An evaluation for each remaining administrator would make each revoke depend on the text of the
   custom policies, also in an incident.
2. **The unlink of the last identity of an administrator has no guard.** IAM refuses only the own identity of
   the caller. So an API key can unlink the last administrator who can sign in, and two administrators can
   unlink each other at the same time. The containment runbook needs this step to stop a compromised
   administrator, and a guard would block it. The caller has Root rights and can link again. The bootstrap
   configuration is the second way back.

## Open points

None. The list is empty.
