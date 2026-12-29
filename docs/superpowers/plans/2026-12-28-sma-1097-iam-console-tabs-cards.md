# IAM console tabs, page headers and cards (SMA-1097) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give each IAM console page the shared page frame: tabs on each node page, stat cards on each
node overview, and each table in a card with its actions in the card header.

**Architecture:** One access loader for each node level asks the permission questions. The tab list is
a pure function of its result. Each node page calls the loader and gives `ConsolePage` a header and
tabs. The overview loaders take the same access result and load the counts. There is no nested layout.

**Tech Stack:** React 19, Next 16.3 (App Router, server components), TypeScript, Tailwind v4,
vitest 5 with Testing Library, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1093-console-nav-frame-cards-design.md`, section 7,
and the parts of sections 3 and 4 that this console uses. This is pull request 4 of 4. It needs pull
request 1 (`docs/superpowers/plans/2026-12-28-sma-1094-console-shell-page-frame.md`) in the base.

## Global Constraints

- Use SMA-1097 in each commit message and in the pull request title. The pull request body can name
  the parent issue SMA-1093. A commit message must not name it.
- Commit messages: conventional commits with the scope `ts`. Subject and body lines are 100 characters
  or less. End each message with the `Co-Authored-By` line that your session instructions give.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Relative imports in `app/` and `lib/` have no file extension.
- Add no `loading.tsx`, no `Suspense` above a page, and no nested `layout.tsx` for the tabs.
- Each page keeps its order: load the node, then `notFound()` or `PageError`, then all other reads.
- A Server Action must not call `redirect`, `notFound` or `forbidden`. Add no `actions.ts` file and no
  new action (`tests/unit/actions-structure.test.ts` stays unchanged).
- Counts load on the Overview tab only. A sub-page adds no IAM call other than the `mayI` questions
  that the overview rows ask now.
- `mayI()` only hides a control or a tab. IAM decides. No page refuses because `mayI()` said no.
- Each page has exactly one `h1`.
- The route `/general` stays. Its label is "Settings".
- Breadcrumbs keep the generic labels "Organization" and "Team". The frame uses only the data of the
  loaded node.
- The side menu does not change. The menu label "Audit" and the heading "Audit log" both stay.
- Do not change `tests/cluster/phase-a/agents-over-tls.spec.ts` or a step title below
  `tests/cluster/journeys/`.
- Use only the tokens of `tokens.css`. Add no dependency. Do not run the shadcn CLI. Do not write the
  literal value of a Tailwind source probe.
- `exactOptionalPropertyTypes` is on. Leave out an optional `string` prop; do not pass `undefined`.
- Shell commands start with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Do not install host software. Do not use `--no-verify`. Do not use `git commit --amend` followed by
  `git reset`.

Paths below are relative to `ts/apps/iam-console/`. `ORGS` is `app/(console)/orgs`, `ORG` is
`ORGS/[org]`, `TEAM` is `ORG/teams/[team]`, `PROJECT` is `TEAM/projects/[project]`.

Run one test file with `pnpm -C ts/apps/iam-console exec vitest run <path>` from the repository root.

## Decisions that the design left open

- The tab list comes from a helper that each page calls. The access loaders are in the `load.ts` file
  of each node level.
- A tab that the user cannot see stays hidden, also on its own page. Then no tab is current.
- "Overview" is always shown. The `nav` names are "Organization sections", "Team sections" and
  "Project sections".
- `NodeHeader` stays as a small adapter from a node to `PageHeader`. Thirteen pages then do not repeat
  the badge and the slug. It has no markup of its own.
- The last crumb and the `h2` of `/general` change from "General" to "Settings".
- With `CreateTeam` but no `ListTeams`, the card shows "No access" and the loader makes no list call.
  The same rule applies to projects.
- A failed count read gives "No access" for the presentation `forbidden`, and "Not available" for all
  others.
- An Overview tab with no card shows `EmptyState` with the title "Nothing to show here".
- The two create forms go into dialogs. The result returns correctly: the dialog closes on a success
  and shows an error in the form.
- The "Invited" list stays inside the Members card, above the member table, because one search form
  filters both lists.
- Card titles that must differ from the `h1`: "User directory", "Entries" (audit) and "Parked events".
- The two pagers written by hand keep their markup. They move into the card footer.

## Review Focus

1. A user opens the URL of a tab that they cannot see, for example `/members`. The page must not throw,
   and IAM must still decide. Tests in Tasks 1 and 2.
2. IAM denies the node on a sub-page. The response must stay 403, and the page must ask no permission
   question first. Tests in Task 2 (unit) and Task 9 (e2e).
3. A user can create a team but cannot list teams. The card must show "No access", not "0". Test in
   Task 5.
4. A user has no permission for any card. The Overview tab must not be blank. Test in Task 5.
5. A create fails in the dialog. The dialog must stay open with the error. A success must show the new
   row with no reload. Tests in Task 6 (unit) and Task 9 (e2e).

---

### Task 1: The access loaders and the tab list

**Files:**
- Create: `ORGS/node-tabs.tsx`
- Modify: `ORG/load.ts`, `TEAM/load.ts`, `PROJECT/load.ts`
- Test: `tests/unit/node-tabs.test.tsx` (new), `tests/integration/org-page.test.ts`,
  `tests/integration/team-project-pages.test.ts`

**Interfaces:**
- Consumes: `TabNav`, `type TabNavItem` from `@paigasus/app-shell`; `type NodeLevel` from
  `ORGS/_members/roles`.
- Produces, in `node-tabs.tsx` (a server component file, no directive):
  ```ts
  /** The answers of mayI() that select the tabs. It holds no count. */
  export type NodeAccess = {
    readonly settings: boolean;
    readonly members: boolean;
    /** `tab`: the user can list OR create the children. `list`: the user can list them. */
    readonly childList: { readonly tab: boolean; readonly list: boolean };
    readonly tools: boolean;
  };
  export type NodeTabId = 'overview' | 'members' | 'teams' | 'projects' | 'tools' | 'settings';
  export function nodeTabItems(level: NodeLevel, base: string, access: NodeAccess): readonly TabNavItem[];
  export function NodeTabs(props: { readonly level: NodeLevel; readonly base: string; readonly access: NodeAccess; readonly current: NodeTabId }): ReactElement;
  ```
- Produces, in the `load.ts` files:
  ```ts
  export async function loadOrganizationAccess(deps: { readonly mayI: MayI }, node: OrganizationNode): Promise<NodeAccess>;
  export async function loadTeamAccess(deps: { readonly mayI: MayI; readonly iam: ServiceState }, node: TeamNode): Promise<NodeAccess>;
  export async function loadProjectAccess(deps: { readonly mayI: MayI; readonly iam: ServiceState }, node: ProjectNode): Promise<NodeAccess>;
  ```

Rules:
- The questions are the ones that the three overview loaders ask now, at `node.prn`, in one
  `Promise.all`. `settings` is Rename or Archive or Restore. `tools` keeps the
  `toolPoliciesCapabilityOf(deps.iam)` guard. The organization gives `tools: false`. The project gives
  `childList: { tab: false, list: false }`.
- Each overview loader calls the access loader of its level and gets its row flags from it. Its
  signature and its result do not change in this task.
- Tab order and paths: Overview → `base`; Members → `${base}/members`; Teams → `${base}/teams`
  (organization) or Projects → `${base}/projects` (team); Tools → `${base}/tools` (team and project);
  Settings → `${base}/general`.

- [ ] **Step 1: Write the failing tests**

`tests/unit/node-tabs.test.tsx` (jsdom; copy the `next/link` and `next/navigation` mocks and the
`ZoneProvider` wrapper of `tests/unit/overview-rows.test.tsx`):

```ts
const ALL: NodeAccess = { settings: true, members: true, childList: { tab: true, list: true }, tools: true };
const NONE: NodeAccess = { settings: false, members: false, childList: { tab: false, list: false }, tools: false };
const pairs = (level: NodeLevel, access: NodeAccess) => nodeTabItems(level, '/iam/x', access).map((t) => [t.id, t.label, t.href]);

