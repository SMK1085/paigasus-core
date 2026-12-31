# SMA-1138: gateway-console tables on the DataTable layer, and removal of the old table tools

- **Issue:** SMA-1138. It is step 4, the last step, of the rollout in
  `docs/superpowers/specs/2026-12-30-sma-1133-ui-data-table-design.md` ("the layer design").
- **Base:** `main` at `51f9ce04d` (SMA-1137 merged).
- **Marks:** **[Fact]** was read in the code at the base. **[Issue]** is a requirement of the issue or
  of the layer design. **[Call]** is a decision of this document that the user did not make.
- **Short paths:** `GW` = `ts/apps/gateway-console`, `AG` = `ts/apps/agents-console`,
  `UI` = `ts/packages/paigasus-ui`, `CFG` = `ts/packages/paigasus-next-config`.

## Intent

The user wants one uniform table in all consoles, with sort, filter, grouping and pages. Two consoles
use the layer. The gateway console is the last one. When it moves, the old table tools have no user,
so this pull request removes them and adds the guard that stops a second way to build a table.

## Goals

1. The 7 tables of `GW` render through `DataTable` of `@paigasus/ui/data-table`.
2. `useTableView` and `TableFilter` do not exist in the repository.
3. `SortableTableHead` and `FILTER_MIN_ROWS` are private parts of `UI/src/data-table/`.
4. A lint rule refuses the `Table` primitives of `@paigasus/ui` in `ts/apps/**` (guard (f)).
5. The six table components of `AG` require their `pager` prop.

## Non-goals

- No server sort, server filter or new paging API (SMA-1134).
- No change to a loader, a view type, a Server Action or a permission check of `GW`.
- No change to `KeyPanel`, `ModelPanel`, `GrantPanel` or `ServiceAccountFrame` but the props that they
  pass to a table, and the two focus repairs of section 3.
- No change to the layer API. If a table does not fit the API, the builder stops and reports it.
- The `Table` primitives stay in the root export of `@paigasus/ui`. The layer itself uses them.
- No shared home for the three copies of the client import guard (section 9).

## Anti-goals

- A table that sorts, filters or groups a list that the server cut.
- A control of a record (Test, Edit, Grants, Revoke) that loses its record after a sort.
- A deleted test of an old tool whose behaviour the layer keeps, with no layer test for that behaviour.
- A Server Action that a table definition file imports.

## Current state [Fact]

All four table files are `'use client'` modules in `GW/app/_components/`. No server module renders a
table primitive. So no definition crosses the server boundary in this console.

| # | Table (test id) | File | Rows | Today |
|---|---|---|---|---|
| 1 | Vendor keys (`model-key-row`) | `model-sections.tsx` `KeysSection` | `KeyRow[]`, complete | `useTableView`, `TableFilter`; one `<tbody>` for each record; detail area with base URL and controls of `KeyPanel` |
| 2 | Models (`model-row`) | `model-sections.tsx` `ModelsSection` | `ModelRowView[]`, complete | Same tools; detail area on each record: prices, limits, grant count, controls of `ModelPanel`, and `GrantPanel` when open |
| 3 | Granted (`granted-row`) | `model-sections.tsx` `GrantedSection` | `GrantedRow[]`, complete | Same tools; one `<tbody>` for each record, no detail |
| 4 | Available (`available-row`) | `model-sections.tsx` `AvailableSection` | `AvailableRow[]`, complete | Same as 3 |
| 5 | People (`people-holder-row`) | `people-model-access-section.tsx` | `HolderRowView[]`, at most 1000; flag `grantsTruncated` | `useTableView`, `TableFilter`, both off when the list is cut |
| 6 | Service accounts (`sa-row`) | `service-account-section.tsx` | one page of 50, offset `saOffset` | `Pager` in the `footer` of the `SectionCard` |
| 7 | API keys (`api-key-row`) | `service-account-panel.tsx` `KeysList` | one page of 50, offset `keyOffset` | `Pager` inline below the table |

