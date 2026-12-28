# Console shell and page frame components (SMA-1094) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the shared parts that the three consoles need for one side menu rule and one page
frame, with no change to a console page.

**Architecture:** `@paigasus/app-shell` learns side menu entries for the selected organization and
gets a tab component. `@paigasus/ui` gets a page header and two card components. Each new prop is
optional, so the three apps build and behave as before.

**Tech Stack:** React 19, Next 16.3 (App Router), TypeScript, Tailwind v4, vitest 5 with
Testing Library and axe, Moon.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1093-console-nav-frame-cards-design.md`, sections
1, 3 and 4. This is pull request 1 of 4.

## Global Constraints

- Do not write the parent issue key (the number after SMA-1094's parent) in a commit message, the
  pull request title or the pull request body. Use SMA-1094 only.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: conventional commits with the scope `ts`, for example `feat(ts): …`. Subject and
  body lines are 100 characters or less. End each message with
  `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
- `@paigasus/app-shell`: each `.tsx` file starts with `'use client';` after the SPDX line, and no
  `.ts` file has it. `src/index.ts` has no directive. Relative imports have no extension.
- `@paigasus/ui`: no `next/*` import. `src/index.ts` has no directive. A component with no state and
  no hook has no `'use client'`, as `card.tsx`.
- Each component is written by hand. Do not run the shadcn CLI. Add no dependency.
- Use only the tokens of `ts/packages/paigasus-ui/src/styles/tokens.css`. Add no colour token.
- Do not rename, move or copy the Tailwind source probes (`paigasus-ui/src/components/table.tsx`,
  `paigasus-app-shell/src/shell/app-shell.tsx` `SOURCE_PROBE`). Do not write their literal value in
  a new file or a comment.
- Each new prop is optional. No file under `ts/apps/` changes in this plan.
- Shell commands start with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Do not install host software. Do not use `git commit --amend` followed by `git reset`. Do not use
  `--no-verify`.

## Review Focus

1. An organization id that is not a UUID (a typed URL, a path with `..`) reaches the side menu: the
   menu must behave as "no organization", not throw. Test in Task 1.
2. An upper-case organization id in the URL: the entry of the current page must still be active.
   Test in Task 1.
3. A side menu with only organization entries and no organization: the sidebar and its toggle must
   still exist, with the note. Test in Task 1.
4. `TabNav` with a `current` id that no item has (a tab hidden by a permission): no tab is current
   and nothing throws. Test in Task 3.
5. `StatCard` with `value: null` and an `href`: it must still be one link with a name that a screen
   reader can use. Test in Task 6.

---

### Task 1: Side menu entries for the selected organization

**Files:**
- Create: `ts/packages/paigasus-app-shell/src/nav/org-entries.ts`
- Modify: `ts/packages/paigasus-app-shell/src/nav/rows.ts` (`NavEntry`)
- Modify: `ts/packages/paigasus-app-shell/src/nav/primary-nav.tsx`
- Modify: `ts/packages/paigasus-app-shell/src/shell/app-shell.tsx`
- Test: `ts/packages/paigasus-app-shell/tests/nav/org-entries.test.ts` (new),
  `tests/nav/primary-nav.test.tsx`, `tests/shell/app-shell.test.tsx`

**Interfaces:**
- Produces, in `rows.ts`:
  ```ts
  /** PrimaryNav only: this entry opens a page of the selected organization. `href` is then the
   *  path of the organization list, for example "/gateway/orgs", and the link is
   *  `${href}/${orgId}${orgSuffix}`. `orgSuffix` is "" or starts with "/". */
  readonly orgSuffix?: string;
  ```