it.each<[NodeLevel, string[][]]>([
  ['organization', [['overview', 'Overview', '/iam/x'], ['members', 'Members', '/iam/x/members'], ['teams', 'Teams', '/iam/x/teams'], ['settings', 'Settings', '/iam/x/general']]],
  ['team', [['overview', 'Overview', '/iam/x'], ['members', 'Members', '/iam/x/members'], ['projects', 'Projects', '/iam/x/projects'], ['tools', 'Tools', '/iam/x/tools'], ['settings', 'Settings', '/iam/x/general']]],
  ['project', [['overview', 'Overview', '/iam/x'], ['members', 'Members', '/iam/x/members'], ['tools', 'Tools', '/iam/x/tools'], ['settings', 'Settings', '/iam/x/general']]],
])('gives the tabs of a %s in order', (level, expected) => expect(pairs(level, ALL)).toEqual(expected));
it.each<NodeLevel>(['organization', 'team', 'project'])('keeps only Overview for a %s with no permission', (level) => {
  expect(pairs(level, NONE)).toEqual([['overview', 'Overview', '/iam/x']]);
});
it('shows the child tab when the user can create but not list', () => {
  expect(pairs('team', { ...NONE, childList: { tab: true, list: false } }).map(([id]) => id)).toEqual(['overview', 'projects']);
});
it('names the nav and marks the current tab', /* render level="team" current="members" base="/iam/orgs/o1/teams/t1":
  the navigation is named "Team sections"; only the link "Members" has aria-current="page" */);