- The model lists have no paging and no cut flag (`GW/app/(console)/models/load.ts`).
- An empty model section shows one paragraph with no heading, on purpose (`model-sections.tsx:25-28`).
  A test asserts that an empty section has no heading.
- The controls of a key or a model are closures that `KeyPanel` and `ModelPanel` make. They pass them
  after hydration. The panels hold the state: test results by key id, and the one model whose grants
  are open. `GrantPanel` holds its own state and loads its list in an effect.
- Outside `UI`, only `model-sections.tsx` and `people-model-access-section.tsx` import the old tools.
  Only the four files above import the `Table` primitives in `ts/apps/**`.
- `UI` is private (`"private": true`, version `0.0.0`). A removed root export breaks no published
  package.
- `timer-panel.tsx` is in `AG`, not in `GW`. It keeps `Pager`.
- `GW` has no `tests/e2e/tables.spec.ts` and no `client-action-imports.test.ts`. `AG` and
  `ts/apps/iam-console` have both.

## Constraints

- The rules of a definition file in the layer design, section 3: one client file for each table, no
  import of a Server Action, only types from a `server-only` module, state in the parent.
- `gateway-console-ts:test-e2e` needs Docker.
- The surface test of the layer (`UI/tests/data-table/surface.test.ts`): each file in
  `UI/src/data-table/` but `index.ts` and `types.ts` starts with `'use client'`; the runtime exports
  are `DataTable` and `defineDataTable` only; the root export reaches no file of the folder.
- `repo:affected-smoke` anchors a case on `UI/src/components/table.tsx`. That file does not move.

## Approaches

The hard case is the four model tables: one `<tbody>` for each record, a detail area, and controls with
state.

1. **Use the layer as it is. [Chosen, Call]** `detail` gives the detail area and `recordProps` gives
   the attributes of the `<tbody>`. The controls arrive through `context`, as callbacks of a client
   parent (the layer design allows this, section 3). Cost: the layer mounts a record again in some
   cases, so an open `GrantPanel` loads its list again. Section 3 lists the cases, the two repairs and
   the two other ways to solve this.
2. **Add an option to the layer** that keeps a detail area mounted across pages and groups. Not chosen:
   no table needs it for correct data, and it is a new API with its own tests.
3. **Keep the model tables on the primitives.** Not chosen: goal 1 and guard (f) fail.

For the file layout: one definition file for each table, as in the other consoles **[Chosen]**, or four
definitions in `model-sections.tsx`. The layer design states the first form as the rule.

## Design

### 1. Files [Call]

New definition files in `GW/app/_components/`, each a `'use client'` module with one export:

| File | Export | Row type | Context |
|---|---|---|---|
| `model-key-table.tsx` | `modelKeyTable` | `KeyRow` | `{ showUsedBy: boolean; controls?: (row: KeyRow) => ReactNode }` |
| `model-table.tsx` | `modelTable` | `ModelRowView` | `{ controls?: (row: ModelRowView) => ReactNode }` |
| `granted-model-table.tsx` | `grantedModelTable` | `GrantedRow` | none |
| `available-model-table.tsx` | `availableModelTable` | `AvailableRow` | none |
| `people-holder-table.tsx` | `peopleHolderTable` | `HolderRowView` | `{ canRevoke: boolean; busy: boolean; onRevoke: (row, button) => void }` |
| `service-account-table.tsx` | `serviceAccountTable` | `ServiceAccountRowView` | `{ selectedId: string \| null; selectHref: (id: string) => string }` |
| `api-key-table.tsx` | `apiKeyTable` | `ApiKeyRowView` | `{ showTools: boolean; toolsHref: (id: string) => string; saPrn: string; disabled: boolean; onRevoke?: (...) => void }` |

- The context shapes are a start. The builder can rename or add a field, and keeps two rules. First:
  plain values and callbacks of the client parent, no Server Action object. Second: each value that a
  cell or a button gets today, it gets after the move. An example is `disabled` of `RevokeKeyButton`
  (`service-account-panel.tsx:250`): each submit is disabled while an action of the frame runs.
