# IAM console roles pages (SMA-1117) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root sees each system role, its actions, and who holds the four roles that exist only at Root.

**Architecture:** Two read-only server pages under `(console)`. `ListPolicies` gives the description and the
action list of each role. A console table gives the label and the scope kinds. A new menu group "Access" has
one entry now. SMA-1119 adds the second entry and uses the helpers of Task 3.

**Tech Stack:** Next 16 (App Router), React 19, TypeScript, `@paigasus/ui`, `@paigasus/app-shell`,
`@paigasus/console-core`, vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-29-iam-console-access-pages-design.md`, sections 1, 2 and "Tests".

**Depends on:** SMA-1110 and SMA-1111, both in `main`. Nothing else.

**Runs beside:** SMA-1118, SMA-1120 and the open pull request of SMA-1112.

| Shared file | Owner | Rule |
|---|---|---|
| `lib/nav.ts`, `app/(console)/layout.tsx`, `tests/unit/nav.test.ts` | this plan | SMA-1118 does not touch them |
| `ts/packages/paigasus-console-core/src/authorize.ts` | this plan | The same |
| `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts` | this plan first | SMA-1118 adds its lines after this plan is merged |
| `ts/packages/paigasus-console-core/testing/dev-world.ts` | this plan first | The same |
| `package.json`, `ts/pnpm-lock.yaml` | this plan | SMA-1118 adds no package |
| `README.md`, `tests/unit/titles.test.ts` | SMA-1112 | Edit them in Task 6 only, after a merge of `main` that has SMA-1112 |

## Global Constraints

- Write only the key SMA-1117 in commit messages and in the pull request. Do not write the key of the parent
  issue.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Commit messages are `feat(ts): …`, each
  line 100 characters or less, with the attribution trailer of your session.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- UI text is in Simplified Technical English. Copy the quoted texts exactly.
- No `loading.tsx`, no Suspense boundary, no `generateMetadata`, no Server Action, no write call.
- One `h1` for each page. It is the title of `PageHeader`.
- No call for each row. The tests compare the exact list of IAM calls.
- `mayI()` only decides about the menu entry. A page calls IAM, and IAM refuses.
- Do not edit `app/(console)/orgs/_members/**`. SMA-1112 changes files there. Import from it.
- No `--no-verify`, no amend followed by reset, no host software.

## Review Focus

1. A template text in a new form: the page shows the Cedar text, not a wrong list. Tasks 2 and 5.
2. A role that IAM has and the console table does not. Tasks 2, 4 and 5.
3. A failed holders read must not replace the page. A failed `ListPolicies` must. Task 5.
4. A user who is not Root gets HTTP 403, not a 200 with an error. Task 6.
5. A degraded IAM shows the degraded view, and no `ListPolicies` call. Tasks 4, 5 and 6.

(All paths are relative to `ts/apps/iam-console/`, unless a path starts with `ts/` or `rs/`.)

---

### Task 1: The menu entry

**Files:**
- Modify: `ts/packages/paigasus-console-core/src/authorize.ts`, `lib/nav.ts`, `app/(console)/layout.tsx`,
  `tests/e2e/support/world.ts` (`ALL_ACTIONS`)
- Test: `tests/unit/nav.test.ts`

**Interfaces:**
- Produces: `'ListPolicies'` in `IAM_ACTIONS`; the required field `accessAllowed: boolean` in the input of
  `buildNavEntries`; the entry `{ label: 'Roles', href: '/iam/roles', group: 'Access' }`.
- `accessAllowed` is the answer of `mayI('ListPolicies', ROOT_PRN)`. SMA-1119 uses the same field for
  "Policies".

- [ ] **Step 1: Write the failing tests**

Add `accessAllowed: false` to each call that exists in `nav.test.ts`. Then add:

```ts
it('shows Roles in the group Access, between Directory and Administration', () => {
  const entries = buildNavEntries({ iam: iamUp(['iam.authz.cedar', 'iam.audit']), auditAllowed: true, deadLettersAllowed: false, usersAllowed: true, accessAllowed: true });
  expect(entries.map((e) => [e.label, e.href, e.group])).toEqual([
    ['Organizations', '/iam/orgs', 'Directory'],
    ['Users', '/iam/users', 'Directory'],
    ['Roles', '/iam/roles', 'Access'],
    ['Audit', '/iam/audit', 'Administration'],
  ]);
});

it('omits Roles when mayI says no, and makes it absent without iam.authz.cedar', () => {
  const input = { auditAllowed: false, deadLettersAllowed: false, usersAllowed: false };
  expect(byLabel(buildNavEntries({ ...input, iam: iamUp(['iam.authz.cedar']), accessAllowed: false }))['Roles']).toBeUndefined();
  expect(byLabel(buildNavEntries({ ...input, iam: iamUp([]), accessAllowed: true }))['Roles']?.state).toEqual({ state: 'absent' });
  expect(byLabel(buildNavEntries({ ...input, iam: IAM_DOWN, accessAllowed: true }))['Roles']?.state).toEqual(DEGRADED);
});
```

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/iam-console exec vitest run tests/unit/nav.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** The state is `navStateOf(input.iam, 'iam.authz.cedar')`. The layout asks the question
  in the `Promise.all` that asks the three others. Correct its header comment, which counts the questions. Add
  `'ListPolicies'` to `IAM_ACTIONS` after `'ListAuditLog'`, with a comment, and to `ALL_ACTIONS`.
- [ ] **Step 4: Run.** The nav test, `tests/unit/world-actions.test.ts`, and
  `pnpm -C ts/packages/paigasus-console-core exec vitest run tests/unit/action-names.test.ts`. Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the Roles entry to the IAM console menu (SMA-1117)`

---

### Task 2: The role catalog and the template parser

**Files:**
- Create: `app/(console)/roles/role-catalog.ts`, `app/(console)/roles/role-template.ts`
- Test: `tests/unit/role-table.test.ts` (extend), `tests/unit/role-template.test.ts` (new)

**Interfaces:**
- Consumes: `roleLabel` from `app/(console)/orgs/_members/roles.ts`, `GRANTABLE_ROLES` from `role-table.ts`.
- Produces, both client-safe with no `server-only`:

```ts
// role-catalog.ts
export type ScopeKind = 'root' | 'organization' | 'team' | 'project' | 'agent';
export const ROLE_SCOPES: Readonly<Record<string, readonly ScopeKind[]>>; // 17 keys, in the order of system_roles()
export function scopeText(roleKey: string): string; // "Platform", "Organization, team, project"; "Unknown" for another key
export function isRootOnly(roleKey: string): boolean;
export function isKnownRole(roleKey: string): boolean;

// role-template.ts
export type RoleActions = { readonly kind: 'all' } | { readonly kind: 'list'; readonly actions: readonly string[] };
/** null for each text that is not one of the two forms of `template_source` in roles.rs. */
export function parseRoleTemplate(source: string): RoleActions | null;
```

- Words of `scopeText`: Platform, Organization, Team, Project, Agent. Only the first word has a capital letter.
- `ROLE_SCOPES` and `isKnownRole` use `Object.hasOwn`, so `constructor` is not a role.

- [ ] **Step 1: Write the failing tests**

In `role-table.test.ts`, which already reads `system_roles()` into `roles`:

```ts
describe('ROLE_SCOPES against the Rust role catalog', () => {
  it('holds each role with its scope kinds, in the same order', () => {
    expect(Object.entries(ROLE_SCOPES)).toEqual(roles.map((role) => [role.key, role.scopeKinds.map((kind) => kind.toLowerCase())]));
  });
  it('has a label for each role', () => {
    for (const key of Object.keys(ROLE_SCOPES)) expect(roleLabel(key)).not.toBe(key);
  });
  it('names the four roles that exist only at Root', () => {
    expect(Object.keys(ROLE_SCOPES).filter(isRootOnly).sort()).toEqual(['agent_gateway', 'model_credential_resealer', 'platform_admin', 'tool_policy_reader']);
  });
  it('shows a role that it does not know as Unknown', () => {
    expect(scopeText('zz_new')).toBe('Unknown');
    expect(scopeText('constructor')).toBe('Unknown');
    expect(scopeText('gateway_user')).toBe('Organization, team, project');
  });
});
```

In `role-template.test.ts`, with the same `REPO_ROOT` and `ROLES_RS` as `role-table.test.ts`:

```ts
const rust = readFileSync(fileURLToPath(new URL(ROLES_RS, REPO_ROOT)), 'utf8');
/** The three literals of roles.rs that make each template. A change of one fails here first. */
const ALL = /if key == PLATFORM_ADMIN_KEY \{\s*return "([^"]+)"\.to_string\(\);/.exec(rust)?.[1];
const LIST = /format!\("(permit\(principal == \?principal, action in \[\{\}\], [^"]+)", action_refs\(actions\)\)/.exec(rust)?.[1];
const REF = /format!\(r#"([^#]+)"#, a\.as_wire\(\)\)\)\.collect::<Vec<_>>\(\)\.join\("([^"]+)"\)/.exec(rust);

it('parses the two forms that roles.rs makes', () => {
  if (ALL === undefined || LIST === undefined || REF?.[1] === undefined || REF[2] === undefined) throw new Error('template_source has a new form in roles.rs');
  const refs = ['GetTeam', 'RenameTeam'].map((name) => REF[1]!.replace('{}', name)).join(REF[2]);
  expect(parseRoleTemplate(ALL)).toEqual({ kind: 'all' });
  expect(parseRoleTemplate(LIST.replace('{}', refs))).toEqual({ kind: 'list', actions: ['GetTeam', 'RenameTeam'] });
});

it.each([
  ['a condition', 'permit(principal == ?principal, action, resource in ?resource) when { true };'],
  ['a forbid', 'forbid(principal == ?principal, action, resource in ?resource);'],
  ['one action with ==', 'permit(principal == ?principal, action == Pgs::Iam::Action::"GetTeam", resource in ?resource);'],
  ['an empty list', 'permit(principal == ?principal, action in [], resource in ?resource);'],
  ['another namespace', 'permit(principal == ?principal, action in [Pgs::Agents::Action::"Run"], resource in ?resource);'],
  ['a second statement', `${'permit(principal == ?principal, action, resource in ?resource);'}\nforbid(principal, action, resource);`],
  ['an empty text', ''],
])('gives null for %s', (_label, source) => {
  expect(parseRoleTemplate(source)).toBeNull();
});
```

- [ ] **Step 2: Run them.** Expected: fail, because the modules do not exist.
- [ ] **Step 3: Implement.** The parser compares the complete text, from the start to the end. It does not trim.
- [ ] **Step 4: Run.** `pnpm -C ts/apps/iam-console exec vitest run tests/unit/role-table.test.ts tests/unit/role-template.test.ts`.
  Expected: pass. `roles.rs` is already an input of the `test` task in `moon.yml`.
- [ ] **Step 5: Commit.** `feat(ts): add the role catalog and the role template parser (SMA-1117)`

---

### Task 3: The shared access helpers

**Files:**
- Create: `app/(console)/_access/load.ts`, `app/(console)/_access/degraded.tsx`
- Test: `tests/unit/access-gate.test.ts`, `tests/integration/policies-read.test.ts`

**Interfaces:**
- Consumes: `capabilityOutcome` (`@paigasus/discovery/client`), `readBounded` (`lib/bounded-read.ts`),
  `callIam`, `IamClients`, `IamResult`. Model: `app/(console)/audit/load.ts`.
- Produces (SMA-1119 uses all of them):

```ts
// load.ts, server-only
export type AccessGate = 'not-found' | 'degraded' | 'available';
export function accessGate(state: ServiceState): AccessGate; // capability 'iam.authz.cedar'
export type PolicyDoc = { readonly id: string; readonly kind: string; readonly source: string; readonly description: string; readonly system: boolean };
export type PolicyList = { readonly policies: readonly PolicyDoc[]; readonly truncated: boolean };
export function readPolicies(deps: { readonly authz: Pick<IamClients['authz'], 'listPolicies'> }): Promise<IamResult<PolicyList>>;

// degraded.tsx, a server component: the view of the Audit page for a degraded IAM
export function AccessDegraded(props: { readonly title: string; readonly crumbs: readonly { readonly label: string; readonly href?: string }[]; readonly testId: string }): ReactElement;
```

- [ ] **Step 1: Write the failing tests**

```ts
// access-gate.test.ts
it.each([
  ['absent', { state: 'absent', service: 'iam' }, 'not-found'],
  ['available without the key', available(['iam.audit']), 'not-found'],
  ['available with the key', available(['iam.authz.cedar']), 'available'],
  ['degraded', degraded([]), 'degraded'],
] as const)('%s', (_label, state, gate) => {
  expect(accessGate(state)).toBe(gate);
});

// policies-read.test.ts, with startFakeIam and clientsFor as in users-page.test.ts
const policy = { policyId: 'org_admin', kind: 'template', source: 'permit(…);', description: 'Manage', system: true };

it('reads one page and maps each field', async () => {
  iam.setHandlers({ 'authz.listPolicies': () => ({ policies: [policy] }) });
  const calls = callsSince(iam);
  expect(await readPolicies({ authz: clientsFor(iam).authz })).toEqual({
    ok: true,
    value: { policies: [{ id: 'org_admin', kind: 'template', source: 'permit(…);', description: 'Manage', system: true }], truncated: false },
  });
  expect(calls('authz.listPolicies').map((call) => call.request)).toMatchObject([{ limit: 200, offset: 0n }]);
});

it('returns the denial of IAM', async () => {
  iam.setHandlers({ 'authz.listPolicies': () => { throw denial(); } });
  const result = await readPolicies({ authz: clientsFor(iam).authz });
  if (result.ok) throw new Error('expected a denial');
  expect(result.error.presentation).toBe('forbidden');
});
```

- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.** `AccessDegraded` uses `ConsolePage`, `PageHeader`, `ErrorState` and
  `PRESENTATION_COPY.degraded`.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the shared policy read of the access pages (SMA-1117)`

---

### Task 4: The roles list

**Files:**
- Create: `app/(console)/roles/page.tsx`, `app/(console)/roles/model.ts`, `app/(console)/roles/roles-table.tsx`
- Test: `tests/unit/roles-model.test.ts`, `tests/unit/roles-pages.test.tsx`

**Interfaces:**
- Consumes: Task 2 (`ROLE_SCOPES`, `scopeText`, `parseRoleTemplate`), Task 3 (`accessGate`, `readPolicies`,
  `AccessDegraded`, `PolicyDoc`), `useTableView`, `SortableTableHead`, `TableFilter` from `@paigasus/ui`.
- Produces:

```ts
// model.ts, client-safe
export type RoleView = { readonly key: string; readonly label: string; readonly scope: string; readonly description: string; readonly source: string; readonly actions: RoleActions | null };
/** The system templates. The order of ROLE_SCOPES first, then unknown roles by key. */
export function toRoles(policies: readonly PolicyDoc[]): RoleView[];
export function actionsText(actions: RoleActions | null): string; // "All", "44", "Unknown"
// roles-table.tsx, 'use client'
export function RolesTable(props: { readonly roles: readonly RoleView[] }): ReactElement;
```

- `model.ts` imports `PolicyDoc` with `import type`, because `_access/load.ts` is `server-only`.
- `actions` in the sort: `all` is the highest number, `null` is last.
- The role name links to `/iam/roles/<key>` with `ZoneLink` and `prefetch={false}`.

- [ ] **Step 1: Write the failing tests**

```ts
// roles-model.test.ts
it('takes the system templates only, in the order of the catalog', () => {
  const doc = (id: string, over: Partial<PolicyDoc> = {}): PolicyDoc => ({ id, kind: 'template', source: 'x', description: `About ${id}`, system: true, ...over });
  const roles = toRoles([doc('zz_new'), doc('org_member'), doc('org_admin'), doc('forbid-archived-writes', { kind: 'static' }), doc('custom-t', { system: false })]);
  expect(roles.map((role) => [role.key, role.label, role.scope])).toEqual([
    ['org_admin', 'Org admin', 'Organization'],
    ['org_member', 'Org member', 'Organization'],
    ['zz_new', 'zz_new', 'Unknown'],
  ]);
  expect(roles.map((role) => actionsText(role.actions))).toEqual(['Unknown', 'Unknown', 'Unknown']);
});
```

```tsx
// roles-pages.test.tsx, jsdom. Copy the mocks and `mountStreamed` of tests/unit/list-pages.test.tsx, with
// `authz: { listPolicies: mocks.listPolicies }` and the capability iam.authz.cedar.
it('shows the card, the text and one row for each role', async () => {
  const view = await mountStreamed(RolesPage);
  expect(headings()).toEqual(['Roles']);
  const card = within(view.getByRole('region', { name: 'System roles' }));
  expect(card.getByText('Paigasus defines these roles. You cannot change them.')).toBeInTheDocument();
  expect(card.getAllByRole('columnheader').map((cell) => cell.textContent)).toEqual(['Role', 'Can be granted on', 'Actions', 'Description']);
  expect(card.getByRole('link', { name: 'Org admin' })).toHaveAttribute('href', '/iam/roles/org_admin');
});
it('is a 404 without the capability and makes no IAM call', async () => { /* expects the notFound() digest and 0 listPolicies calls */ });
it('shows the degraded view and makes no IAM call', async () => { /* getByTestId('roles-degraded'), 0 calls */ });
it('gives the 403 of IAM to PageError', async () => { /* a PermissionDenied error rejects with the forbidden() digest */ });
```

  Use the way of `list-pages.test.tsx` and `audit-gate.test.ts` to assert `notFound()` and `forbidden()`. Add a
  Testing Library test of `RolesTable`: a click on "Actions" sorts, and 17 rows show the filter "Filter roles",
  which finds a role by its label, its key and its description.
- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.** `export const metadata: Metadata = { title: 'Roles' };`. The crumb is
  `[{ label: 'Roles' }]`. A cut list shows the notice "IAM has more than 1000 policies. A role can be missing
  here." above the table. A list with no role shows `EmptyState` "No roles".
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): show the system roles in the IAM console (SMA-1117)`

---

### Task 5: The role page

**Files:**
- Create: `app/(console)/roles/[role]/page.tsx`, `app/(console)/roles/[role]/load.ts`,
  `app/(console)/roles/[role]/holders-section.tsx`
- Test: `tests/integration/role-holders.test.ts`, `tests/unit/roles-pages.test.tsx` (extend)

**Interfaces:**
- Consumes: `toRoles`, `RoleView` (Task 4), `isRootOnly`, `isKnownRole` (Task 2), Task 3, `ROOT_PRN`,
  `SectionError`, `PageError`, `PAGE_SIZE` (50).
- Produces (a later sub-issue adds the grant and the revoke to `holders-section.tsx`):

```ts
/** name and email are null for a principal that is not a user. */
export type Holder = { readonly grantId: string; readonly principalPrn: string; readonly name: string | null; readonly email: string | null };
export type RoleHolders = { readonly holders: readonly Holder[]; readonly cut: boolean };
export function loadRoleHolders(deps: { readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>; readonly users: Pick<IamClients['users'], 'batchGetUsers'> }, roleKey: string): Promise<IamResult<RoleHolders>>;
```

- [ ] **Step 1: Write the failing tests**

```ts
// role-holders.test.ts
const USER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f1';
const ACCOUNT = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f2';