it('marks no tab when the current tab is hidden', /* NONE, current="members": one link, no aria-current */);
```

In `org-page.test.ts` add `describe('loadOrganizationAccess')`, and in `team-project-pages.test.ts`
`describe('loadTeamAccess')` and `describe('loadProjectAccess')`:
- each lifecycle action alone gives `settings: true` (a loop over the three names);
- `{ CreateTeam: true }` gives `childList: { tab: true, list: false }`, and `{ ListTeams: true }` gives
  `{ tab: true, list: true }`. For the team, use `CreateProject` and `ListProjects`;
- `mayI.asked` equals, in any order, the exact question list of the level at the node PRN. The
  organization has six questions, the team has seven with the capability, the project has five;
- without the capability, the team and the project give `tools: false` and do not ask
  `ReadToolGrants`;
- the fake IAM gets no `tenancy.listTeams`, `tenancy.listProjects` or `tenancy.listMemberships` call.

- [ ] **Step 2: Run the three files. Expected: FAIL** (`node-tabs` not found, loaders not exported).
- [ ] **Step 3: Implement.** Write the types, the tab list and the three loaders. Move the questions
  out of the overview loaders.
- [ ] **Step 4: Run the three files. Expected: PASS.** The existing overview cases pass unchanged.
- [ ] **Step 5: Commit** `feat(ts): add the tab list of an IAM node (SMA-1097)`

---

### Task 2: Page header and tabs on the organization pages

**Files:**
- Modify: `ORGS/node-header.tsx`, `ORG/page.tsx`, `ORG/general/page.tsx`, `ORG/members/page.tsx`,
  `ORG/teams/page.tsx`, `ORGS/_members/members-page.tsx`
- Test: `tests/unit/node-pages.test.tsx` (new)

**Interfaces:**
- Consumes: Task 1; `PageHeader` from `@paigasus/ui`; `ConsolePage` props `header` and `tabs`.
- `NodeHeader` keeps its props. It renders
  `<PageHeader title={name} badge={<StatusBadge lifecycle={lifecycle} />} meta={slug} />`, and leaves
  out `badge` when `BADGE_LABEL[lifecycleView(lifecycle)]` is null.
- `MembersPageProps` gets `readonly tabs?: ReactElement`. `MembersPage` gives `header` and `tabs` to
  `ConsolePage`, not to its children.

Rules:
- Each page gives `ConsolePage` `header={<NodeHeader … />}` and
  `tabs={<NodeTabs level="organization" base={`/iam/orgs/${node.orgId}`} access={access} current="…" />}`.
  The `current` ids are `overview`, `settings`, `members` and `teams`.
- `access` loads after the guards of the node. On `/general` and `/teams` it loads in one
  `Promise.all` with the page data. `mayI()` keeps one answer for each question in a request, so
  `/general` asks its three questions once.
- `/general`: the last crumb and the `h2` are "Settings".

- [ ] **Step 1: Write the failing test**

`tests/unit/node-pages.test.tsx` is table-driven. Tasks 3 and 4 add rows. Mock `../../lib/console` as
`tests/unit/dead-letters-page.test.ts` does. The mock gives: `iamClients` (with `vi.fn()` for
`getOrganization`, `getTeam`, `getProject`, `listTeams`, `listProjects`, `listMemberships`,
`listRoleGrants`, `getToolGrant`), `iamClientsForAction`, `mayI` (gives the spy `may`, which answers
true), `sessionToken`, `currentPrincipal`, and `discovery` (an available IAM with
`iam.tool.policies`).

```ts
type Row = { name: string; page: PageFunction; params: Record<string, string>; level: NodeLevel; base: string; current: NodeTabId; node: 'getOrganization' | 'getTeam' | 'getProject'; lists: string[] };
// `lists`: the list calls that the page function itself makes. Members loads its rows inside MembersPage.

it.each(ROWS)('$name gives the header and its tab to the frame', /* const root = await page({ params, searchParams });
  root.props.header.type is NodeHeader; root.props.tabs.type is NodeTabs;
  root.props.tabs.props toMatchObject { level, base, current } */);