- Produces, in `org-entries.ts` (internal, not exported from `index.ts`):
  ```ts
  export const SELECT_ORG_NOTE = 'Select an organization.';
  export type OrgNav = { readonly entries: readonly NavEntry[]; readonly selected: boolean };
  export function withOrganization(entries: readonly NavEntry[], orgId: string | null | undefined): OrgNav;
  export type OrgNavRows = {
    readonly rows: readonly NavRow[];
    /** The `group` of each organization row that was dropped, once each, in first-seen order. */
    readonly noteGroups: readonly (string | undefined)[];
  };
  export function orgNavRows(caller: string, entries: readonly NavEntry[], orgId: string | null | undefined, zones: ZoneMap, session: SessionView, onlyZone?: string): OrgNavRows;
  ```
- Produces: `PrimaryNavProps.orgId?: string | null`, `AppShellProps.orgId?: string | null`.

Rules for `withOrganization`:
- An entry without `orgSuffix` passes through unchanged.
- `orgId` counts as present only if it matches
  `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`. It is used as written, with no
  change of case.
- Present: the entry keeps all fields and gets `href: \`${href}/${orgId}${orgSuffix}\``, and
  `selected` is true.
- Not present: the entry stays. Its path gets the placeholder id
  `00000000-0000-0000-0000-000000000000` in the place of `orgId`, and `selected` is false. The
  placeholder path is never rendered. It lets `navRows` apply each of its rules to the entry.
- An `orgSuffix` that is not `""` and does not start with `/` throws `ZoneLinkError`. The message
  does not contain the href.

Rules for `orgNavRows`:
- It calls `withOrganization(entries, orgId)` and gives the completed entries to `navRows`. Thus the
  state, `requires` and zone rules apply to an organization entry also with no organization.
- `selected` true: it returns all rows, and `noteGroups` is empty.
- `selected` false: it drops each row (link or degraded) of an entry with `orgSuffix`, and records
  the `group` of that row in `noteGroups`. An entry that `navRows` hides gives no row and thus no
  note.

Rules for `PrimaryNav`:
- It calls `orgNavRows('PrimaryNav', entries, orgId, zones, session, currentZone)`.
- It returns null only when there are no rows and `noteGroups` is empty.
- For each group in `noteGroups` that has no row section, it renders a section with the same heading
  markup as a row section and `<p className="px-2 text-xs text-muted-foreground">` with
  `SELECT_ORG_NOTE`. A note section comes after the row sections.
- A link row whose entry has `orgSuffix` gets `prefetch={false}`. Other rows do not get the prop.

Rule for `AppShell`: it calls `orgNavRows` with the same arguments as `PrimaryNav`. `hasNav` is true
when there is a row, or `noteGroups` is not empty. It passes `orgId` to `PrimaryNav`.

- [ ] **Step 1: Write the failing tests**

`tests/nav/org-entries.test.ts`:

