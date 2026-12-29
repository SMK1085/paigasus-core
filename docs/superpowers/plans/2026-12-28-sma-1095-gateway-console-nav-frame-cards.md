# Gateway console navigation, page frame and cards (SMA-1095) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the AI Gateway console a side menu entry for each feature, one page frame, an API keys
page, and cards.

**Architecture:** The layout builds six side menu entries. The shell completes the five organization
entries with the organization id. Each page passes `PageHeader` and, for a team or a project,
`TabNav` to `ConsolePage`. The service account section of an organization moves from the organization
page to `/orgs/[org]/keys`. The organization page gets stat cards.

**Tech Stack:** React 19, Next 16.3 (App Router), TypeScript, Tailwind v4, vitest 5 with
Testing Library, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1093-console-nav-frame-cards-design.md`, sections
2 (gateway rows), 3, 4, 5 and 8. This is pull request 2 of 4. It needs pull request 1 (SMA-1094) in
its base branch.

## Global Constraints

- Do not write the parent issue key (the key in the file name of the spec) in a commit message, the
  pull request title or the pull request body. Linear closes the parent on the first pull request
  that names it. Use SMA-1095 only.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: conventional commits with the scope `ts`. Subject and body lines are 100
  characters or less. End each message with the `Co-Authored-By` line of your session.
- Add no dependency and no colour token. Do not run the shadcn CLI.
- Do not write the literal value of a Tailwind source probe in a file or a comment.
- No `loading.tsx` and no Suspense boundary above a page. A page that returned 403 or 404 before must
  still return it.
- A Server Action must not call `redirect`, `notFound` or `forbidden`. This plan adds no `actions.ts`.
- Add no fan-out call. A test with an exact call list changes only for a call that the design names.
- Each page has exactly one `h1`. Each link to a page of this console in page content has
  `prefetch={false}`.
- Keep each existing `data-testid`, unless a task removes it by name.
- `tests/unit/session-cookie.test.ts` pins the file list of `lib/`. Add no file there.
- Shell commands start with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Do not install host software. Do not use `git commit --amend` followed by `git reset`. Do not use
  `--no-verify`.

Paths below are relative to `ts/apps/gateway-console/`, unless they start with `ts/` or `docs/`.
`C/` means `app/(console)/`. `O/` means `app/(console)/orgs/[org]/`.

Run one test file with `pnpm -C ts/apps/gateway-console exec vitest run <path>`. If a generated module
is missing, run `moon run gateway-console-ts:build` first. Moon runs the complete suites.

A failure of `test-e2e` with a missing `chromium_headless_shell` binary is a host limit, not a
finding. Report it and do not install the binary. The e2e edits are still part of each task.

## Review Focus

1. A new API key token is on the screen and the next render of the section is an error or a denial: the
   token must stay. Test in Task 6 (`service-accounts-block.test.tsx`).
2. An old link `/orgs/<org>?sa=…&tools=…` with a repeated or an invalid parameter: it goes to the keys
   page with the same query, and it does not loop. Test in Task 3.
3. A stat with no answer from IAM, a denied stat, and a capped list: "Not available", "No access" and
   "50+", never "0" and never "50". Test in Task 4.
4. An organization in the URL that is not in the user's list (archived, or a platform admin): the menu
   links to the organization of the URL, not to the remembered one. Test in Task 1.
5. A failed create of a service account: the error is visible, and the typed name is in the dialog when
   the user opens it again. Test in Task 6.
6. "Add a key" and "Add a model" move to the card header: focus and the result text behave as before.
   Test in Task 5 (`key-panel.test.tsx`, `model-panel.test.tsx`).

---

### Task 1: Side menu entries and the organization id

**Files:**
- Modify: `lib/nav.ts`, `C/layout.tsx`, `app/_components/org-switcher.tsx`
- Modify: the first crumb of each page below `O/` (`page.tsx`, `models`, `playground`,
  `decision-trace`, `teams/[team]`, `teams/[team]/models`, `projects/[project]`,
  `projects/[project]/models`)
- Test: `tests/unit/nav.test.ts`, `tests/unit/org-switcher.test.tsx`, each integration test that
  asserts the crumb
- Test (e2e): `capabilities.spec.ts`, `api-key-token.spec.ts`, `token-leak.spec.ts`,
  `two-zone-session.spec.ts`

**Interfaces:**
- Consumes: `NavEntry.orgSuffix`, `NavEntry.group`, `AppShell` prop `orgId?: string | null`,
  `navStateOf(serviceState, need?)`; `MODELS_CAPABILITY` from `C/models/load.ts`.
- Produces, in `lib/nav.ts`:
  ```ts
  export const HOME_CRUMB = { label: 'Home', href: `${GATEWAY_BASE_PATH}/overview` } as const;
  export function buildNavEntries(input: { readonly iam: ServiceState; readonly gateway: ServiceState }): NavEntry[];
  ```

`buildNavEntries` returns, in this order:

| label | group | href | orgSuffix | state |
|---|---|---|---|---|
| Home | (none) | `/gateway/overview` | (none) | `navStateOf(gateway)` |
| Overview | Organization | `/gateway/orgs` | `''` | `navStateOf(iam)` |
| Models | Organization | `/gateway/orgs` | `/models` | `navStateOf(iam, MODELS_CAPABILITY)` |
| API keys | Organization | `/gateway/orgs` | `/keys` | `navStateOf(iam)` |
| Playground | Organization | `/gateway/orgs` | `/playground` | `navStateOf(gateway)` |
| Decision trace | Organization | `/gateway/orgs` | `/decision-trace` | `navStateOf(gateway)` |

Decision: the menu imports the capability from the loader of the Models page, so both use one source.

Rule for `OrgSwitcherShell`: `orgId` is the `[org]` segment of `useParams()` as written, when the URL
has one. If not, `orgId` is `selection.currentId`. Do not change the case. Do not validate the segment:
the shell treats a value that is not a UUID as "no organization". The cookie rules do not change.

The entry "API keys" has no page until Task 3. Tasks 1 to 3 go in one pull request, so no release has
the dead link.

- [ ] **Step 1: Write the failing tests**

`tests/unit/nav.test.ts`, in place of the exact one-entry assertions:

```ts
it('lists Home and the five organization entries in order', () => {
  const entries = buildNavEntries({ iam: iamWith(['iam.models']), gateway: GATEWAY_UP });
  expect(entries.map((e) => [e.label, e.group, e.href, e.orgSuffix])).toEqual([
    ['Home', undefined, '/gateway/overview', undefined],
    ['Overview', 'Organization', '/gateway/orgs', ''],
    ['Models', 'Organization', '/gateway/orgs', '/models'],
    ['API keys', 'Organization', '/gateway/orgs', '/keys'],
    ['Playground', 'Organization', '/gateway/orgs', '/playground'],
    ['Decision trace', 'Organization', '/gateway/orgs', '/decision-trace'],
  ]);
});
```

Add these cases:
- IAM available without `iam.models`: only "Models" is `absent`;
- IAM degraded: "Overview", "Models" and "API keys" are `degraded`; the other three are `available`;
- gateway degraded: "Home", "Playground" and "Decision trace" are `degraded`; the other three are not.

Keep the case "takes EVERY entry's state from navStateOf()" for six entries.

`tests/unit/org-switcher.test.tsx`: render with `nav` = the entry "API keys" (available). Cases:
- the URL has an organization of the list: the link is `/gateway/orgs/<id>/keys`, or without
  `/gateway` where the link double of the file drops it;
- the URL has an upper-case id: the link holds the id as written;
- the URL has an organization that is not in the list, and another one is remembered: the link holds
  the id of the URL;
- the URL has `not-a-uuid`, and another one is remembered: no link, and "Select an organization.";
- no `[org]` in the URL, one remembered: the link holds the remembered id;
- no `[org]` and nothing remembered: "Select an organization.".

- [ ] **Step 2: Run both files. Expected: FAIL** (five entries are missing; no link is rendered).
- [ ] **Step 3: Implement.** The layout calls `buildNavEntries({ iam, gateway })`. It has both states
  now, so no call is new. Each page uses `HOME_CRUMB` as its first crumb.
- [ ] **Step 4: Update the locators.** The Primary link "Overview" becomes "Home" in
  `capabilities.spec.ts` (R4, R4b) and `token-leak.spec.ts` (R5). The Breadcrumb link "Overview"
  becomes "Home" in `api-key-token.spec.ts` (R16) and `two-zone-session.spec.ts` (R9). Update the
  crumb text in the integration tests.
- [ ] **Step 5: Run** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. **Expected: PASS.**
- [ ] **Step 6: Commit** `feat(ts): add the organization entries to the gateway side menu (SMA-1095)`

---

### Task 2: Page header and tabs

**Files:**
- Create: `app/_components/node-header.tsx`
- Delete: `app/_components/settings-header.tsx`, `app/_components/node-tabs.tsx`
- Modify: `lib/node-tabs.ts`, the eight pages below `O/`
- Test: `tests/unit/node-tabs.test.tsx`, `tests/integration/scope-page.test.ts`, `team-page.test.ts`,
  `project-page.test.ts`, `models-load.test.ts`
- Test (e2e): `playground-models.spec.ts`

**Interfaces:**
- Consumes: `PageHeader` from `@paigasus/ui`; `TabNav`, `ConsolePage` `header` and `tabs` from
  `@paigasus/app-shell`.
- Produces:
  ```ts
  // node-header.tsx
  export type NodeHeaderProps = {
    readonly name: string;
    readonly status: string;
    readonly slug: string;
    /** More lines of muted text, for example "Team: X" or the gateway state line. */
    readonly extra?: ReactNode;
    readonly manage: string | null;
  };
  export function NodeHeader(props: NodeHeaderProps): ReactElement;
  // lib/node-tabs.ts
  export type TabbedNode = Exclude<NodeRef, { kind: 'organization' }>;
  export function nodeTabs(node: TabbedNode): readonly NodeTab[]; // NodeTab is unchanged; TabNav takes it
  ```

`NodeHeader` renders `PageHeader` with `title={name}`. The badge is the existing `node-status` span,
with the same classes. `meta` holds the slug in a `<p>` and then `extra`. `actions` is the existing
`manage-in-iam` link. Decision: the slug stays, in `meta`, because the design does not remove it.

| Page | `header` | `tabs` |
|---|---|---|
| organization | `NodeHeader`, `extra` = `GatewayStateLine` | none |
| organization models | `PageHeader title="Models"` | none |
| playground, decision trace | `PageHeader` with the title of the `h1` of today | none |
| team | `NodeHeader` | `TabNav label="Sections"`, current `overview` |
| team models | `NodeHeader` | the same, current `models` |
| project, project models | `NodeHeader`, `extra` = the `project-team` line, and `GatewayStateLine` where the page has it now | as for the team |

Decision: the organization models page has no badge and no "Manage in IAM" link, as the design table
shows. The organization page has both. The text links `playground-link` and `decision-trace-link` and
their paragraph are removed from the organization page.

- [ ] **Step 1: Change the tests**
  - `node-tabs.test.tsx`: remove the `NodeTabs` component cases and the organization cases. Assert that
    the items for a team and a project are `overview` and `models`, with their paths.
  - `scope-page.test.ts`: the organization page has no `aria-label="Sections"`, no `playground-link` and
    no `decision-trace-link`. It has one `<h1`, the status, the slug and `manage-in-iam`. The
    `gateway-state-line` is inside `data-slot="page-header-meta"`.
  - `team-page.test.ts`, `project-page.test.ts`: `Sections` has two links. "Overview" has
    `aria-current="page"`. The page has one `<h1`. The project page has "Team: X" in the meta slot.
  - `models-load.test.ts` (L560-577): the team and project cases stay. The organization case asserts the
    `h1` "Models" and no `Sections` nav.
- [ ] **Step 2: Run the five files. Expected: FAIL.**
- [ ] **Step 3: Implement, and delete the two old components.** `grep -rn "SettingsHeader\|NodeTabs\b" app
  tests` must print nothing.
- [ ] **Step 4: Update e2e.** `playground-models.spec.ts` R39 (L200) clicks "Overview" in the `Primary`
  nav (`exact: true`) in place of `Sections`.
- [ ] **Step 5: Run** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. **Expected: PASS.**
- [ ] **Step 6: Commit** `feat(ts): use one page header and tab component in the gateway console (SMA-1095)`

---

### Task 3: The API keys page

**Files:**
- Create: `O/keys/page.tsx`, `O/keys/load.ts`
- Modify: `O/load.ts`, `O/page.tsx`
- Test: `tests/integration/keys-page.test.ts` (new), `scope-page.test.ts`,
  `org-settings-load.test.ts`
- Test (e2e): `service-accounts.spec.ts`, `api-key-token.spec.ts`, `key-tool-grants.spec.ts`,
  `token-leak.spec.ts`, `call-count.spec.ts`, `forbidden.spec.ts`, `capabilities.spec.ts`;
  `tests/unit/e2e-rows.test.ts`

**Interfaces:**
- Produces, in `keys/load.ts`:
  ```ts
  export type OrganizationKeys =
    | Exclude<OrganizationHead, { readonly kind: 'ok' }>
    | (Extract<OrganizationHead, { readonly kind: 'ok' }> & { readonly section: SectionView });
  export type OrganizationKeysDeps = SectionDeps & { readonly tenancy: Pick<Tenancy, 'getOrganization'> };
  export function loadOrganizationKeys(deps: OrganizationKeysDeps, params: SettingsParams & { readonly org: string }): Promise<OrganizationKeys>;
  /** The keys path for an old `?sa=` link, relative to the base path. It keeps every query value. */
  export function keysRedirectPath(orgId: string, query: Readonly<Record<string, string | string[] | undefined>>): string;
  ```
- Changes: `loadOrganizationSettings(deps, { org })`. Its result has no `section`. It does not take
  `SettingsParams`. `SettingsParams` stays exported, because the project loader uses it.

Rules:
- `loadOrganizationKeys` calls `loadOrganizationHead`. Only for `ok` does it call
  `loadServiceAccountSection`. It loads nothing more. A page-level error loses a visible token, so the
  page-level reads stay few.
- The keys page follows the organization page: `isUuid` first, then `notFound()`, `PageError`, or the
  page. Crumbs: `HOME_CRUMB`, the organization (link to its overview), "API keys". Header:
  `PageHeader title="API keys"`. Page test id: `keys-page`. The `path` of the section is
  `${nodePath({ kind: 'organization', orgId })}/keys`.
- The organization page: after the `isUuid` check and before `loadSettingsPrelude`, a query with
  `sa !== undefined` calls `redirect(keysRedirectPath(org, query))`. `redirect` adds the base path, so
  the path starts with `/orgs/`.
- `keysRedirectPath` writes the parameters with `URLSearchParams.append`, one for each array item. It
  skips `undefined`. It does not validate a value: the keys page does that. The keys page never
  redirects, so there is no loop. It also gives the 403 or 404.

- [ ] **Step 1: Write the failing tests**

`keys-page.test.ts`, with the mocks and the fake IAM of `scope-page.test.ts`:
- the page has `keys-page`, one `<h1` "API keys", `service-accounts` and the row `ci-bot`;
- `?sa=<id>` shows the panel, and a "Select" link holds `/keys?sa=`;
- a denied `ListServiceAccounts` shows `service-accounts-denied`, and the page does not call `forbidden`;
- a denied `GetOrganization` calls `forbidden`; an unknown organization and a non-UUID call `notFound`;
- a non-UUID makes no IAM call; a denied organization makes no `ListServiceAccounts` call;
- the page makes no `listTeams`, `listProjects`, `listMemberships`, `listModels` or
  `listModelCredentials` call.

```ts
it('keeps every query value of an old link', () => {
  expect(keysRedirectPath(ORG, { sa: ['a', 'b'], saOffset: '50', tools: 'x&y', other: undefined }))
    .toBe(`/orgs/${ORG}/keys?sa=a&sa=b&saOffset=50&tools=x%26y`);
});
```

`scope-page.test.ts` (mock `redirect` so that it throws, as `forbiddenMock` does):
- `?sa=<id>&tools=<key>` calls `redirect` with the path above and makes no IAM call;
- `?sa=` with an empty or an invalid value also redirects;
- `?saOffset=50` alone does not redirect;
- `not-a-uuid?sa=x` calls `notFound`, not `redirect`;
- move the service account selection case and the section denial case to `keys-page.test.ts`. The
  organization page has no `data-testid="service-accounts"`.

`org-settings-load.test.ts`: remove the `data.section` cases that `keys-page.test.ts` now has. Add: the
loader makes no `listServiceAccounts` call. (Task 4 adds one call on purpose.)

- [ ] **Step 2: Run the three files. Expected: FAIL.**
- [ ] **Step 3: Implement the loader, the page and the redirect.**
- [ ] **Step 4: Update e2e.** Add `const KEYS_PATH = \`${ORG_PATH}/keys\`` where a spec needs it.
  - R13, R14, R17, R18, R16, R31, R5: use `KEYS_PATH` for the service account section. R13 checks the
    absence of `manage-in-iam` on `ORG_PATH` first, then goes to `KEYS_PATH`.
  - R15: `KEYS_PATH` answers 200 with `service-accounts-denied`. `ORG_PATH` answers 200 and shows
    `projects`.
  - R19 stays on `ORG_PATH`. Its group key is now `tenancy.listMemberships`. Remove
    `serviceAccounts.listServiceAccounts`. `authz.isAuthorized` is 2 (GrantRole, RevokeRole).
  - R20 uses `KEYS_PATH?sa=` and its own complete list, grouped by `listServiceAccounts`:
    `whoAmI` 1, `listRoleGrants` 1, `getOrganization` 2, `getTeam` 1, `getProject` 1, `isAuthorized` 6
    (five questions of the section and the model-call state), `listServiceAccounts` 1,
    `getServiceAccount` 1, `listApiKeys` 1.
  - New rows. `forbidden.spec.ts`: `R40` the keys page is a real 403 for a denied organization, `R41` a
    real 404 for an unknown one. `capabilities.spec.ts`: `R42` from the organization page, each of the
    five organization entries opens its page (path and `h1`). `service-accounts.spec.ts`: `R43` an old
    link `ORG_PATH?sa=…` ends on `KEYS_PATH?sa=…` with `sa-panel` visible.
  - Add R40 to R43 to `ROWS` in `e2e-rows.test.ts`.

  The numbers for R19 and R20 come from the code. A different measured number is a finding to explain,
  not a number to copy.