it.each(ROWS.filter((row) => row.current !== 'overview'))('$name loads no count', /* the methods called among
  listTeams, listProjects, listMemberships and listRoleGrants equal row.lists */);
it.each(ROWS)('$name asks no permission question for a denied node', /* the node call rejects with
  ConnectError(PermissionDenied): root.type is PageError, its error.presentation is 'forbidden', and `may` has no call */);
it('still opens the Members page when mayI says no', /* `may` answers false: root.type is MembersPage */);
it('NodeHeader renders one h1, the badge and the slug', /* renderToStaticMarkup for an archived node:
  one "<h1", the name, "Archived" and the slug. For an active node: no data-slot="page-header-badge" */);
```

Rows of this task: organization overview, general, members (`lists: []`), teams (`lists: ['listTeams']`).

- [ ] **Step 2: Run it. Expected: FAIL** (`header` and `tabs` are undefined).
- [ ] **Step 3: Implement** the adapter, the prop of `MembersPage` and the four pages.
- [ ] **Step 4: Run** `tests/unit tests/integration`. **Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): show tabs on the IAM organization pages (SMA-1097)`

---

### Task 3: Tabs on the team pages

**Files:**
- Modify: `TEAM/page.tsx`, `TEAM/general/page.tsx`, `TEAM/members/page.tsx`, `TEAM/projects/page.tsx`,
  `TEAM/tools/page.tsx`, `ORGS/_tools/tools-page.tsx`
- Test: `tests/unit/node-pages.test.tsx`, `tests/unit/tool-grant-page.test.ts`,
  `tests/e2e/tool-grants.spec.ts`

**Interfaces:**
- `ToolsPageProps` gets `readonly tabs?: ReactElement`. `ToolsPage` gives `header` and `tabs` to
  `ConsolePage`.
- `base` is `/iam/orgs/${node.orgId}/teams/${node.teamId}`. The `current` ids are `overview`,
  `settings`, `members`, `projects` and `tools`.
- `loadTeamAccess` needs `iam`. `/general`, `/members` and `/projects` get it with
  `discovery().getServiceState('iam', await sessionToken())`, as the overview page does. This reads the
  descriptor cache that the console layout also uses. It is not an IAM RPC.
- `/general`: the last crumb and the `h2` are "Settings".

- [ ] **Step 1: Change the tests.**
  - `node-pages.test.tsx`: add five rows. `projects` has `lists: ['listProjects']`. The others have
    `[]`.
  - `tool-grant-page.test.ts`: add a case. With `header` and `tabs` elements, the root element has both
    as props, and its children do not hold them. The five existing cases stay.
  - `tool-grants.spec.ts` step 1: the overview has a row and a tab with this name until Task 5. Use
    `page.getByRole('navigation', { name: 'Team sections' }).getByRole('link', { name: 'Tools', exact: true })`.
    Change the comment from "row" to "tab".