```ts
const ORG = '0b9f4e2a-1c3d-4e5f-8a7b-9c0d1e2f3a4b';
const HOME: NavEntry = { zone: 'gateway', href: '/gateway/overview', label: 'Home', state: AVAILABLE };
const MODELS: NavEntry = { zone: 'gateway', href: '/gateway/orgs', orgSuffix: '/models', label: 'Models', state: AVAILABLE, group: 'Organization' };
const ORG_HOME: NavEntry = { zone: 'gateway', href: '/gateway/orgs', orgSuffix: '', label: 'Overview', state: AVAILABLE, group: 'Organization' };

it('completes the path of an organization entry', () => {
  const nav = withOrganization([HOME, ORG_HOME, MODELS], ORG);
  expect(nav.entries.map((e) => e.href)).toEqual(['/gateway/overview', `/gateway/orgs/${ORG}`, `/gateway/orgs/${ORG}/models`]);
  expect(nav.selected).toBe(true);
});
it('keeps the id as written', () => {
  expect(withOrganization([MODELS], ORG.toUpperCase()).entries[0]?.href).toBe(`/gateway/orgs/${ORG.toUpperCase()}/models`);
});
it.each([null, undefined, '', 'not-a-uuid', '../x', `${ORG}/x`])('selects no organization for %j', (orgId) => {
  const nav = withOrganization([HOME, ORG_HOME, MODELS], orgId);
  expect(nav.selected).toBe(false);
  expect(nav.entries).toHaveLength(3);
  if (typeof orgId === 'string' && orgId !== '') {
    for (const entry of nav.entries) expect(entry.href).not.toContain(orgId);
  }
});
it('throws for a suffix without a leading slash', () => {
  expect(() => withOrganization([{ ...MODELS, orgSuffix: 'models' }], ORG)).toThrow(ZoneLinkError);
});

const run = (entries: readonly NavEntry[], orgId: string | null = null) => orgNavRows('test', entries, orgId, ZONES, SESSION, 'gateway');
it('drops the organization rows and records their group once with no organization', () => {
  const nav = run([HOME, ORG_HOME, MODELS]);
  expect(nav.rows.map((row) => row.entry)).toEqual([HOME]);
  expect(nav.noteGroups).toEqual(['Organization']);
});
it('records no group when every organization entry is absent', () => {
  expect(run([{ ...ORG_HOME, state: { state: 'absent' } }]).noteGroups).toEqual([]);
});
it('records no group for an entry that `requires` a grant the session lacks', () => {
  expect(run([{ ...MODELS, requires: { scopePrn: 'prn:paigasus:iam::org/o1', roleKey: 'org.admin' } }]).noteGroups).toEqual([]);
});
```

Add to `tests/nav/primary-nav.test.tsx` (zone `iam`, as the file's other entries; use entries with
`href: '/iam/orgs'`):

```ts
describe('organization entries (SMA-1094)', () => {
  it('links to the page of the organization and marks it active', () => {
    setPathname(`/orgs/${ORG}/teams`);
    render(inShell(<PrimaryNav entries={[USERS, ORG_HOME, ORG_TEAMS]} orgId={ORG} />));
    expect(screen.getByRole('link', { name: 'Teams' })).toHaveAttribute('href', `/iam/orgs/${ORG}/teams`);
    expect(screen.getByRole('link', { name: 'Teams' })).toHaveAttribute('aria-current', 'page');
    expect(screen.getByRole('link', { name: 'Overview' })).not.toHaveAttribute('aria-current');
  });
  it('is active for an upper-case id in the URL', () => {
    setPathname(`/orgs/${ORG.toUpperCase()}/teams`);
    render(inShell(<PrimaryNav entries={[ORG_TEAMS]} orgId={ORG.toUpperCase()} />));
    expect(screen.getByRole('link', { name: 'Teams' })).toHaveAttribute('aria-current', 'page');
  });
  it('shows the note, and no link, with no organization', () => {
    render(inShell(<PrimaryNav entries={[USERS, ORG_HOME, ORG_TEAMS]} orgId={null} />));
    expect(screen.queryByRole('link', { name: 'Teams' })).not.toBeInTheDocument();
    expect(screen.getByText('Organization')).toBeInTheDocument();
    expect(screen.getByText('Select an organization.')).toBeInTheDocument();
  });
  it('renders the sidebar with only the note', () => {
    render(inShell(<PrimaryNav entries={[ORG_TEAMS]} orgId={null} />));
    expect(screen.getByRole('navigation', { name: 'Primary' })).toBeInTheDocument();
  });
  it('treats an id that is not a UUID as no organization', () => {
    render(inShell(<PrimaryNav entries={[ORG_TEAMS]} orgId="../admin" />));
    expect(screen.getByText('Select an organization.')).toBeInTheDocument();
  });
  it('has no axe violations with the note', async () => { /* render the note case, expectNoAxeViolations() */ });
});
```

The pathname double holds the path without the base path, as the existing active-entry tests show.
If `tests/support/next-link-double.tsx` drops `prefetch`, extend it to write `data-prefetch="false"`
and assert that on an organization link and its absence on `Users`.