- [ ] **Step 5: Run** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. **Expected: PASS.**
- [ ] **Step 6: Commit** `feat(ts): add the API keys page of an organization (SMA-1095)`

---

### Task 4: Stat cards on the organization page

**Files:**
- Create: `O/stats.ts`, `O/stats-block.tsx`
- Modify: `C/models/load.ts`, `O/load.ts`, `O/page.tsx`
- Test: `tests/integration/org-stats.test.ts` (new), `org-settings-load.test.ts`, `scope-page.test.ts`,
  `models-load.test.ts` (no change expected)
- Test (e2e): `call-count.spec.ts`, `service-accounts.spec.ts`

**Interfaces:**
- Consumes: `StatCard`, `StatGrid` from `@paigasus/ui`; `REQUEST_LIMIT`, `PAGE_SIZE`, `pageOf`.
- Produces, in `models/load.ts`, extracted from L113-117 with no change of behaviour:
  ```ts
  /** null: IAM gave no answer. loadModels reads the keys only for true. */
  export function mayReadVendorKeys(mayI: ModelsDeps['mayI'], scope: Pick<ModelScope, 'kind' | 'prn' | 'archived'>): Promise<boolean | null>;
  ```
- Produces, in `stats.ts`:
  ```ts
  export type Stat = { readonly value: string | null; readonly note: 'No access' | 'Not available' | null };
  /** null: the deployment does not have the capability, so the card is not rendered. */
  export type OrganizationStats = { readonly models: Stat | null; readonly vendorKeys: Stat | null; readonly serviceAccounts: Stat };
  export function loadOrganizationStats(deps: OrganizationStatsDeps, org: { readonly prn: string; readonly archived: boolean }): Promise<OrganizationStats>;
  export function tenancyStats(projects: ProjectsView): { readonly teams: Stat; readonly projects: Stat };
  ```
  `OrganizationStatsDeps` holds `iam`, `mayI`, `models` (`listModels`, `listModelCredentials`) and
  `serviceAccounts` (`listServiceAccounts`).