- [ ] **Step 2: Run the two unit files. Expected: FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `tests/unit tests/integration`. **Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): show tabs on the IAM team pages (SMA-1097)`

---

### Task 4: Tabs on the project pages

**Files:**
- Modify: `PROJECT/page.tsx`, `PROJECT/general/page.tsx`, `PROJECT/members/page.tsx`,
  `PROJECT/tools/page.tsx`, `ORGS/_members/members-page.tsx`, `ORGS/_tools/tools-page.tsx`
- Test: `tests/unit/node-pages.test.tsx`, `tests/unit/tool-grant-page.test.ts`

**Interfaces:**
- `tabs` becomes required in `MembersPageProps` and `ToolsPageProps`: `readonly tabs: ReactElement`.
- `base` is `/iam/orgs/${node.orgId}/teams/${node.teamId}/projects/${node.projectId}`. The `current`
  ids are `overview`, `settings`, `members` and `tools`. `iam` comes as in Task 3.
- `/general`: the last crumb and the `h2` are "Settings".

- [ ] **Step 1: Add four rows** to `node-pages.test.tsx`, each with `lists: []`. Give the `page` helper
  of `tool-grant-page.test.ts` a `tabs` value of the same form as its `HEADER`.
- [ ] **Step 2: Run `node-pages.test.tsx`. Expected: FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `tests/unit tests/integration`, then `moon run iam-console-ts:typecheck`.
  **Expected: PASS.** The type check proves that no caller leaves out `tabs`.
- [ ] **Step 5: Commit** `feat(ts): show tabs on the IAM project pages (SMA-1097)`

---

### Task 5: Stat cards on the Overview tab

**Files:**
- Create: `ORGS/stat.ts`, `ORGS/node-stats.tsx`
- Delete: `ORGS/overview-rows.tsx`, `tests/unit/overview-rows.test.tsx`
- Modify: the three `load.ts` files, `ORG/page.tsx`, `TEAM/page.tsx`, `PROJECT/page.tsx`,
  `ORGS/_members/model.ts`, `lib/paging.ts`
- Test: `tests/unit/node-stats.test.tsx` (new), `tests/unit/paging.test.ts`,
  `tests/unit/members-model.test.ts`, `tests/integration/org-page.test.ts`,
  `tests/integration/team-project-pages.test.ts`, `tests/e2e/members.spec.ts`

**Interfaces:**
- Consumes: `NodeAccess` and the access loaders (Task 1); `StatCard`, `StatGrid`, `EmptyState` from
  `@paigasus/ui`.
- Produces, in `stat.ts`:
  ```ts
  export type Stat = { readonly value: string | null; readonly note: 'No access' | 'Not available' | null };
  /** null: the tab is not shown, so the card is not rendered. */
  export type NodeStatsData = { readonly members: Stat | null; readonly childList: Stat | null };
  export const NO_ACCESS: Stat; // { value: null, note: 'No access' }
  export function countStat(value: string): Stat; // note: null
  export function failedStat(error: PaigasusError): Stat; // 'No access' for `forbidden`, else 'Not available'
  ```
- Produces, in `node-stats.tsx` (a server component):
  `NodeStats(props: { readonly level: NodeLevel; readonly base: string; readonly stats: NodeStatsData }): ReactElement`.
  The test ids are `stat-members`, `stat-teams` and `stat-projects`.
- Replaces `childCountLabel` with `childCountValue(count: number): string` in `lib/paging.ts`, and
  `memberCountLabel` with `memberCountValue(count: number, truncated: boolean): string` in `model.ts`.
- The overview loaders become `load…Overview(deps, node, access: NodeAccess): Promise<NodeStatsData>`.
  Their deps lose `mayI`. `OverviewData` is removed.

Rules:
- Members: no `access.members` gives `null` and no call. Otherwise `loadMemberRows` runs, and an error
  goes through `failedStat`.
- Child list: no `tab` gives `null`. `tab` without `list` gives `NO_ACCESS`. Neither makes a call.
  Otherwise one list call with `limit: PAGE_SIZE` and `offset: 0n` runs.
- The project gives `childList: null`. The two reads of a node run in one `Promise.all`.
- The card label is "Members", "Teams" or "Projects". The `href` is the path of the tab. The card gets
  no `note` prop when `note` is null.
- No card: `<EmptyState title="Nothing to show here" description="You have no access to the lists of this item." />`.

- [ ] **Step 1: Write the failing tests.**
  - `paging.test.ts`: `childCountValue` for 0, 1, 2 and 50 gives `'0'`, `'1'`, `'2'` and `'50+'`. These
    are the `childCountLabel` cases of the deleted file.
  - `members-model.test.ts` L259-266: `memberCountValue` gives `'1'`, `'3'`, `'0'`, `'1000+'` and
    `'1734+'` for the same inputs.
  - `node-stats.test.tsx` (same mocks as Task 1), for `/iam/orgs/o1`:
    - members "12" and teams "50+": two links with the `href` values `/iam/orgs/o1/members` and
      `/iam/orgs/o1/teams`. Their names contain "Members" and "12", and "Teams" and "50+";
    - `childList: NO_ACCESS`: `stat-teams` contains "No access" and no digit;
    - `members: { value: null, note: 'Not available' }`: the note is visible;
    - `members: null`: no `stat-members`;
    - level `team`: the link goes to `${base}/projects`. Level `project`: the Members card only;
    - both null: "Nothing to show here", and no link;
    - `failedStat` for the presentations `forbidden`, `degraded` and `generic`.
  - `org-page.test.ts` L124-219 and `team-project-pages.test.ts` L177-254 and L479-506: call the
    loaders with an `access` value. Expected results:

    | Case | Result |
    |---|---|
    | no `members` | `members: null`, no `listMemberships` and no `listRoleGrants` call |
    | members allowed | `{ value: '1', note: null }`, no `users.batchGetUsers` call |
    | the memberships read is denied (`Code.PermissionDenied`) | `{ value: null, note: 'No access' }` |
    | the memberships read fails (`Code.Unavailable`) | `{ value: null, note: 'Not available' }` |
    | a full page of children | `{ value: '50+', note: null }`, one list call with `limit: PAGE_SIZE`, `offset: 0n` |
    | 1 and 3 children | `'1'` and `'3'` |
    | the child list is denied, then `Unavailable` | `'No access'`, then `'Not available'` |
    | `childList: { tab: true, list: false }` | `NO_ACCESS`, no list call |
    | `childList.tab` false | `childList: null`, no list call |
    | project | `childList: null`, no `listProjects` call |

    Remove the cases that only test the visibility of the General, Teams, Projects and Tools rows.
    Task 1 tests those rules. The Tools cases at L257-280 change to `loadTeamAccess` and
    `loadProjectAccess`; remove one that repeats a Task 1 case.
- [ ] **Step 2: Run these files. Expected: FAIL.**
- [ ] **Step 3: Implement.** Each overview page loads `access`, then the stats, and renders `NodeStats`
  as its content. Delete the two `overview-rows` files. Remove "row" from the comments that now
  describe a tab or a card.
- [ ] **Step 4: Change `members.spec.ts` step 1 of R21:**

```ts
  // Step 1: the tabs and the stat cards.
  const tabs = page.getByRole('navigation', { name: 'Organization sections' });
  await expect(tabs.getByRole('link')).toHaveText(['Overview', 'Members', 'Teams', 'Settings']);
  await expect(page.getByTestId('stat-members')).toContainText('1');
  await expect(page.getByTestId('stat-teams')).toContainText('1');
