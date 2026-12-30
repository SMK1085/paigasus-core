# A central table layer in `@paigasus/ui`

- **Date:** 2026-12-30
- **Linear:** SMA-1133 (pull request 1). The later pull requests get their own issues ("Rollout").
  SMA-1134 holds the server-side sort, filter and grouping.
- **ADR:** ADR-0038, "TanStack Table for console tables, behind a table layer in @paigasus/ui". Its status is
  accepted. It is in Notion, below "Architecture Decision Records".
- **Base:** `main` at `8560fc4fc`.
- **Status:** Approved by the user on 2026-12-30, after a reviewer check and an adversarial challenge. The marks below show
  who made each decision.
- **Touches:** `ts/packages/paigasus-ui`, one lint rule in `ts/packages/paigasus-next-config`,
  `ts/eslint.config.js`, `ts/pnpm-workspace.yaml`, the lockfile, `.github/dependabot.yml`, and three
  console tables. No proto, Rust or RPC change.

**[User]** marks a decision of the user. **[P*n*]** marks a proposal of the author. **[Call]** marks a
call of the author after the reviews. **[Docs]** marks a statement of the TanStack Table 9 documents or
of the npm package, read on 2026-12-30. **[Not run]** marks a claim that nobody tested in this
repository.

Path short forms: `UI/` = `ts/packages/paigasus-ui/`. `CFG/` = `ts/packages/paigasus-next-config/`.
`IAM/`, `AG/`, `GW/` = `ts/apps/iam-console/`, `ts/apps/agents-console/`, `ts/apps/gateway-console/`.

## Decisions of the user (2026-12-30)

1. The consoles get a shared table layer on TanStack Table, in the shared UI package, like the chart
   layer.
2. All tables are uniform. They have sort, filter, grouping and pagination.
3. Drag and drop is a possible later step. It is not part of this work.
4. One component has two modes. A table that loads completely gets sort, filter, grouping and
   pagination in the browser. A server-paged table gets the same look and controls, but only the
   controls that its server supports today.
5. The server-side sort, filter and grouping are a different issue (SMA-1134). SMA-1133 blocks it.
6. The column definitions use the standard pattern of the library (approach 1 in "Approaches"): a
   client file for each table, with TanStack column syntax, through a helper of the UI package.

## Intent

A console page shows a list with one component. All tables have the same header, sort control, filter,
group rows, pager, empty state and accessible names. One directory knows the library.

## Goals

- One `DataTable` component for all console tables, in two modes.
- A page stays a server component when it is one today.
- No console imports `@tanstack/react-table` or `@tanstack/table-core` directly. A lint rule enforces
  this.
- A later step can add drag and drop, column filters and server-side sort with no change to the tables
  that exist then.

## Non-goals

- Server-side sort, filter and grouping (SMA-1134).
- Drag and drop of rows or columns.
- Row selection with checkboxes, column visibility controls, column resize, virtual scroll.
- A filter for one column (for example a select for a status). "Designed and not planned" names it.
- State of a complete table in the URL.
- The record lists that are not tables today (for example `timer-rows.tsx`, `grant-panel.tsx`).

## Anti-goals

- No sort, filter or grouping in the browser on a list that the server pages or cuts. Such a control
  shows a wrong picture. The `mode` prop makes each caller state if its list is complete (section 4).
- No function in a prop that a server page passes.
- No export of the table layer from the package root.
- No second way to build a table after the migration is complete (section 8, guard (f)).
- No field of a record in the page payload that the table does not show (section 4, "Rows").

## Current state (counted at `8560fc4fc`)

19 files in `ts/apps` render 22 tables. All use the `Table` primitives of `@paigasus/ui`.

| Console | Complete tables (all rows in the browser) | Server-paged tables |
|---|---|---|
| agents-console | `memory-files.tsx` | `agent-table`, `external-agent-table`, `attention-table`, `inbox-table`, `event-table`, `run-table` (cursor) |
| iam-console | `invited-section.tsx` | `dead-letter-table`, `audit/page`, `users/page` (cursor); `members-view`, `orgs/page`, `teams/page`, `projects/page` (offset) |
| gateway-console | `model-sections.tsx` (4 tables), `people-model-access-section.tsx` | `service-account-section`, `service-account-panel` (offset) |

- The complete tables use `useTableView`, `SortableTableHead` and `TableFilter` (SMA-1110, SMA-1113).
- Two complete tables can get a list that the server cut: `invited-section.tsx` and
  `people-model-access-section.tsx`. Each one switches its sort off then.
