# SMA-1136: the agents-console tables on the DataTable layer

Status: approved by the user on 2026-12-30, after the builder check and the adversarial challenge. Parent design: `2026-12-30-sma-1133-ui-data-table-design.md` ("the layer
design"). This document is step 2 of its rollout.

Short names: `AC` = `ts/apps/agents-console`, `C` = `AC/app/_components`,
`ORG` = `AC/app/(console)/orgs/[org]`, `UI` = `ts/packages/paigasus-ui`.

Marks: **[User]** the user decided it. **[Call]** the author decided it, and the user can change it.
**[Fact]** read in the code at `1bde1ee0e`.

## Intent

The user wants one uniform table in all consoles **[User, 2026-12-30]**. SMA-1133 made the layer
(`@paigasus/ui/data-table`) and moved three tables. This work moves the six tables of `AC` that still
use the `Table` primitives of `@paigasus/ui`.

## Goals

- The six tables render through `DataTable` in server mode.
- After the work, no file in `AC` imports `Table`, `TableHeader`, `TableBody`, `TableRow`, `TableHead`
  or `TableCell` from `@paigasus/ui`.
- A user sees the same columns, the same cell content, the same links and the same row actions.
- The accessible name of each table stays, or the table gets one where it had none.

## Non-goals

- Sort, filter and grouping. Server mode shows none of them. SMA-1134 adds the server controls.
- A change to `UI`. This work changes no file in `ts/packages`.
- Guard (f) of the layer design (the lint rule against the `Table` primitives). The merge queue puts
  SMA-1138 last, so SMA-1138 adds it.
- Layout corrections that the screenshots of SMA-1133 showed.
- The list on `approvals/page.tsx`. It is not a table.

## Anti-goals

- A field in the page payload that the page did not send before, and that a user must not see.
- A table that loses its accessible name.
- A changed test id. The e2e suites select on them.
- A second copy of a shared part (`Time`, `RunFacts`, `ExternalAgentState`) in a client file.

## Current state [Fact]

Six tables, all server components with no `'use client'`, all with a cursor pager or no pager.

| Table (test id) | File | Rendered by | Row type today | Name today |
|---|---|---|---|---|
| `agent-table` | `C/agent-table.tsx` | `ORG/agents/page.tsx` | `Agent` (proto message, `bigint`, `Timestamp`) | none |
| `external-agent-table` | `C/external-agent-table.tsx` | `ORG/agents/page.tsx` | `ExternalAgentRow` (plain) | none |
| `attention-table` | `C/attention-table.tsx` | `ORG/page.tsx` and `ORG/inboxes/page.tsx` | `AttentionRow` (plain) and a `Map` of labels | `sr-only` caption |
| `inbox-table` | `C/inbox-table.tsx` | `ORG/agents/[agent]/page.tsx` | `Inbox` (proto message, `Timestamp`) | none |
| `event-table` | `C/event-table.tsx` | `ORG/inboxes/[inbox]/page.tsx` | `EventSummaryView` (plain) and a `Map` of labels | `sr-only` caption |
| `run-table` | `C/run-table.tsx` | `ORG/inboxes/[inbox]/page.tsx` | `RunView` (plain) | `sr-only` caption |

- The pager is `listPager(...)` in the `footer` slot of the `SectionCard`. `listPager` returns a
  `<Pager>` element with `previousLabel="First page"` and `prefetch={false}`, or `undefined`.
  `approvals/page.tsx` also uses it.
- The attention table on `ORG/page.tsx` shows the first page of 50 rows and has no pager.
- The event table has one row action: the client component `ReplayButton`, only for a dead event. Its
  `key` is `${eventId}:${replayCount}:${status}`. It gets two Server Actions and points at two cell ids
  with `aria-describedby`.
- The run table has a `<details>` element inside a cell. It is not a detail row.
- `C/event-table.tsx` exports `Time`. `C/run-table.tsx` exports `tokensText`, `RunFacts`,
  `RunPrivateFields` and note constants. `C/external-agent-table.tsx` exports `ExternalAgentState` and
  `UNKNOWN_FRAMEWORK`. Server components use these exports.
- `AC/lib/nav.ts`, `agent-prn.ts`, `inbox-prn.ts`, `operator-view.ts` and `external-view.ts` import
  `server-only`. A client file can import only their types.
- `AC/tests/unit/client-action-imports.test.ts` refuses the import of a Server Action in a client file.
- The empty state of each table is an `EmptyState` with a level 3 heading, rendered by the page.

## Constraints

- The rules of the layer: one `'use client'` file for each definition, a module-level
  `defineDataTable<Row, Context>` constant, plain rows, callbacks in `context` (`UI/README.md`,
  "Tables (SMA-1133)").
- `UI/README.md` line 41: "A `DataTable` shows its own pager. Do not put a pager in `footer`."
- Each field of `rows` goes into the page payload.
- `main` is in a merge queue. This work has slot T1. It changes only `AC` and `docs/`.

## Approaches

1. **Server wrapper and client definition, no layer change (chosen) [Call].** Each table file stays a
   server component with its name. It makes the view rows and renders `DataTable` with a definition from
   a new client file. The three hidden captions become `label`.
2. **The same, plus a `captionHidden` option in the layer.** It keeps the `<caption>` element. It
   changes `UI`, which is in the paths of SMA-1138 and of pull request 799. The accessible name is the
   same with `label`. Not chosen.
3. **The pages render `DataTable` directly and the table files go away.** It is fewer files. Two unit
   tests render `AgentTable` and `InboxTable` directly, and the attention table has two pages, so each
   page would repeat the row mapping. Not chosen.

## Design

### 1. File shape [Call]

For each table `X`:

- `C/x-table.tsx` stays a server component with the same export name. It maps its input to view rows,
  resolves hrefs and labels, and renders `<DataTable>`.
- A new client file holds the definition and the view row type. The builder chooses the name. The
  pattern is `C/memory-files-table.tsx`.
- The view row type is in the client file or in a file with no `server-only` import, so that both sides
  can import it.

### 2. View rows

A view row holds only the fields that the definition reads. All values are strings, numbers, booleans
or `null`. "Reads" includes `rowId` and the props of a row action: the attention row keeps `inboxId`,
and the event row keeps `eventId`, `screened`, `replayCount` and `status` for `ReplayButton`.

| Table | View row | Computed on the server |
|---|---|---|
| agent | `prn`, `href` or `null`, `name`, `model`, `version` (text), `archived`, `updated` (ISO text or `null`) | `href` from `uuidOfPrn`; `version` from the `bigint`; `updated` from the `Timestamp` |
| external agent | the fields of `ExternalAgentRow`, and `href` | `href` from `externalAgentPath` |
| attention | `inboxId`, `agentName`, `agentArchived`, `principalLabel`, `access`, `deadEvents`, `openApprovals`, and three hrefs. No `principalPrn` | `labels.get(prn) ?? prn`; the inbox href and its two tab hrefs |
| inbox | `inboxPrn` (the row id), `principalPrn`, `href` or `null`, `created` (ISO text or `null`) | the link rule of `inbox-table.tsx` |
| event | `eventId`, `href`, `openEventHref`, `type`, `source`, `receivedAt`, `status`, `attempts`, `deadReason`, `screened`, `waitingOnApproval`, `replayCount`, `replayedAt`, `replayedByLabel` | `href` (always present, with the lower-case id) and `openEventHref` (with the raw `eventId`), as `event-table.tsx` makes them today; the label from the `Map` |
| run | `RunView` unchanged. The table needs all 13 fields | nothing new |

The names above are the names of today where the type exists. The builder reads the exact spelling in
the type and keeps it.

- `replayedByLabel` is `null` when `replayedAt` is `null` or `replayedBy` is `''`. The page shows no
  name in these cases today.
- `RunView.finalOutput` and `RunView.error` are in the page payload today, because the `Table`
  primitives are client components. They stay there. The rows replace the serialized element tree. The
  server already sets them to `null` when the user must not read them, and cuts them with
  `RUN_TEXT_LIST_MAX`.
- `inboxPrn` is in the payload today as the React key of the row, also for an inbox that the caller
  cannot open. It becomes the named row id **[Call]**. It is not new data.

### 3. Columns and cells

Each column keeps its header text, its cell content and its cell class names. `cellProps` gives the
cell ids (`event-received-{id}`, `event-type-{id}`, `run-started-{id}`) and the test ids (`replays`,
`run-report`). The cell of `run-report` has no wrapper element, because a test reads the text directly
after the test id.

- The "Framework" column of the external agent table is a `col.display` with the constant text.
- The `<details>` of the run table stays in its cell. The definition does not use `detail`.
- `Time`, `tokensText`, `RunFacts`, `RunPrivateFields`, the note constants, `ExternalAgentState` and
  `UNKNOWN_FRAMEWORK` all move to modules with no `'use client'`, no `server-only` import and no import
  of a Server Action. None of them is in such a module today: `run-table.tsx` imports `Time` from
  `event-table.tsx`, which imports the actions and `lib/nav`. `Time` moves first. The definitions and
  the server components import them from the new modules. The importers that change are
  `ORG/inboxes/[inbox]/events/[event]/page.tsx`, `C/pending-approvals.tsx` and
  `C/external-agent-details.tsx`.

### 4. Names [Call]

| Table | Prop | Value |
|---|---|---|
| agent | `label` | "Agents" |
| external agent | `label` | "External agents" |
| inbox | `label` | "Inboxes" |
| attention | `label` | the caption text of today ("Inboxes that need attention" or "Inboxes") |
| event | `label` | "Events of the inbox" |
| run | `label` | "Runs of the inbox" |

The three `sr-only` captions go away. `label` gives the table the same accessible name as `aria-label`.
The `caption` prop of the layer is always visible, so it does not fit. Each test id stays on the
`<table>` element (`data-testid` prop).

### 5. Pager [Call]

The pager moves from the `footer` slot of the card into the table, as `UI/README.md` line 41 says.

- A new function in `C/list-pager.tsx` returns the `pager` value of `mode`: the same label, hrefs,
  `previousLabel: 'First page'` and `prefetch: false`, or `null` when both hrefs are `null`.
- `listPager` stays for `approvals/page.tsx`, and it uses the new function.
- Each table component gets an optional `pager` prop with the default `null`, and passes
  `mode={{ kind: 'server', pager }}`. Two unit tests render a table with no `pager`.
- The attention table on `ORG/page.tsx` passes `pager: null`. It stays in server mode, because the list
  can be cut at 50 rows.

The layer shows "No more rows." when a page has no rows and a `previousHref`. Today the page shows its
empty state there. This is the case after the end of the list. It is also the case when a loader drops
all rows of a page after the answer of the host and keeps the token: the text then shows next to a
"Next" link. This rare case is accepted **[Call]**.

### 6. Empty and error states [Call]

- Each table gets the `empty` prop with the title text of today and `headingLevel: 3`. The page does
  not render the `EmptyState` any more for a list with no rows.

| Table | Title |
|---|---|
| agent | "This organization has no agents." |
| external agent | "This organization has no external agents." |
| inbox | "This agent has no inboxes." |
| event | "No event has this status." |
| run | "This inbox has no runs." |
| attention | "No inbox needs attention." (`ORG/page.tsx`, and `ORG/inboxes/page.tsx` with the attention filter) or "You operate no inbox in this organization." (`ORG/inboxes/page.tsx` with the all filter) |

- The attention table has two texts in three uses, so its component gets the title as a prop.
- `SectionError`, `BadToken` and the "unavailable" states stay in the pages, unchanged.

### 7. The row action of the event table

- `context` is `{ replayAction, progressAction, inboxPrn, owner, archived, approvalsHref, reloadHref }`.
  `approvalsHref` is a string or `null`. The server component makes each href, because `lib/nav.ts` is
  `server-only`. The context has no `orgId` and no `inboxId`. The client definition imports no action.
- The "Action" cell returns `ReplayButton` with the same props as today, the same `key` and the same
  `describedBy` ids.
- The work must prove that a changed `key` makes a new `ReplayButton` inside the layer, with the two
  tests below. From the code this holds: `FlexRender` makes a component from the cell function, and
  `ReplayButton` is its only child. If a test shows that it does not hold, the builder stops and
  reports, because the layer then needs a change.
  - (a) A Node test calls the cell renderer of the "Action" column and asserts the `key` of the result.
  - (b) One e2e test on the Events tab with the `secondDeath` fixture. After `data-kind="dead"`, it does
    a client navigation with the filter link `status-dead`. It expects that the document mark of the
    test is still there (no document load), that `replay-progress` is gone, and that `replay-button` is
    enabled. Its negative control: with the `key` removed, the test fails. The test does not go to a
    different filter and back, because that removes the row and passes with no `key`.
- No test dependency is added. The app has no jsdom, and `ts/pnpm-lock.yaml` does not change.

### 8. Tests

Tests that change, with the reason:

| Test | Change |
|---|---|
| `integration/inbox-list-page.test.tsx` (two caption assertions), `integration/org-page.test.tsx` (one), `integration/inbox-page.test.tsx` (one) | Assert `aria-label` on the table, not `<caption>` |
| `integration/operator-controls.test.tsx` (two tests that call `EventTable` as a function and walk the element tree for `ReplayButton`) | Call `EventTable(props)`, find the `DataTable` element with `elementsNamed`, and assert on its `context` and `rows` (`reloadHref`, `approvalsHref`). The `key` is checked by test (a) of section 7. The first markup cannot show these values, because the dialog is closed |
| `integration/inbox-page.test.tsx` (the check of the card footer) | Assert that the pager is inside the table area and that the card has no footer |

New tests:

- For each table: the view row mapping (one row of each kind, with the `null` cases), and a render
  test with the columns, the name and the test id.
- For the event table: the two `key` tests of section 7, and that the definition file imports no
  action (the existing guard test covers the file automatically; the test list must show that it does).
- A payload test for each view row type: the row has exactly the fields of section 2.
- The test that the layer design requires for the agents migration: an integration test on
  `ORG/agents/page.tsx` with an agent that has a marker text in `instructions`, `tools` and
  `egressDomains`. The HTML and the `flightOf` text contain none of the markers.
- e2e: one test on the agents page and one on the inbox page that fail on a `pageerror` and on a
  `console` error. The pattern is R6 in `ts/apps/iam-console/tests/e2e/forbidden.spec.ts`. The negative
  control: a row value that the server and the browser render differently makes the test fail. The
  builder runs the control one time and does not commit it.

All other unit, integration and e2e tests of `AC` must pass with no change.

## Costs and risks

- **Payload.** Each row is in the HTML and in the payload. The view rows limit this to shown fields.
  The e2e scans `admin-privacy.spec.ts` and `token-leak.spec.ts` read the responses, and they must
  pass with no change.
- **Page weight.** About +20 kB gzip for each page that did not have a `DataTable` (measured in
  SMA-1133: inbox page +20.1 kB).
- **Visible changes.** The pager is directly below the table, not in the card footer. A page after
  the end of the list shows "No more rows.". The `<caption>` elements are gone.
- **`labelledBy` name clash.** Not relevant: all six tables use `label`.
- **A test that failed one time in SMA-1133** (`layout.spec.ts:35`, cause unknown) opens
  `/agents/overview`. This work does not change that page. If the test fails, it is not evidence
  against this work, and the builder reports it.

## Rollout

One pull request, slot T1 of the merge queue (after pull request 805, or earlier if the queue session
asks). The queue session gets the number, the head SHA and the review result. The user decides on the
merge.

## Left to the builder

- The names of the client files and of the view row types.
- The order of the six tables. The agent table is the simplest, and the event table is the hardest.
- If the server component or a `lib` function makes the view rows.
- The exact form of the new tests.

## Review record

- **Builder check:** no blocker, no question for the user. Two gaps, both added (fields for `rowId` and
  for `ReplayButton`; the title prop of the attention table).
- **Adversarial challenge:** verdict "approve with changes". No blocker, 4 major findings, 7 minor
  findings and 1 question. All were justified and are in this document: the full `context` and row of
  the event table (M1), the new form of the two `operator-controls` tests (M2), the two `key` tests with
  no new dependency (M3), the agents page privacy test of the layer design (M4), the optional `pager`
  (m1), the payload text (m2), the move of all shared parts (m3), the real condition of "No more rows."
  (m4), the title table (m5), the exact row fields (m6), the two wrong references (m7), and `inboxPrn`
  as the row id (Q1). None was rejected.
- **Not verified by either review:** no test, build or browser ran. The remount with a changed `key`,
  and that a client navigation to the same filter link gets new data, are conclusions from the code.