Add to `tests/shell/app-shell.test.tsx`: with `nav={[ORG_TEAMS]}` and no `orgId`, the button named
"Navigation" exists and the note text is in the document.

- [ ] **Step 2: Run the tests and see them fail**

Run: `cd ts && pnpm vitest run packages/paigasus-app-shell/tests/nav packages/paigasus-app-shell/tests/shell/app-shell.test.tsx`
Expected: FAIL (`withOrganization` not found, `orgId` not a prop).

- [ ] **Step 3: Implement** `withOrganization`, `orgNavRows`, the `NavEntry` field, and the `PrimaryNav` and
  `AppShell` changes, by the rules above.

- [ ] **Step 4: Run the same command. Expected: PASS.** Then run the whole package:
  `pnpm vitest run packages/paigasus-app-shell` — all earlier tests still pass.

- [ ] **Step 5: Commit** `feat(ts): add side menu entries for the selected organization (SMA-1094)`

---

### Task 2: `ConsolePage` header and tabs

**Files:**
- Modify: `ts/packages/paigasus-app-shell/src/shell/console-page.tsx`
- Test: `ts/packages/paigasus-app-shell/tests/shell/console-page.test.tsx`

**Interfaces:**
- Produces: `ConsolePageProps.header?: ReactNode`, `ConsolePageProps.tabs?: ReactNode`. Order of the
  direct children: breadcrumb, header, tabs, content. An absent prop adds no element, so a page with
  neither prop still has exactly two children.

- [ ] **Step 1: Write the failing test**

```ts
it('renders the header and the tabs between the trail and the content', () => {
  render(inZone(
    <ConsolePage crumbs={CRUMBS} data-testid="page" header={<h1>Ada</h1>} tabs={<nav aria-label="Sections" />}>
      <p>Body</p>
    </ConsolePage>,
  ));
  const page = screen.getByTestId('page');
  expect(page.children).toHaveLength(4);
  expect(page.children[1]).toContainElement(screen.getByRole('heading', { level: 1, name: 'Ada' }));
  expect(page.children[2]).toContainElement(screen.getByRole('navigation', { name: 'Sections' }));
  expect(page.children[3]).toContainElement(screen.getByText('Body'));
});
```

The existing test that expects two children stays unchanged.

- [ ] **Step 2: Run** `pnpm vitest run packages/paigasus-app-shell/tests/shell/console-page.test.tsx` — FAIL.
- [ ] **Step 3: Implement.** The header and the tabs are direct children of the outer `div`.
- [ ] **Step 4: Run again — PASS.**
- [ ] **Step 5: Commit** `feat(ts): let ConsolePage hold a header and tabs (SMA-1094)`

---

### Task 3: `TabNav`

**Files:**
- Create: `ts/packages/paigasus-app-shell/src/shell/tab-nav.tsx`
- Test: `ts/packages/paigasus-app-shell/tests/shell/tab-nav.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export type TabNavItem = { readonly id: string; readonly label: string; readonly href: string; readonly 'data-testid'?: string };
  export type TabNavProps = { readonly label: string; readonly items: readonly TabNavItem[]; readonly current: string; readonly 'data-testid'?: string };
  export function TabNav(props: TabNavProps): ReactElement | null;
  ```
- `href` is a full path and can hold a query. Each item is a `ZoneLink` with `prefetch={false}`.
- The current item has `aria-current="page"`. Markup and classes: those of
  `ts/apps/gateway-console/app/_components/node-tabs.tsx` (a `nav` with `aria-label={label}`, classes
  `border-input flex gap-4 border-b text-sm`, the same two link class strings). Add `flex-wrap`.
- No items: returns null.

- [ ] **Step 1: Write the failing test** with these cases:
  - three items, `current="members"`: the nav has the name from `label`; only "Members" has
    `aria-current="page"`; each link has its `href`;
  - an `href` with a query, `/agents/orgs/x/inboxes/y?tab=runs`, renders unchanged;
  - `current="missing"`: no link has `aria-current`;
  - `items={[]}`: nothing is rendered;
  - an item `data-testid` is on its link, and the component `data-testid` is on the `nav`;
  - no axe violations.