it('makes two calls for any number of holders and marks a principal that is no user', async () => {
  iam.setHandlers({
    'authz.listRoleGrants': () => ({ grants: [USER, ACCOUNT].map((principalPrn, i) => ({ id: `g${String(i)}`, principalPrn, roleKey: 'platform_admin', scopePrn: ROOT_PRN })) }),
    'users.batchGetUsers': () => ({ users: [{ prn: USER, email: 'ada@example.com', displayName: 'Ada', status: 'active' }] }),
  });
  const calls = callsSince(iam);
  const result = await loadRoleHolders(clientsFor(iam), 'platform_admin');
  expect(result).toEqual({ ok: true, value: { cut: false, holders: [
    { grantId: 'g0', principalPrn: USER, name: 'Ada', email: 'ada@example.com' },
    { grantId: 'g1', principalPrn: ACCOUNT, name: null, email: null },
  ] } });
  expect(calls('authz.listRoleGrants').map((c) => c.request)).toMatchObject([{ principalPrn: '', scopePrn: ROOT_PRN, roleKey: 'platform_admin', limit: 50 }]);
  expect(calls('users.batchGetUsers').map((c) => c.request)).toMatchObject([{ scopePrn: '', principalPrns: [USER, ACCOUNT] }]);
});
it('makes no BatchGetUsers call when nobody has the role', async () => { /* grants: [] → holders [], 0 calls */ });
it('sets cut for a full page of 50 grants', async () => { /* 50 grants → cut: true */ });
it('returns the first error of the two calls', async () => { /* denial from batchGetUsers → ok: false, forbidden */ });
```

  Page tests, each with the exact text:

  | Case | Expected |
  |---|---|
  | `org_admin` | `h1` "Org admin", the key beside it as `<code>`, card "Details", card "Actions (n)", each action in a list item. Text "A custom policy can permit or forbid more." Card "Who has this role": "Open the Members page of an organization, a team or a project and filter by this role." and the link "Organizations" to `/iam/orgs`. No `listRoleGrants` call |
  | `platform_admin` | Card "Actions" with "All actions". The table Name, Email, Principal |
  | A holder that is no user | Name "Service account", Email "—", the PRN |
  | No holder | `EmptyState` "Nobody has this role" |
  | 50 holders | The notice "The list shows the first 50 holders." |
  | Failed holders read | `SectionError` in the card. The cards "Details" and "Actions" stay |
  | Unreadable template | "The console cannot read the action list." and the Cedar text in a `<pre>` |
  | A role with an unknown scope | "The console does not know where this role can be granted." No holders call |
  | `/iam/roles/nobody`, `/iam/roles/Org%20Admin`, `/iam/roles/forbid-archived-writes` | 404 |

- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.** Check the segment with `/^[a-z][a-z0-9_]{0,63}$/` before the first IAM call. Read the
  policies first, and the holders only for `isRootOnly`. Crumbs: `Roles` with a link, then the label.
  `metadata.title` is `'Role'`. The `<pre>` has `tabIndex={0}`, `role="region"`, the label "Policy text" and
  `dir="ltr"`. The text is a text child. A user with an empty display name shows the email as the name.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): show the actions and the holders of a role (SMA-1117)`