- `model-sections.tsx` keeps the four section components with their props of today. So
  `models/block.tsx`, `KeyPanel` and `ModelPanel` do not change their calls. Each section renders its
  `Empty` paragraph for no rows, and one `DataTable` for one row or more.
- The helpers that a definition and a section share (`providerText`, `statusText`, `plural`, `count`,
  `priceLine`) move to one module with no directive next to them. The row types already are plain view
  types, so no new view type is necessary.

### 2. Modes and controls

Rule of the layer design, section 9 **[Issue]**: a complete table gets `sort` on each column that has a
value, `filter` on each text column, and `group` on each column with few different values.

| Table | Mode | Sort | Filter | Group |
|---|---|---|---|---|
| Vendor keys | complete, `truncated: false`, no pages | Name, Provider, Status, Used by | Name, Provider | Provider, Status |
| Models | complete, `truncated: false`, no pages | Name, Provider, Vendor model, API, Key, Status | Name, Provider, Vendor model | Provider, API, Key, Status |
| Granted | complete, `truncated: false`, no pages | Name, Provider, Owner, Status | Name, Provider, Owner | Provider, Owner, Status |
| Available | complete, `truncated: false`, no pages | Name, Provider, Owner | Name, Provider, Owner | Provider, Owner |
| People | complete, `truncated: view.grantsTruncated`, no pages | Person, Membership | Person | Membership |
| Service accounts | server | none | none | none |
| API keys | server | none | none | none |

- **No pages [Call].** Each complete table sets `pageSize` so that all rows are on one page, as
  SMA-1137 decided for the IAM console (`pageSize: LIST_ROW_CAP`). The people table uses
  `LIST_ROW_CAP` (1000) of its loader. The model tables use the number of rows, because their lists
  have no cap. Reasons: today all rows show; a cut people list has no sort and no filter, so 20 pages
  of it are hard to search; and a sort above 50 rows would move a record off its page.
- The sort and filter columns of today stay. New are: sort on API (models) and on Membership (people),
  and all group columns **[Call]**.
- The filter columns stay as today **[Call]**. API, Key and Status have few different values. The
  grouping serves them better than a text filter.
- Each complete table sets `groupLabel` **[Call]**, because the Models page has up to four tables:
  "Group keys by", "Group models by", "Group granted models by", "Group available models by", "Group
  people by".
- The column "Key" of the vendor keys ("ends in 1a2b") gets no sort **[Call]**. Its value is the end
  of a secret, and an order by it has no use.
- Each accessor gives a text (the provider label, the status text), a number (`usedBy.length`) or
  `null`. No accessor gives a `Date`, an object, or text and numbers mixed. The builder checks this
  for each column **[Issue]**.
- Membership has the sort values "Member", "Not a member" and `null`. `null` is for a member list that
  the server cut, and it sorts last. The cell stays as today: only the badge "Not a member".
- The layer always writes "None" for a `null` or empty group value. "Membership: None" and "Status:
  None" would read as a fact, and the true meaning is "not known". So these two columns set
  `groupValue`: it gives the text "Not known" in that case **[Call]**. "Provider: None" and "Key: None"
  are correct as they are.
- The filter labels stay: "Filter keys", "Filter models", "Filter granted models", "Filter available
  models", "Filter people".

### 3. The model tables

- `modelKeyTable` and `modelTable` have `detail` and `recordProps`. `recordProps` gives
  `data-testid="model-key-row"` and `"model-row"` on the `<tbody>`, as today.
- `detail` of a key returns `null` when the key has no base URL and `context.controls` gives nothing.
  `detail` of a model always returns the price and limit line, then `context.controls?.(row)`.
