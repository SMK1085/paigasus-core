# Agents console: side menu, page frame and cards (SMA-1096) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give each feature of the agents console a side menu entry, one page frame, and cards, with
two new list pages for agents and inboxes.

**Architecture:** The menu entries use the `orgSuffix` field of `@paigasus/app-shell`. The two lists
of the organization page move to `/orgs/[org]/agents` and `/orgs/[org]/inboxes`. The organization
page keeps its two host calls and shows stat cards and the inboxes that need attention. Each page
uses `ConsolePage`, `PageHeader` and `SectionCard`.

**Tech Stack:** React 19, Next 16.3 (App Router), TypeScript, Tailwind v4, vitest 5 (Node, static
markup), Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1093-console-nav-frame-cards-design.md`, section 2
(the Agents rows), section 6, and the parts of sections 1, 3 and 4 that this console uses. This is
pull request 3 of 4. The base branch must hold pull request 1
(`docs/superpowers/plans/2026-12-28-sma-1094-console-shell-page-frame.md`). Its Interfaces blocks
define `NavEntry.orgSuffix`, `AppShell` `orgId`, `ConsolePage` `header` and `tabs`, `TabNav`,
`PageHeader`, `SectionCard`, `StatCard` and `StatGrid`.

## Global Constraints

- Do not write the parent issue key (the key in the file name of the spec) in a commit message, the
  pull request title or the pull request body. Linear closes the parent on the first pull request
  that names it. Use SMA-1096 only.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Each file in `lib/` has
  `import 'server-only'`.
- Commit messages: conventional commits with the scope `ts`. Subject and body lines are 100
  characters or less. End each message with the `Co-Authored-By` line that your session gives.
- Relative imports have no extension in `app/` and `lib/`. Add no dependency. Do not run the shadcn
  CLI. Use only the tokens of `tokens.css`.
- No `loading.tsx` under `app/(console)`, and no Suspense boundary above a page. A 403 or 404 must
  keep its HTTP status.
- `PageError` stays a function call (`return await PageError(…)`) before the page returns markup.
- A Server Action must not call `redirect`, `notFound` or `forbidden`. Add no `actions.ts` file.
- No new host call or IAM call that the design does not name. A test with an exact call list changes
  only for a call that the design names.
- A link in page content to a page that calls the agent host has `prefetch={false}`.
- Exactly one `h1` on a page.
- Agent text is a React text child. New components of this plan are server components: no
  `'use client'`. So an `Agent` message never goes into the Flight payload.
- Keep each existing `data-testid` unless a task names the change.
- Shell commands start with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Do not install host software. Do not use `git commit --amend` followed by `git reset`. Do not use
  `--no-verify`.
- Do not push between Task 4 and Task 8. The e2e specs match the new pages only after Task 8.

## Decisions that the design left open

- **Capabilities for the menu:** `buildNavEntries({ agents })` keeps its signature. It gives the key
  to `navStateOf(agents, key)`, so the layout makes no new call. `lib/nav.ts` writes the key
  literals, and a test compares them with `lib/capabilities.ts`. It does not import that file,
  because the public page imports `lib/nav.ts` and must not load the console runtime.
- **Inbox crumb label:** `agent name (principal)`, for example `support (owner@example.test)`. The
  agent name is between U+2068 and U+2069, so its text direction cannot change the principal.
- **Query of the Inboxes page:** `?inboxes=attention|all` and `?inboxPageToken=`, the names of today.
- **"Open approvals" card:** not rendered on a host without `agents.approvals`.
- **"No access" cards have no link,** because the target page answers 403.
- **`BindInbox` moves into the `actions` slot,** with its message. Its `orgHref` stays the
  organization path: `BoundMessage` builds the inbox link from it.
- **`CreateAgentForm orgHref` becomes `agentsHref`** and points to the Agents list. Each `returnTo`
  names its own page, so no `returnTo` changes.
- **The create form stays on its own page,** not in a dialog. It is long, and its route is the
  `returnTo` target after a new login.
- **A page whose agent, inbox or event view is not available** has a `PageHeader` too ("Agent",
  "Inbox", "Event"). Today it has no `h1`.

## Review Focus

1. An old link `/agents/orgs/{org}?inboxes=all&inboxPageToken=x&archived=1` opens: the cards must
   still count the first `attention` page, and no "not valid" text shows. Test in Task 4.
2. The attention list has a next page: a count without "+" is a wrong number. Test in Task 4.
3. An agent name with a right-to-left override character reaches the crumb of its inbox: the
   principal must stay readable. Test in Task 6.
4. A user who may not list agents opens the Inboxes page: the page must show each inbox that the
   user operates, and must not call `ListAgents`. Test in Task 3.
5. A Memory draft is open and the next render has a section error: the panel must stay mounted in
   the card. The e2e test "a section error on a new render keeps the open draft" is the control
   (`memory.spec.ts`). Task 6 keeps the tree that it needs.

## File Structure

| File | Responsibility |
|---|---|
| `lib/nav.ts` | paths and menu entries |
| `lib/crumbs.ts` (new) | breadcrumb trails, the organization name, the inbox label |
| `app/_components/list-pager.tsx` (new) | the cursor pager for a card footer |
| `app/_components/bad-token.tsx` (new) | the view for a page token that the host refuses |
| `app/_components/org-stats.tsx` (new) | the stat cards of the organization page |
| `app/(console)/orgs/[org]/agents/{page,load}.ts(x)` (new) | the Agents list |
| `app/(console)/orgs/[org]/inboxes/{page,load}.ts(x)` (new) | the Inboxes list |

All paths below are relative to `ts/apps/agents-console` unless they start with `ts/`, `ci/` or
`docs/`. Run each `vitest` command from that directory.

---

### Task 1: Side menu for the selected organization

**Files:**
- Modify: `lib/nav.ts`, `app/_components/org-switcher.tsx`
- Test: `tests/unit/nav.test.ts`, `tests/unit/org-switcher.test.tsx`

**Interfaces:**
- Consumes: `NavEntry.orgSuffix`, `AppShell` prop `orgId`, `navStateOf(state, need?)`.
- Produces: `buildNavEntries(input: { agents: ServiceState }): NavEntry[]` with the entries Home,
  Overview and Approvals. Tasks 2 and 3 insert "Agents" and "Inboxes" between the last two.

Each organization entry has `zone: 'agents'`, `href: '/agents/orgs'`, `group: 'Organization'`. Home
has no group. The console switcher entry keeps the label "Agents". The layout does not change.

`OrgSwitcherShell` computes `orgId`: the `[org]` segment of `useParams()` as written when it is a
string, else `selection.currentId`. The shell refuses a value that is not a UUID.

- [ ] **Step 1: Write the failing tests**

In `nav.test.ts`, replace the `it.each` "lists only Overview" (and the file comment "the one entry"):

```ts
const withCaps = (...capabilities: string[]): ServiceState => ({ state: 'available', service: 'agents', descriptor: { service: 'agents', version: '1.0.0', capabilities }, capabilities });
const shown = (agents: ServiceState): string[] => buildNavEntries({ agents }).filter((e) => e.state.state !== 'absent').map((e) => e.label);