- [ ] **Step 2: Run** `pnpm vitest run packages/paigasus-app-shell/tests/shell/tab-nav.test.tsx` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again — PASS.**
- [ ] **Step 5: Commit** `feat(ts): add the TabNav component (SMA-1094)`

---

### Task 4: `PageHeader`

**Files:**
- Create: `ts/packages/paigasus-ui/src/components/page-header.tsx`
- Test: `ts/packages/paigasus-ui/tests/page-header.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export type PageHeaderProps = {
    readonly title: string;
    /** Next to the title, for example a status Badge. */
    readonly badge?: ReactNode;
    /** One line of muted text below the title. */
    readonly meta?: ReactNode;
    /** At the right; wraps below the title on a narrow screen. */
    readonly actions?: ReactNode;
    readonly className?: string;
    readonly 'data-testid'?: string;
  };
  export function PageHeader(props: PageHeaderProps): ReactElement;
  ```
- The root is a `<header>` element with `data-slot="page-header"`. The title is the one `h1`,
  classes `text-2xl leading-tight font-semibold`. `meta` is in a `div` with
  `text-muted-foreground text-sm`. No `'use client'`. It renders no link of its own.

- [ ] **Step 1: Write the failing test:** the `h1` has the title; `badge`, `meta` and `actions` are
  rendered when given; with only `title` the root holds no empty wrapper for the three slots (assert
  `querySelector('[data-slot="page-header-actions"]')` and the two others are null); exactly one
  `h1`; no axe violations.
- [ ] **Step 2: Run** `pnpm vitest run packages/paigasus-ui/tests/page-header.test.tsx` — FAIL.
- [ ] **Step 3: Implement.** Slots: `data-slot="page-header-badge"`, `page-header-meta`,
  `page-header-actions`.
- [ ] **Step 4: Run again — PASS.**
- [ ] **Step 5: Commit** `feat(ts): add the PageHeader component (SMA-1094)`

---

### Task 5: `SectionCard`

**Files:**
- Create: `ts/packages/paigasus-ui/src/components/section-card.tsx`
- Test: `ts/packages/paigasus-ui/tests/section-card.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export type SectionCardProps = Omit<HTMLAttributes<HTMLElement>, 'title'> & {
    readonly title: string;
    readonly description?: ReactNode;
    /** Buttons, links or dialog triggers, at the right of the header. */
    readonly actions?: ReactNode;
    /** For a pager. */
    readonly footer?: ReactNode;
  };
  export function SectionCard(props: SectionCardProps): ReactElement;
  ```
- Built from `Card`, `CardHeader`, `CardTitle` (an `h2`), `CardDescription`, `CardContent`,
  `CardFooter`. The root has `role="region"` and `aria-labelledby` the id of the title (`useId`).
  A caller's `id`, `className` and `data-testid` reach the root. The body can hold a table wider
  than the card: `CardContent` gets `min-w-0 overflow-x-auto`.

- [ ] **Step 1: Write the failing test:** a region with the name of the title exists; the heading is
  level 2; `actions` and `footer` are rendered when given and absent from the DOM when not;
  `data-testid` and `className` are on the root; a `Table` child renders inside the region; no axe
  violations (with a table and a button in `actions`).
- [ ] **Step 2: Run** `pnpm vitest run packages/paigasus-ui/tests/section-card.test.tsx` — FAIL.
- [ ] **Step 3: Implement.** `useId` needs no `'use client'`.
- [ ] **Step 4: Run again — PASS.**
- [ ] **Step 5: Commit** `feat(ts): add the SectionCard component (SMA-1094)`

---

### Task 6: `StatCard` and `StatGrid`