- The pager is in the `footer` slot of the `SectionCard` on most pages. `UI/README.md` says "Put a pager
  in `footer`". The pager exists in four forms: `pagerFooter` (iam), `listPager` (agents), inline code
  (gateway), and a hand-made `<nav>` in `audit/page.tsx` and `dead-letters/page.tsx`.
- 7 tables have row actions. 3 have a detail area for a record (dead letters, model keys, models). 2
  hide a column on a condition. 6 have a caption or an accessible name.
- The gateway model tables use one `<tbody>` for each record, with the test id on the `<tbody>`.
- Many tests assert on table markup. The test ids in use are `agent-table`, `external-agent-table`,
  `attention-table`, `inbox-table`, `event-table`, `run-table`, `memory-files`, `memory-file`,
  `dead-letter-row`, `sa-row`, `api-key-row`, `people-holder-row`, `model-key-row`, `model-row`,
  `granted-row` and `available-row`.

## Constraints

| Constraint | Source |
|---|---|
| A server component cannot pass a function to a client component. It can pass an export of a `'use client'` module, because that export is a reference. It can pass a Server Action | Next.js documents; the shadcn data table documents |
| A module with no `'use client'` that a server page imports runs on the server. A console test does not see an error of this kind, because the vitest configs do not use the `react-server` condition | `ts/packages/paigasus-app-shell/src/index.ts:5-8`, `IAM/vitest.config.ts:12` |
| `UI/src/components/table.tsx` holds the Tailwind source probe. `ci/tailwind-source/` and `ci/affected-graph/run.sh` use its path and its literal value | the comment in that file |
| `@paigasus/ui` has no import from `next/*` or from a workspace package. `UI/src/index.ts` has no `'use client'` | `paigasus/boundaries/ui`, `UI/src/index.ts` |
| The README rule: sort and filter only for a list that loads completely | `UI/README.md`, "Sort and filter" |
| A list has one `ConfirmDialog`, in the parent of the rows. The state of a section is at the root of the section | `UI/README.md:92-93`, `invited-section.tsx:4-7` |
| pnpm refuses a package version that is less than 24 hours old in CI | `ts/CLAUDE.md` |
| `paigasusPlugin` and the custom-rule pattern are on `main`. The export `libraryRules` is only in PR 799, which is open | `CFG/src/eslint.mjs:400-431` |
| The React Compiler is not enabled in a console | a search for `reactCompiler` at `8560fc4fc` found nothing |

**The base [Call].** The work does not wait for PR 799. The builder adds the export `libraryRules` to
`CFG/src/eslint.mjs` with the table block, and spreads it in `ts/eslint.config.js`. PR 799 adds the
same export with the chart block. The pull request that merges second puts the two blocks into one
array and keeps both tests. The conflict is small and in one place.

## Facts about the library **[Docs]**

- The package is `@tanstack/react-table`. The latest version is 9.3.8, of 2026-12-25. Version 9.0.0 is
  of 2026-08-04. The licence is MIT. Its dependencies are `@tanstack/table-core` 9.3.8 and
  `@tanstack/react-store`.
- Version 9 has a new API. The hook is `useTable`. `tableFeatures()` names each feature and each row
  model (for example `rowSortingFeature` and `sortedRowModel: createSortedRowModel()`). A table loads
  only the features that it names. The version 8 API is in `@tanstack/react-table/legacy` and is
  deprecated.
- `createTableHook` makes a table hook and a column helper with fixed features and defaults. It exists
  for a shared table layer.
- Grouping, aggregation and row expanding are three different features.
- The options `manualPagination`, `manualSorting`, `manualFiltering` and `manualGrouping` tell the table
  that the server did the work. The library has no cursor model.
- The documents say: when the server owns the pages, the server must also own the sort, the filter and
  the grouping. They also say that server-side grouping has no easy path.
- A stable `getRowId` is necessary when rows can move.
- `dist/useTable.js` of the npm package starts with `'use client'`.

The challenger named library defaults that can differ from section 5. It knew version 8 and did not
check version 9. Section 5 lists each one as a required behaviour with a test, so the result does not
depend on a default.

## Approaches

| Approach | For | Against |
|---|---|---|
| **1. The standard pattern, through the UI package (chosen by the user)** | It is the pattern of shadcn and `tablecn` with version 9. The page stays a server component. The full library is available: grouping, aggregation, column order, and drag and drop later | The column files use TanStack syntax. A major upgrade of the library touches them |
| 2. Our own column type, translated to TanStack | A library upgrade stays inside the UI package | We must add and maintain each library option that a console needs |
| 3. The page renders the cells and passes plain values for sort and filter | No client file for a table | No library or known project does this. The author proposed it first and withdrew it |
| 4. Keep `useTableView` and extend it | No dependency | Grouping, pagination and each later feature are our own code |