- The column "Used by" uses `columnVisible`: it shows only with `context.showUsedBy`.
- `grantedModelTable` and `availableModelTable` have no `detail`. Their test id moves from the
  `<tbody>` to the `<tr>` (`rowProps`), and all records share one `<tbody>` **[Call]**. A `detail`
  with no content, only to keep a `<tbody>`, is not correct use of the layer.
- The row id is `row.id` (keys, models), `row.modelId` (granted) and `row.name` (available), as the
  React keys of today. For the other tables it is `row.grantId` (people), `row.prn` (service accounts)
  and `row.id` (API keys). The `id` of a service account can be `null`, so it is not the row id, and a
  row with no id is never the selected row and has no "Select" link, as today.
- The name column has `rowHeader: true`. Each cell keeps `wrap-anywhere` through `cellProps`. The base
  URL keeps `break-all`.
- **State of a record.** The table has no pages, so a sort keeps the DOM of each record: the key is
  the row id. A test result and an open `GrantPanel` stay after a sort, as today.
- **When a record mounts again.** The layer design says that a detail area holds no state that must
  stay after a change of the grouping or the filter. `KeyPanel` and `ModelPanel` follow this: they
  hold the test results and the id of the open model. `GrantPanel` does not: it holds its list, its
  inputs and its result message. The layer mounts a record again in these cases:
  1. The filter hides the record and shows it again. This case exists today.
  2. The person changes the "Group by" control.
  3. The person closes and opens the group of the record.
  4. The table is grouped by Status, Provider, API or Key, and a write (Disable, Enable, Edit) moves
     the record to a different group. If the person closed that group before, the record is not
     visible until the person opens the group.
- **What happens then, with no repair [Fact]:** the open `GrantPanel` loads its list again and loses
  an input that is not saved and its result message. It also takes the focus from the control that
  the person uses (`grant-panel.tsx:142-145` asks for the focus on each mount). "Close" then loses
  the focus, because `model-panel.tsx` holds the "Grants" button of before the mount.
- **Two repairs in this pull request [Call].**
  1. `GrantPanel` takes the focus only on the mount that follows the click of the person on "Grants".
     A later mount of the same open panel does not move the focus.
  2. "Close" puts the focus on the "Grants" button of the model that is in the document at that time.
- **Accepted [Call]:** in cases 2 to 4 the panel loads its list again and loses an input that is not
  saved, its result message, and the answer of a grant write that runs at that time. The model stays
  open. After a write of case 4, the focus goes where the panel code puts it today when the pressed
  button goes away.
- **Other ways, not chosen.** (a) No group column on the Models table: no new case, but this table then
  differs from all others. (b) `ModelPanel` renders the open `GrantPanel` below the table and not in
  the record: no case at all, but the panel is then not next to its model, and
  `playground-models.spec.ts` changes. The user decides between the three ways at the approval of this
  design (open question 2).
- A read-only viewer gets no `controls`. `models/block.tsx` renders the sections with plain data, as
  today.

### 4. The people table

- `PeopleModelAccessSection` stays the owner of the question state, the one `ConfirmDialog`, the toast
  and the refs. It passes `{ canRevoke, busy, onRevoke }` as `context`.
- The Revoke cell is a small component in the definition file. It keeps `useHydrated`, the
  `aria-label` "Revoke {prn}" and the call `onRevoke(row, button)`.
- `rowProps` gives `data-testid="people-holder-row"` and `data-principal`.
- `empty` is `{ title: 'No person holds model access.' }`. The two notes about a cut list and the
  `GrantForm` stay below the table.

### 5. The service-account tables

- Both use server mode. `pager` is the value that `offsetPagerHrefs` builds today, with the labels
  "Service account pages" and "API key pages" and `prefetch: false`. It is `null` when both hrefs are
  `null`.
- **The pager of the service accounts moves** from the `footer` of the `SectionCard` to the table
  (rule of the layer design, section 4). The card then has no footer.
- `rowProps` gives the test ids, `data-selected` (service accounts) and `data-status` (API keys).
- The column "Tools" of the API keys uses `columnVisible` with `context.showTools`. The parent computes
  it: some row has `tools`.