**Files:**
- Create: `ts/packages/paigasus-ui/src/components/stat-card.tsx`
- Test: `ts/packages/paigasus-ui/tests/stat-card.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export type StatCardProps = {
    readonly label: string;
    /** For example "12" or "50+". null means that there is no number to show. */
    readonly value: string | null;
    /** With an href the whole card is one link. */
    readonly href?: string;
    /** For example "No access", "Not available", "in the inboxes that you operate". */
    readonly note?: string;
    readonly 'data-testid'?: string;
  };
  export function StatCard(props: StatCardProps): ReactElement;
  export function StatGrid(props: { readonly children: ReactNode; readonly className?: string }): ReactElement;
  ```
- `value: null` shows `–` (U+2013) with `aria-hidden="true"`, and a `sr-only` text "No value".
- The label is not a heading. Order in the DOM: label, value, note.
- With `href`: the card content is inside the package `Link` (`useLinkComponent`) with
  `prefetch={false}`. So this file needs `'use client'`. The link is the only interactive element.
  Its text is "label value note". It has a visible focus ring
  (`focus-visible:ring-1 focus-visible:ring-ring`) and a hover style (`hover:bg-muted/50`).
- `StatGrid`: `grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4`.

- [ ] **Step 1: Write the failing test:**
  - `value="12"`, no `href`: the texts "Members" and "12" are present, and no link;
  - `value="50+"` with `href="/iam/orgs/x/teams"`: one link with that `href`, whose name matches
    `/Teams.*50\+/`;
  - `value={null}`, `note="No access"`, with `href`: one link; its name contains "Members",
    "No value" and "No access"; the dash is `aria-hidden`;
  - under a `LinkProvider` with a test link component, that component receives `prefetch: false`;
  - `StatGrid` renders its children and has the class `lg:grid-cols-4`;
  - no axe violations for a grid of three cards (one of each case above).
- [ ] **Step 2: Run** `pnpm vitest run packages/paigasus-ui/tests/stat-card.test.tsx` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again — PASS.**
- [ ] **Step 5: Commit** `feat(ts): add the StatCard and StatGrid components (SMA-1094)`

---

### Task 7: Public exports, documentation, full verification

**Files:**
- Modify: `ts/packages/paigasus-app-shell/src/index.ts` — export `TabNav`, `type TabNavItem`,
  `type TabNavProps`.
- Modify: `ts/packages/paigasus-ui/src/index.ts` — export `PageHeader`, `type PageHeaderProps`,
  `SectionCard`, `type SectionCardProps`, `StatCard`, `StatGrid`, `type StatCardProps`.
- Modify: `ts/packages/paigasus-app-shell/tests/structure/public-surface.test.tsx` — add `'TabNav'`
  in sorted order.
- Modify: `ts/packages/paigasus-app-shell/README.md`, `ts/packages/paigasus-ui/README.md` — one
  short section for each new part, in the style and the tables of each file. For the shell: the
  `orgSuffix` field, the `orgId` prop, the note, `ConsolePage` `header` and `tabs`, `TabNav`.

- [ ] **Step 1: Change the public-surface test, run it, see it fail.**
- [ ] **Step 2: Add the exports and the README sections.**
- [ ] **Step 3: Run the checks. Each must pass.**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
moon run paigasus-ui-ts:test paigasus-app-shell-ts:test
moon run paigasus-ui-ts:typecheck paigasus-app-shell-ts:typecheck
moon run iam-console-ts:typecheck gateway-console-ts:typecheck agents-console-ts:typecheck
moon run ts:lint ts:fmt
```

If a target name is not correct, find it with `moon query tasks` and use the name that exists. If
`ts:fmt` fails, run Prettier with `--write` on the files of this branch only, and run it again.
A failure of a `test-e2e` target with a missing `chromium_headless_shell` binary is a host limit,
not a finding; report it and do not install the binary.

- [ ] **Step 4: Commit** `feat(ts): export the page frame components and document them (SMA-1094)`