## Design

### 1. Package **[P1]**

- The catalog in `ts/pnpm-workspace.yaml` gets `'@tanstack/react-table': 9.3.8`: an exact version with a
  comment and no caret. `UI/package.json` uses `catalog:`. No other `package.json` lists it.
- `.github/dependabot.yml` gets a group `tanstack-table`, like the group `napi-cli`. Its patterns are
  `@tanstack/react-table` and `@tanstack/table-core`. `npm-minor-patch` excludes the same names.
- The directory `UI/src/data-table/` owns the library. An upgrade is one pull request that runs the
  tests of the layer and of the three consoles.

### 2. Location and import path **[P2]**

- The directory is `UI/src/data-table/`.
- `UI/package.json` gets one more export: `"./data-table": "./src/data-table/index.ts"`.
- `UI/src/index.ts` never exports the table layer. A root export puts the code of a client module into
  the pages that use any root export. The chart spike measured this effect for the charts.
- **Each file in `UI/src/data-table/` starts with `'use client'`, with two exceptions: `index.ts` and
  `types.ts` [Call].** This includes `define.ts`, `features.ts` and `sort.ts`, which hold no component.
  A server page imports `DataTable` from `index.ts`. Without the directive, the server would run
  `createTableHook()` at module scope. Guard (e) in section 8 tests this rule.
- So `defineDataTable` works only in a client module. A call in a server module is an error.
- The `Table` primitives stay in `UI/src/components/table.tsx` and in the root export. The layer renders
  with them, so the Tailwind probe stays in the build of each console.

Files of the layer:

| File | Content |
|---|---|
| `index.ts` | The public surface. No directive |
| `types.ts` | The public prop types. No directive, and no runtime code |
| `features.ts` | The one `tableFeatures()` call, and the result of `createTableHook` |
| `define.ts` | `defineDataTable` (section 3) |
| `data-table.tsx` | `DataTable` |
| `header.tsx`, `group-row.tsx`, `toolbar.tsx`, `pagination.tsx`, `empty.tsx` | The parts. They are internal |
| `sort.ts`, `view.ts` | The sort function and the row pipeline of section 5 |

### 3. The table definition **[P3]**

Each console table has one client file. It exports one table definition. All functions of a table are
in this file: the accessors, the cell renderers, the row id, the attributes and the detail area.

```tsx
// IAM/app/(console)/orgs/_members/invites-table.tsx
'use client';
import { defineDataTable } from '@paigasus/ui/data-table';

export const invitesTable = defineDataTable<InviteRow, InvitesContext>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('email', { header: 'Email', sort: true }),
    col.accessor('roleKey', { header: 'Role', sort: true, group: true,
      groupLabel: (key) => roleLabel(key),
      cell: ({ row }) => <Badge>{roleLabel(row.original.roleKey)}</Badge> }),
    // The value is the expiry time, so the sort is by date. '' means no date, and sorts last.
    col.accessor((row) => (row.expiresAt === '' ? null : row.expiresAt), { id: 'status', header: 'Status',
      sort: true, group: true, groupValue: (row) => row.status,
      groupLabel: (status) => (status === 'pending' ? 'Pending' : 'Expired'),
      cell: ({ row }) => <span>{inviteStatusText(row.original)}</span> }),
    col.display({ id: 'link', header: 'Link', cell: ({ row }) => linkText(row.original) }),
    col.display({ id: 'actions', header: 'Actions', headerHidden: true,
      cell: ({ row, context }) => <InviteActions row={row.original} {...context} /> }),
  ],
});
```

**The column helper.** `col` is a wrapper around the column helper of `createTableHook`. A column takes
these options and no other option:

| Option | Type | Meaning |
|---|---|---|
| `id` | `string` | Required for a function accessor and for `col.display` |
| `header` | `string` | Required. It is a text, because the sort button, the group control and the group row use it |
| `cell` | a function | The renderer. Its argument has the TanStack fields and `context`. The default prints the value |
| `sort` | `boolean`, default `false` | The column can sort the table. The sort uses the accessor value |
| `filter` | `boolean`, default `false` | The text filter reads this column |
| `filterText` | `(row) => string` | The text that the filter reads. The default is the accessor value as text |
| `group` | `boolean`, default `false` | The column can group the table |
| `groupValue` | `(row) => string \| number \| null` | The value that makes the groups. The default is the accessor value |
| `groupLabel` | `(value) => string` | The text of a group value. The default is the value as text. A `null` or empty value has the text "None" |
| `headerHidden` | `boolean` | The header text is only for assistive technology |
| `rowHeader` | `boolean` | The cell is a `<th scope="row">` |
| `align` | `'start' \| 'end'` | The text alignment of the header and the cells |
| `cellProps` | `(row, context) => attributes` | Attributes of the `<td>`: `className`, `id`, `data-*` and `aria-*` |