- `OrganizationSettings` (ok) gets `stats: OrganizationStats`.

| Card (test id) | Rule | Link |
|---|---|---|
| Models (`stat-models`) | number of rows of one `ListModels` | `…/models` |
| Vendor keys (`stat-vendor-keys`) | `mayReadVendorKeys`: true → number of rows of one `ListModelCredentials`; false → "No access"; null → "Not available" | `…/models` |
| Service accounts (`stat-service-accounts`) | one `ListServiceAccounts`, limit 51: 0 to 50 → the number; 51 → "50+" | `…/keys` |
| Teams (`stat-teams`) | shown teams, with "+" for `moreTeams` | none |
| Projects (`stat-projects`) | sum of the shown projects, with "+" for `moreTeams` or any `moreProjects` | none |

Rules for all:
- A failed call: "No access" when `presentation` is `forbidden`, else "Not available".
- IAM available without `iam.models`: `models` and `vendorKeys` are null, with no call. IAM not
  available: both are "Not available", with no call. This is the order of `loadModels`.
- Decision: the numbers include archived service accounts and disabled models, as the lists do.
- Decision: a `ProjectsView` error gives no number on both the Teams and the Projects card.
- The stats load in the existing `Promise.all`, after the head. They add three list calls and one
  permission question. None is a call for each item.