it('lists Home, then the pages of the selected organization', () => {
  expect(buildNavEntries({ agents: withCaps('agents.approvals') }).map((e) => [e.label, e.href, e.orgSuffix, e.group])).toEqual([
    ['Home', '/agents/overview', undefined, undefined],
    ['Overview', '/agents/orgs', '', 'Organization'],
    ['Approvals', '/agents/orgs', '/approvals', 'Organization'],
  ]);
});
it('hides an entry whose capability is absent', () => {
  expect(shown(withCaps())).toEqual(['Home', 'Overview']);
  expect(shown(withCaps(APPROVALS_CAPABILITY))).toEqual(['Home', 'Overview', 'Approvals']);
});
it('gives every entry the degraded state of the agent host', () => {
  for (const entry of buildNavEntries({ agents: degraded('agents') })) expect(entry.state).toEqual({ state: 'degraded', service: 'agents', reason: 'timeout' });
});
```

Import `APPROVALS_CAPABILITY` from `../../lib/capabilities`. The constant pins the literal of `nav.ts`.

In `org-switcher.test.tsx`, give `renderShell` a second parameter `nav: readonly NavEntry[] = []`, and
add a `describe('the organization of the side menu (SMA-1096)')`. Its entry is
`{ zone: 'agents', href: '/agents/orgs', orgSuffix: '/approvals', label: 'Approvals', group: 'Organization', state: { state: 'available' } }`.
`ZoneLink` removes `/agents` from an href in this double. Cases:

| Test name | `params.current` / remembered | Assertion |
|---|---|---|
| `uses the [org] segment as written` | `GLOBEX.toUpperCase()` / null | contains `href="/orgs/${GLOBEX.toUpperCase()}/approvals"` |
| `uses an organization that is not in the list` | an unlisted UUID / ACME | contains the href of the unlisted UUID, not of ACME |
| `uses the remembered organization with no segment` | `{}` / ACME | contains `href="/orgs/${ACME}/approvals"` |
| `shows the note for a segment that is not a UUID` | `not-a-uuid` / ACME | contains `Select an organization.`, no `/approvals"` |

- [ ] **Step 2: Run** `pnpm exec vitest run tests/unit/nav.test.ts tests/unit/org-switcher.test.tsx`.
  Expected: FAIL (labels, and no organization link).