---

### Task 6: The e2e rows, the documents and the full check

**Files:**
- Create: `tests/e2e/roles.spec.ts`, `tests/support/axe.ts`
- Modify: `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts`, `tests/unit/roles-pages.test.tsx`,
  `package.json`, `ts/pnpm-lock.yaml`, `README.md`, `tests/unit/titles.test.ts`,
  `ts/packages/paigasus-console-core/testing/dev-world.ts`, `…/tests/unit/dev-world.test.ts`

**Interfaces:**
- Produces: the rows R27, R28, R29. The next free row is R30.
- Produces for SMA-1118 and SMA-1119: `expectNoAxeViolations(target?: Element): Promise<void>` in
  `tests/support/axe.ts`; the default handler `'authz.listPolicies'` in `worldHandlers()` over the exported
  constant `WORLD_POLICIES`, which holds `platform_admin`, `org_admin` (two actions), `forbid-archived-writes` and
  the custom static policy `disable-identity-link-writes`.

- [ ] **Step 1: Merge `main`.** `git fetch origin && git merge origin/main -m "chore(repo): merge main"`. If
  SMA-1112 is in it, add `'(console)/roles/page.tsx': 'Roles'` and `'(console)/roles/[role]/page.tsx': 'Role'` to
  `titles.test.ts`. If it is not, write in the pull request that these two rows are missing.