- No native TanStack option passes through in this version, for example `enableSorting`. A later
  version adds an option to this list when a table needs it. So the column files stay small, and an
  upgrade of the library has a known surface.
- The value type of an accessor column is inferred, as with the native helper.
- The exact TypeScript signatures of `defineDataTable`, `col.accessor` and `col.display` are the first
  task of the builder: a typed spike in the layer, with the invites definition above as the test case.
  The spike must keep this table of options. If an option cannot have this form, the builder stops and
  asks.

**Other keys of a definition.**

| Key | Meaning |
|---|---|
| `rowId(row)` | Required. A stable id |
| `rowProps(row, context)` | Attributes of the `<tr>` of a record, for example `data-testid`, `data-selected`, `aria-current` |
| `detail(row, context)` | A detail area below the row. `null` means no area for this row |
| `recordProps(row, context)` | Attributes of the `<tbody>` of a record. Only with `detail` (section 6) |
| `columnVisible(columnId, context)` | Hides a column on a condition. A hidden column cannot sort or group the table. If it does at that time, the table drops that sort or that grouping |

**`context`.** It is the second type parameter of a definition. `DataTable` requires the prop `context`
when the parameter is set, and has no such prop when it is not.

- A server page passes only serializable values and Server Actions in `context`.
- A client parent can also pass callbacks, state and refs. `memory-files.tsx` and `invited-section.tsx`
  are client parents, and they stay the owners of their state and of their one `ConfirmDialog`.
- A new `context` object with the same `rows` renders the cells again. The layer does not use the
  identity of `context` in an effect or in a memo, because each render of a page gives new objects.

**Rules for a definition file.**

- It does not import a Server Action. An action arrives through `context` (the rule of SMA-976, see
  `AG/app/_components/memory-panel.tsx:49-53`).
- It imports only types from a module with `server-only`.
- It uses the link component that its table uses today, for example `ZoneLink` of
  `@paigasus/app-shell` in `IAM/app/(console)/orgs/page.tsx`.
- A cell or a detail area holds no state that must stay after a change of the page, the grouping or the
  filter. The parent holds such state. A sort with no grouping keeps the DOM of each row, because the
  key of a row is its id.

The definition is an export of a `'use client'` module. So a server page can pass it as a prop
**[Not run]** for an object of this form. shadcn passes an array of column definitions in the same way.
Pull request 1 proves it with a production build of a console (section 9).

### 4. `DataTable` **[P4]**

```tsx
// IAM/app/(console)/orgs/page.tsx, a server page
<DataTable
  table={organizationsTable}
  rows={list.rows}
  label="All organizations"
  mode={{ kind: 'server', pager: { label: 'Organization pages', previousHref, nextHref } }}
  empty={{ title: 'No organizations' }}
/>
```

| Prop | Type | Meaning |
|---|---|---|
| `table` | a definition | section 3 |
| `rows` | `readonly Row[]` | see "Rows" below |
| `context` | `Context` | section 3 |
| `label` or `labelledBy` | `string` | The accessible name of the table, or the id of the element that names it. One of the two is required |
| `caption` | `string` | A visible caption. Optional |
| `mode` | see below | Required |
| `empty` | `{ title; description?; headingLevel? }` | The empty state. Optional. `headingLevel` is 3 by default |
| `toolbar` | `ReactNode` | Controls of the page above the table, for example a server filter form |
| `data-testid` | `string` | On the `<table>` |

```ts
type DataTableMode =
  | { kind: 'complete'; truncated: boolean; pageSize?: number; filterLabel?: string; groupLabel?: string }
  | { kind: 'server'; pager: PagerProps | null };
```

- **Complete mode.** The browser has the rows of the list. `truncated` is required **[Call]**: the
  caller states if the server cut the list.
  - With `truncated: false` the table sorts, filters, groups and pages the rows.
  - With `truncated: true` the table only pages the rows. It shows no sort button, no text filter and no
    group control. The page shows its own note about the cut, as today.
  - The mode of a table does not change during its life. Only `truncated` changes.