- [ ] **Step 3: Implement** both files by the rules above.
- [ ] **Step 4: Run again. Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): add organization entries to the agents side menu (SMA-1096)`

---

### Task 2: The Agents list page

**Files:**
- Create: `app/(console)/orgs/[org]/agents/page.tsx`, `app/(console)/orgs/[org]/agents/load.ts`,
  `lib/crumbs.ts`, `app/_components/list-pager.tsx`, `app/_components/bad-token.tsx`
- Modify: `lib/nav.ts`, `app/(console)/orgs/[org]/load.ts` (export `loadCanCreate`)
- Test: `tests/integration/agents-page.test.tsx` (new), `tests/unit/crumbs.test.ts` (new),
  `tests/unit/nav.test.ts`, `tests/unit/session-cookie.test.ts`

**Interfaces:**
- Produces, in `lib/nav.ts`: `agentsPath(orgId: string): string`, and the menu entry "Agents"
  (suffix `/agents`, key `agents.registry`) between "Overview" and "Approvals".
- Produces, in `lib/crumbs.ts`:
  ```ts
  export const homeCrumb: Crumb; // { label: 'Home', href: '/agents/overview' }
  export function orgNameOf(scopes: Parameters<typeof switcherOrgs>[0], orgId: string): string; // the UUID is the fallback
  export function orgCrumbs(orgId: string, orgName: string): Crumb[];    // Home, organization
  export function agentsCrumbs(orgId: string, orgName: string): Crumb[]; // … Agents
  ```
  Each crumb has an `href`. `Breadcrumbs` never links the last one.
- Produces, in `list-pager.tsx`:
  `listPager(input: { label: string; firstHref: string | null; nextHref: string | null }): ReactElement | undefined`.
  It is a function, not a component: with two nulls it returns `undefined`, so `SectionCard` renders
  no empty footer. Else it returns `Pager` with `previousLabel="First page"` and `prefetch={false}`.
- Produces, in `bad-token.tsx`: `BadToken({ first }: { first: string })`, the markup of the local
  `BadToken` of the inbox page (`data-testid="bad-token"`).
- Produces, in `agents/load.ts`:
  `loadAgentList(input: { orgId: string; includeArchived: boolean; pageToken: string }): Promise<{ agents: AgentList; canCreate: boolean }>`.
  It reads the capabilities, then runs `loadAgents` and `loadCanCreate` of `../load` together.

Page rules:
- A segment that is not a UUID: `notFound()`, before any call. The query is `archived` and `pageToken`.
- `agents.kind === 'error'`: `PageError`. So a forbidden `ListAgents` is a 403.
- Frame: `ConsolePage` with `agentsCrumbs`, `data-testid="agent-list"`, `className="gap-6"`, header
  `PageHeader title="Agents"`. With `canCreate` the header `actions` hold the "Create agent" link of
  today (same class and href).
- `unavailable`: `AgentsUnavailable`, with no card.
- Else one `SectionCard` with `data-testid="agents-section"`. Title: "Active agents", or "Active and
  archived agents" with `archived=1`. `actions`: the archived toggle. Body: `BadToken`, the
  `EmptyState` "This organization has no agents.", or `AgentTable`. Footer: `listPager` with the
  label "Agents pages".
- The toggle drops the page token. The pager and the bad-token link keep `archived=1`.

- [ ] **Step 1: Write the failing tests.** `agents-page.test.tsx` copies the setup of
  `agent-list-page.test.tsx` (its lines 1-83) and imports `agents/page`. Copy these cases, and change
  each list URL from `/agents/orgs/${ORG}` to `/agents/orgs/${ORG}/agents`:
  - from `the agent list page`: all cases except "shows the organization name from the scopes…".
    Replace that one by `has one h1 "Agents" and the organization in the trail`: the `h1` text is
    `Agents`, the count of `<h1` is 1, and the crumb link has `href="/orgs/${ORG}"`;
  - in the Archived count case, also assert that the title is "Active agents";
  - `the Create agent link (SMA-1001)`: all four cases. The comment "never reads the options" stays;
  - `the link to archived agents`: one case. Without the flag the link is `…/agents?archived=1`, with
    the flag it is `…/agents`. A page token in the query is in neither link.

  Add `makes one ListAgents call and no operator call`: with `resetHost(env)` (all capabilities),
  `registryCalls` methods are `['ListAgents']` and `operatorMethods(env)` is `[]`.

  `crumbs.test.ts` asserts the exact arrays of the functions, and `orgNameOf` for a listed
  organization (also with an upper-case id in the scopes) and for an unlisted one.

  In `nav.test.ts`, add the "Agents" row to the exact list, and a case with `REGISTRY_CAPABILITY`. In
  `session-cookie.test.ts`, add `'lib/crumbs.ts'` to the file list.
- [ ] **Step 2: Run** `pnpm exec vitest run tests/integration/agents-page.test.tsx tests/unit/crumbs.test.ts tests/unit/nav.test.ts tests/unit/session-cookie.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.** The organization page does not change in this task.
- [ ] **Step 4: Run again, and `tests/integration/agent-list-page.test.tsx`. Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): add the agents list page (SMA-1096)`

---

### Task 3: The Inboxes list page

**Files:**
- Create: `app/(console)/orgs/[org]/inboxes/page.tsx`, `app/(console)/orgs/[org]/inboxes/load.ts`
- Modify: `lib/nav.ts`, `lib/crumbs.ts`
- Test: `tests/integration/inbox-list-page.test.tsx` (new), `tests/unit/nav.test.ts`,
  `tests/unit/crumbs.test.ts`

**Interfaces:**
- Consumes: `loadAttention`, `inboxFilterOf`, `InboxFilter` (type) and `AttentionList` of
  `[org]/load.ts`; `listPager`, `BadToken`, `orgNameOf`.
- Produces: `inboxesPath(orgId: string): string`; the menu entry "Inboxes" (suffix `/inboxes`, key
  `agents.operations`) after "Agents"; `inboxesCrumbs(orgId, orgName): Crumb[]`.
- Produces, in `inboxes/load.ts`:
  ```ts
  export type InboxList = Exclude<AttentionList, { kind: 'absent' }> | { readonly kind: 'unavailable' } | { readonly kind: 'no-operations' };
  export function loadInboxList(input: { orgId: string; filter: InboxFilter; pageToken: string }): Promise<InboxList>;
  ```
  A host that is not reachable gives `unavailable`. A host without `agents.operations` gives
  `no-operations`. Both make no call. Else it calls `loadAttention`.

Page rules:
- UUID check as in Task 2. Filter: `inboxFilterOf(query['inboxes']) ?? 'all'`. Token:
  `inboxPageToken`.
- `error`: `PageError`. `unavailable`: `AgentsUnavailable`. `no-operations`: `OperationsNotConfigured`.
- Frame: `inboxesCrumbs`, `data-testid="inbox-list"`, `PageHeader title="Inboxes"`.
- One `SectionCard`, `data-testid="inboxes-section"`. Title: "All inboxes" or "Needs attention".
  `actions`: `InboxFilter` with `keep={{}}` (Task 4 removes this prop). Body: `BadToken`, an
  `EmptyState`, or `AttentionTable` with the caption "Inboxes" or "Inboxes that need attention".
- Empty text: "No inbox needs attention." for `attention`, "You operate no inbox in this
  organization." for `all`.
- Footer: `listPager`, label "Inboxes pages". Each pager link and the bad-token link holds
  `inboxes={filter}`, because the host binds the token to the filter.

- [ ] **Step 1: Write the failing tests.** The setup is that of `agent-list-page.test.tsx`, with
  `resetHost(env)` in `beforeEach`. Cases (names and main assertions):
  - `lists every inbox by default, with one call and no ListAgents`: with `HEALTHY` and `NEEDY`,
    both rows show, the sent `needsAttention` is `[false]`, `registryCalls` is `[]`, and
    `inboxes-all` has `aria-current="page"`;
  - `shows the inboxes of a user who may not list agents`: `listAgents` throws `forbidden`; the table
    shows and `forbiddenMock` is not called;
  - `sends needsAttention for ?inboxes=attention`; `uses "all" for an unknown value and for an array`;
  - `writes the filter into every pager link`: `/agents/orgs/${ORG}/inboxes?inboxes=all&amp;inboxPageToken=inboxes-2`
    and, with a token in the query, the first page `…/inboxes?inboxes=all`;
  - `refuses the cursor of one filter under the other filter`: move the case from
    `agent-list-page.test.tsx`, with the test id `bad-token`;
  - `has a fixed text for an empty list, by filter` (the two texts above);
  - `has filter links with no page token`; `drops an inbox of another organization`;
    `shows the PRN of the principal when BatchGetUsers fails`;
  - `calls forbidden() when the host refuses the list`; `calls notFound(), with no call, for a segment that is not a UUID`;
  - `shows the page error, never an empty list, when the host cannot reach IAM`;
  - `says that inboxes are not configured, with no call, without agents.operations`;
    `says that agents are not available, with no call, when the probe fails`;
  - `has no private text and no whole proto message in any prop` (the flight case of
    `agent-list-page.test.tsx`, for this page).

  Extend `nav.test.ts` (`OPERATIONS_CAPABILITY`; the final list is Home, Overview, Agents, Inboxes,
  Approvals) and `crumbs.test.ts`.
- [ ] **Step 2: Run** `pnpm exec vitest run tests/integration/inbox-list-page.test.tsx tests/unit/nav.test.ts tests/unit/crumbs.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again. Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): add the inboxes list page (SMA-1096)`

---

### Task 4: The organization page with stat cards

**Files:**
- Create: `app/_components/org-stats.tsx`
- Modify: `app/(console)/orgs/[org]/page.tsx`, `app/(console)/orgs/[org]/load.ts`,
  `app/_components/inbox-filter.tsx`, `app/(console)/orgs/[org]/inboxes/page.tsx`
- Rename: `tests/integration/agent-list-page.test.tsx` → `tests/integration/org-page.test.tsx`
  (`git mv`)

**Interfaces:**
- Produces: `loadOrg(orgId: string): Promise<{ caps: AgentsCapabilities; agents: AgentList; attention: AttentionList }>`.
  It always sends `includeArchived: false`, the filter `attention` and two empty page tokens, and it
  runs both lists together. The rule that makes `all` the default filter goes away. So does
  `canCreate`: this page asks IAM no `ManageAgents` question.
- Produces: `OrgStats({ orgId, caps, agents, attention }): ReactElement`, a `StatGrid` of `StatCard`s.
- `InboxFilter` loses the prop `keep`.

`OrgStats`, by test id:

| `data-testid` | Label | Value | `href` | Rendered when |
|---|---|---|---|---|
| `stat-agents` | Agents | number of agents | `agentsPath` | `agents.kind` is not `unavailable` |
| `stat-attention` | Inboxes that need attention | number of rows | `inboxesPath` + `?inboxes=attention` | `attention.kind` is not `absent` |
| `stat-approvals` | Open approvals | sum of `openApprovals` | `approvalsPath` | the same, and `caps.approvals` |
| `stat-failed-events` | Failed events | sum of `deadEvents` | as `stat-attention` | as `stat-attention` |

- Add "+" to a value when its list has a `nextPageToken`. Sum with `BigInt`: the row fields are the
  text of a uint64.
- The last three cards have the note "in the inboxes that you operate" when they have a value.
- A `forbidden` answer: value `null`, note "No access", no `href`. Any other answer that is not `ok`:
  value `null`, note "Not available", with the `href`.

Page rules:
- The page takes `params` only. It does not read `searchParams`.
- Keep the five page-level checks of today in their order (both forbidden, forbidden with no
  attention section, two relogin cases, an agent error with no attention section).
- Frame: `orgCrumbs`, `data-testid="org-page"`, `PageHeader title={name} className="wrap-anywhere"`.
- `agents` is `unavailable` and `attention` is `absent`: `AgentsUnavailable`, with no cards.
- Else `OrgStats`. Then, if `attention` is not `absent`, a `SectionCard` with
  `data-testid="attention-section"`, title "Needs attention", and the action link "All inboxes" to
  `inboxesPath` (`prefetch={false}`). Body: `AttentionTable`, "No inbox needs attention.", or
  `SectionError`. A `bad-token` answer shows `BadToken` with the organization path. No filter, no
  pager, no "Pending approvals" link, no agents section.

- [ ] **Step 1: Change the tests.** In `org-page.test.tsx`:
  - Delete the cases that Tasks 2 and 3 now hold: the `describe`s `the agent list page` (keep
    "shows the organization name…", "calls forbidden()…", "calls notFound()…" and the two "not
    available" cases), `the inbox filter of the organization page`, `the link to archived agents`,
    `the Create agent link (SMA-1001)`, and each case that sends
    `inboxPageToken` in the query.
  - `renderPage(org = ORG)` passes `params` only. In the name case, assert the end of the tag
    (`>${ORG}</h1>`), not the class.
  - Change: `shows "Needs attention" first…` becomes `shows the cards, then the inboxes that need attention`
    and drops the agents section and the agent table; the two cases on `agents.approvals` read
    `stat-approvals`; `shows the agent error in its section` becomes "Not available" in
    `stat-agents` and still has the attention table; `shows the own inboxes… no ReadAgents` expects
    "No access" in `stat-agents`; the registry-only host shows `stat-agents` and no other card; a
    host with operations and no registry has no `stat-agents` and no `ListAgents`.

  Add, with a helper `cardText(html, id)` that returns the text (no tags) from
  `data-testid="${id}"` to the next `data-testid=`:

```ts
it('counts the agents and sums the attention rows', async () => {
  // beforeEach: one agent, two rows of operatedInbox() (2 dead events, 1 open approval each).
  const html = await renderPage();
  expect(cardText(html, 'stat-agents')).toContain('1');
  expect(cardText(html, 'stat-attention')).toContain('2');
  expect(cardText(html, 'stat-approvals')).toContain('2');
  expect(cardText(html, 'stat-failed-events')).toContain('4');
  expect(html.match(/in the inboxes that you operate/g)).toHaveLength(3);
  expect(html.match(/\/inboxes\?inboxes=attention"/g)).toHaveLength(2);
});
it('adds "+" to each count whose list has a next page', async () => { /* both answers have a nextPageToken: "1+", "2+", "2+", "4+" */ });
it('sums a count above 2^53 exactly', async () => { /* two rows with deadEvents 9007199254740993n: "18014398509481986" */ });
it('links no card that the user has no access to', async () => {
  // ListAgents forbidden: "No access", and no `href="/agents/orgs/${ORG}/agents"` in the page.
});
it('makes one ListAgents call and one ListOperatedInboxes call, and asks IAM no ManageAgents question', async () => {
  // capabilities include agents.authoring; the requests hold pageToken '', includeArchived false, needsAttention true
});
it('sends the same two requests for an old link with a query (Review Focus 1)', async () => {
  // call AgentListPage with an extra `searchParams` through a cast; the requests and the text are the same
});
it('has the filter attention also when ListAgents is forbidden', async () => { /* needsAttention: [true] */ });
```

- [ ] **Step 2: Run** `pnpm exec vitest run tests/integration/org-page.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Correct the header comments of `page.tsx`, `load.ts` and
  `inbox-filter.tsx`: they describe the removed rule.
- [ ] **Step 4: Run** `pnpm exec vitest run tests/integration tests/unit/client-action-imports.test.ts`.
  Expected: PASS. The build case of `client-action-imports` needs `moon run agents-console-ts:build`
  first.
- [ ] **Step 5: Commit** `feat(ts): show stat cards on the agents organization page (SMA-1096)`

---

### Task 5: Frame and cards on the agent, create and approvals pages

**Files:**
- Modify: `app/(console)/orgs/[org]/agents/[agent]/page.tsx`, `agents/new/page.tsx`,
  `approvals/page.tsx`; `app/_components/agent-definition.tsx`, `create-agent-form.tsx`,
  `create-agent-view.tsx`, `pending-approvals.tsx`, `setup-copy.ts` (a comment)
- Test: `tests/integration/agent-detail-page.test.tsx`, `create-agent.test.ts`,
  `approvals-page.test.tsx`, `tests/unit/create-agent-form.test.tsx`, `agent-definition.test.tsx`

**Interfaces:**
- `CreateAgentViewProps.orgHref` becomes `agentsHref`: the "Show the agents" link and Cancel.
- `PendingApprovals` loses `headingLevel`. Both callers now have a card title above the list, so it
  passes `headingLevel={3}` to `ApprovalDetails`.

Rules:
- Agent page: crumbs `[...agentsCrumbs(…), { label: agent.name }]`, or `{ label: 'Agent' }` when not
  available. Header: `PageHeader title={agent.name} className="wrap-anywhere"`, or `title="Agent"`. `AgentDefinition` is a
  `SectionCard` "Definition" with its test id. The inbox section is a `SectionCard` "Inboxes" with
  `data-testid="agent-inboxes"`, `BindInbox` in `actions` (same `key`), and `listPager` in the footer.
  `BindInbox orgHref` stays `orgPath(orgId)`.
- Create page: crumbs `[...agentsCrumbs(…), { label: 'Create agent' }]`, `PageHeader` "Create
  agent". Only the form goes into a `SectionCard`, title "Agent settings". `agentsHref={agentsPath(orgId)}`.
- Approvals page: crumbs `[...orgCrumbs(…), { label: 'Approvals' }]`, `PageHeader` "Approvals". The
  list, the empty text and `BadToken` go into a `SectionCard` "Waiting for a decision", with
  `listPager` in the footer. `unavailable` and `not-configured` stay outside a card.

- [ ] **Step 1: Change the tests first.**
  - `create-agent-form.test.tsx` L17 and L54: `agentsHref: '/agents/orgs/${ORG}/agents'` and the same
    `href`.
  - `create-agent.test.ts`, first page case: the page contains `href="/agents/orgs/${ORG}/agents"`.
  - `approvals-page.test.tsx` L71: `<h3 class="text-lg font-semibold">Approval request</h3>`. Change
    the case name to "under h3".
  - `agent-detail-page.test.tsx`: add `has the trail Home, organization, Agents, agent, and one h1`
    (crumb link `/orgs/${ORG}/agents`, last crumb the agent name, one `<h1`). Assert one `<h1` in
    the not-available case also. Add
    `keeps the organization path for the link after a bind`: read the `orgHref` prop from
    `flightOf(...)`: its text contains `"orgHref":"/agents/orgs/${ORG}"`. This file's `next/link`
    double drops the class and `aria` props, so assert crumbs by href and text.
  - `agent-definition.test.tsx`: no change is expected. Run it.
- [ ] **Step 2: Run** `pnpm exec vitest run` with the five files. Expected: FAIL.
- [ ] **Step 3: Implement.** Correct the comments that say "the organization page" for `agentsHref`.
- [ ] **Step 4: Run again, with `tests/integration/inbox-page.test.tsx`,
  `tests/integration/operator-controls.test.tsx` and `tests/unit/bind-inbox.test.tsx`. Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): use the page frame on the agent and approvals pages (SMA-1096)`

---

### Task 6: The inbox and event pages

**Files:**
- Modify: `app/(console)/orgs/[org]/inboxes/[inbox]/page.tsx`,
  `inboxes/[inbox]/events/[event]/page.tsx`, `app/_components/inbox-tabs.tsx`, `lib/crumbs.ts`
- Test: `tests/integration/inbox-page.test.tsx`, `event-page.test.tsx`, `tests/unit/crumbs.test.ts`

**Interfaces:**
- Produces, in `lib/crumbs.ts`: `inboxLabel(agentName: string, principal: string): string`, which
  returns `` `\u2068${agentName}\u2069 (${principal})` ``.
- `InboxTabs` keeps its props. It returns `TabNav` with `label="Inbox sections"`,
  `data-testid="inbox-tabs"`, `current={tab}`, and items with `id`, `label`,
  `href: `${path}?tab=${id}`` and `data-testid: `tab-${id}``. The two filter navs do not change.

Inbox page rules:
- The loader, the query, the capability rules and the one list call do not change.
- Crumbs: `[...inboxesCrumbs(…), { label: inboxLabel(header.agentName, principal) }]`, or
  `{ label: 'Inbox' }` with `PageHeader` "Inbox" when not available (both such views).
- `header` is one `div` (`flex flex-col gap-4`) with `PageHeader` and the `dl` `inbox-header`. So the
  facts stay above the tabs. `PageHeader` has `title={header.agentName}`,
  `data-testid="inbox-title"`, `className="wrap-anywhere"`, and the `inbox-archived` span as `badge`.
  The `h1` holds only the agent name and is a block of its own, so it needs no `<bdi>`.
- `tabs` is `InboxTabs`.
- The tab section is a `SectionCard`: the title is the `h2` text of today,
  `data-testid="inbox-tab-content"`, `data-tab={content.tab}`. The event filter and the timer filter
  go into `actions`. The pagers of events, runs and approvals go into the footer (`listPager`).
  `TimerPanel` keeps its own pager.
- `MemoryPanel` stays at one place in the children, with no condition on the section state. For the
  Memory tab, `actions` and `footer` are always `undefined`. Keep the comment above it.
- Remove the local `BadToken` and use the shared one.

Event page rules: crumbs `[...inboxesCrumbs(…), { label: inboxLabel(…), href: inboxPath(…) }, { label: 'Event' }]`,
or `[...inboxesCrumbs(…), { label: 'Event' }]` when not available. `PageHeader` "Event". `SectionCard`
"Details" holds the `dl` `event-facts`. `event-content` and `event-runs` become `SectionCard`s. The
replay section, the approvals link and "Back to the inbox" stay.

- [ ] **Step 1: Change the tests first.**
  - `crumbs.test.ts`: `inboxLabel('support', 'owner@example.test')` is
    `'\u2068support\u2069 (owner@example.test)'`; for the name `'a\u202Eb'` the text ends with
    `'\u2069 (owner@example.test)'` (Review Focus 3).
  - `inbox-page.test.tsx` L99: `expect(html).toMatch(/data-testid="inbox-title".*?<h1[^>]*>support<\/h1>/s)`.
    Add to that case: the last crumb is `\u2068support\u2069 (owner@example.test)`, the page has a
    link to `/orgs/${ORG}/inboxes`, and `inbox-header` comes before `inbox-tabs`, which comes before
    `inbox-tab-content`.
  - Add `puts the filter of the tab into the card`: `event-filter` comes after `inbox-tab-content`.
  - `event-page.test.tsx`, first owner case: the crumb link to `/orgs/${ORG}/inboxes/${INBOX}` has
    the text of `inboxLabel`.
  - In one not-available case of each file, assert one
    `<h1`.
  - Each exact list of `operatorMethods(env)` in both files stays as it is.
- [ ] **Step 2: Run** `pnpm exec vitest run tests/integration/inbox-page.test.tsx tests/integration/event-page.test.tsx tests/unit/crumbs.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again. Expected: PASS.**
- [ ] **Step 5: Commit** `feat(ts): use the page frame on the inbox and event pages (SMA-1096)`

---

### Task 7: The home page

**Files:**
- Modify: `app/(console)/overview/page.tsx`
- Test: `tests/integration/overview-page.test.tsx`

Rules: `ConsolePage` with the one crumb `homeCrumb` and `className="gap-6"`, `PageHeader
title="Agents"`. `SectionCard` "Agent host" holds the state text (`agents-state`, `data-state`) and
the reason (`agents-reason`). `SectionCard` "Your organizations" holds `YourOrganizations` or
`SectionError`. The calls do not change.

- [ ] **Step 1: Write the failing test** `has the crumb Home, one h1, and two cards`: the page contains
  `<span aria-current="page">Home</span>`, one `<h1` with the text `Agents`, and `role="region"` two
  times. The other cases stay unchanged.
- [ ] **Step 2: Run** `pnpm exec vitest run tests/integration/overview-page.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again. Expected: PASS.** Then
  `grep -rn "label: 'Overview'" app lib` gives only the organization entry in `lib/nav.ts`.
- [ ] **Step 5: Commit** `feat(ts): show the agents home page as cards (SMA-1096)`

---

### Task 8: Browser specs, kind spec and documents

**Files:**
- Modify in `tests/e2e`: `support/ops-page.ts`, `agents.spec.ts`, `forbidden.spec.ts`,
  `layout.spec.ts`, `agent-setup.spec.ts`, `token-leak.spec.ts`, `admin-privacy.spec.ts`,
  `no-store.spec.ts`
- Modify: `ts/apps/iam-console/tests/cluster/phase-a/agents-over-tls.spec.ts`, `README.md`,
  `ci/kind/README.md`, `docs/ops/RUNBOOK-chart.md`

**Interfaces:**
- Produces, in `ops-page.ts`: `AGENTS_PATH`, `INBOXES_PATH`, and
  `openFromMenu(page: Page, label: string): Promise<void>`, which clicks
  `page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: label, exact: true })`.
  `exact` is necessary: the "Agents" card is also a link.

`login.spec.ts` and `replay-approve.spec.ts` need no change: they use the organization page, its name
and its attention table.

- [ ] **Step 1: Change the e2e specs.**
  - `agents.spec.ts`: after the organization heading, `openFromMenu(page, 'Agents')`, then the `h1`
    "Agents" and the URL `AGENTS_PATH`. The second page is on `AGENTS_PATH`, with the same one query
    entry. The exact call list becomes
    `['ListAgents', 'ListAgents', 'ListAgents', 'GetAgent', 'ListInboxes']`: the organization page,
    the two pages of the new list, then the agent. `calls[2]` with `GetAgent` becomes `calls[3]`. The
    agent page has a crumb link to the Agents list, so this list also proves that the crumb makes no
    prefetch call.
  - `forbidden.spec.ts`, first test: rename to `a user with no role gets the organization page and
    their own inboxes, and not a 403`. On the organization page expect 200, the `h2` "Needs
    attention", "No access" in `stat-agents`, and no link to inbox B in the attention table. Then
    `goto(INBOXES_PATH)` gives 200 and shows inbox B. The two 403 tests of the organization page and
    the unknown-agent test do not change.
  - `forbidden.spec.ts`, new tests: `the Agents page gives a real HTTP 403 for a denied ListAgents`
    (`expectForbidden(…, AGENTS_PATH, 'ListAgents')`, all capabilities); `the Inboxes page gives a real
    HTTP 403 for a denied inbox list` (`INBOXES_PATH`, `'ListOperatedInboxes'`); `each list page gives a
    real HTTP 404 for an organization that is not a UUID` (`/agents/orgs/not-a-uuid/agents` and
    `/inboxes`, status 404).
  - `layout.spec.ts`: the agent table test opens `AGENTS_PATH`. Add
    `['the inbox list of the organization', INBOXES_PATH]` to `PAGES`.
  - `agent-setup.spec.ts` L91, L462, L469: use `AGENTS_PATH` for `ORG_PATH`. The `ORG_PATH` in the
    bound-inbox link (L126) stays. Rename the first test to "from the Agents page".
  - `token-leak.spec.ts`: `openFromMenu(page, 'Agents')` before the "Agents pages" pager. For
    "Pending approvals": `openFromMenu(page, 'Inboxes')`, wait for `attention-table`, then
    `openFromMenu(page, 'Approvals')`. Before "Create agent", `goto(AGENTS_PATH)`. Add `AGENTS_PATH`
    and `INBOXES_PATH` to the document list and to the Flight list. The exact list of paths with the
    planted text does not change: no list page may hold the instructions of an agent.
  - `admin-privacy.spec.ts`: the same replacement of "Pending approvals", and both paths in the
    document list.
  - `no-store.spec.ts`: `openFromMenu(page, 'Approvals')`.
- [ ] **Step 2: Change the kind spec.** In each turn of the loop: open `/agents/orgs/{id}` (status 200,
  session path, hydration) and read `unnamed`; then open `/agents/orgs/{id}/agents` (status 200,
  hydration) and read `unavailable`. The deadline and the two error texts stay. After the loop, on
  the Agents page: `page-error` has count 0, `agents-section` is visible, and it holds "This
  organization has no agents.". Remove the `section-error` check: a failed `ListAgents` is a page
  error there. Then open the organization page again and expect the heading `orgName`. Keep the test
  title. Correct the header comment. `ci/kind/journeys-report.mjs` pins only `journeys/`, so it does
  not change. This host has no cluster: verify this file by reading, by typecheck and in CI.
- [ ] **Step 3: Change the documents.**
  - `README.md`: the intro (home, organization page, the two list pages, the menu), the paragraph on
    the default filter (`all` on the Inboxes page, always `attention` on the organization page), the
    place of "Create agent" (Agents page) and "Bind inbox" (card header), the `<bdi>` rule (a title or
    a crumb: a block of its own, or U+2068 and U+2069), and "Known limits".
  - `ci/kind/README.md`, "The proof of the agent host link": the text is on the Agents page.
  - `docs/ops/RUNBOOK-chart.md` § 12, "Check the result" step 2: open an organization, then "Agents"
    in the side menu. In "If a check fails", "A 403 page for an organization" becomes "A 403 on the
    Agents page".
- [ ] **Step 4: Run** `moon run agents-console-ts:typecheck iam-console-ts:typecheck`, then
  `moon run agents-console-ts:test-e2e`. Expected: PASS. If Playwright reports a missing
  `chromium_headless_shell`, that is a limit of this host. Do not install the binary. Report that CI
  must prove the e2e tier.
- [ ] **Step 5: Commit** `test(ts): move the agents browser specs to the new list pages (SMA-1096)`

---

### Task 9: Full verification

- [ ] **Step 1: Run the checks. Each must pass.**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
moon run agents-console-ts:build
moon run agents-console-ts:test agents-console-ts:typecheck
moon run iam-console-ts:typecheck
moon run agents-console-ts:test-e2e
moon run ts:lint ts:fmt
```

If `ts:fmt` fails, run Prettier with `--write` on the files of this branch only. The rule for a
missing Chromium binary is in Task 8. The kind suite runs only in CI.

- [ ] **Step 2: Check the anti-goals by command.** From `ts/apps/agents-console`:
  `find app -name 'loading.*'` prints nothing. `grep -rn "Suspense" app --include='*.tsx'` prints only
  comments. `grep -rn "<h1" app` prints no file under `app/(console)/orgs` or `overview`.
  `git diff --stat origin/main -- '*actions.ts'` is empty.
- [ ] **Step 3: Check the commit range.** No subject and no body holds the parent key.
- [ ] **Step 4: Commit** only if a step above changed a file:
  `style(ts): format the agents console files (SMA-1096)`
