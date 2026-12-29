# IAM console user detail page (SMA-1118) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root opens one user and sees the profile, the external identities, the roles and the memberships.

**Architecture:** One read-only server page, `/iam/users/[user]`. One loader makes one call to find the user, then
four reads in parallel. Each of the four gives its own result, so a failure stays in its card.

**Tech Stack:** Next 16 (App Router), React 19, TypeScript, `@paigasus/ui`, `@paigasus/app-shell`,
`@paigasus/console-core`, vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-29-iam-console-access-pages-design.md`, section 5 (without the identity
writes) and "Tests".

**Depends on:** SMA-1110 and SMA-1111, both in `main`, for Tasks 1 to 3. Task 4 needs SMA-1112 in `main`. Task 5
needs SMA-1117 in `main`.

**Runs beside:** SMA-1117, SMA-1120 and the open pull request of SMA-1112. Tasks 1 to 3 create new files only, so
they have no conflict.

| Shared file | Owner | When this plan edits it |
|---|---|---|
| `app/(console)/users/page.tsx`, `app/(console)/orgs/_members/members-view.tsx`, `tests/unit/titles.test.ts` | SMA-1112 | Task 4, after SMA-1112 is merged |
| `tests/unit/e2e-rows.test.ts`, `tests/e2e/support/world.ts`, `ts/packages/paigasus-console-core/testing/dev-world.ts`, `README.md` | SMA-1117 | Task 5, after SMA-1117 is merged |
| `lib/nav.ts`, `app/(console)/layout.tsx`, `ts/packages/paigasus-console-core/src/**`, `package.json` | SMA-1117 | Never |

## Global Constraints

- Write only the key SMA-1118 in commit messages and in the pull request. Do not write the key of the parent
  issue.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Commit messages are `feat(ts): …`, each
  line 100 characters or less, with the attribution trailer of your session.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- UI text is in Simplified Technical English. Copy the quoted texts exactly.
- No `loading.tsx`, no Suspense boundary, no `generateMetadata`, no Server Action, no write call.
- At most five IAM calls for a person with few rows, for any number of roles. No call for each row.
- One `h1`. The page shows no sessions and no service accounts, and it does not mention them.
- Each date uses `<DateTime>`. Each link to this page has `prefetch={false}`.
- No `--no-verify`, no amend followed by reset, no host software.

## Review Focus

1. `FindUserByEmail` answers with another person: the page must not show their identities. Task 1.
2. The UUID of a service account, an unknown UUID and a segment that is not a UUID: each is a 404. Tasks 1 and 3.
3. One failed read must not hide the other cards. Tasks 1 and 3.
4. A role at an agent, at Root, or with a scope that the console cannot read. Task 2.
5. The member lists link here only when the caller can search all users. Task 4.

(All paths are relative to `ts/apps/iam-console/`, unless a path starts with `ts/`.)

---

### Task 1: The loader

**Files:**
- Create: `app/(console)/users/[user]/load.ts`
- Test: `tests/integration/user-page.test.ts`

**Interfaces:**
- Consumes: `isUuid`, `principalPrn`, `callIam`, `IamClients`, `IamResult` (`@paigasus/console-core`), `readBounded`
  (`lib/bounded-read.ts`), `timestampIso` (`lib/time.ts`), `toUserRow`, `UserRow` (`lib/users.ts`).
- Produces:

```ts
export type Identity = { readonly id: string; readonly issuer: string; readonly subject: string; readonly linkedAt: string | null };
/** null when IAM answered with another user for this email, or the user has no email. */
export type Identities = { readonly createdAt: string | null; readonly identities: readonly Identity[] } | null;
export type GrantRow = { readonly id: string; readonly roleKey: string; readonly scopePrn: string };
export type MembershipRow = { readonly id: string; readonly nodePrn: string; readonly since: string | null };
export type Cut<T> = { readonly rows: readonly T[]; readonly truncated: boolean };
export type UserPageData = {
  readonly user: UserRow;
  readonly identities: IamResult<Identities>;
  readonly grants: IamResult<readonly GrantRow[]>;
  readonly memberships: IamResult<Cut<MembershipRow>>;
  /** Organization id to name. */
  readonly orgNames: IamResult<ReadonlyMap<string, string>>;
};
export type UserPageDeps = {
  readonly users: Pick<IamClients['users'], 'batchGetUsers' | 'findUserByEmail'>;
  readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>;
  readonly tenancy: Pick<IamClients['tenancy'], 'listMemberships' | 'listOrganizations'>;
};
/** `null` in `value` means that no user has this id. `userId` must be a UUID. */
export function loadUserPage(deps: UserPageDeps, userId: string): Promise<IamResult<UserPageData | null>>;
```

- [ ] **Step 1: Write the failing tests**

```ts
const USER_ID = '0190a1e5-0000-7000-8000-0000000000f1';
const PRN = `prn:pgs:iam:::principal/${USER_ID}`;
const summary = { prn: PRN, email: 'ada@example.com', displayName: 'Ada Lovelace', status: 'active' };
const at = { seconds: 1_788_000_000n, nanos: 0 };
const METHODS = ['users.batchGetUsers', 'users.findUserByEmail', 'authz.listRoleGrants', 'tenancy.listMemberships', 'tenancy.listOrganizations'] as const;

