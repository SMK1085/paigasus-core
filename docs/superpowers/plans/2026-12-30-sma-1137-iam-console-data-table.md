# The iam-console tables on the DataTable layer (SMA-1137) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move the 10 tables of `ts/apps/iam-console` that use the old table tools to `DataTable`.

**Architecture:** Each table gets a `'use client'` file with a module-level `defineDataTable` constant and its row type. The server page builds plain rows field by field and renders `DataTable` with that definition. Tables 1 to 6 use the server mode with a pager. Tables 7 to 10 use the complete mode with sort, filter and grouping in the browser.

**Tech Stack:** TypeScript, React 19, Next.js 16 App Router, `@paigasus/ui/data-table`, vitest with jsdom, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-30-sma-1137-iam-console-data-table-design.md`. "Section N" below means section N of its "Design" part.

**Short names:** `$W` = `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1137-iam-data-table`, `IAM` = `ts/apps/iam-console`, `C` = `IAM/app/_components`, `P` = `IAM/app/(console)`, `M` = `P/orgs/_members`, `T` = `IAM/tests/unit`. Quote a path with `(console)` or `[org]` in the shell.

## Global Constraints

- Work only in `$W`. Only `ts/apps/iam-console/**` and `docs/**` change. `ts/packages/**` does not change.
- No new dependency. `ts/pnpm-lock.yaml` and `IAM/package.json` do not change.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- React code is functional style. No class components.
- One `'use client'` file for each definition, with a module-level `defineDataTable<Row, Context>` constant. The model is `P/orgs/organizations-table.tsx`.
- A definition file imports no Server Action and no `server-only` module. From such a module it takes only a clause-level `import type { … }`. `import { type A }` is not safe. `lib/users.ts`, `lib/paging.ts`, `lib/bounded-read.ts`, each `load.ts`, `M/model.ts` and `P/users/[user]/model.ts` are such modules.
- A page builds each row field by field. A spread of a loader row is not permitted. All row fields are `readonly`.
- Each column keeps its header text, its cell content, its elements and its class names. No column uses `rowHeader`.
- Each test id stays unchanged. A component that takes a pager has a REQUIRED `pager` prop.
- Each `empty` has `headingLevel: 3`, which is the default of the layer.
- Relative imports have no file extension.
- Comments and documents are in Simplified Technical English: short sentences, active voice, no idiom.
- Commits: conventional, scope `ts`. Body lines have at most 100 characters. Add the attribution line of your session. No `--no-verify`, no amend, no push.
- Install nothing. Do not run `git stash`. Do not restore a file with `git checkout --`. Do not read a `.env*` file.
- Before any `moon` or `pnpm` command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- **One unit test file:** `cd $W/ts/apps/iam-console && pnpm exec vitest run tests/unit/<file>`. `pnpm --filter … test` runs nothing here and exits 0. Do not use it.
- **The full check of a task**, from `$W`: `moon run iam-console-ts:typecheck iam-console-ts:test ts:lint ts:fmt`. Expected: exit 0. If `ts:fmt` fails, run `pnpm -C ts exec prettier --write <files relative to ts/>` and check again.
- **Before each commit:** read `git status --short` and stage the files of the task by name. Do not use `git add -A`. A `moon` run can delete a generated file below `ts/packages/paigasus-proto/src/generated/`. If a file shows as deleted there, run the Moon task again. Do not commit the deletion.
- A negative control is an edit that you make one time to see a test fail. Put the line back by hand. Do not commit it. Write the failure text in the task report.
- An existing test that no task names passes with no change. If it fails, find the cause. Do not change the test.

## Review Focus

1. **A page after the end of a list, with a next cursor.** An operator discards the last row of page 2, and IAM still gives a next cursor. The operator expects "No more rows." and both links, not "No dead letters". Tests in Tasks 2, 3, 7 and 8.
2. **A refresh while the user edits.** New rows arrive while the Edit roles dialog or a `<details>` is open. The user keeps the dialog, the selection and the open details. Tests in Tasks 7 and 8.
3. **Two organizations with one name.** They stay two groups, and no group header shows an id. Test in Task 6.
4. **A cut list.** A sort or a filter of a partial list gives a wrong answer, so no control shows. All loaded rows still show. Tests in Tasks 4, 5 and 6.
5. **A value that is absent.** A PRN that the console cannot read, a holder with no user, and an empty description sort at a defined place and show their text. Tests in Tasks 4, 5 and 6.

## File Structure

```
P/audit/audit-table.tsx                              new: auditTable
P/users/users-table.tsx                              new: usersTable, UserTableRow
P/orgs/[org]/teams/teams-table.tsx                   new: teamsTable, TeamTableRow
P/orgs/[org]/teams/[team]/projects/projects-table.tsx  new: projectsTable, ProjectTableRow
P/roles/roles-table.tsx                              rewritten: rolesTable, RoleTableRow
P/roles/model.ts                                     + toRoleTableRow
P/roles/[role]/holders-table.tsx                     new: holdersTable, HolderTableRow
P/users/[user]/identities-table.tsx                  new: identitiesTable
P/users/[user]/memberships-table.tsx                 new: membershipsTable, MembershipTableRow
P/users/[user]/model.ts                              nodeCells also gives orgId
P/dead-letters/dead-letter-table-definition.tsx      new: deadLetterTable, DeadLetterContext
P/dead-letters/dead-letter-table.tsx                 DeadLetterTable, rewritten on DataTable
M/members-table.tsx                                  new: membersTable, MemberTableRow, MembersContext
C/pager-footer.tsx                                   deleted in Task 8
T/client-action-imports.test.ts                      new
T/holders-table.test.tsx, T/user-tables.test.tsx     new
IAM/tests/e2e/tables.spec.ts                         new: R32
```

The pages and sections that render these definitions change too. Tasks 2 to 7 are independent of each other. Task 8 needs Tasks 2 and 3, because it deletes `pager-footer.tsx`.

---

### Task 1: The guard on client imports

**Files:**
- Create: `T/client-action-imports.test.ts`

**Interfaces:**
- Consumes: the model `ts/apps/agents-console/tests/unit/client-action-imports.test.ts`.
- Produces: a guard that each later task passes. It gives no name to a later task.

- [ ] **Step 1: Copy the model and remove three parts.** Remove the chunk test with `chunkFiles`, `actionIds` and `chunksWithIds`. Remove the test "finds a chunk that holds an id, in any form of the call". Remove the last loop of the `server-only` test, which names `time.tsx`, `run-parts.tsx` and `external-agent-state.tsx`. Keep the other five tests of `describe('the checker can fail')`. The two tests on the sources are then:

```ts
it('no module that a client module reaches imports an actions module as a value', () => {
  expect(clientActionImports(appModules(), resolve)).toEqual([]);
});

it('no client module reaches a module that imports server-only', () => {
  const modules = appModules();
  const clients = [...modules].filter(([, module]) => module.client).map(([file]) => file);
  // An empty list would make the check below pass for nothing.
  expect(clients.length).toBeGreaterThan(0);
  const findings = clients.filter((file) => [...reachedModules(modules, [file], resolve)].some((entry) => modules.get(entry)?.valueImports.includes('server-only') === true));
  expect(findings.map((file) => path.relative(APP_ROOT, file))).toEqual([]);
});
```

- [ ] **Step 2: Correct the header comment.** It says that the test reads the sources only, and that the chunk check exists only in the agents console.
- [ ] **Step 3: Run the file.** Expected: PASS. **STOP RULE:** if the existing code breaks a rule, stop and report the list of findings. Do not change the code and do not add an exception.
- [ ] **Step 4: Negative control of the first test.** Add `import './actions';` to `P/orgs/organizations-table.tsx`. Run the file. Expected: the first test FAILS and names `app/(console)/orgs/organizations-table.tsx imports ./actions`. The second test can fail too. Remove the line by hand.
- [ ] **Step 5: Negative control of the second test.** Add `import '../../../lib/users';` to the same file. Run the file. Expected: only the second test FAILS and names `app/(console)/orgs/organizations-table.tsx`. Remove the line by hand. `git status --short` shows only the new test.
- [ ] **Step 6: Full check. Then commit** `T/client-action-imports.test.ts`: `test(ts): guard the client imports of the iam console`.

---

### Task 2: Audit and Users

**Files:**
- Create: `P/audit/audit-table.tsx`, `P/users/users-table.tsx`
- Modify: `P/audit/page.tsx`, `P/users/page.tsx`
- Test: `T/list-pages.test.tsx`, `T/audit-page-dates.test.ts` (renamed to `.test.tsx`)

**Interfaces:**
- Consumes: `AuditRow` of `P/audit/load.ts` (type import), `userHref(prn): string | null` of `lib/users`, `personName(user, id): string` of `lib/person-name`, `listHref(path, query)` of `lib/paging`.
- Produces: `auditTable` (row `AuditRow`), `usersTable`, and `UserTableRow = { prn: string; href: string | null; name: string; email: string; status: string }`.

- [ ] **Step 1: Change the tests of the pager in `list-pages.test.tsx`.** Replace the two tests "… the footer holds the Next link" (lines 224-239) with these:

```tsx
it.each<[string, PageFunction, string, string, string]>([
  ['users', UsersPage, 'User directory', 'User pages', '/users?cursor=c2'],
  ['audit', AuditPage, 'Entries', 'Audit pages', '/audit?cursor=c2'],
])('%s: the pager is below the table, not in the footer', async (_name, page, title, pager, next) => {
  mocks.searchUsers.mockResolvedValue({ users: [{ prn: 'prn:u/1', email: 'ada@example.com', displayName: 'Ada', status: 'active' }], nextCursor: 'c2' });
  mocks.listAuditEntries.mockResolvedValue({ entries: [{ id: 'audit-1', actorPrn: '', action: 'CreateTeam', resourcePrn: '', outcome: 'allow', correlationId: '' }], nextCursor: 'c2' });
  const screen = await mount(page);
  const card = screen.getByRole('region', { name: title });
  const table = within(card).getByRole('table', { name: title });
  const nav = within(card).getByRole('navigation', { name: pager });
  expect(within(nav).getByRole('link', { name: 'Next' }).getAttribute('href')).toBe(next);
  expect(within(nav).queryByRole('link', { name: 'First page' })).toBeNull();
  expect(table.compareDocumentPosition(nav) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(footerOf(card)).toBeNull();
});

it('users: the card holds the search form', async () => {
  const screen = await mount(UsersPage);
  expect(within(screen.getByRole('region', { name: 'User directory' })).getByRole('search')).toBeTruthy();
});
```

- [ ] **Step 2: Make the "single page" test strict.** In "%s: a single page has no footer" (lines 241-248), keep the assertion on the footer, and add `expect(within(screen.getByRole('region', { name: title })).queryByRole('navigation')).toBeNull();`.
- [ ] **Step 3: Add the tests of the end of a list and of the payload.** Put them in the same `describe`.

```tsx
it.each<[string, PageFunction, string, string, string]>([
  ['users', UsersPage, 'User directory', 'No users found', '/users'],
  ['audit', AuditPage, 'Entries', 'No audit entries', '/audit'],
])('%s: a cursor page with no rows says so, and keeps both links', async (_name, page, title, empty, first) => {
  mocks.searchUsers.mockResolvedValue({ users: [], nextCursor: 'c2' });
  mocks.listAuditEntries.mockResolvedValue({ entries: [], nextCursor: 'c2' });
  const card = within((await mount(page, { cursor: 'c1' })).getByRole('region', { name: title }));
  expect(card.getByText('No more rows.')).toBeTruthy();
  expect(card.getByRole('link', { name: 'First page' }).getAttribute('href')).toBe(first);
  expect(card.getByRole('link', { name: 'Next' })).toBeTruthy();
  expect(card.queryByRole('heading', { name: empty })).toBeNull();
});

it('users: the page passes only the fields of the view type', async () => {
  mocks.searchUsers.mockResolvedValue({ users: [{ prn: USER_PRN, email: 'ada@example.com', displayName: 'Ada', status: 'active', createdBy: 'prn:u/secret' }], nextCursor: '' });
  await mount(UsersPage);
  const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: unknown }];
  expect(props.rows).toEqual([{ prn: USER_PRN, href: `/iam/users/${USER_ID}`, name: 'Ada', email: 'ada@example.com', status: 'active' }]);
});

it('audit: the page passes only the fields of the view type', async () => {
  mocks.listAuditEntries.mockResolvedValue({
    entries: [{ id: 'a1', actorPrn: 'prn:u/1', action: 'CreateTeam', resourcePrn: 'prn:o/1', outcome: 'allow', correlationId: 'corr-1', determiningPolicies: ['p'], detailJson: '{}' }],
    nextCursor: '',
  });
  await mount(AuditPage);
  const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
  expect(props.rows.map((row) => Object.keys(row).sort())).toEqual([['action', 'actorPrn', 'correlationId', 'id', 'occurredAt', 'outcome', 'resourcePrn']]);
});
```

- [ ] **Step 4: Change the date test.** Run `git mv ts/apps/iam-console/tests/unit/audit-page-dates.test.ts ts/apps/iam-console/tests/unit/audit-page-dates.test.tsx`. Add `// @vitest-environment jsdom` below the SPDX line. Keep the two mocks. Remove `walk`. Import `Providers` as `list-pages.test.tsx` does. Change the header comment: the test now renders the page. The test is:

```tsx
it('shows the time of each entry in the shared format', async () => {
  const page = await AuditPage({ searchParams: Promise.resolve({}) });
  document.body.innerHTML = renderToStaticMarkup(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      {page}
    </Providers>,
  );
  const times = [...document.body.querySelectorAll('time')];
  expect(times.map((time) => [time.getAttribute('datetime'), time.textContent])).toEqual([['2026-09-19T00:00:00Z', '19 Sep 2026, 00:00 UTC']]);
});
```

- [ ] **Step 5: See the failures.** Run the two test files. Expected: the new `list-pages` tests FAIL, because the tables have no name and the `DataTable` spy has no call. The date test can pass, because it asserts the output of today.
- [ ] **Step 6: Write `audit-table.tsx`.** `rowId` is `row.id`. The columns are accessors with these headers: `occurredAt` "Time" (`<DateTime value={…} />`), `actorPrn` "Actor", `action` "Action", `resourcePrn` "Resource", `outcome` "Outcome", `correlationId` "Correlation id". Actor, Resource and Correlation id show `<code className="text-xs">`.
- [ ] **Step 7: Write `users-table.tsx`.** `rowId` is `row.prn`. The columns: `name` "Name", `email` "Email", `status` "Status", `prn` "PRN" (`<code className="text-xs">`). Name is a `ZoneLink` with `prefetch={false}` and `className="hover:underline"` if `href` is not `null`, or else the text.
- [ ] **Step 8: Change `audit/page.tsx`.** Remove the `<nav>`, the `footer` and the empty-state branch. Render in the card:

```tsx
<DataTable
  table={auditTable}
  rows={rows}
  label="Entries"
  mode={{
    kind: 'server',
    pager: {
      label: 'Audit pages',
      previousHref: cursor === '' ? null : '/iam/audit',
      previousLabel: 'First page',
      nextHref: nextCursor === null ? null : `/iam/audit?cursor=${encodeURIComponent(nextCursor)}`,
    },
  }}
  empty={{ title: 'No audit entries' }}
/>
```

- [ ] **Step 9: Change `users/page.tsx`.** Remove `NameCell`, `pagerFooter`, the `footer` and the empty-state branch. Build the `UserTableRow` values with `userHref(user.prn)` and `personName(user, user.prn)`. Render `DataTable` below the search form with `label="User directory"`, `empty={{ title: 'No users found' }}`, and the pager object of today's `pagerFooter` call.
- [ ] **Step 10: Run the two test files.** Expected: PASS. The tests in "the links to the user page" pass with no change.
- [ ] **Step 11: Full check. Then commit** the two pages, the two new files and the test files (`audit-page-dates` with both names): `refactor(ts): move the audit and user tables of the iam console to the data table layer`.

---

### Task 3: Teams and Projects

**Files:**
- Create: `P/orgs/[org]/teams/teams-table.tsx`, `P/orgs/[org]/teams/[team]/projects/projects-table.tsx`
- Modify: `P/orgs/[org]/teams/page.tsx`, `P/orgs/[org]/teams/[team]/projects/page.tsx`
- Test: `T/node-pages.test.tsx`

**Interfaces:**
- Consumes: `offsetPagerHrefs(path, param, offset, nextOffset)` of `lib/paging`, which gives `previousHref` and `nextHref`. `statusColumnLabel(lifecycle)` of `P/node-status`.
- Produces: `teamsTable` with `TeamTableRow`, and `projectsTable` with `ProjectTableRow`. Both row types are `{ prn: string; href: string | null; name: string; slug: string; status: string }`.

- [ ] **Step 1: Prepare the test helpers in `node-pages.test.tsx`.** `visit(row, searchParams = {})` passes its second parameter in `searchParams`. `framed(page, searchParams?)` and `markup(page, searchParams?)` pass it on. Add the `DataTable` spy of `list-pages.test.tsx:28-32`. Keep the spy in its own `vi.hoisted` object `spies`, not in `mocks`: the `beforeEach` resets each function of `mocks`, and that removes the real component from the spy. Call `spies.dataTable.mockClear()` in the `beforeEach`.
- [ ] **Step 2: Change two tests of the `LIST_PAGES` loop and keep one.**
  - "keeps the create button beside a failed list, with no footer" (line 341): add `expect(html).not.toContain(`aria-label="${page.pager}"`);`.
  - "has no card footer for a short list" (line 351): no change.
  - "puts the pager into the card footer for a full list" (line 360) becomes:

```tsx
it('puts the pager below the table for a full list, not in the card footer', async () => {
  page.fill(50);

  const html = await markup(page);

  expect(html).toMatch(new RegExp(`<table[^>]*aria-label="${page.title}"`));
  expect(html.indexOf(`aria-label="${page.pager}"`)).toBeGreaterThan(html.indexOf('</table>'));
  expect(html).not.toContain('data-slot="card-footer"');
});
```

- [ ] **Step 3: Add two tests to the loop.** `ListPage` gets the field `base`: `` `/iam/orgs/${ORG_ID}/teams` `` for the teams page and `` `/iam/orgs/${ORG_ID}/teams/${TEAM_ID}/projects` `` for the projects page.

```tsx
it('says that there are no more rows for an offset after the end', async () => {
  const html = await markup(page, { offset: '50' });

  expect(html).toContain('No more rows.');
  expect(html).toContain(`aria-label="${page.pager}"`);
  expect(html).toContain('Previous');
  expect(html).not.toContain('<table');
  expect(html).not.toContain(`No ${page.title.toLowerCase()} yet`);
});

it('passes only the fields of the view type', async () => {
  page.fill(1);
  await markup(page);

  const [props] = spies.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
  const { prn, ...row } = props.rows[0] ?? {};
  expect(typeof prn).toBe('string');
  // The nodes of `fill` have no status, so the status text is "Unknown".
  expect(row).toEqual({ href: `${page.base}/0190a1c3-0000-7000-8000-000000000000`, name: 'Node 0', slug: 'n-0', status: 'Unknown' });
});
```

- [ ] **Step 4: See the failures.** Run `node-pages.test.tsx`. Expected: the changed pager test and the two new tests FAIL for both pages.
- [ ] **Step 5: Write the two definition files.** `rowId` is `row.prn`. The columns: `name` "Name", `slug` "Slug", `status` "Status". Name is a `ZoneLink` with `className="hover:underline"` and no `prefetch` prop if `href` is not `null`, or else the text. The two files stay separate, because they belong to two routes.
- [ ] **Step 6: Change the two pages.** `TeamTable` and `ProjectTable` keep their props. Each one builds its rows and renders `DataTable`, as `OrganizationTable` in `P/orgs/page.tsx` does. The href is `` `/iam/orgs/${orgId}/teams/${row.teamId}` `` or `` `${base}/projects/${row.projectId}` ``, and `null` if the id is `null`. `label` is "Teams" or "Projects". `empty` has the title "No teams yet" or "No projects yet". The pager is `{ label: 'Team pages', ...offsetPagerHrefs(…) }` or `{ label: 'Project pages', ...offsetPagerHrefs(…) }`, with the arguments of today. Remove the `footer` prop and the import of `pagerFooter`.
- [ ] **Step 7: Run `node-pages.test.tsx`.** Expected: PASS.
- [ ] **Step 8: Full check. Then commit** the five files: `refactor(ts): move the team and project tables to the data table layer`.

---

### Task 4: Roles

**Files:**
- Modify: `P/roles/roles-table.tsx` (rewrite), `P/roles/model.ts`, `P/roles/page.tsx`
- Test: `T/roles-table.test.tsx` (rewrite), `T/roles-model.test.ts`

**Interfaces:**
- Consumes: `RoleView`, `actionsText`, `toRoles` of `P/roles/model.ts`. `LIST_ROW_CAP` (1000) of `lib/bounded-read`.
- Produces: `rolesTable`, `RoleTableRow = { key: string; label: string; scope: string; description: string; actionsText: string; actionsRank: number | null }`, and `toRoleTableRow(role: RoleView): RoleTableRow` in `model.ts`. The component `RolesTable` goes away.

- [ ] **Step 1: Write the failing test of `toRoleTableRow` in `roles-model.test.ts`.**

```ts
describe('toRoleTableRow', () => {
  const view = { key: 'org_admin', label: 'Org admin', scope: 'Organization', description: 'About', source: 'permit(' };
  const row = { key: 'org_admin', label: 'Org admin', scope: 'Organization', description: 'About' };

  it('gives the text and the rank of the actions, and no policy text', () => {
    expect(toRoleTableRow({ ...view, actions: null })).toEqual({ ...row, actionsText: 'Unknown', actionsRank: null });
    expect(toRoleTableRow({ ...view, actions: { kind: 'all' } })).toEqual({ ...row, actionsText: 'All', actionsRank: Number.MAX_SAFE_INTEGER });
    expect(toRoleTableRow({ ...view, actions: { kind: 'list', actions: ['GetTeam', 'RenameTeam'] } })).toEqual({ ...row, actionsText: '2', actionsRank: 2 });
  });
});
```

- [ ] **Step 2: Rewrite the setup of `roles-table.test.tsx`.** The test renders the page, so it proves the `mode` of the page. Use the mocks of `roles-pages.test.tsx:15-34` and the `DataTable` spy of `list-pages.test.tsx:28-32`. `POLICIES` has one policy for each key of `ROLE_SCOPES`, with the sources and descriptions of today and the shape `{ policyId, kind: 'template', source, description, system: true }`. `mount(policies = POLICIES)` sets `mocks.listPolicies` and calls `render` with `await RolesPage()` in `Providers`. `cut(first)` is a copy of `cutPolicies` in `roles-pages.test.tsx`. Keep the cases of today for the sort by "Actions" and for the filter, with `await mount()`.
- [ ] **Step 3: Add the new cases to `roles-table.test.tsx`.** `lastRole()` is `names().at(-1)`. `controls()` gives the controls in the card "System roles": the buttons in the table, the searchbox, the select "Group by", and the navigation "System roles pages".
  - `finds a role by its label and its key together`: the input `gateway agent_gateway` gives `['Agent gateway']`, and the text `` `1 of ${String(POLICIES.length)} match` `` shows.
  - `says when no role matches the filter`: the input `no-such-role` gives the heading "Nothing matches this filter." and no table.
  - `an empty description is last in both directions`: `mcp_user` has the description `''`. After one click and after two clicks on the button "Description", `lastRole()` is "MCP user".
  - `can group by the place of the grant`: the options of the select "Group by" are `['No grouping', 'Can be granted on']`.
  - `a cut list has no control`: `cut(POLICIES)`. The table "System roles" has one body row for each policy of `POLICIES`. `controls()` is empty. The text "IAM has more than 1000 policies. A role can be missing here." shows.
  - `passes only the fields of the view type`:

```tsx
await mount();
const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
expect(Object.keys(props.rows[0] ?? {}).sort()).toEqual(['actionsRank', 'actionsText', 'description', 'key', 'label', 'scope']);
expect(screen.getByRole('table', { name: 'System roles' })).toBeTruthy();
```

  - `sends no policy text to the browser`: `expect(JSON.stringify(props)).not.toContain('permit(')`, with `props` of the same call. `JSON.stringify` leaves out the functions of the definition.
- [ ] **Step 4: See the failures.** Run both files. Expected: `toRoleTableRow` is not a function, the spy has no call, and the cut list has sort buttons.
- [ ] **Step 5: Write `toRoleTableRow`.** The rule of `actionsValue` in `roles-table.tsx:11-15` moves into it. `model.ts` takes `RoleTableRow` with `import type`.
- [ ] **Step 6: Rewrite `roles-table.tsx` as a definition file.** `rowId` is `row.key`. All four columns have `sort: true`.

| Accessor | Header | Cell | More options |
|---|---|---|---|
| `label` | Role | `ZoneLink` to `` `/iam/roles/${encodeURIComponent(key)}` ``, `prefetch={false}`, `className="hover:underline"` | `filter`, `filterText`: `` `${label} ${key}` `` |
| `scope` | Can be granted on | the default | `group` |
| `actionsRank` | Actions | `actionsText` of the row | none |
| `description` | Description | the default | `filter` |

- [ ] **Step 7: Change `roles/page.tsx`.** The notice of a cut list stays. Below it, always render:

```tsx
<DataTable
  table={rolesTable}
  rows={roles.map(toRoleTableRow)}
  label="System roles"
  mode={{ kind: 'complete', truncated: data.value.truncated, pageSize: LIST_ROW_CAP, filterLabel: 'Filter roles' }}
  // A cut list with no role does not show that IAM has no role. The notice above is sufficient.
  {...(data.value.truncated ? {} : { empty: { title: 'No roles' } })}
/>
```

- [ ] **Step 8: Run `roles-table.test.tsx`, `roles-model.test.ts` and `roles-pages.test.tsx`.** Expected: PASS. `roles-pages.test.tsx` has no change.
- [ ] **Step 9: Negative control of the payload.** Add `source: role.source` to the object of `toRoleTableRow`. Run `roles-table.test.tsx`. Expected: "sends no policy text to the browser" FAILS. Remove the field by hand.
- [ ] **Step 10: Full check. Then commit** the five files: `refactor(ts): move the roles table to the data table layer`.

---

### Task 5: Holders

**Files:**
- Create: `P/roles/[role]/holders-table.tsx`, `T/holders-table.test.tsx`
- Modify: `P/roles/[role]/holders-section.tsx`

**Interfaces:**
- Consumes: `RoleHolders = { holders: readonly Holder[]; cut: boolean }` of `./load`.
- Produces: `holdersTable` and `HolderTableRow = { grantId: string; principalPrn: string; name: string | null; email: string | null }`.

- [ ] **Step 1: Write the failing test file `holders-table.test.tsx`.** The environment is jsdom. The mocks are those of `roles-pages.test.tsx:15-34`, with the `DataTable` spy. `listPolicies` gives the one policy `platform_admin`. The page is `RolePage({ params: Promise.resolve({ role: 'platform_admin' }) })` in `Providers`, through `render`. `mount(holders)` takes `{ name: string | null }[]`. It makes one grant for each holder with a different principal PRN, and one user (email `` `${name}@example.com` ``) for each holder with a name. `names()` gives the text of the first cell of each body row in the region "Who has this role". The cases:
  - `sorts by name, and a principal with no user has the name "Service account"`: the holders are Zed, `null` and Ada. After one click on "Name", `names()` is `['Ada', 'Service account', 'Zed']`. After two clicks it is `['Zed', 'Service account', 'Ada']`.
  - `filters more than ten holders`: 11 holders, one with the name `null`. The searchbox "Filter holders" exists. The input `service` gives `['Service account']`.
  - `50 holders are a cut list with no control`: `names()` has 50 entries. The table has no button. There is no searchbox and no navigation "Who has this role pages". The text "The list shows the first 50 holders." shows.
  - `passes only the fields of the view type`: the keys of a row are `['email', 'grantId', 'name', 'principalPrn']`, and the table has the name "Who has this role".
- [ ] **Step 2: See the failures.** Run the file. Expected: all four cases FAIL. The last assertions of the 50-holder case are true today, so give that case also `expect(screen.getByRole('table', { name: 'Who has this role' })).toBeTruthy()`.
- [ ] **Step 3: Write `holders-table.tsx`.** `rowId` is `row.grantId`. All three columns have `sort: true` and `filter: true`.
  - Name: a function accessor `(row) => row.name ?? 'Service account'` with the id `name`. The cell shows the text "Service account" for `null`, or else `<span dir="auto">{name}</span>`.
  - Email: the accessor `email`. The cell shows `email ?? '—'`.
  - Principal: the accessor `principalPrn`. The cell shows `<code className="text-xs">`.
- [ ] **Step 4: Change `RootHolders`.** Keep the error branch and the notice. Build the rows field by field. Always render `DataTable` with `label="Who has this role"`, `mode={{ kind: 'complete', truncated: cut, filterLabel: 'Filter holders' }}` and `empty={{ title: 'Nobody has this role' }}`.
- [ ] **Step 5: Run `holders-table.test.tsx` and `roles-pages.test.tsx`.** Expected: PASS. `roles-pages.test.tsx` has no change.
- [ ] **Step 6: Full check. Then commit** the three files: `refactor(ts): move the role holders table to the data table layer`.

---

### Task 6: Identities and Memberships

**Files:**
- Create: `P/users/[user]/identities-table.tsx`, `P/users/[user]/memberships-table.tsx`, `T/user-tables.test.tsx`
- Modify: `P/users/[user]/user-sections.tsx`, `P/users/[user]/model.ts`
- Test: `T/user-detail-model.test.ts:119-127`

**Interfaces:**
- Consumes: `Identity = { id; issuer; subject; linkedAt }` of `./load` (type import), `LIST_ROW_CAP` of `lib/bounded-read`.
- Produces: `identitiesTable` (row `Identity`), `membershipsTable`, `MembershipTableRow = { id: string; nodePrn: string; orgId: string | null; organization: string | null; node: string; since: string | null }`, and `nodeCells(nodePrn, orgNames): { orgId: string | null; organization: string | null; node: string }`.

- [ ] **Step 1: Change the three results in `user-detail-model.test.ts`.** They become `{ orgId: IDS.orgA, organization: 'Acme', node: `Team ${IDS.teamA1}` }`, `{ orgId: IDS.orgB, organization: `Organization ${IDS.orgB}`, node: 'Organization' }`, and `{ orgId: null, organization: null, node: 'not-a-prn' }`.
- [ ] **Step 2: Write the failing test file `user-tables.test.tsx`.** The environment is jsdom. Take the mocks, the constants and the `beforeEach` of `user-detail-page.test.tsx`, and add the `DataTable` spy. Import `UserPage` after the mocks. `mount()` calls `render` with the page in `Providers`. `ORG_B` is a second organization id. `card(name)` is the region. `rowsOf(card)` gives the cell texts of each `tbody tr` that has a `td`. Use `querySelectorAll` for the rows: a role query over 1000 rows is slow. The identity cases:
  - `shows 51 identities on one page, with a filter`: 51 body rows, the searchbox "Filter identities", and no navigation in the card.
  - `passes only the fields of the view type`: the identity has also `audit`. The keys are `['id', 'issuer', 'linkedAt', 'subject']`, and the table has the name "External identities".
- [ ] **Step 3: Add the membership cases to the same file.**
  - `shows 51 memberships on one page, with a filter`: as above, with "Filter memberships".
  - `a cut list shows all its 1000 rows and no control`: the mock of `user-detail-page.test.tsx` "says that the list is cut at 1000 memberships". The card has 1000 body rows, no button, no searchbox, no select and no navigation. The table has the name "Memberships".
  - `passes only the fields of the view type`: the keys are `['id', 'node', 'nodePrn', 'orgId', 'organization', 'since']`.
  - `with no membership and no organization names, only the empty state shows`: `listMemberships` gives none and `listOrganizations` rejects. The heading "No memberships" shows in the card. The text "Organization names are not available." does not show in the card.
  - `an unreadable PRN shows "—" and is last in both directions`: the PRNs are `not-a-prn` and `TEAM_PRN`. After one click and after two clicks on the button "Organization", the last row starts with "—".
  - The groups:

```tsx
it('two organizations with one name are two groups, and no header shows an id', async () => {
  mocks.listOrganizations.mockResolvedValue({ organizations: [{ prn: ORG_PRN, name: 'Acme' }, { prn: ORG_B_PRN, name: 'Acme' }] });
  mocks.listMemberships.mockResolvedValue({ memberships: [ORG_PRN, ORG_B_PRN, TEAM_PRN, 'not-a-prn'].map((nodePrn, index) => ({ id: `m${String(index)}`, nodePrn })) });
  const user = userEvent.setup();
  await mount();
  const memberships = within(card('Memberships'));
  await user.selectOptions(memberships.getByLabelText('Group by'), 'Organization');
  const groups = memberships.getAllByRole('button', { expanded: true }).map((button) => button.textContent.replace('▾', ''));
  expect(groups).toEqual(['Organization: Acme (2)', 'Organization: Acme (1)', 'Organization: None (1)']);
});
```

- [ ] **Step 4: See the failures.** Run both files. Expected: the three `nodeCells` results differ, and the cases of `user-tables.test.tsx` FAIL because the tables have no name, no filter and no spy call. "With no membership …" passes today. It protects the behavior.
- [ ] **Step 5: Change `nodeCells`.** Add `orgId`. An unreadable PRN gives `null` for `orgId` and `organization`.
- [ ] **Step 6: Write `identities-table.tsx`.** `rowId` is `row.id`. All columns have `sort: true`. `issuer` "Issuer" and `subject` "Subject" have `filter: true`, `cellProps: () => ({ className: 'break-all' })` and the cell `<bdi dir="ltr">`. `linkedAt` "Linked" shows `<DateTime value={…} />`. Move the comment on the text direction of the issuer and the subject to this file.
- [ ] **Step 7: Write `memberships-table.tsx`.** `rowId` is `row.id`. All columns have `sort: true`.
  - `organization` "Organization": `filter`, `group`, the cell `<bdi>{organization ?? '—'}</bdi>`. `groupValue` is `` orgId === null ? null : `${organization ?? ''} ${orgId}` ``. `groupLabel` is `(value) => String(value).slice(0, String(value).lastIndexOf(' '))`. A comment gives the reason: two organizations can have one name.
  - `node` "Node": `filter`, the cell `<span title={nodePrn}>{node}</span>`.
  - `since` "Since": `<DateTime value={…} />`.
- [ ] **Step 8: Change `user-sections.tsx`.** The error branches, "Not available" and the cut notice stay. Both tables always render. Pass `pageSize: LIST_ROW_CAP` in each `mode`.
  - Identities: `truncated: false`, `filterLabel: 'Filter identities'`, `label="External identities"`, the empty title "No external identity. This person cannot sign in.".
  - Memberships: `truncated` of the loader, `filterLabel: 'Filter memberships'`, `label="Memberships"`, the empty title "No memberships". Each row takes `id`, `nodePrn` and `since` of the membership, and `orgId`, `organization` and `node` of `nodeCells`.
  - "Organization names are not available." in the Memberships card needs `!orgNames.ok && rows.length > 0`.
- [ ] **Step 9: Run `user-tables.test.tsx`, `user-detail-model.test.ts` and `user-detail-page.test.tsx`.** Expected: PASS. `user-detail-page.test.tsx` has no change.
- [ ] **Step 10: Full check. Then commit** the six files: `refactor(ts): move the two tables of the user page to the data table layer`.

---

### Task 7: Dead letters

**Files:**
- Create: `P/dead-letters/dead-letter-table-definition.tsx`
- Modify: `P/dead-letters/dead-letter-table.tsx`, `P/dead-letters/page.tsx`
- Test: `T/dead-letters-page.test.ts`, `T/dead-letters-frame.test.tsx`, `T/bulk-replay-form.test.tsx:134`, `T/list-pages.test.tsx`

**Interfaces:**
- Consumes: `DeadLetterRow` of `./load` (type import), `DeadLetterRowControls({ id, canReplay })` of `./dead-letters-frame`, `PagerProps` of `@paigasus/ui`.
- Produces: `deadLetterTable`, `DeadLetterContext = { readonly canReplay: boolean }`, and `DeadLetterTable({ rows, canReplay = true, pager }: { readonly rows: readonly DeadLetterRow[]; readonly canReplay?: boolean; readonly pager: PagerProps | null }): ReactElement`.

- [ ] **Step 1: Change `dead-letters-page.test.ts`.** Add `const tableProps = (tree: ReactNode) => all(tree, DeadLetterTable)[0]?.props as { readonly rows: readonly unknown[]; readonly pager: unknown };`.
  - Lines 159-165 become:

```ts
expect(tableProps(tree).pager).toEqual({
  label: 'Dead-letter pages',
  previousHref: '/iam/dead-letters?eventType=orders',
  previousLabel: 'First page',
  nextHref: '/iam/dead-letters?eventType=orders&cursor=c2',
});
// The table shows its own pager, so the card has no footer.
const [card] = all(frame, SectionCard);
expect((card?.props as { footer?: unknown }).footer).toBeUndefined();
```

  - The test of the empty first page gets the name `renders the table with no rows and no links on an empty first page, and keys the frame "|||"`. Keep the assertion on the key. The other assertions become `expect(all(tree, DeadLetterTable)).toHaveLength(1);`, `expect(tableProps(tree).rows).toEqual([]);` and `expect(tableProps(tree).pager).toMatchObject({ previousHref: null, nextHref: null });`. `list-pages.test.tsx` checks the title "No dead letters" already.
  - The hrefs of the parked bounds (lines 238-240) become `` expect(tableProps(tree).pager).toMatchObject({ previousHref: `/iam/dead-letters?eventType=orders&${bounds}`, nextHref: `/iam/dead-letters?eventType=orders&${bounds}&cursor=c2` }); ``.
- [ ] **Step 2: Add `pager={null}`** to each `<DeadLetterTable` in `dead-letters-frame.test.tsx` (16 places) and to the one in `bulk-replay-form.test.tsx:134`. No assertion changes.
- [ ] **Step 3: Add two tests to `dead-letters-frame.test.tsx`.** Import `SectionCard` from `@paigasus/ui`. The first is in `describe('the table')`, the second in `describe('discard')`.

```tsx
it('keeps the details of an event open when a refresh removes another event', async () => {
  const a = actions();
  const { rerender } = render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, a));
  const detailsOfB = (): HTMLDetailsElement => screen.getByText(`Details of event ${B}`).closest('details') as HTMLDetailsElement;
  const opened = detailsOfB();
  opened.open = true;

  await refresh(rerender, frame(<DeadLetterTable rows={[{ ...ROW_B }]} pager={null} />, a));

  expect(screen.queryByText(`Details of event ${A}`)).toBeNull();
  expect(detailsOfB()).toBe(opened);
  expect(detailsOfB().open).toBe(true);
});

it('moves the focus to the heading of the card after a discard', async () => {
  const user = userEvent.setup();
  render(
    frame(
      <SectionCard title="Parked events">
        <DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />
      </SectionCard>,
      actions(),
    ),
  );

  await askAndConfirm(user, A);

  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { level: 2, name: 'Parked events' })));
});
```

- [ ] **Step 4: Add two tests to `list-pages.test.tsx`.** `CAPTION` is "Newest events first. With a parked-time filter set, an event with no parked time is not listed.".
  - `dead letters: a cursor page with no rows says so, and keeps both links`: `listDeadLetters` gives no entry and `nextCursor: 'c2'`, and the query is `{ cursor: 'c1' }`. The card "Parked events" has the text "No more rows.", the link "First page" to `/dead-letters` and the link "Next" to `/dead-letters?cursor=c2`. It has no heading "No dead letters".
  - `dead letters: the page passes only the fields of the view type`: one entry with the shape of `entry` in `dead-letters-page.test.ts:52-64`, and the extra field `secret: 'x'`. The keys of the row are `['actorPrn', 'aggregatePrn', 'attempts', 'correlationId', 'eventType', 'id', 'lastError', 'occurredAt', 'parkedAt', 'payload', 'schemaVersion']`. The table has the name `CAPTION`.
- [ ] **Step 5: See the failures.** Run the four files. Expected: the page tests and the `list-pages` tests FAIL. The two new frame tests pass today, because they protect behavior that must stay. Step 9 proves that the first one can fail.
- [ ] **Step 6: Write the definition file.** Move `NONE`, `PRE_CLASS` and `Code` to it.
  - `rowId` is `row.id`. `rowProps` gives `{ 'data-testid': 'dead-letter-row', 'data-id': row.id }`.
  - The columns: `id` "Event id" (`Code`), `parkedAt` "Parked" (`DateTime`), `eventType` "Event type", `aggregatePrn` "Aggregate" (`Code`), `attempts` "Attempts", `correlationId` "Correlation id" (`Code`), and `col.display` with the id `actions` and the header "Actions". Its cell is `<DeadLetterRowControls canReplay={context.canReplay} id={row.original.id} />`. The header is visible.
  - `detail` returns the `<details>` element of `dead-letter-table.tsx:69-94` with no change.
  - The comments on the payload as text in a `<pre>` and on its height move to this file.
- [ ] **Step 7: Rewrite `DeadLetterTable`.** The file has no directive. It renders `DataTable` with `table={deadLetterTable}`, `rows`, `context={{ canReplay }}`, `label="Parked events"`, `caption` with the text of today, `mode={{ kind: 'server', pager }}` and `empty={{ title: 'No dead letters' }}`. Keep the comment on `canReplay` and on the caption.
- [ ] **Step 8: Change `dead-letters/page.tsx`.** Remove the `<nav>`, the `footer` and the empty-state branch. Always render `DeadLetterTable` in the card. The pager has the label "Dead-letter pages" and `previousLabel: 'First page'`. `previousHref` is `cursor.cursor === '' ? null : listHref(PATH, kept)`. `nextHref` is `nextCursor === null ? null : listHref(PATH, { ...kept, cursor: nextCursor })`. Run the four test files. Expected: PASS.
- [ ] **Step 9: Negative control of the open details.** Change `rowId` to `` (row) => `${row.id}-${String(Math.random())}` ``. Run `dead-letters-frame.test.tsx`. Expected: "keeps the details of an event open …" FAILS. Put the line back by hand.
- [ ] **Step 10: Full check. Then commit** the seven files: `refactor(ts): move the dead-letter table to the data table layer`.

---

### Task 8: Members, and the end of `pager-footer.tsx`

**Files:**
- Create: `M/members-table.tsx`
- Modify: `M/members-view.tsx`, `M/member-row-actions.tsx:16-18` (comment only)
- Delete: `C/pager-footer.tsx`
- Test: `T/members-view.test.tsx`

**Interfaces:**
- Consumes: `MemberRowActions({ row, node, editRoles })`, `RoleBadges({ roleKeys, level })`, `MemberRowView` of `./load` (type import), `NodeLevel` of `./roles`, `FormAction` of `@paigasus/console-core` (type import).
- Produces: `membersTable` and

```ts
export type MemberTableRow = {
  readonly principalPrn: string;
  readonly name: string;
  /** `null`: the name has no link to a user page. */
  readonly href: string | null;
  /** `null` for an active user and for a row that is not a found user. */
  readonly statusLabel: string | null;
  readonly email: string;
  readonly roleKeys: readonly string[];
  /** The full row for the row menu. `null`: the row has no action, so its grants and its membership id do not go to the browser. */
  readonly menu: MemberRowView | null;
};
export type MembersContext = {
  readonly node: { readonly prn: string; readonly name: string; readonly level: NodeLevel };
  readonly rolesKnown: boolean;
  readonly editRoles: FormAction;
};
```

- [ ] **Step 1: Change `puts_the_add_button_in_the_card_header`.** After line 213 (no footer), add `expect(screen.queryByRole('navigation', { name: 'Member pages' })).toBeNull();`. Lines 215-217 become:

```tsx
mount(page({ nextOffset: 50 }));
const pager = screen.getByRole('navigation', { name: 'Member pages' });
expect(within(pager).getByRole('link', { name: 'Next' })).toBeTruthy();
expect(screen.getByRole('region', { name: 'Members' }).querySelector('[data-slot="card-footer"]')).toBeNull();
expect(screen.getByRole('table', { name: 'Members' }).compareDocumentPosition(pager) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
```

- [ ] **Step 2: Add the test of the end of a list to `describe('MembersView')`.**

```tsx
it('says_that_there_are_no_more_rows_after_the_end_of_a_search', () => {
  mount(page({ rows: [], total: 4, offset: 50, query: { q: 'zzz', role: { kind: 'all' }, offset: 50 } }));
  expect(screen.getByText('No more rows.')).toBeTruthy();
  expect(screen.getByRole('link', { name: 'Previous' }).getAttribute('href')).toBe(`${NODE.path}?q=zzz`);
  expect(screen.queryByRole('heading', { name: 'No member matches' })).toBeNull();
});
```

- [ ] **Step 3: Add the payload test.** Add the `DataTable` spy of `list-pages.test.tsx:28-32`, in a `vi.hoisted` object.

```tsx
it('passes_the_grants_and_the_membership_id_only_for_a_row_with_a_menu', () => {
  mocks.dataTable.mockClear();
  const withMenu = row({ actions: { remove: true } });
  const plain = row({ principalPrn: 'prn:pgs:iam:::principal/b2', membershipId: 'membership-secret', grants: [{ id: 'grant-secret', roleKey: 'team_member' }] });
  mount(page({ rows: [withMenu, plain], total: 2 }));
  const calls = mocks.dataTable.mock.calls as [{ readonly label?: string; readonly rows: readonly Record<string, unknown>[] }][];
  const rows = calls.find(([props]) => props.label === 'Members')?.[0].rows ?? [];
  expect(rows).toEqual([
    { principalPrn: ANN.principalPrn, name: 'Ann Lee', href: null, statusLabel: null, email: 'ann@example.com', roleKeys: ['team_admin', 'agent_host'], menu: withMenu },
    { principalPrn: plain.principalPrn, name: 'Ann Lee', href: null, statusLabel: null, email: 'ann@example.com', roleKeys: ['team_member'], menu: null },
  ]);
  expect(rows[0]?.['menu']).toBe(withMenu);
  expect(JSON.stringify(rows[1])).not.toMatch(/grant-secret|membership-secret/);
});
```

- [ ] **Step 4: Add the two state tests to `describe('MembersView, a failed role save')`.** `freshRows()` is `page({ rows: [{ ...ann }, { ...bob }], total: 2 })`.

```tsx
it('keeps_the_open_dialog_and_the_selection_when_a_refresh_brings_new_row_objects', async () => {
  const user = userEvent.setup();
  const { rerender } = render(element(WITH_ANN));
  await user.click(screen.getByRole('button', { name: 'Actions for Ann Lee' }));
  await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
  await user.click(screen.getByRole('checkbox', { name: 'Team member' }));
  rerender(element(freshRows()));
  expect(screen.getByRole('dialog').textContent).toContain('Edit the roles of Ann Lee on Core.');
  expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Team member' }).checked).toBe(true);
});

it('keeps_Save_locked_for_the_same_rows_and_unlocks_it_for_new_row_objects', async () => {
  vi.mocked(editRolesAction).mockClear().mockImplementation(failed);
  const user = userEvent.setup();
  const { rerender } = render(element(WITH_ANN));
  await saveRolesOf(user, 'Ann Lee');
  await screen.findByTestId('form-error');
  const locked = (): boolean => screen.getByRole<HTMLButtonElement>('button', { name: 'Save roles' }).disabled;
  expect(locked()).toBe(true);
  // The rows of this render are new, but `menu` is the same object. No refreshed page arrived.
  rerender(element(WITH_ANN));
  expect(locked()).toBe(true);
  rerender(element(freshRows()));
  await waitFor(() => expect(locked()).toBe(false));
});
```

- [ ] **Step 5: See the failures.** Run `members-view.test.tsx`. Expected: the tests of Steps 1 to 3 FAIL. The two tests of Step 4 pass today, because they protect behavior that must stay.
- [ ] **Step 6: Write `members-table.tsx`.** `rowId` is `row.principalPrn`. `columnVisible` is `(id, { rolesKnown }) => id !== 'role' || rolesKnown`. The columns:
  - The accessor `name`, "Name": `<span className="flex items-center gap-2">` with the name and, if `statusLabel` is not `null`, `<Badge tone="muted">`. The name is a `ZoneLink` with `prefetch={false}` and `className="hover:underline"` if `href` is not `null`, or else a `<span>`.
  - The accessor `email`, "Email": the default cell.
  - `col.display` with the id `role`, "Role": `<RoleBadges roleKeys={row.original.roleKeys} level={context.node.level} />`.
  - `col.display` with the id `actions`, "Actions", `headerHidden: true`. The cell returns `null` if `menu` is `null`, or else `<MemberRowActions row={row.original.menu} node={context.node} editRoles={context.editRoles} />`. It makes no copy of `menu`. A comment gives the reason: `EditRolesDialog` compares these objects to see that a refreshed page arrived.
- [ ] **Step 7: Change `members-view.tsx`.** Replace `MemberName` and `NameCell` with `toMemberTableRow(row: MemberRowView, canSearchAll: boolean): MemberTableRow`.
  - `href` is not `null` only if `canSearchAll` is true, `row.user?.kind` is `'found'`, and `userHref` gives a path. Keep the comment on the service account.
  - `name` is `displayName(row)`. `email` is `emailCell(row)`. `statusLabel` is `userStatusLabel` of a found user, or else `null`.
  - `menu` is `row` itself if `row.actions.editRoles || row.actions.remove`, or else `null`.
- [ ] **Step 8: Render `DataTable` in `members-view.tsx`.** `RoleSaveFailures` > `RemoveMemberDialog` > `DataTable` always render. Use `label="Members"`, `context={{ node: { prn: node.prn, name: node.name, level: node.level }, rolesKnown, editRoles: editRolesAction }}`, `mode={{ kind: 'server', pager: { label: 'Member pages', previousHref, nextHref } }}`, and `empty={{ title: view.total === 0 ? MEMBERS_COPY.noMembers : MEMBERS_COPY.noMatch }}`. Remove the `footer`.
- [ ] **Step 9: Change the comment in `member-row-actions.tsx`.** The last sentence becomes: "The `rowId` of the definition in members-table.tsx gives the row its key, so this component keeps its state across a refresh."
- [ ] **Step 10: Run `members-view.test.tsx` and `member-row-actions.test.tsx`.** Expected: PASS. **STOP RULE:** if a test shows that a refresh closes the dialog, loses the selection or gives a wrong lock, stop and report the failed assertion. Do not change `ts/packages`, do not move the state, and do not change the test. The layer then needs a change, and the user decides on it.
- [ ] **Step 11: Negative control of the state.** Change `rowId` to `` (row) => `${row.principalPrn}-${String(Math.random())}` ``. Run `members-view.test.tsx`. Expected: `keeps_the_open_dialog_and_the_selection_…` FAILS. Put the line back by hand.
- [ ] **Step 12: Delete `C/pager-footer.tsx`.** Run `grep -rnE 'pager-footer|pagerFooter' ts/apps/iam-console/app ts/apps/iam-console/tests`. Expected: no output. Then `git rm ts/apps/iam-console/app/_components/pager-footer.tsx`.
- [ ] **Step 13: Run the test file 20 times.** `keeps_the_message_when_the_removal_fails` failed one time before this work, and the cause is unknown. Report each failure with its text. Do not change that test.

```bash
cd $W/ts/apps/iam-console && for i in $(seq 1 20); do pnpm exec vitest run tests/unit/members-view.test.tsx > "$TMPDIR/members-$i.log" 2>&1 && echo "$i pass" || echo "$i FAIL"; done
```

- [ ] **Step 14: Full check. Then commit** the five files: `refactor(ts): move the members table to the data table layer`.

---

### Task 9: The browser test R32

**Files:**
- Create: `IAM/tests/e2e/tables.spec.ts`
- Modify: `T/e2e-rows.test.ts`, `IAM/README.md:133`

**Interfaces:**
- Consumes: `signIn(page, harness)` and `waitForHydration(page)` of `./support/login`, `expect` and `test` of `./support/harness`, `harness.useWorld(options)`, and the constants of `./support/world`.
- Produces: the e2e row R32.

One spec runs with `cd $W/ts/apps/iam-console && pnpm exec playwright test tests/e2e/tables.spec.ts`. It reads the build, so first run `moon run iam-console-ts:build` from `$W`. The test checks code that exists, so the negative controls are the proof that it can fail.

- [ ] **Step 1: Change `e2e-rows.test.ts` first.** The length becomes 32. The header comment gets "The SMA-1137 plan (docs/superpowers/plans/2026-12-30-sma-1137-iam-console-data-table.md, Task 9) adds one, R32.". The title of the `describe` ends with `SMA-1118 R30-R31 and SMA-1137 R32`. Run the file. Expected: "R32 has exactly one test" FAILS. In `IAM/README.md:133`, `R1`–`R31` becomes `R1`–`R32`.
- [ ] **Step 2: Write `tables.spec.ts`.** The header comment says what `pageerror` and `console` see, as the comment of R6 in `forbidden.spec.ts:110-112` does.

```ts
import { waitForHydration, signIn } from './support/login';
import { expect, test } from './support/harness';
import { AUDIT_ACTION, DEAD_LETTER_A_ID, DEAD_LETTERS_DESCRIPTOR, ORG_ID, ORG_NAME, PRINCIPAL_PRN, PROJECT_NAME, TEAM_ID, TEAM_NAME, worldHandlers } from './support/world';

const USER = { prn: PRINCIPAL_PRN, email: 'e2e-user@paigasus.test', displayName: 'E2E User', status: 'active' };
const ROOT = 'prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000';
const ORG = `/iam/orgs/${ORG_ID}`;
const CAPTION = 'Newest events first. With a parked-time filter set, an event with no parked time is not listed.';

/** Each page, with the accessible name of each table on it and the text of one known cell. */
const PAGES: readonly { readonly path: string; readonly tables: readonly (readonly [name: string, cell: string])[] }[] = [
  { path: '/iam/dead-letters', tables: [[CAPTION, DEAD_LETTER_A_ID]] },
  { path: '/iam/audit', tables: [['Entries', AUDIT_ACTION]] },
  { path: '/iam/users', tables: [['User directory', USER.displayName]] },
  { path: `${ORG}/members`, tables: [['Members', USER.displayName]] },
  { path: `${ORG}/teams`, tables: [['Teams', TEAM_NAME]] },
  { path: `${ORG}/teams/${TEAM_ID}/projects`, tables: [['Projects', PROJECT_NAME]] },
  { path: '/iam/roles', tables: [['System roles', 'Org admin']] },
  { path: '/iam/roles/platform_admin', tables: [['Who has this role', USER.displayName]] },
  {
    path: `/iam/users/${PRINCIPAL_PRN.slice(PRINCIPAL_PRN.lastIndexOf('/') + 1)}`,
    tables: [
      ['External identities', 'https://idp.paigasus.test'],
      ['Memberships', ORG_NAME],
    ],
  },
];

test('R32: each table of the console hydrates with no error, and the roles page sends no policy text (SMA-1137)', async ({ page, harness }) => {
  const grantsOfTheWorld = worldHandlers()['authz.listRoleGrants'];
  if (grantsOfTheWorld === undefined) throw new Error('the world has no listRoleGrants handler');
  harness.useWorld({
    descriptor: DEAD_LETTERS_DESCRIPTOR,
    overrides: {
      'users.searchUsers': () => ({ users: [USER] }),
      'authz.listRoleGrants': (request, context) =>
        request.roleKey === 'platform_admin' && request.scopePrn === ROOT
          ? { grants: [{ id: '0190a1d4-0000-7000-8000-0000000000f9', principalPrn: PRINCIPAL_PRN, roleKey: 'platform_admin', scopePrn: ROOT }] }
          : grantsOfTheWorld(request, context),
    },
  });
  await signIn(page, harness);
  const errors: string[] = [];
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(`${page.url()}: ${message.text()}`);
  });
  page.on('pageerror', (error) => errors.push(`${page.url()}: ${error.message}`));

  for (const { path, tables } of PAGES) {
    const response = await page.goto(harness.url(path));
    expect(response?.status(), path).toBe(200);
    // The document holds the payload of the page too, not only the HTML that shows.
    if (path === '/iam/roles') expect(await response?.text()).not.toContain('permit(');
    await waitForHydration(page);
    for (const [name, cell] of tables) {
      await expect(page.getByRole('table', { name, exact: true }).getByRole('cell', { name: cell, exact: true }), `${path}: ${name}`).toBeVisible();
    }
  }
  expect(errors).toEqual([]);
});
```

- [ ] **Step 3: Build and run the spec.** Expected: PASS. **STOP RULE:** if a page logs an error that this work did not cause, stop and report its text. Do not add a filter for the message.
- [ ] **Step 4: Negative control of a server table.** In `audit-table.tsx`, give the column "Outcome" the cell `() => (typeof window === 'undefined' ? 'server' : 'browser')`. Build. Run the spec. Expected: FAIL at `expect(errors).toEqual([])`, and the error names `/iam/audit`. Put the column back by hand.
- [ ] **Step 5: Negative control of a complete table.** Do the same with the column "Can be granted on" of `roles-table.tsx`. Expected: FAIL, and the error names `/iam/roles`. Put the column back by hand.
- [ ] **Step 6: Make a clean build.** `git status --short` shows only the three files of this task. Delete `$W/ts/apps/iam-console/.next`: a restore from the Moon cache does not remove the files of the control builds. Run `moon run iam-console-ts:build`.
- [ ] **Step 7: Run the full tier.** From `$W`, `moon run iam-console-ts:test-e2e`. Expected: PASS, with no change of another spec.
- [ ] **Step 8: Full check. Then commit** the three files: `test(ts): browser test of the iam-console data tables`. The report has the failure texts of Steps 4 and 5.

---

### Task 10: The documents and the proof of the goal

**Files:**
- Modify: `IAM/README.md:65`, `docs/ops/RUNBOOK-containers.md` (section 6, about line 571)

**Interfaces:**
- Consumes: the ten definition files and `T/client-action-imports.test.ts`.
- Produces: nothing for a later task.

- [ ] **Step 1: Change the rule in `IAM/README.md`.** The line "A table is in a `SectionCard`. Its actions are in the card header." becomes: "A table is in a `SectionCard`. Its actions are in the card header. It is a `DataTable` of `@paigasus/ui/data-table`, with its columns in a `'use client'` definition file. The page builds the rows field by field, because each field goes to the browser. The table shows its own pager, so the card has no footer for it."
- [ ] **Step 2: Change the RUNBOOK.** The sentence "The IAM and gateway consoles have no such test." becomes: "The IAM console has a test with the same name. It reads the sources only, not the built chunks. The gateway console has no such test." Wrap the lines as the paragraph does.
- [ ] **Step 3: Prove that the old tools are gone.** From `$W`:

```bash
grep -rnwE 'Table|TableHeader|TableBody|TableRow|TableHead|TableCell|SortableTableHead|TableFilter|useTableView' ts/apps/iam-console/app ts/apps/iam-console/lib
grep -rnE 'pager-footer|pagerFooter|<nav aria-label="(Audit|Dead-letter) pages"' ts/apps/iam-console/app ts/apps/iam-console/tests
```

  Expected: no output from both. If a line is only a comment, change the comment. Do not add a lint rule: SMA-1138 adds it.
- [ ] **Step 4: Commit** the two files: `docs(ts): describe the data tables of the iam console`.
- [ ] **Step 5: Prove the scope.** Run `git diff --name-only origin/main...HEAD`. Expected: each path starts with `ts/apps/iam-console/` or `docs/`. `ts/apps/iam-console/package.json` is not in the list.
- [ ] **Step 6: Last full check.** From `$W`, run `moon run iam-console-ts:build iam-console-ts:typecheck iam-console-ts:test ts:lint ts:fmt`, and then `moon run iam-console-ts:test-e2e`. Expected: exit 0 for both. If a check needs a correction, make a new commit.
- [ ] **Step 7: The tier of the gateway console.** An edit of `IAM` selects `gateway-console-ts:test-e2e` in CI. It needs Docker. If Docker runs, run `moon run gateway-console-ts:test-e2e`. Expected: exit 0. If Docker does not run, report that this check did not run. Do not start or install anything.

---

## Differences from the spec

1. **`client-action-imports.test.ts` has more than two tests.** Section 12 names two tests on the sources. The plan also keeps the five small tests of the model that prove that the checker can fail. They stay in the suite, and the negative controls run only one time.
2. **"No more rows." has a test for Audit and Users too.** Section 12 asks for one cursor page (dead letters). The case costs one table row in `list-pages.test.tsx`, and each page builds its own pager object.
