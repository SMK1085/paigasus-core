# SMA-1093: side menu for each organization, one page frame, cards

Status: approved by Sven on 2026-12-28.

This is project 1 of 4 that Sven agreed on 2026-12-28. The other three are in "Non-goals".

Text marked **(Sven)** is a decision that Sven made. Text marked **(call)** is a decision of the
author that Sven did not make. Sven can change each call.

## Why

The three consoles (IAM, AI Gateway, Agents) share one shell, but the pages do not share patterns.

- The side menu of the gateway console and of the agents console has one entry, "Overview". Models,
  API keys, the playground, the decision trace, agents, inboxes and approvals are reachable only
  through node pages and text links.
- Three patterns are in use for the navigation inside an object: rows of links (IAM), underline tabs
  (gateway), query links (agents).
- Three page header styles are in use. The two overview pages do not use `ConsolePage`.
- Only IAM uses `Card`. The other two consoles show counts and lists as text and bare tables.
- Two texts are incorrect (see "Text corrections").

## Goals

1. **One navigation rule (Sven).** The side menu shows the types of objects in the selected
   organization, plus the platform areas. Tabs show the parts of one object.
2. **Side menu entries for the selected organization.** Each feature of a console has an entry.
3. **One page frame.** Each console page has the same breadcrumb, header and tab components.
4. **Cards (Sven).** Each overview page shows counts, status and items that need attention as cards.
5. **Tables in cards (Sven).** A list that can become long stays a table. Each table is inside a
   card. The card header holds the title and the action buttons.

## Non-goals

- Roles, policies, tool policies and a user detail page in IAM. That is project 2.
- Usage, spend and request log screens. The gateway stores no usage record. That is project 3
  (related: SMA-988).
- Project 4: one Button component, one confirm pattern, one date format, toasts, table sorting and
  filters, loading states, a custom 404 page, browser tab titles, the restyle of the error views,
  the merge of the components that are copied in the three apps.
- Project 4 also converts the lists of models and vendor keys (`model-sections.tsx`, lines of text
  in a `<ul>`) to tables. In this project they only go into a card **(call)**.
- A new RPC, a count RPC, or a change to a Rust service or a proto file.
- A count of the active API keys of an organization. No call gives it without one call for each
  service account.
- A "Runs" entry in the agents console. `ListRuns` works for one inbox or one agent only.
- Icons in the side menu, nested entries, a remembered open or closed state (SMA-783 non-goals).
- A change to the organization cookie rules of SMA-975. The URL still wins.

## Anti-goals

The work fails if one of these is true, also when all tests pass.

- A feature is reachable only through a text link in page content.
- A page returns status 200 where it returned 403 or 404 before. So: no `loading.tsx` and no
  Suspense boundary above a page under `(console)` (`app/_components/page-error.tsx` L11-13).
- A card shows a number that is wrong. A capped list shows "50+". A count that the user cannot read
  shows no number.
- A card or a side menu entry adds a call for each list item (a fan-out) that the page does not make
  now.
- A page has two `h1` elements.
- A side menu link or a card link starts a server render through prefetch on a page that calls the
  agent host or lists many rows.

## Constraints

- `navRows` validates each `href` with `new URL()`. A placeholder such as `{org}` in an `href` makes
  it throw (`ts/packages/paigasus-app-shell/src/zone/resolve.ts` L58-76, `nav/rows.ts` L53-56). The
  organization id must be in the path before `navRows` runs. `AppShell` also calls `navRows` for its
  `hasNav` check (`shell/app-shell.tsx` L84).
- The server layout of each app is above `[org]` and does not know the organization. Only the client
  knows it: `OrgSwitcherShell` in each app calls `useOrgSelection`.
- `useOrgSelection` returns `currentId: null` for an organization in the URL that is not in the
  user's list. That is the case for an archived organization and for a platform admin.
- The active side menu entry is the link row with the longest path at or above the pathname. The
  comparison is case-sensitive. `key` is `zone:href` and must be unique.
- `@paigasus/app-shell`: each `.tsx` file is a client component, the package exports only `.`, and
  `tests/structure/public-surface.test.tsx` lists each runtime export.
- `@paigasus/ui`: no `next/*` import. Its `Link` accepts only `href`, `className`, `children` and
  `prefetch`, so it cannot set `aria-current`.