- The Revoke button of an API key stays a component that calls the callback of the frame.
- `empty` is "No service accounts yet" and "No API keys yet". At a later offset with no rows, the layer
  shows "No more rows." and the pager. Today that state shows a table with a header and no row.
- The name of a service account and the prefix of an API key become row headers **[Call]**, as in the
  other tables of the rollout.
- The `hidden` and `error` states of the API key list, the heading "API keys" and the
  `KeyToolsSection` stay outside the table, as today.

### 6. Names [Call]

No table has an accessible name today. Each `DataTable` gets `label`: "Vendor keys", "Models",
"Granted models", "Available models", "People with model access", "Service accounts", "API keys".
If a card title differs in a word, the builder uses the words of the card title.

### 7. The old table tools [Issue]

- Delete `UI/src/lib/use-table-view.ts` and `UI/src/components/table-filter.tsx`.
- Move `UI/src/components/sortable-table-head.tsx` to `UI/src/data-table/sortable-head.tsx`, with the
  `'use client'` directive that the surface test requires. `FILTER_MIN_ROWS` becomes a constant of
  `UI/src/data-table/toolbar.tsx`. `data-table/index.ts` exports neither.
- Remove lines 38 to 40 of `UI/src/index.ts` (the four names and their types) and the four lines in
  `UI/tests/exports.test.ts`.
- `UI/tests/table-tools.test.tsx` goes away. The tests of `SortableTableHead` move to
  `UI/tests/data-table/`. For each other test of that file, the plan names the layer test that covers
  the same behaviour, or adds one. Two differences are on purpose and get no test: an empty text sorts
  last, and the count text is "N of M match".
- `UI/README.md`: remove the section "Sort and filter" and the table row of the three names. Correct
  the two other places that name the old tools (the sort note in "Tables" and the note on
  `FILTER_MIN_ROWS`).
- The comments in `data-table/sort.ts` and `data-table/toolbar.tsx` that name the old tools get new
  words, because the tools are gone.
- `UI/tests/exports.test.ts` asserts that the four names are absent from the root export.
- `MODELS_COPY.noMatch` (`GW/app/(console)/models/copy.ts`) and `noMatch` of
  `people-model-access/view.ts` lose their only user and go away.
- `docs/ops/RUNBOOK-containers.md:569-572` says that the gateway console has no table hydration test.
  That sentence gets the new fact.
- `Pager` stays in the root export.
- Documents under `docs/superpowers/` of earlier issues keep their text. They are a record.

### 8. Guard (f) [Issue]

Pull requests 816 and 823 are merged, so this pull request is the last of the three. It adds the rule.

- A new custom rule `paigasus/no-table-primitive-import` in `CFG/src/eslint.mjs`, registered in
  `paigasusPlugin` and with a block in `libraryRules`: `files: ['apps/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}']`,
  no `ignores`. It covers the tests of an app too. Two tests in `CFG/tests/boundaries.test.ts`
  (`:362-368`, `:404-409`) compare `files` and `ignores` of each `libraryRules` entry with the shipped
  config. They change so that they compare `ignores` only for an entry that has it.
- It reports, for the source `@paigasus/ui` (the root only):
  - a named import or a named re-export of `Table`, `TableHeader`, `TableBody`, `TableRow`,
    `TableHead` or `TableCell`, also with `as` and as a type;
  - `import * as` and `export *` **[Call]**, because they give the six names with no name in the
    source. No app has such a line today;
  - the type form `import('@paigasus/ui').Table`, as the two library rules do for `TSImportType`.
- The message names `DataTable` of `@paigasus/ui/data-table`.
- A test in `CFG/tests/` reads `UI/src/components/table.tsx` as text and compares its exported
  function names with the six names of the rule. `CFG` has no dependency on React, so the test does
  not import the file. `CFG/moon.yml` gets that file as an input of `test`, or an edit of the file
  gives a cached pass. `ci/affected-graph/run.sh:506-507` holds the exact set of targets for an edit
  of that file, so `paigasus-next-config-ts:test` goes into that set, and `repo:affected-smoke` runs
  under `/bin/bash` 3.2 before the push.