- **Server mode.** The browser has one page. The table sets all `manual*` options. It ignores `sort`,
  `filter` and `group` of the columns. Its footer is the `Pager` of `@paigasus/ui` with the hrefs of the
  page. This is the same link-driven paging as today, for cursor and for offset. `pager: null` is for a
  table with no pages in this mode.
- A column with `sort: true` in server mode is not an error. The column gets its sort control when
  SMA-1134 gives the table a server sort ("Designed and not planned").

**The pager is in the table footer in both modes [Call].** Today it is in the `footer` slot of the
`SectionCard`. The user wants uniform tables, and a complete table has its page controls in the table.
So the README rule changes to "A `DataTable` shows its own pager. Do not put a pager in `footer`." A
card with no other footer content then has no footer. The tests that change on purpose are in the test
plan.

**Rows [Call].** `rows` goes into the page payload, with each field. Today the server renders the cells,
so only the visible values leave the server.

- `rows` is a view type that holds only the fields that the definition reads. It is never a proto
  message.
- `AG/app/_components/agent-table.tsx` takes the proto `Agent[]` today. That message holds the
  instructions, the tools and the egress domains of an agent. The agents migration makes a view type,
  and adds a test: the HTML of the agents list does not contain the instructions of an agent.
- The README section and each migration issue state this rule.

**Empty and end states.**

- The `toolbar` and the pager always render, also with no rows.
- With no rows and an `empty` prop, the table shows `EmptyState` and no `<table>`.
- With no rows and no `empty` prop, the table renders nothing but the toolbar and the pager.
  `invited-section.tsx` uses this form.
- In server mode with no rows and a `previousHref`, the page is after the end of the list. The table
  then shows the text "No more rows." and the pager, not the `empty` state.
- In complete mode, when the text filter matches no row, the table shows "Nothing matches this filter."
  with the same heading level, and keeps the filter input.

### 5. Behaviour in complete mode with `truncated: false` **[P5]**

**The pipeline.** The layer gives the rows of a page in this order. The builder decides which steps the
library does and which steps `view.ts` does. The result must be this one:

1. Filter the rows with the text filter.
2. Sort the rows.
3. Without grouping: cut the page. The work ends here.
4. With grouping: make the groups. The groups are in the order of their first row in the sorted list,
   so a sort also orders the groups. The rows of a group keep the sorted order.
5. With grouping, the table has no pages **[Call]**. It shows all groups. The user closes groups to
   make the table shorter. A complete list is at most the cut limit of its server, about 1,000 rows.

**Sort.** It keeps the rules of `useTableView`, so a migrated table does not change:

- The first render keeps the order of the server. Equal rows keep it too.
- The first click on a header sorts ascending, for text and for numbers. The next click sorts
  descending. There is no third state, and a click with the Shift key does the same as a click.
- One column sorts at a time.
- Text compares with `Intl.Collator('en', { numeric: true, sensitivity: 'base' })`. Two numbers compare
  as numbers. `null`, `undefined` and an empty text are last in both directions. The empty text is a
  difference from `useTableView` on purpose: an absent proto3 text is `''`, and a grouping already
  shows it as "None" (decided in the whole-branch review, 2026-12-30).
- The text filter reads visible columns only. A column that `columnVisible` hides gives no match, and
  the input shows only when a visible column has `filter: true` (same review).
- A date column gives its ISO text or its number as the value, never the visible text.

**Filter.**

- The filter text of a row is the `filterText` of each column with `filter: true`, joined with a space.
  A row matches when this text contains the trimmed input, with no difference between capital and small
  letters. So an input can span two columns, as in the gateway today.
- A column counts for the filter whatever the type of its value in the first row.
- The input follows the rules of `TableFilter`: it is absent while the table has `FILTER_MIN_ROWS` (10)
  rows or fewer and the value is empty. After it showed, it stays. It is absent when no column has
  `filter: true`.
- A live region gives the count, for example "4 of 31 match".

**Grouping.**

- A select control above the table groups by one column, or by none. It lists the columns with
  `group: true`. It is absent when no column has it, or when the table has fewer than 2 rows.
- Each group has a header row with the column name, the label of the value and the row count of the
  group after the filter, for example "Role: Admin (3)".
- The user can close and open a group. The layer keeps the set of closed groups, by column and value.
  So a new group is open, and a closed group stays closed after a change of the filter or of the rows.
- A change of the group column opens all groups.
- A group with no matching row is absent.
- There is no aggregation of a column in a group in this version.

**Pagination.**

- The page size is 50 by default, like the server lists.
- The footer is absent when the rows fit on one page, and when a grouping is active.
- The footer has the buttons "Previous" and "Next" and the text "Page 2 of 5". It has the same position
  and look as the `Pager` in server mode.