- The shadcn CLI is not usable. Each component is written by hand (`ts/CLAUDE.md`).
- Do not rename or copy the Tailwind source probes (`paigasus-ui/src/components/table.tsx` L21,
  `app-shell.tsx` L30). Do not move `tokens.css` or `table.tsx`: `repo:affected-smoke` uses them.
- A Server Action must not call `redirect`, `notFound` or `forbidden`. The list of `actions.ts`
  paths is pinned by `unit/actions-structure.test.ts` in each app.
- IAM breadcrumbs use the generic labels "Organization" and "Team" on purpose: a user with a role on
  a team only can lack `GetOrganization`. The shared header must use only data that the page has.

## Approaches

**How the side menu gets the organization.**

- **A. The app builds the entry with a path that the shell completes (selected).** A `NavEntry` for
  an organization page holds the base path of the organization list and a suffix. The shell joins
  base, organization id and suffix before `navRows`. URLs do not change. The change to the shell is
  small.
- **B. A layout below `[org]` supplies the menu.** The menu then has a different source on the home
  page, where no organization is in the URL, and data must go up from a nested layout to the shell.
- **C. Routes without an organization (`/gateway/models`) that redirect.** The cookie then selects
  the route. SMA-975 says that the URL decides.

Sven gave the "how" to the author. The author selected A.

**Where the tab component lives.** In `@paigasus/app-shell`, on `ZoneLink`, because `ZoneLink`
passes `aria-current` and validates the path. The alternative, `@paigasus/ui`, needs a wider `Link`
contract. **(call)**

## Design

### 1. Shell: side menu

`NavEntry` gets one optional field **(call on the name)**:

```ts
/** PrimaryNav only: this entry opens a page of the selected organization. `href` is then the
 *  path of the organization list, for example "/gateway/orgs", and the link is
 *  `${href}/${orgId}${orgSuffix}`. `orgSuffix` is "" or starts with "/". */
readonly orgSuffix?: string;
```

`AppShell` gets one prop, `orgId: string | null`. `PrimaryNav` and the `hasNav` check use one
shared helper that runs before `navRows`:

- `orgId` is set: each entry with `orgSuffix` gets the completed `href`.
- `orgId` is null: each entry with `orgSuffix` is removed. If at least one was removed, the group
  shows its heading and one line of text, "Select an organization.", which is not a link. This needs
  a new row or section type. The sidebar is then not empty.

Each app's `OrgSwitcherShell` supplies `orgId` **(call)**:

1. the `[org]` segment of the URL, as written in the URL, when it has the shape of a UUID;
2. if the URL has no `[org]` segment, `useOrgSelection().currentId`.

Rule 1 uses the segment as written, so the active state is correct for an upper-case id, and the
menu works for an organization that is not in the user's list. The pages still decide access. The
menu is cosmetic, as it is now.

Each link of an entry with `orgSuffix` renders with `prefetch={false}`.

The cookie, `useOrgSelection` and the console switcher do not change.

### 2. Side menu entries

The home page of the gateway console and of the agents console keeps the route `/overview`. Its
menu label and its breadcrumb root change from "Overview" to "Home" **(call)**. Reason: the
organization gets an "Overview" entry, and two entries with one name are not clear to a user or to a
test locator.

| Console | Group | Label | Path | Shown when |
|---|---|---|---|---|
| IAM | Directory | Organizations | `/iam/orgs` | as now |
| IAM | Directory | Users | `/iam/users` | as now |
| IAM | Administration | Audit | `/iam/audit` | as now |
| IAM | Administration | Dead letters | `/iam/dead-letters` | as now |
| Gateway | (none) | Home | `/gateway/overview` | as now |
| Gateway | Organization | Overview | `/gateway/orgs/{org}` | IAM state |
| Gateway | Organization | Models | `…/{org}/models` | IAM state, capability `iam.models` |
| Gateway | Organization | API keys | `…/{org}/keys` | IAM state |
| Gateway | Organization | Playground | `…/{org}/playground` | gateway state |
| Gateway | Organization | Decision trace | `…/{org}/decision-trace` | gateway state |
| Agents | (none) | Home | `/agents/overview` | as now |
| Agents | Organization | Overview | `/agents/orgs/{org}` | agents state |
| Agents | Organization | Agents | `…/{org}/agents` | capability `agents.registry` |
| Agents | Organization | Inboxes | `…/{org}/inboxes` | capability `agents.operations` |
| Agents | Organization | Approvals | `…/{org}/approvals` | capability `agents.approvals` |