- Tests in the layout of `CFG/tests/no-table-library-import.test.ts`: valid and invalid cases with
  `RuleTester`, a probe through `libraryRules` for the scope (an app file fails, a `packages/` file
  passes), and the probe through the real config in `CFG/tests/boundaries.test.ts`.
- **Known limits:** the rule does not see `require()`, a dynamic `import('@paigasus/ui')` (tests of
  two apps use it for other names), or a raw `<table>` element.

### 9. Guards in the gateway console

- **Hydration [Issue].** A new `GW/tests/e2e/tables.spec.ts`, in the form of the same file in `AG`.
  It opens each page with one of the 7 tables in the production build, with a `pageerror` listener and
  a console-error listener, waits for hydration, and asserts no error and one row or more of each test
  id, and 2 rows or more for a complete table, so that the group control hydrates too. Its title has
  the next free row id (R46 at the base). The id goes into `ROWS` of `GW/tests/unit/e2e-rows.test.ts`
  and into the row list of `GW/README.md`, with a negative control as in SMA-1137. The e2e world has
  no person who holds model access today (`GW/tests/e2e/support/world.ts`). That seed is a task of the
  plan. All 7 tables are in the test, with no exception.
- **Client imports [Call].** A new `GW/tests/unit/client-action-imports.test.ts`, a port of the test of
  `ts/apps/iam-console` (it follows relative paths, the `@/` alias and a dynamic `import()` with one
  string). It fails when a client module of `GW` reaches a `'use server'` file or a `server-only`
  module by a value import. It has a negative control. This is the third copy of this test. One shared
  home is a later cleanup and not part of this issue.

### 10. The `pager` prop in `AG` [Call, from the review of SMA-1137]

`AgentTable`, `ExternalAgentTable`, `AttentionTable`, `EventTable`, `InboxTable` and `RunTable` take
`pager?: PagerProps | null` with the default `null`. Each production call passes it. The prop becomes
required, with no default, as `DeadLetterTable` in the IAM console. So a new page cannot leave out the
pager without a type error. About 20 test call sites in `AG/tests/unit/console-tables.test.tsx` and
`agent-definition.test.tsx` leave it out, and they pass `pager={null}` after the change. The two tests
"has no pager by default" assert the default that goes away, so they go away. Nothing that a user sees
changes.

The user did not confirm this point in words. It is here because the user asked for a suggestion and
did not object. Approval of this design confirms it.

### 11. Changes that a user sees

1. Each complete table with 2 rows or more has a group control, for example "Group models by".
2. A complete table has no pages, as today.
3. The count text of the filter is "4 of 31 match". It was "4 of 31 shown".
4. An empty value sorts last in both directions. Today an empty provider sorts first when ascending.
5. The models table sorts by API. The people table sorts by Membership.
6. The pager of the service accounts is below the table, not in the card footer.
7. A page after the end of the service accounts or of the API keys shows "No more rows.".
8. Each table has an accessible name. The name of a service account and the prefix of an API key are
   row headers.
9. An open grants panel loads again in the cases 2 to 4 of section 3, and loses an input that is not
   saved.

The detail area and the borders of a record follow the layer. Small differences of spacing from today
are accepted **[Call]**. Nobody compares the pages in a browser in this issue, unless the user asks.

### 12. Data that goes to the browser [Fact]

No change. The four files are client modules today, so each row object already is in the page payload.
The definitions read only fields of the existing view types.

### 13. Tests

**Change on purpose.**

- `GW/tests/unit/model-sections.test.tsx`: `granted-row` and `available-row` are `<tr>` elements; the
  count text; the "no match" state keeps the search box (the layer does this).