- [ ] **Step 2: Add the axe helper.** `"axe-core": "catalog:"` in `devDependencies`, then `pnpm -C ts install`. Copy
  `ts/packages/paigasus-ui/tests/axe.ts`. Add one axe case for the list and one for the role page.
- [ ] **Step 3: Extend the fakes.** `authz.listRoleGrants` of `world.ts` also filters by `roleKey` when it is not
  empty. Add `authz.listPolicies` to `world.ts` and to `dev-world.ts`, and to the `REQUIRED` list of
  `dev-world.test.ts`. A page of the dev stack then does not fail with "unimplemented".
- [ ] **Step 4: Write the rows**

```ts
test('R27: Root opens a role from the menu and sees its actions (SMA-1117)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Roles', exact: true }).click();
  await page.waitForURL((url) => url.pathname === '/iam/roles');
  await page.getByRole('link', { name: 'Org admin' }).click();
  await page.waitForURL((url) => url.pathname === '/iam/roles/org_admin');
  await expect(page.locator('h1')).toHaveText('Org admin');
  await expect(page.getByRole('region', { name: 'Actions (2)' }).getByRole('listitem')).toHaveCount(2);
});

test('R28: a user who is not Root has no Roles entry and gets a 403 on each roles page (SMA-1117)', async ({ page, harness }) => {
  harness.useWorld({
    allow: ALL_ACTIONS.filter((action) => action !== 'ListPolicies'),
    overrides: { 'authz.listPolicies': () => { throw denial(); } },
  });
  await signIn(page, harness);
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Roles', exact: true })).toHaveCount(0);
  for (const path of ['/iam/roles', '/iam/roles/org_admin']) {
    const response = await page.goto(harness.url(path));
    expect(response?.status()).toBe(403);
    await expect(page.getByTestId('forbidden-view')).toBeVisible();
  }
});

test('R29: the roles pages need iam.authz.cedar: 404 without it, the degraded view with a degraded IAM (SMA-1117)', async ({ page, harness }) => {
  await signIn(page, harness);
  const before = harness.iam.callsTo('authz.listPolicies').length;
  harness.useWorld({ descriptor: { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.audit'] } });
  expect((await page.goto(harness.url('/iam/roles')))?.status()).toBe(404);
  harness.useWorld({ descriptor: { status: 503 } });
  expect((await page.goto(harness.url('/iam/roles')))?.status()).toBe(200);
  await expect(page.getByTestId('roles-degraded')).toBeVisible();
  expect(harness.iam.callsTo('authz.listPolicies').length).toBe(before);
});
```

  In R27, `/iam/roles/nobody` is also a 404. In `e2e-rows.test.ts` set `length: 29`, and name this plan and its
  three rows in the header comment and in the `describe` text.