"Shown when" uses `navStateOf()` of the named service, as each entry does now. An entry whose
capability is absent has the state `absent`. The builder takes each capability from the same source
that the page of the entry uses. The IAM menu does not change in this project.

"API keys" depends on the IAM state only **(call)**. The page lists the service accounts without
`iam.apikeys`; that capability hides only the key controls, as now.

An entry does not depend on a permission of the user. So a user for whom `ListAgents` is forbidden
sees "Agents", and the page returns 403. That is accepted: the menu is cosmetic, as it is now.

The active entry rule does not change. "Overview" of an organization is then active on a team page
and a project page, which are below it. That is correct.

### 3. Page frame

Three components, all written by hand.

**`PageHeader`** in `@paigasus/ui`. Props: `title` (the only `h1` of the page, `text-2xl`),
`badge?` (a node, for the status), `meta?` (a node, one line of muted text, for example
"Team: X" or the gateway state line), `actions?` (a node, at the right). It renders no link of its
own. It replaces `iam-console/app/(console)/orgs/node-header.tsx`,
`gateway-console/app/_components/settings-header.tsx` and the inline `h1` elements.

**`TabNav`** in `@paigasus/app-shell`. Props: `label` (the accessible name of the `nav`),
`items: { id, label, href }[]`, `current: id`. The page tells it which tab is current. It does not
read the pathname. Each item is a `ZoneLink` with `prefetch={false}` and `aria-current="page"` on
the current one. The look is the underline tab of the gateway console. An `href` can hold a query
(`?tab=runs`), so the inbox page can use it. It replaces `node-tabs.tsx` (gateway), the rows of
`overview-rows.tsx` (IAM) and `inbox-tabs.tsx` (agents). A caller can pass a `data-testid` for each
item, so the agents ids `tab-{x}` stay.

**`ConsolePage`** gets two optional props, `header` and `tabs`. Order: breadcrumb, header, tabs,
content. Each console page uses `ConsolePage`, the two home pages included. The home pages pass the
one crumb "Home". The error, forbidden and page-error views do not change (project 4).

### 4. Cards

Two components in `@paigasus/ui`, built on `Card`.

**`SectionCard`**: a card with a header row (title as `h2`, optional description, `actions` slot at
the right) and a body. It is the standard container for each table and each list section in the
three consoles. Its pager goes in the card footer. An empty list shows `EmptyState` in the body.

**`StatCard`**: `label`, `value: string | null`, `href?`, `note?`. With an `href` the whole card is
one link, with `prefetch={false}`. The states:

| Case | `value` | `note` |
|---|---|---|
| exact count | "12" | none |
| capped list | "50+" | none |
| the user has no permission | null, shown as "–" | "No access" |
| the read failed | null | "Not available" |
| the deployment lacks the capability | the card is not rendered | |

Stat cards sit in a grid of 1, 2 or 4 columns by width.

**Actions in a card header (call).** This project moves an action into the header when the control
is a button, a link or a dialog trigger now. For a form that is always open below a list now, the
form goes into a dialog that the header button opens, with the same Server Action and the same
fields. This applies to: create team and create project (IAM, pattern of
`create-organization-dialog.tsx`), create service account (gateway). The buttons "Add a key" and
"Add a model" (gateway) move to the header and still open their panel in the card. If a move to a
dialog breaks the way a result returns to the user (for example the new API key token), the builder
keeps that form in the card body and reports it.

### 5. Gateway console pages

| Page | Header | Tabs | Content |
|---|---|---|---|
| `/overview` (Home) | "AI Gateway" | none | status card (state, version, capabilities); `SectionCard` "Your projects" |
| `/orgs/[org]` | name, status badge, "Manage in IAM", gateway state as `meta` | none | stat cards; `SectionCard` "People with model access"; `SectionCard` "Projects" |
| `/orgs/[org]/models` | "Models" | none | the models block, each section in a `SectionCard` |
| `/orgs/[org]/keys` (new) | "API keys" | none | the service account section, in `SectionCard`s |
| `/orgs/[org]/playground` | "Playground" | none | as now |
| `/orgs/[org]/decision-trace` | "Decision trace" | none | as now |
| team page, team models | team name, badge | Overview, Models | as now, in `SectionCard`s |
| project page, project models | project name, badge, "Team: X" | Overview, Models | as now, in `SectionCard`s |

- Organization pages have no tabs: the side menu does that work. Team and project pages keep their
  two tabs, because a team and a project are objects.