- `GW/tests/unit/people-model-access-block.test.tsx`: a cut list has no search box, no sort button
  and no group control. The group control is a `<select>`, so `getByRole('combobox')` at lines 164,
  221, 225, 242 and 262 finds two elements. Those locators get the scope of the grant form.
- `GW/tests/unit/service-account-section.test.tsx` and `service-account-panel-tools.test.tsx`: the
  place of the pager; row headers.
- `GW/tests/integration/models-load.test.ts`: it counts test ids in static HTML and removes `<th>` by
  a regular expression. The builder checks it against the new markup.
- The `AG` tests of section 10.

**Must stay green with no change of intent.**

- A control state stays on its record after a sort (`model-sections.test.tsx:149-163`,
  `key-panel.test.tsx:900-918`).
- `model-row` and `model-key-row` are `<tbody>` elements.
- A read-only viewer has no control but the controls of the table itself. Several tests use
  `button:not(th button)`. The sort buttons and the group header buttons are in a `<th>`, and the
  tables have no page buttons. The builder keeps the intent of these tests and does not make them
  weaker.
- All e2e specs of `GW`: `models.spec.ts`, `playground-models.spec.ts` (it finds the grant panel in
  the `model-row` locator), `playground-people-model-access.spec.ts`, `service-accounts.spec.ts`,
  `key-tool-grants.spec.ts`.

**New.**

- For each definition: the columns, the mode and the context that the section passes. The builder
  decides if a spy on `DataTable` (as `tests/support/data-table-spy.ts` in the IAM console) or a real
  render is the better proof for a table.
- Models: an open grants panel stays mounted after a sort. After a change of the grouping the model
  is still open, the focus is still on the group control, and "Close" puts the focus on "Grants".
- People: `truncated: true` gives no sort, no filter and no group control.
- Service accounts and API keys: the end state "No more rows."; the Tools column is absent when no row
  has tools.
- Sections 7, 8 and 9.

## Known points of the layer

- An empty text sorts last, like `null`. The gateway tests must not depend on the old order.
- The filter reads visible columns only. "Used by" has no filter, so `columnVisible` does not change
  the filter.
- With `labelledBy`, the page navigation has the same name as the table. This design uses `label`.
- Each page with a first `DataTable` grows by about 20 kB gzip (number from SMA-1133, not measured
  again).
- A shared file with pull requests 813 and 814 (charts): `UI/README.md`. The session that merges
  second resolves a conflict.

## Blocked on the layer

Nothing is known. Two reviewers read the layer code for three uses: `detail` that returns `null` for
some records (`body.tsx:74-82`; an empty wrapper element is not `null`), `recordProps` with
`data-testid`, and `columnVisible` together with `detail` (the `colSpan` follows the visible columns).
The code supports them. Nobody ran them, so the builder still proves them first, with the vendor keys
table. A failure is a report to the user, not a change of the layer in this pull request.

## Costs and risks

- The model tables are the hardest case of the rollout. A wrong move breaks the controls of keys and
  models. The unit tests of the panels and the two playground e2e specs are the control.
- The removal of the old tools deletes tests. The mapping in section 7 is the control.
- The new lint rule runs on all apps. A wrong pattern fails `ts:lint` for all sessions after the merge.
  The probe through the real config is the control.
- The e2e tier needs Docker and about 46 specs. It is slow on this Mac.
- A merge freeze is active on `main` (library release 732). The pull request waits for its end.

## Rollout

One pull request, branch `feature/sma-1138-gateway-console-data-table`. Order of the work **[Call]**:

1. The three layer risks of "Blocked on the layer", with the vendor keys table.
2. The other six tables.
3. The gateway guards (section 9).
4. The old tools and guard (f) (sections 7 and 8). They come after the tables, because the rule and
   the removal fail while a gateway file uses the old parts.
5. The `pager` prop in `AG` (section 10).
6. README of `GW`: a short section on `DataTable` use, as in the other consoles.

The review loop after the pull request is the local `/code-review high`, at most 3 rounds, as the user
set for this session.

## Done when