```

  Step 2 clicks `tabs.getByRole('link', { name: 'Members', exact: true })`. The title keeps `R21:`.
- [ ] **Step 5: Run** `tests/unit tests/integration` and `moon run iam-console-ts:typecheck`.
  **Expected: PASS.** `grep -rn "childCountLabel\|memberCountLabel\|OverviewRows\|OverviewData" ts/apps/iam-console/{app,lib,tests}`
  prints nothing.
- [ ] **Step 6: Commit** `feat(ts): show stat cards on the IAM node overviews (SMA-1097)`

---

### Task 6: Teams and projects in cards, create in a dialog

**Files:**
- Create: `app/_components/create-dialog.tsx`, `app/_components/pager-footer.tsx`
- Modify: `ORGS/create-organization-dialog.tsx`, `ORG/teams/page.tsx`, `TEAM/projects/page.tsx`
- Test: `tests/unit/create-dialog.test.tsx` (new), `tests/unit/node-pages.test.tsx`,
  `tests/cluster/phase-a/user-search.spec.ts`

**Interfaces:**
- Consumes: `SectionCard`, `Pager`, `type PagerProps` from `@paigasus/ui`; `CreateForm`.
- Produces:
  ```ts
  // create-dialog.tsx, 'use client'
  export type CreateDialogProps = {
    /** The text of the button and the title of the dialog. */
    readonly label: string;
    readonly testId: string;
    /** The accessible name of the form. */
    readonly formTitle: string;
    readonly action: FormAction;
    readonly hidden?: Readonly<Record<string, string>>;
  };
  export function CreateDialog(props: CreateDialogProps): ReactElement;
  // pager-footer.tsx, no directive: undefined when there is no link, so the card has no empty footer
  export function pagerFooter(props: PagerProps): ReactElement | undefined;
  ```
- `CreateOrganizationDialog` keeps its props and calls `CreateDialog` with label "Add organization",
  test id `create-organization` and form title "Create organization".
- Teams: `<SectionCard title="Teams" actions={…} footer={…}>` holds the table, `EmptyState` or
  `SectionError`. The action shows for `canCreateTeam`, also beside a `SectionError`. It is
  `CreateDialog` with label and form title "Create team", test id `create-team`, `createTeamAction`
  and `hidden={{ orgPrn: node.prn }}`.
- Projects: the same with "Projects", "Create project", `create-project`, `createProjectAction` and
  `hidden={{ teamPrn: node.prn }}`.
- The table components lose their `Pager`. The page passes
  `footer={pagerFooter({ label, ...offsetPagerHrefs(…) })}` with the same label and arguments as now,
  and no footer for a failed list. The result region of the old form ("Created.") goes away with the
  dialog, as for an organization.

- [ ] **Step 1: Write the failing tests.**
  - `create-dialog.test.tsx` (copy the helpers of `create-organization-dialog.test.tsx`), with
    `hidden={{ orgPrn: 'prn:x' }}`:
    - before the click there is no form; after it, the dialog and the form are named "Create team";
    - a success closes the dialog, and the action got `orgPrn`, `slug` and `name` in its `FormData`;
    - a refused action keeps the dialog open and shows the `alert`.
  - `node-pages.test.tsx`: `renderToStaticMarkup` of the teams page inside `Providers`, as
    `orgs-empty-state.test.tsx` does, with one team:
    - exactly one `<h1`; one region with the title "Teams"; a button "Create team"; no `<form`;
    - `may` false for `CreateTeam`: no such button;
    - one team: no `aria-label="Team pages"` and no `data-slot="card-footer"`; 50 teams: both exist.
    - The same three cases for the projects page with "Projects", "Create project" and
      "Project pages".
- [ ] **Step 2: Run them. Expected: FAIL.** `create-organization-dialog.test.tsx` still passes.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Change `user-search.spec.ts` L52:** click the button "Create team"
  (`exact: true`) first, then use
  `page.getByRole('dialog').getByRole('form', { name: 'Create team' })`. The other steps stay. This
  spec needs a cluster, so only the type check, reading and CI verify it.
- [ ] **Step 5: Run** `tests/unit` and `moon run iam-console-ts:typecheck`. **Expected: PASS.**
- [ ] **Step 6: Commit** `feat(ts): put the IAM team and project lists in cards (SMA-1097)`

---

### Task 7: The Members page in a card

**Files:**
- Modify: `ORGS/_members/members-view.tsx`
- Test: `tests/unit/members-view.test.tsx`

**Interfaces:**
- Consumes: `SectionCard`, and `pagerFooter` (Task 6).
- `MembersView` renders one `<SectionCard title="Members" actions={…} footer={…}>` in place of its
  `section`. `actions` is the `InviteDialog` or the `AddMemberDialog`, by the rule that exists. The body
  is, in this order: the search form, the notices, `InvitedSection`, `RoleSaveFailures` with the table
  or the empty state. The footer is the "Member pages" pager.
- `InvitedSection` does not change. It stays always mounted, and its `h3` is below the `h2` "Members".

- [ ] **Step 1: Write the failing test** `puts_the_add_button_in_the_card_header`: the region "Members"
  has `[data-slot="card-header"]` with the button "Add a member", and the search form is not in the
  header. With `nextOffset: null` and `offset: 0` there is no `[data-slot="card-footer"]`; with
  `nextOffset: 50` it holds the link "Next".
- [ ] **Step 2: Run** `tests/unit/members-view.test.tsx`. **Expected: the new case FAILS.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `tests/unit/members-view.test.tsx tests/unit/invited-section.test.tsx tests/unit/member-row-actions.test.tsx`.
  **Expected: PASS**, with no change to an old case. The failed-save cases prove that the state still
  outlives a row.
- [ ] **Step 5: Commit** `feat(ts): put the IAM members list in a card (SMA-1097)`

---

### Task 8: Organizations, users, audit and dead letters

**Files:**
- Modify: `ORGS/page.tsx`, `app/(console)/users/page.tsx`, `app/(console)/audit/page.tsx`,
  `app/(console)/dead-letters/page.tsx`
- Test: `tests/unit/list-pages.test.tsx` (new), `tests/unit/dead-letters-page.test.ts`

Rules:
- `/orgs`: `header={<PageHeader title="Your organizations" />}`. The first section becomes
  `<section aria-label="Your organizations">` with no heading. The e2e and kind specs, and two
  gateway specs, find this region by its name. "All organizations" becomes a `SectionCard` with the
  dialog in `actions` and the pager in `footer` (`pagerFooter`). When `data.all` is null and the user
  can create, the dialog goes into the `actions` of the `PageHeader`.
- Users: `PageHeader` "Users"; `SectionCard` "User directory" with the search form, then the table or
  the empty state, and the pager in `footer`.
- Audit: `PageHeader` "Audit log", also on the degraded view, which has no `h1` now. `SectionCard`
  "Entries" with the table or the empty state. The `nav` "Audit pages" goes into `footer` with no change
  to its markup.
- Dead letters: `shell()` gives `PageHeader` "Dead letters" to `ConsolePage`. `DeadLettersFrame` keeps
  its key and its place, outside the card, so the result outlives the table. The filter form and the
  bulk form stay above the card. `SectionCard` "Parked events" holds the table or the empty state, and
  the `nav` "Dead-letter pages" with no change is its `footer`. The degraded view, a refused bound and
  a `SectionError` have no card.

- [ ] **Step 1: Write the failing tests.**
  - `dead-letters-page.test.ts`: `walk` reads `children` only. Make it read the props `header`, `tabs`,
    `actions`, `children` and `footer`, in this order. Without this change the paging assertions read an
    empty list. Add a case: with one entry, the `PageHeader` has the title "Dead letters", the
    `SectionCard` "Parked events" is inside `DeadLettersFrame` and holds `DeadLetterTable`, and
    `BulkReplayForm` is not inside the card.
  - `list-pages.test.tsx` (mock `../../lib/console`, `renderToStaticMarkup` inside `Providers`):
    - each of the four pages has exactly one `<h1`, with the title above. The same holds for the two
      degraded views;
    - `/orgs` has `aria-label="Your organizations"`. With `ListOrganizations` allowed it has the region
      "All organizations" and one button "Add organization". With only `CreateOrganization` it has one
      button "Add organization" and no "All organizations";
    - users: the region "User directory" holds the search form and the table. A next cursor gives the
      "Next" link in `data-slot="card-footer"`;
    - audit: the region "Entries" holds the table and, with a next cursor, the link "Next".
- [ ] **Step 2: Run the two files. Expected: FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `tests/unit tests/integration`. **Expected: PASS**, `orgs-empty-state.test.tsx`
  included with no change.
- [ ] **Step 5: Commit** `feat(ts): use the page header and cards on the IAM lists (SMA-1097)`

---

### Task 9: Browser row R24, README and full verification

**Files:**
- Create: `tests/e2e/node-tabs.spec.ts`
- Modify: `tests/unit/e2e-rows.test.ts`, `README.md`

- [ ] **Step 1: Add the row.** In `e2e-rows.test.ts`, change the length to 24, and name SMA-1097 and R24
  in the header comment and in the `describe` title. Run it. **Expected: FAIL** for R24.
- [ ] **Step 2: Write**
  `R24: the tabs of an organization, a team made in the dialog, and the status codes of a sub-page (SMA-1097)`.
  Use `signIn`, `waitForHydration` and `harness.useWorld` with stateful `tenancy.listTeams` and
  `tenancy.createTeam` overrides, as R14 does. The new team is "Data Team" with a new UUID.
  1. Open `/iam/orgs/${ORG_ID}`. In the nav "Organization sections", click "Teams". The path is
     `/teams`, and the tab "Teams" has `aria-current="page"`.
  2. Click the button "Create team". Fill the slug and the name in the form of the dialog. Submit. The
     dialog closes, and the region "Teams" shows the link "Data Team" with no reload. IAM got exactly
     one `tenancy.createTeam` call, with `orgPrn: ORG_PRN`.
  3. Click the tab "Settings". The path is `/iam/orgs/${ORG_ID}/general`, and the page has one `h1`.
  4. `page.goto('/iam/orgs/not-a-uuid/teams')` answers 404.
  5. Set a world where `tenancy.getOrganization` throws `denial()`. `page.goto` of
     `/iam/orgs/${ORG_ID}/members` and of `/iam/orgs/${ORG_ID}/teams` each answers 403 and shows
     `forbidden-view`.
- [ ] **Step 3: Read the other browser specs and change nothing in them.** `login`, `forbidden`,
  `invites`, `session-expiry` and `token-leak` use names that stay. `lifecycle` uses the `/general`
  URLs, which stay. `capabilities` finds the heading "Audit log", which stays; the card title "Entries"
  does not match it. In `token-leak`, the click on an organization is a navigation, so its RSC guard
  stays valid although the tabs do not prefetch. The kind specs `zone-round-trip`, `cross-zone`,
  `plain-text` and `invites` use the `h1` and the region "Your organizations", which stay. If one does
  not hold, fix the page, not the spec.
- [ ] **Step 4: Update `README.md`.** Add to "Rules that the code depends on":
  - each node page calls the access loader of its level and gives `NodeTabs` to `ConsolePage`; there is
    no nested layout for the tabs;
  - counts load on the Overview tab only;
  - a table is in a `SectionCard`, and its actions are in the card header.

  Change `R1`–`R23` to `R1`–`R24` in "Test tiers".
- [ ] **Step 5: Run the checks. Each must pass.**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
moon run iam-console-ts:typecheck
moon run iam-console-ts:test
moon run ts:lint ts:fmt
moon run iam-console-ts:test-e2e
moon run gateway-console-ts:test-e2e   # needs Docker; its two-zone specs open /iam/orgs
```

  If `ts:fmt` fails, run Prettier with `--write` on the files of this branch only, and run it again. A
  `test-e2e` failure with a missing `chromium_headless_shell` binary is a host limit. Report it and do
  not install the binary; CI then gives the result. The kind suite needs a cluster. Report that only
  reading, the type check and CI verify the change to `user-search.spec.ts`.
- [ ] **Step 6: Commit** `test(ts): cover the IAM tabs and the create dialog in the browser (SMA-1097)`