- Stat cards on `/orgs/[org]`:

  | Card | Source | Link |
  |---|---|---|
  | Models | `ListModels(orgPrn)`, one call | Models |
  | Vendor keys | `ListModelCredentials(orgPrn)`, one call, with the gate of `models/load.ts` L115-117 | Models |
  | Service accounts | `ListServiceAccounts(owner=org)`, one page of 51, so "50+". No capability gate | API keys |
  | Teams, Projects | the result of `loadProjects`, which the page loads now | none |

  The three first cards are new calls on this page. Each is one call. None is a fan-out.
- The new page `/orgs/[org]/keys` loads the organization head first, calls `notFound()` for a bad or
  unknown id, reads `sa`, `saOffset`, `keyOffset` and `tools` from the query, and passes its own
  `path` to the section. It keeps its page-level reads small, because a page-level error after a
  revalidation loses the API key token that is on the screen.
- `/orgs/[org]` with a `sa` query parameter redirects to `/orgs/[org]/keys` with the same query
  **(call)**. Old links to a service account then still work.
- `loadOrganizationSettings` splits: the organization page does not load the selected service
  account.
- The text links to the playground and to the decision trace on the organization page are removed.
- The project page keeps its own service account section.

### 6. Agents console pages

| Page | Header | Tabs | Content |
|---|---|---|---|
| `/overview` (Home) | "Agents" | none | host status card; `SectionCard` "Your organizations" |
| `/orgs/[org]` | organization name | none | stat cards; `SectionCard` "Needs attention", first page only, action "All inboxes" |
| `/orgs/[org]/agents` (new) | "Agents", action "Create agent" | none | `SectionCard` with the agents table, the archived toggle and the pager |
| `/orgs/[org]/inboxes` (new) | "Inboxes" | none | `SectionCard` with the filter, the inbox table and the pager |
| `/orgs/[org]/approvals` | "Approvals" | none | as now, in a `SectionCard` |
| `/orgs/[org]/agents/new`, `agents/[agent]` | as now, through `PageHeader` | none | as now, in `SectionCard`s |
| `/orgs/[org]/inboxes/[inbox]` | as now | Events, Runs, Approvals, Timers, Memory | as now |

- The inbox page keeps the `?tab=` query, the one list call for each view, the capability rules and
  the test ids. Only the look of the tabs changes.
- Stat cards on `/orgs/[org]`:

  | Card | Source | Link |
  |---|---|---|
  | Agents | first page of `ListAgents`, so "50+" | Agents |
  | Inboxes that need attention | rows of `ListOperatedInboxes(needsAttention)` | Inboxes, filter `attention` |
  | Open approvals | sum of `open_approvals` over those rows | Approvals |
  | Failed events | sum of `dead_events` over those rows | Inboxes, filter `attention` |

  The page makes one `ListAgents` call and one `ListOperatedInboxes` call, as now, so the cards add
  no call. When the attention list has a next page, each of the three last values gets a "+". These
  three cards have the note "in the inboxes that you operate", because the list holds only those.
- The organization page always loads the first page of the filter `attention` **(call)**. Now, a
  user for whom `ListAgents` is forbidden gets the filter `all` on this page (`[org]/load.ts`
  L92-111). That rule is removed: with it, the cards count all inboxes, which is a wrong number.
  Such a user finds all inboxes on the Inboxes page. For this user the Agents card shows "No access".
- The "Needs attention" section has no filter and no pager on this page. The query parameters
  `inboxes`, `inboxPageToken`, `pageToken` and `archived` have no effect on this page. They belong
  to the two new list pages.
- The status rules of `/orgs/[org]` do not change: the page keeps both calls and the combined
  403 rule.
- `/orgs/[org]/agents` returns 403 when `ListAgents` is forbidden. On a host with no registry
  capability the entry is absent, and a direct URL shows the `AgentsUnavailable` view that exists.
- `/orgs/[org]/inboxes` does not call `ListAgents`. Its default filter is `all` **(call)**. The
  attention view is on the organization page.
- The "Pending approvals" text link on the organization page is removed. The menu entry and the
  "Open approvals" card replace it.
- Breadcrumbs get the middle level: `Home / org / Agents / agent` and `Home / org / Inboxes / inbox`.
  The last crumb of the inbox page is not only the agent name. The builder selects a label that
  separates an inbox from its agent, from data that the page has.
- `CreateAgentForm orgHref`, `BindInbox orgHref` and each `returnTo` that points to the organization
  page: the builder points them to the Agents list where the user came from that list.

### 7. IAM console pages