- [ ] **Step 1: Write the failing tests**

`org-stats.test.ts` covers each row and each rule of the table: 0, 1, 50 and 51 service accounts; a
denied and a failed call for each source; `ManageModels` true, false and no answer; an archived
organization with a true restore answer; the two capability cases with an empty call list. For
`tenancyStats`: 2 teams with 3 and 1 projects → "2" and "4"; `moreTeams` → "2+" and "4+"; one
`moreProjects` → "2" and "4+"; a forbidden error → "No access" on both.

`scope-page.test.ts`: the page has the five cards; the three links have the paths above; without
`iam.models` it has three cards; a denied `ListServiceAccounts` shows "No access" and the page is still
rendered with `projects`.

`org-settings-load.test.ts`: change the call assertion of Task 3 to exactly one `listServiceAccounts`,
one `listModels` and one `listModelCredentials` call. A denied organization still makes no other call.

- [ ] **Step 2: Run the three files. Expected: FAIL.**
- [ ] **Step 3: Implement.** `stats-block.tsx` renders `StatGrid` above the people section. A `Stat`
  with `note: null` gives `StatCard` no `note` prop (`exactOptionalPropertyTypes`).
- [ ] **Step 4: Update e2e.** R19 adds `models.listModels` 1, `models.listModelCredentials` 1 and
  `serviceAccounts.listServiceAccounts` 1. `authz.isAuthorized` is 3 (GrantRole, RevokeRole,
  ManageModels). R15: `stat-service-accounts` on `ORG_PATH` contains "No access".