- At the first page, "Previous" has `aria-disabled="true"` and does nothing. "Next" does the same at the
  last page. The buttons do not go away and do not get `disabled`, so the focus stays.
- The page text is in a live region.
- A change of the sort or the filter goes to page 1.
- New rows do not change the page. If the current page no longer exists, the table shows the last page.

**State.** The state is in the browser and not in the URL. A reload removes it. The state stays when new
rows arrive after a Server Action. A caller can pass a new `rows` array on each render with no render
loop.

### 6. Markup and accessibility **[P6]**

- The table is a native `<table>` in the scroll container of the `Table` primitive. It has no
  `role="grid"` and no `role="treegrid"`, because those roles need arrow-key navigation.
- `label` becomes `aria-label`, and `labelledBy` becomes `aria-labelledby`. With a `caption`, the
  `<caption>` is the name.
- A sortable header holds a `<button>` with the column name. The `<th>` of the sorted column has
  `aria-sort`. No other header has it. The arrow is hidden from assistive technology. This is the
  markup of `SortableTableHead` today.
- A column with `headerHidden` has its name in a `sr-only` span.
- **Bodies.**
  - A table with no grouping and no `detail` has one `<tbody>`, as today.
  - A grouped table has one `<tbody>` for each group. Its first row is the group header: one
    `<th scope="rowgroup">` with `colSpan` of all columns, with a `<button>` with `aria-expanded`.
  - A table with `detail` has one `<tbody>` for each record: the row, then one `<tr>` with one
    `<td colSpan>`. `recordProps` gives the attributes of this `<tbody>`. In such a table, a group
    header is alone in its own `<tbody>`, and its `<th>` has no `scope`.
  - The last row of each `<tbody>` keeps its border when a table has more than one `<tbody>`. The
    primitive removes that border today.
- Each layer test runs axe.

**Markup that changes on purpose:** the place of the pager (section 4), and one `<tbody>` for each
record in the dead-letter table, which has one `<tbody>` today.

### 7. The old table tools **[P7]**

`useTableView`, `SortableTableHead`, `TableFilter` and `FILTER_MIN_ROWS` stay in the root export until
the gateway tables move. After pull request 1, only the gateway uses `useTableView` and `TableFilter`.
The table layer itself imports `SortableTableHead` and `FILTER_MIN_ROWS` from `UI/src/components/`.
The gateway pull request removes `useTableView` and `TableFilter`, their tests, the lines of the four
names in `exports.test.ts`, and the README section "Sort and filter". It moves `SortableTableHead` and
`FILTER_MIN_ROWS` into `UI/src/data-table/` and removes them from the root export only.
`Pager` stays: server mode uses it, and `timer-panel.tsx` uses it for a list that is not a table.

`pagerFooter`, `listPager` and the two `offsetPagerHrefs` helpers stay in the consoles. They build
hrefs, and the hrefs are the input of server mode. Each migration pull request changes its helper so
that it returns the `pager` value of `mode`, and removes a helper that has no more user.

### 8. Guards **[P8]**

- **(a) No import of the library outside `UI/src/data-table/`.** A new custom rule
  `paigasus/no-table-library-import` in `CFG/src/eslint.mjs`, registered in `paigasusPlugin`.
  `libraryRules` holds its block, with `files: ['{apps,packages}/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}']`
  and `ignores: ['packages/paigasus-ui/src/data-table/**']`. It reports `@tanstack/react-table`,
  `@tanstack/table-core` and their subpaths: static, type-only and dynamic imports, and re-exports. So
  the tests of the layer do not import the library.
- **(b) The root reaches no table layer file.** A test follows the relative imports from
  `UI/src/index.ts` and fails when it reaches `src/data-table/`.
- **(c) The public surface is a fixed list.** A test compares the runtime exports of
  `UI/src/data-table/index.ts` with the list `['DataTable', 'defineDataTable']`. The layer exports no
  hook of the library. This guard differs from the chart layer on purpose: the column helper has library
  types, because the user chose approach 1.
- **(d) No browser sort on a partial list.** A test renders one definition with `sort`, `filter` and
  `group` columns three times. In server mode, and in complete mode with `truncated: true`, it asserts
  that no header button, no filter input and no group control exists, and that the row order is the
  input order. The negative control is the same definition in complete mode with `truncated: false`:
  the three controls must exist.
- **(e) The `'use client'` rule of section 2.** A test reads each file in `UI/src/data-table/`. Each one
  starts with the directive, but `index.ts` and `types.ts` do not have it.