function script(overrides: FakeIamHandlers = {}): void {
  iam.setHandlers({
    'users.batchGetUsers': () => ({ users: [summary] }),
    'users.findUserByEmail': () => ({ user: { ...summary, audit: { createdAt: at }, externalIdentities: [{ id: 'i1', issuer: 'https://idp.example.com', subject: 'ada', audit: { createdAt: at } }] } }),
    'authz.listRoleGrants': () => ({ grants: [{ id: 'g1', principalPrn: PRN, roleKey: 'org_admin', scopePrn: `prn:pgs:iam:::organization/${IDS.orgA}` }] }),
    'tenancy.listMemberships': () => ({ memberships: [{ id: 'm1', principalPrn: PRN, nodePrn: `prn:pgs:iam:::organization/${IDS.orgA}`, audit: { createdAt: at } }] }),
    'tenancy.listOrganizations': () => ({ organizations: [{ prn: `prn:pgs:iam:::organization/${IDS.orgA}`, name: 'Acme' }] }),
    ...overrides,
  });
}

it('makes exactly five calls and joins the answers', async () => {
  script();
  const calls = callsSince(iam);
  const result = await loadUserPage(clientsFor(iam), USER_ID);
  if (!result.ok || result.value === null) throw new Error('expected a user');
  expect(result.value.user.displayName).toBe('Ada Lovelace');
  expect(result.value.identities).toEqual({ ok: true, value: { createdAt: '2026-08-29T10:40:00.000Z', identities: [{ id: 'i1', issuer: 'https://idp.example.com', subject: 'ada', linkedAt: '2026-08-29T10:40:00.000Z' }] } });
  expect(result.value.orgNames).toEqual({ ok: true, value: new Map([[IDS.orgA, 'Acme']]) });
  expect(METHODS.map((method) => calls(method).length)).toEqual([1, 1, 1, 1, 1]);
  expect(calls('users.batchGetUsers')[0]?.request).toMatchObject({ scopePrn: '', principalPrns: [PRN] });
  expect(calls('authz.listRoleGrants')[0]?.request).toMatchObject({ principalPrn: PRN, scopePrn: '', roleKey: '' });
  expect(calls('tenancy.listMemberships')[0]?.request).toMatchObject({ filter: { case: 'principalPrn', value: PRN }, limit: 200 });
});

it('gives null and stops when no user has the id', async () => {
  script({ 'users.batchGetUsers': () => ({ users: [] }) });
  const calls = callsSince(iam);
  expect(await loadUserPage(clientsFor(iam), USER_ID)).toEqual({ ok: true, value: null });
  expect(METHODS.map((method) => calls(method).length)).toEqual([1, 0, 0, 0, 0]);
});

it('does not show the identities of another person', async () => {
  script({ 'users.findUserByEmail': () => ({ user: { ...summary, prn: IDS.principalPrn, externalIdentities: [] } }) });
  const result = await loadUserPage(clientsFor(iam), USER_ID);
  if (!result.ok || result.value === null) throw new Error('expected a user');
  expect(result.value.identities).toEqual({ ok: true, value: null });
});

it.each([
  ['users.findUserByEmail', 'identities'],
  ['authz.listRoleGrants', 'grants'],
  ['tenancy.listMemberships', 'memberships'],
  ['tenancy.listOrganizations', 'orgNames'],
] as const)('keeps the page when %s fails', async (method, section) => {
  script({ [method]: () => { throw denial(); } });
  const result = await loadUserPage(clientsFor(iam), USER_ID);
  if (!result.ok || result.value === null) throw new Error('expected a user');
  expect(result.value[section].ok).toBe(false);
  expect((['identities', 'grants', 'memberships', 'orgNames'] as const).filter((key) => !result.value![key].ok)).toEqual([section]);
});