- No file in `ts/apps/**` imports a `Table` primitive of `@paigasus/ui`, and `ts:lint` fails on a
  probe that does.
- `useTableView` and `TableFilter` do not exist in the repository outside `docs/`.
- `gateway-console-ts:test`, `:typecheck`, `:build`, `:test-e2e`, `agents-console-ts:test`,
  `:typecheck`, `paigasus-ui-ts:test`, `paigasus-next-config-ts:test`, `ts:lint` and `ts:fmt` pass.
- The pre-push graph of `CLAUDE.md` passes for the affected targets.
- `GW/tests/e2e/tables.spec.ts` shows each of the 7 tables in a production build with no hydration
  error.

## Left to the builder

- The exact field names of each `context`.
- The file name of the shared helper module of the model tables.
- Spy or real render for each new unit test.
- The worlds and seed data of `tables.spec.ts`.
- The words of the lint message.

## Decisions of the user (2026-12-31)

The user approved this design with the words "Models should be groupable by provider, otherwise
approved". So:

1. Section 10: the required `pager` prop in `AG` is part of this pull request.
2. Section 3: the Models table keeps its group columns, Provider included. The two focus repairs are
   the way for the open grants panel, and the accepted loss of section 3 stays.
3. Section 2: the column "Key" of the vendor keys gets no sort.

## Corrections from the plan (2026-12-31)

The plan writer read the code and found four points where this design was not exact. The plan is
right in each one:

- `LIST_ROW_CAP` of the people loader is in a `server-only` module. The client section cannot import
  it, so the people table uses the number of its rows as `pageSize`, as the model tables do.
- The cut flag of the people view is `view.flags.grantsTruncated`.
- The runbook sentence of section 7 is about the client import test, not about the hydration test.
- The name of the people table is its card title, "Model access for people".

## Corrections from the final review (2026-12-31)

Section 2 said that "Provider: None" and "Key: None" are correct as they are. This premise was false,
because the loader also gives `null` when the page does not know the value. A model always has a
`keyId`, but `keyName` is `null` when the page has no entry for that key, and `provider` is `null`
when no key and no available entry gives it. Now the groups "Provider" and "Key" show "Not known" for
a `null` value, in the model table and, for the provider, in the granted table. The group "API" of an
empty cell shows "Not known" for a value that this build does not know, or for a provider that is
`null` or `'unknown'`, and it shows "None" for an Anthropic model. The coordinator made this
decision, and the user has not approved it yet.

## Review record

**Builder check (2026-12-31).** It read the layer code for the three risky uses and found support
for each. It found three wrong statements, all corrected: a sort does not keep each record above 50
rows (now: no pages), a closed group removes its records, and a cut people list also gets pages.

**Challenge (2026-12-31): approve with changes.** 1 blocker, 5 major, 10 minor, 3 questions.

| Finding | Result |
|---|---|
| Blocker: the open grants panel mounts again in more cases, takes the focus, and "Close" loses it | Folded in: section 3 lists the cases, adds two repairs, names the two other ways; open question 2 |
| Major: page size is not a decision | Folded in: no pages, section 2 |
| Major: the group control breaks `combobox` locators of the people tests | Folded in: section 13 |
| Major: a `libraryRules` block with no `ignores` fails two tests | Folded in: section 8. The reviewer did not run the tests; the builder confirms the failure first |
| Major: the test of the six names can give a cached pass | Folded in: section 8, with the input and the affected-graph set |
| Major: the API key context has no `disabled` | Folded in: section 1 |
| Minor: row ids of tables 5 to 7; "None" label; group labels; e2e row id; people seed; runbook sentence; test count of section 10; type form of the import; test of the removal; dead text; filter reason | All folded in |
| Question: `pager` in `AG` | Open question 1 |
| Question: no sort on "Key" | Open question 3 |
| Question: grouping by Status hides a record after Disable | Stated in section 3, case 4. Kept **[Call]**: the person closed that group, and the result message of the write still shows |

No finding was rejected.