- **(f) No second way, in the gateway pull request.** When the last table moved, a lint rule refuses an
  import of `Table`, `TableHeader`, `TableBody`, `TableRow`, `TableHead` and `TableCell` from
  `@paigasus/ui` in `ts/apps/**`.

Each guard has a negative control: a fixture that breaks the rule and must fail.

### 9. The proof in pull request 1 **[P9]**

Pull request 1 moves three tables. Each one proves a different part:

| Table | Mode | Proves |
|---|---|---|
| `AG` `memory-files.tsx` | complete, `truncated: false` | A client parent with callbacks in `context`: sort, text filter, a row button with `aria-current`, `cellProps` (`break-all`), two empty states |
| `IAM` `invited-section.tsx` | complete, `truncated: invites.truncated` | Grouping by Role and by Status, `groupValue` and `groupLabel`, row actions with the one `ConfirmDialog` of the parent, `labelledBy`, no `empty` prop |
| `IAM` `orgs/page.tsx` | server | A server page: the definition crosses the boundary in a production build, offset paging, a name link, the empty state, the end state |

**Controls of a moved table [Call].** The user wants uniform tables. So a complete table gets `sort` on
each column that has a value, `filter` on each text column, and `group` on each column with few
different values. For the three tables:

- `memory-files`: sort on Path and Size, filter on Path, no group column.
- `invited-section`: sort on Email, Role and Status, group on Role and Status. It gets no text filter,
  because the "Search members" form above it already filters the invites on the server.
- `orgs/page.tsx`: no control, because it is in server mode.

The other 19 tables move in the later pull requests.

## Costs and risks

| Cost or risk | What is known | Answer |
|---|---|---|
| Page weight | Not measured. The documents give about 5 kB for a table with sort only **[Docs]** | Pull request 1 reports the gzip difference of a console page before and after, with the method of the chart design |
| Library types in the console code | A major upgrade can change column syntax in about 20 files | The user accepted this with approach 1. The option table of section 3 keeps the surface small |
| The definition object across the server boundary | **[Not run]** | The `orgs/page.tsx` migration is the proof. If it fails, the fallback is one client component for each table that calls `DataTable`. The definition format stays |
| Row data in the page payload | A field that no column shows can leave the server | The rule "Rows" in section 4, and the test of the agents list |
| Young major version | 9.0.0 is from August 2026. 9.3.5 to 9.3.8 came in four days | Exact pin, own update group, one owner directory |
| Many tests assert on markup | The test ids and roles are listed in "Current state" | `rowProps`, `recordProps` and `cellProps` keep the ids. Each migration pull request runs the unit, integration and e2e tests of its console, and lists each test that it changes |
| A grouped table has no pages | A grouped list of 1,000 rows renders 1,000 rows | Accepted. The user can close groups |
| A browser search (Ctrl+F) finds only the rows of one page | A complete table with more than 50 rows has pages now. Today it shows all rows | Accepted. The text filter reads all rows |
| A server-paged table looks less capable than a complete table | The user accepted this until SMA-1134 | The README says why |
| The merge with PR 799 | Both add `libraryRules` | "The base" |

## Test plan

In jsdom, in `paigasus-ui` (`UI/tests/data-table/`):

- Complete mode: each rule of section 5, one test for each bullet. This includes: `null` last in both
  directions, ascending first for a number column, no third sort state, a Shift click, a filter on a
  column whose first value is `null`, a filter that spans two columns, the page that stays with new
  rows, and a new `rows` array on each render.
- Grouping: the group order with and without a sort, the count with a filter, closed groups after a
  change of the filter and of the rows, a new group that is open, a change of the group column, and no
  pager with a grouping.
- Guard (d) for the three forms of `mode`.
- Server mode: the pager with each combination of hrefs, `pager: null`, and the end state.
- The definition: `rowProps`, `recordProps`, `detail`, `cellProps`, `rowHeader`, `columnVisible` (also
  for the column that sorts or groups), `headerHidden`, `align`, and a new `context` with the same rows.
  A fixture that copies the dead-letter table tests `detail`, `caption` and a cursor pager, because no
  table of pull request 1 uses them.
- A sort with no grouping keeps the DOM node of each row.
- Markup: section 6, and axe for each mode, with groups and with `detail`.
- The server: `renderToString` gives the table, and hydration gives no error.
- A cell value with HTML text stays text.
- Guards (b), (c) and (e), each with a negative control.

In `paigasus-next-config`: the new rule with each import form, allowed and refused, for an app, a
package, a test file and `src/data-table/`. One test pins the spread of `libraryRules` in
`ts/eslint.config.js`.