it('returns the denial of BatchGetUsers as the error of the page', async () => { /* ok: false, presentation 'forbidden', no other call */ });
```

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/iam-console exec vitest run tests/integration/user-page.test.ts`. Expected:
  fail.
- [ ] **Step 3: Implement.** Compare the PRNs with `parsePrincipalPrn(...)?.id`, not as text. For an empty email, make
  no `FindUserByEmail` call and give `null`.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): load one user with roles and memberships (SMA-1118)`

---

### Task 2: The groups of roles and the names of nodes

**Files:**
- Create: `app/(console)/users/[user]/model.ts`
- Test: `tests/unit/user-detail-model.test.ts`

**Interfaces:**
- Consumes: `parseTenancyPrn`, `parseAgentPrn`, `ROOT_PRN` (`@paigasus/console-core`), `GrantRow` (Task 1), `roleLabel`
  (`app/(console)/orgs/_members/roles.ts`).
- Produces:

```ts
export type RoleLine = {
  readonly id: string;
  readonly roleKey: string;
  /** "Organization", "Team 3f2a0000…", "Agent 77c10000…"; '' in the group Platform; the PRN when it cannot be read. */
  readonly node: string;
  readonly nodePrn: string;
  readonly role: string;
  readonly link: { readonly label: 'Members' | 'Organization'; readonly href: string } | null;
};
export type RoleGroup = { readonly key: string; readonly title: string; readonly lines: readonly RoleLine[] };
export function groupRoles(grants: readonly GrantRow[], orgNames: ReadonlyMap<string, string>): RoleGroup[];
/** The organization and the node of a membership. */
export function nodeCells(nodePrn: string, orgNames: ReadonlyMap<string, string>): { readonly organization: string; readonly node: string };
```

- Order of the groups: "Platform", then the organizations by title, then "Other". Order in a group: organization,
  team, project, agent, then the role label.
- An organization with no name in the map has the title `Organization <first 8 characters>…`.
- `nodeCells` of a PRN that cannot be read gives the organization `—` and the PRN as the node.

| Scope | Link |
|---|---|
| Organization | "Members", `/iam/orgs/<org>/members` |
| Team | "Members", `/iam/orgs/<org>/teams/<team>/members` |
| Project | "Organization", `/iam/orgs/<org>` |
| Root, agent, other | none |

- [ ] **Step 1: Write the failing tests**

```ts
it('groups by organization, with Platform first and an unreadable scope last', () => {
  const groups = groupRoles(
    [
      { id: '1', roleKey: 'agent_user', scopePrn: agentPrn },
      { id: '2', roleKey: 'project_admin', scopePrn: `prn:pgs:iam::${IDS.orgA}:project/${IDS.projectA1}` },
      { id: '3', roleKey: 'team_admin', scopePrn: `prn:pgs:iam::${IDS.orgA}:team/${IDS.teamA1}` },
      { id: '4', roleKey: 'org_admin', scopePrn: `prn:pgs:iam:::organization/${IDS.orgA}` },
      { id: '5', roleKey: 'org_member', scopePrn: `prn:pgs:iam:::organization/${IDS.orgB}` },
      { id: '6', roleKey: 'platform_admin', scopePrn: ROOT_PRN },
      { id: '7', roleKey: 'zz_new', scopePrn: 'not-a-prn' },
    ],
    new Map([[IDS.orgA, 'Acme']]),
  );
  expect(groups.map((group) => [group.title, group.lines.map((line) => [line.id, line.node, line.link?.href ?? null])])).toEqual([
    ['Platform', [['6', '', null]]],
    ['Acme', [
      ['4', 'Organization', `/iam/orgs/${IDS.orgA}/members`],
      ['3', 'Team 0190a1b2…', `/iam/orgs/${IDS.orgA}/teams/${IDS.teamA1}/members`],
      ['2', 'Project 0190a1c3…', `/iam/orgs/${IDS.orgA}`],
      ['1', `Agent ${AGENT_ID.slice(0, 8)}…`, null],
    ]],
    ['Organization 0190a100…', [['5', 'Organization', `/iam/orgs/${IDS.orgB}/members`]]],
    ['Other', [['7', 'not-a-prn', null]]],
  ]);
});
it('names the node of a membership', () => {
  expect(nodeCells(`prn:pgs:iam::${IDS.orgA}:team/${IDS.teamA1}`, new Map([[IDS.orgA, 'Acme']]))).toEqual({ organization: 'Acme', node: 'Team 0190a1b2…' });
});
```

  Take `agentPrn` in the form that the test of `parseAgentPrn` in `ts/packages/paigasus-console-core/tests` uses, with
  the organization `IDS.orgA`.
- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): group the roles of a user by organization (SMA-1118)`