- Each node page and each sub-page of a node shows `PageHeader` and `TabNav`.

  | Node | Tabs (label → route) |
  |---|---|
  | Organization | Overview → node, Members → `/members`, Teams → `/teams`, Settings → `/general` |
  | Team | Overview, Members, Projects → `/projects`, Tools → `/tools`, Settings → `/general` |
  | Project | Overview, Members, Tools, Settings |

- A tab is shown by the same rule that shows its row now (`overview-rows.tsx` L39-60). One loader
  gives the tab list of a node, and each sub-page uses it. It makes permission checks only. It loads
  no count.
- The route `/general` stays. Only the label is "Settings".
- The Overview tab shows stat cards in place of the rows: Members, and Teams or Projects. The
  sources are the loaders that give the row counts now. Their result changes from a formatted string
  to a value that `StatCard` can show ("12", "50+", or no number). The counts load on the Overview
  tab only.
- A project has no child list, so its Overview tab shows the Members card only.
- A card is not rendered when its tab is not shown **(call)**. A user who can create a team or a
  project but cannot list them has the tab, so the card is rendered with no number and the note
  "No access". The loader result separates "no permission" from "the read failed" where the code
  knows the difference. Where it does not, the note is "Not available".
- `/orgs` keeps the card grid and the "All organizations" card. It gets `PageHeader`.
- Teams, projects, members, users, audit and dead letters: each table goes in a `SectionCard`. The
  two pagers that are written by hand (audit, dead letters) do not change (project 4).

### 8. Text corrections

- `gateway-console/app/_components/zone-overview.tsx` L68-70: remove the note that says the
  playground is not part of this zone.
- `gateway-console/app/(public)/page.tsx` L22: "Sign in to view the gateway's status and usage."
  becomes "Sign in to view the gateway's status."

## Tests

- Each new component has a unit test and an axe case. `public-surface.test.tsx` lists the new
  `app-shell` exports. `console-page.test.tsx` changes for the two new props.
- `primary-nav.test.tsx` gets cases for: the completed path, no organization (the note, and the
  sidebar is present), an organization that is not in the list, an upper-case id, `prefetch`.
- The research found the tests that pin the structure of today. The plan lists each one. The large
  groups are:
  - gateway: `unit/nav.test.ts`, `unit/node-tabs.test.tsx`, `unit/e2e-rows.test.ts` (rows R1..R39),
    `integration/scope-page.test.ts`, `integration/org-settings-load.test.ts`, the e2e rows on the
    service account section (R5, R13-R20, R31), R39, and each locator for the menu link "Overview";
  - agents: `unit/nav.test.ts`, `integration/agent-list-page.test.tsx` (exact markup and exact call
    lists), `e2e/agents.spec.ts` (exact host calls), `e2e/forbidden.spec.ts`, `token-leak`,
    `admin-privacy`, `no-store`, `layout`, `agent-setup`;
  - IAM: `unit/overview-rows.test.tsx`, `integration/org-page.test.ts`,
    `integration/team-project-pages.test.ts`, `unit/dead-letters-page.test.ts` (it reads `children`
    only, so content in a header slot is not visible to it), `e2e/members.spec.ts`;
  - kind suite: `iam-console/tests/cluster/phase-a/agents-over-tls.spec.ts` asserts the agents
    section on the organization page. The step titles of `journeys/` are pinned by
    `ci/kind/journeys-report.mjs`.
- A test that asserts an exact list of host or IAM calls is a control on the anti-goal "no added
  fan-out". The builder updates such a list only for a call that this document names.
- The status rules are asserted by the `forbidden` e2e specs of each app. Each new page gets a case
  for 403 and for 404.

## Delivery

Four pull requests, in this order **(call)**: (1) the shell and the `@paigasus/ui` components, with
no change to a page; (2) the gateway console; (3) the agents console; (4) the IAM console. After
(1), each of the others is independent. Each pull request gets its own Linear sub-issue, and
SMA-1093 is not in the title, the body or the commits of pull requests 1 to 3, because Linear closes
an issue on the first pull request that names it.

In pull request 1, `orgId` is optional, so each app builds with no change.

## Left to the builder

- The names of the new field, props and row type, and the file layout.
- The exact Tailwind classes, inside the tokens of `tokens.css`. No new colour token.
- The label of the last inbox crumb.
- How each app reads the capabilities for its menu entries.
- Whether a create form can go into a dialog (section 4), case by case.
- The README updates of the two packages and of the three apps.