In the consoles:

- The tests of the three moved tables pass. A test changes only where it asserts on markup that this
  design changes on purpose. The pull request lists each such change.
- Known changes: `IAM/tests/unit/list-pages.test.tsx` "puts the pager in the card footer" (the pager
  moves), and the assertions of `IAM/tests/unit/invited-section.test.tsx` and
  `AG/tests/unit/memory-files.test.tsx` on the header markup, if the layer cannot keep it exactly.
- `list-pages.test.tsx` keeps its assertion that the empty state has heading level 3.

Browser:

- The production-build e2e test `IAM/tests/e2e/forbidden.spec.ts` (R6) renders a row of "All
  organizations". It gets one more assertion: the page hydrates with no console error, and the name
  link works after hydration. This is the proof of the server boundary.
- The e2e tests of `iam-console` and `agents-console` that touch the three tables, with
  `AG/tests/e2e/layout.spec.ts` for the width of the memory table.
- The pull request gets screenshots of each table in light and dark, and of a grouped table at 420
  pixels wide.

**Not covered:** a real screen reader, Safari and Firefox.

## Rollout

1. **SMA-1133, the layer and three tables:** the dependency, the Dependabot group, the layer,
   the guards (a) to (e), the README section, and the tables of section 9.
2. **agents-console:** the 6 server-paged tables, with the view type for the agents list.
3. **iam-console:** the 6 server-paged tables that remain.
4. **gateway-console:** the 5 complete tables and the 2 server-paged tables. It removes the old table
   tools (section 7).
5. **Guard (f)**, in the pull request of step 2, 3 or 4 that merges last.

Pull requests 2 to 4 can merge in any order after number 1. Each one gets its own Linear issue, made
when pull request 1 merges. Each issue has a table that maps its tables to the API of sections 3 and 4.
If a table does not fit, the issue names the option that the layer needs. The gateway model tables
(one `<tbody>` for each record, state in a row) are the hardest case, and their issue checks them
first. The issues have no parent issue, because Linear closes a parent on the first pull request that
names it.

## Designed and not planned

- **Server sort (SMA-1134).** `mode.kind: 'server'` gets an optional `sort` key with the current column,
  the direction, and one href for each sortable column. A sortable header then renders a link, not a
  button. All of it is plain data, so a server page can pass it.
- **Column filter.** A column option `filter: 'select'` with a list of values.
- **Drag and drop.** `rowId` is required in each definition, so the rows have stable ids. A drag and
  drop step disables itself while a sort or a grouping is active.
- **Aggregation in a group row.**

## Left to the builder

- The exact TanStack calls: the feature list in `features.ts`, the shape of `createTableHook`, and which
  steps of the pipeline the library does. The builder reads the version 9 documents first. This design
  fixes the public surface and the behaviour, not the internal calls.
- The TypeScript signatures, within the option tables of section 3.
- How the layer holds its state (TanStack Store atoms, or React state).
- The names of the internal part files.
- The exact text of the group control, within section 5.
- Version 9.3.8 or a newer one that is more than 24 hours old.

## Review record

The reviewer check gave 6 questions. The adversarial challenge gave 4 blockers, 8 major findings, 10
minor findings and 4 questions. Its verdict was "needs rework". All findings are in this revision, with
these notes:

| Finding | Result |
|---|---|
| B1, files without `'use client'` | Section 2, guard (e) |
| B2, one value for sort, group and filter | `groupValue`, `groupLabel`, `filterText`. The sample uses the real row type |
| B3, grouping with pages | The pipeline of section 5. A grouped table has no pages |
| B4, the place of the pager | In the table footer. The README rule changes |
| M1, row data in the payload | "Rows" in section 4 |
| M2, a cut list in complete mode | `truncated` is required. The labels are in the complete form |
| M3, `context` | Section 3 |
| M4, cell and record markup | `cellProps`, `rowHeader`, `recordProps`. The full map of the 19 later tables is in their issues, not here |
| M5, empty state | Section 4, "Empty and end states" |
| M6, the type of `col` | The option table is fixed. The signatures are the first task, with a stop rule |
| M7, rows that mount again | The state rule of section 3, and a test |
| M8, library defaults | Required behaviours with tests. Not checked against version 9 |
| m1 to m10 | All included. m3 changed "The base": the work does not wait for PR 799 |
| Question: a second search input for invites | No text filter for that table |
| Question: group control with one row | Absent below 2 rows |
| Question: 50 rows a page and the browser search | Accepted, in "Costs and risks" |
| Question: a cut list with no pages | A cut list has pages now, through `truncated` |