---

### Task 3: The page

**Files:**
- Create: `app/(console)/users/[user]/page.tsx`, `app/(console)/users/[user]/user-sections.tsx` (server components)
- Test: `tests/unit/user-detail-page.test.tsx`

**Interfaces:**
- Consumes: `loadUserPage`, its types (Task 1), `groupRoles`, `nodeCells` (Task 2), `PageError`, `SectionError`,
  `userStatusLabel`.
- Produces: the route `/iam/users/<principal UUID>`; the regions "Profile", "External identities", "Roles" and
  "Memberships".

- [ ] **Step 1: Write the failing tests.** Copy the mocks and `mountStreamed` of `tests/unit/list-pages.test.tsx`. Mock
  the five methods of Task 1.

  | Case | Expected |
  |---|---|
  | Full data | `h1` "Ada Lovelace", badge "Active", the email below. Four regions in the order above |
  | Profile | Name, Email, Status, Principal (`<code>`), Created (`<time>`) |
  | Status `disabled` | Badge "Disabled" |
  | No display name | The `h1` and the last crumb show the email |
  | Identities | Columns Issuer, Subject, Linked |
  | No identity | `EmptyState` "No external identity. This person cannot sign in." |
  | Another person in the answer | "Not available" in the card and at Created. No issuer in the document |
  | Roles | One heading `h3` for each group, one line for each role, and "Custom policies can also permit or forbid access." The full PRN is in the `title` of the node |
  | No role | `EmptyState` "No roles" |
  | Memberships | Columns Organization, Node, Since |
  | No membership | `EmptyState` "No memberships" |
  | More than 1000 memberships | "The list shows the first 1000 memberships." |
  | One failed read | `SectionError` in that card, and the three other cards |
  | Failed organization names | The cards stay, with `Organization 0190a100…` and the line "Organization names are not available." |
  | `not-a-uuid`, and a UUID with no user | `notFound()`. The first one makes no IAM call |
  | A denial of `BatchGetUsers` | `forbidden()` |

- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.** `metadata.title` is `'User'`. Crumbs: `Users` with the link `/iam/users`, then the name. The
  page needs no capability. The page does not import a file of SMA-1117. The row "Platform admin" has no link yet.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the user detail page to the IAM console (SMA-1118)`

---

### Task 4: The links to the page, after SMA-1112 is merged

**Files:**
- Modify: `lib/users.ts`, `app/(console)/users/page.tsx`, `app/(console)/orgs/_members/members-view.tsx`,
  `tests/unit/titles.test.ts`
- Test: `tests/unit/list-pages.test.tsx`, `tests/unit/members-view.test.tsx`

**Interfaces:**
- Consumes: `view.canSearchAll` of `MembersPageView`; `parsePrincipalPrn`.
- Produces: `userHref(prn: string): string | null` in `lib/users.ts`. It gives `/iam/users/<id>`, and `null` for a PRN
  that is not a principal.

- [ ] **Step 1: Merge `main`** (`chore(repo): merge main`). Do not start before SMA-1112 is in it.
- [ ] **Step 2: Write the failing tests**

```tsx
// list-pages.test.tsx
it('links the name of each user to the user page', async () => {
  mocks.searchUsers.mockResolvedValue({ users: [{ prn: `prn:pgs:iam:::principal/${USER_ID}`, email: 'ada@example.com', displayName: 'Ada', status: 'active' }], nextCursor: '' });
  const view = await mountStreamed(UsersPage);
  expect(view.getByRole('link', { name: 'Ada' })).toHaveAttribute('href', `/iam/users/${USER_ID}`);
});
// members-view.test.tsx, with the view builder of that file
it.each([[true, 1], [false, 0]])('links a member name only for a caller who can search all users: %s', (canSearchAll, links) => {
  renderView({ ...VIEW, canSearchAll });
  expect(screen.queryAllByRole('link', { name: MEMBER_NAME })).toHaveLength(links);
});
```

  `MEMBER_NAME` is the name of a user row of the fixture. A row that is not a user has no link.
- [ ] **Step 3: Run them.** Expected: fail.
- [ ] **Step 4: Implement** with `ZoneLink` and `prefetch={false}`. A user with an empty name shows the email as the link.
  Add `'(console)/users/[user]/page.tsx': 'User'` to `titles.test.ts`. The loaders make no new call.
- [ ] **Step 5: Run.** The three test files. Expected: pass.
- [ ] **Step 6: Commit.** `feat(ts): link the user lists to the user page (SMA-1118)`

---

### Task 5: The shared files and the full check, after SMA-1117 is merged

**Files:**
- Create: `tests/e2e/user-detail.spec.ts`
- Modify: `app/(console)/users/[user]/user-sections.tsx`, `tests/unit/user-detail-page.test.tsx`,
  `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts`, `README.md`,
  `ts/packages/paigasus-console-core/testing/dev-world.ts`, `…/tests/unit/dev-world.test.ts`

**Interfaces:**
- Consumes from SMA-1117: the route `/iam/roles/platform_admin`, `expectNoAxeViolations` (`tests/support/axe.ts`), the
  rows R27 to R29 in `e2e-rows.test.ts`.
- Produces: the rows R30 and R31. SMA-1119 has R32 and R33. If SMA-1119 is merged first, take the next two free
  numbers, because the list has no gap.

- [ ] **Step 1: Merge `main`.** Do not start before SMA-1117 is in it.
- [ ] **Step 2: The role link.** Write the test first: the line "Platform admin" has a link to
  `/iam/roles/platform_admin`, with `prefetch={false}`. No other role has a link on its name. Add one axe case with
  full data.
- [ ] **Step 3: Extend the fakes.** Add `'users.findUserByEmail'` to the default handlers of `world.ts` and of
  `dev-world.ts`. It answers the user of `users.batchGetUsers` with one identity, and NotFound for another email. Add
  it to `REQUIRED` in `dev-world.test.ts`. In both files `tenancy.listMemberships` answers an empty `nodePrn` for the
  filter `principalPrn`. Make it answer the PRN of the organization.
- [ ] **Step 4: Write the rows**

```ts
test('R30: Root opens a user and sees the four sections (SMA-1118)', async ({ page, harness }) => {
  await signIn(page, harness);
  const response = await page.goto(harness.url(`/iam/users/${PRINCIPAL_ID}`));
  expect(response?.status()).toBe(200);
  await expect(page.locator('h1')).toHaveText('E2E User');
  for (const name of ['Profile', 'External identities', 'Roles', 'Memberships']) await expect(page.getByRole('region', { name })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Roles' })).toContainText('Org admin');
});

test('R31: a user who is not Root gets a 403, and an unknown user is a 404 (SMA-1118)', async ({ page, harness }) => {
  await signIn(page, harness);
  for (const path of ['/iam/users/not-a-uuid', '/iam/users/0190a1e5-0000-7000-8000-00000000dead']) {
    expect((await page.goto(harness.url(path)))?.status()).toBe(404);
  }
  harness.useWorld({ overrides: { 'users.batchGetUsers': () => { throw denial(); } } });
  expect((await page.goto(harness.url(`/iam/users/${PRINCIPAL_ID}`)))?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
});
```

  `PRINCIPAL_ID` is the UUID of `PRINCIPAL_PRN`. In `e2e-rows.test.ts` add 2 to the length, and name this plan and its
  rows in the comment and in the `describe` text.
- [ ] **Step 5: README.** Correct the last row number in "Test tiers". Add the line `/iam/users/[user]` to "Screens":
  "Root only. Read-only. The search of the Users page finds the person."
- [ ] **Step 6: Run the full check**

```bash
pnpm -C ts/apps/iam-console exec vitest run
pnpm -C ts/packages/paigasus-console-core exec vitest run
pnpm -C ts/apps/iam-console exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts/apps/iam-console exec eslint .
pnpm -C ts exec prettier --check $(git diff --name-only origin/main --relative=ts -- ts)
```

  For the e2e tier use `moon run iam-console-ts:test-e2e`. On the development Mac it can need a temporary Playwright
  configuration. Do not commit that file. If the tier does not run, write so in the pull request; CI gives the
  verdict.
- [ ] **Step 7: Commit.** `feat(ts): add the e2e rows of the user page (SMA-1118)`