- [ ] **Step 5: Run** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. **Expected: PASS**,
  with `models-load.test.ts` unchanged.
- [ ] **Step 6: Commit** `feat(ts): show stat cards on the gateway organization page (SMA-1095)`

---

### Task 5: Home page and section cards

**Files:**
- Modify: `C/overview/page.tsx`, `app/_components/zone-overview.tsx`,
  `app/_components/your-projects.tsx`, `app/(public)/page.tsx`
- Modify: `O/projects-block.tsx`, `O/teams/[team]/page.tsx`, `C/people-model-access/block.tsx`,
  `C/people-model-access/view.ts`, `C/models/block.tsx`, `app/_components/key-panel.tsx`,
  `app/_components/model-panel.tsx`
- Test: `tests/unit/zone-overview.test.tsx`, `your-projects.test.tsx`, `projects-block.test.tsx`,
  `people-model-access-block.test.tsx`, `key-panel.test.tsx`, `model-panel.test.tsx`,
  `tests/integration/overview-page.test.ts`, `team-page.test.ts`

**Interfaces:**
- Consumes: `SectionCard` from `@paigasus/ui`. Each `SectionCard` takes the `data-testid` of the
  `section` that it replaces.

Rules:
- Home uses `ConsolePage crumbs={[{ label: 'Home' }]}` with `PageHeader title="AI Gateway"`. It keeps
  its calls.