- [ ] **Step 5: README.** Change "`R1`–`R26`" to "`R1`–`R29`". Add the heading `## Screens` with one line for each
  path under `(console)`. The two new lines: `/iam/roles` and `/iam/roles/[role]`, "Root only. Needs
  `iam.authz.cedar`. The action list comes from the policy text of IAM."
- [ ] **Step 6: Run the full check**

```bash
pnpm -C ts/apps/iam-console exec vitest run
pnpm -C ts/packages/paigasus-console-core exec vitest run
pnpm -C ts/apps/iam-console exec tsc --noEmit && pnpm -C ts/packages/paigasus-console-core exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts/apps/iam-console exec eslint .
TSESTREE_SINGLE_RUN=false pnpm -C ts/packages/paigasus-console-core exec eslint .
pnpm -C ts exec prettier --check $(git diff --name-only origin/main --relative=ts -- ts)
```

  Quote paths with `(console)` when you name them. For the e2e tier use `moon run iam-console-ts:test-e2e`. On the
  development Mac it can need a temporary Playwright configuration. Do not commit that file. If the tier does
  not run, write so in the pull request; CI gives the verdict. The gateway e2e tier uses this app as an input, and
  the layout makes one more `IsAuthorized` call for each render, so CI also runs that tier.
- [ ] **Step 7: Commit.** `feat(ts): add the e2e rows and the documents of the roles pages (SMA-1117)`