- `ZoneOverview` is one `SectionCard`, `zone-overview`. The title is the state title ("The gateway is
  available"). The description is the `gateway-scope` text. The body keeps the other test ids. The
  heading "Capabilities" becomes an `h3`. The element `playground-note` is removed.
- `YourProjects` is a `SectionCard`, `your-projects`. The hidden-scope text goes in the footer.
- Public page: the text becomes "Sign in to view the gateway's status."
- The projects list of the organization page and of the team page is a `SectionCard`, `projects`.
- The people section is a `SectionCard`. `PEOPLE_COPY.title` becomes "People with model access", as the
  design says. The grant form stays in the body: the design moves only the service account form to a
  dialog in this console.
- `KeyPanel` and `ModelPanel` render the `SectionCard` themselves (`model-keys`, `models`), with "Add a
  key" and "Add a model" in `actions`. State, refs, the hydration rule and the result region do not
  change. The form still opens in the body. The text for "no key yet" stays in the body. The read-only
  variants and the sections `models-granted` and `models-available` get their `SectionCard` in
  `models/block.tsx`. No section is in two cards.

- [ ] **Step 1: Write the failing tests**
  - Home: one `<h1` "AI Gateway"; the breadcrumb "Home"; no `playground-note`; the existing state,
    version, scope and streaming assertions.
  - Each section above: `getByRole('region', { name })` finds it, and the region has its test id.
  - `people-model-access-block.test.tsx` L101: the new title.
  - `key-panel.test.tsx`, `model-panel.test.tsx`: the add button is inside the region and before the
    list in the DOM; the server HTML has no add button; the existing focus, result and button-count
    cases stay as they are.
- [ ] **Step 2: Run the eight files. Expected: FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Check e2e.** `grep -rn "Model access for people\|playground-note\|status and usage" app
  tests README.md`. Update each locator and each text that names the old copy. A comment can stay.
- [ ] **Step 5: Run** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. **Expected: PASS.**
- [ ] **Step 6: Commit** `feat(ts): put the gateway console lists in cards (SMA-1095)`

---

### Task 6: Service account cards and the create dialog

**Files:**
- Modify: `C/service-accounts/block.tsx`, `app/_components/service-account-section.tsx`,
  `service-account-frame.tsx`, `service-account-panel.tsx`
- Test: `tests/unit/service-account-section.test.tsx`, `service-accounts-block.test.tsx`,
  `service-account-panel-tools.test.tsx`
- Test (e2e): `service-accounts.spec.ts`, `token-leak.spec.ts`, and each spec that uses the create form

**Interfaces:**
- Consumes: `SectionCard`, `Dialog`, `DialogTrigger`, `DialogContent`, `DialogHeader`, `DialogTitle`,
  `PRIMARY_BUTTON_CLASS` from `@paigasus/ui`.
- Changes: `SectionRunner.runCreate(action: CreateAction, form: FormData, onCreated?: () => void): void`.
  The runner calls `onCreated` when the state is `created` or `partial`, also when a newer action
  replaced the result.

Structure:
- `service-accounts` stays on a plain outer `div`. In it is `ServiceAccountFrame`, still for every view
  kind and still with `key={ownerPrn}`. The result region and the token panel come first and are in no
  card. So a revalidated section cannot unmount them.
- In the frame is the card "Service accounts". Body: the read-only note, then the table or the empty
  state. Footer: the pager. Actions: the create dialog. For a denial or an error, the same card holds
  the denial text or the `SectionError`.
- Below it is the card of the selected account, `sa-panel`, with the title `Service account ${name}`.
  The "Archived" badge goes in `description`. Raise each heading in the panel by one level, so that no
  level is skipped. "Archive" stays in the body, because its confirmation text opens in place. The
  `sa-panel-other` and `sa-panel-error` elements stay without a card.
- The project page uses the same block, so it gets the same cards.

Rules for the dialog (decision: the form can go into a dialog, because the create result has no token):
- The trigger "Create service account" is present only with `canCreate` and after hydration, as the form
  is now. It is not disabled during an action, because focus returns to it.
- The form keeps its `aria-label`, `sa-create-form`, the hidden `ownerPrn`, the field `name` and the
  button "Create". Its `h3` is removed: `DialogTitle` shows the title.
- A submit closes the dialog and calls `runCreate`. The one result region then shows the result. An open
  modal would hide that region from a screen reader.
- `ServiceAccountSection` holds the typed name in state. It clears the name in `onCreated`. After a
  failure the dialog opens with the typed name.
- "Create" is disabled while the runner is busy.

- [ ] **Step 1: Write the failing tests**

`service-account-section.test.tsx`: the `create()` helper and the rejected-action case for `create`
click the trigger first, then use `screen.getByRole('dialog')`. Add:

- a created account: no dialog, and `sa-result` has "Service account created. It can call models.";
- a failed create: no dialog, and `sa-result` has the error; the dialog opens again with "ci-bot";
- after a created result and after a partial result, the dialog opens with an empty name;
- when the dialog closes, focus is on the trigger;
- while an issue is pending, "Create" in the dialog is disabled, and the trigger is not. This replaces
  the create part of the case at L372.

The server HTML has no trigger and no form. An archived owner has no trigger.

`service-accounts-block.test.tsx`: the cases "the token survives an error" and "the token survives a
denial" stay as they are and must pass. Add: with a denial, the region "Service accounts" holds
`service-accounts-denied`, and the token panel is not inside that region.

- [ ] **Step 2: Run the three files. Expected: FAIL.**
- [ ] **Step 3: Implement.** If the token cases fail because of the cards or the dialog, keep the form in
  the card body and report it, as the design says. Do not change the token cases.
- [ ] **Step 4: Update e2e.** R13, R14 and R5 click "Create service account" in `service-accounts` and
  find the form through `page.getByRole('dialog')`. The dialog is in a portal, so a locator below the
  section does not find it. A result locator stays below the section.
- [ ] **Step 5: Run** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. **Expected: PASS.**
- [ ] **Step 6: Commit** `feat(ts): create a gateway service account in a dialog (SMA-1095)`

---

### Task 7: README and full verification

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Update the README.**
  - Introduction: the pages of the console and the side menu, in a few lines.
  - "Test tiers": the row list, with R40 to R43.
  - "Known limits", criterion 3: the side menu, not the organization page, links to the playground.
  - "Known limits", R19: the organization page also makes the calls of the stat cards.
  - "Known limits", token loss: the page is now the API keys page or the project page.
  - Add: a stat card shows at most "50+", and Teams and Projects show no number when one `ListProjects`
    call fails.
- [ ] **Step 2: Run the checks. Each must pass.**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
moon run gateway-console-ts:build gateway-console-ts:test gateway-console-ts:typecheck
moon run paigasus-app-shell-ts:test paigasus-ui-ts:test
moon run iam-console-ts:typecheck agents-console-ts:typecheck
moon run ts:lint ts:fmt
moon run gateway-console-ts:test-e2e
```

If `ts:fmt` fails, run Prettier with `--write` on the files of this branch only, and run it again. The
`two-zone` and `playground` e2e projects need Docker and a Rust build. Report each suite that did not
run, with its reason. CI must then give the result.

- [ ] **Step 3: Check the anti-goals.** Run these from `ts/apps/gateway-console`. The first two must print
  nothing. The third must print only the menu entry in `lib/nav.ts` and the tab in `lib/node-tabs.ts`.

```bash
find app -name 'loading.tsx'
grep -rnE "playground-link|decision-trace-link|playground-note" app tests/e2e
grep -rn "label: 'Overview'" lib app
```

- [ ] **Step 4: Check the commits.** `git log origin/main..HEAD --format=%B` has no parent issue key in
  the commits of this branch that are not in the base branch.
- [ ] **Step 5: Commit** `docs(ts): describe the gateway console pages and rows (SMA-1095)`
