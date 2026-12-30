# The table layer of `@paigasus/ui` (SMA-1133, pull request 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `DataTable` and `defineDataTable` on TanStack Table 9 to `@paigasus/ui/data-table`, with their guards, and move three console tables to them.

**Architecture:** One directory, `ts/packages/paigasus-ui/src/data-table/`, owns `@tanstack/react-table`. A console table is one `'use client'` file that exports a table definition. A page passes the definition, the rows and a `mode` to `DataTable`. The tests of the layer are behaviour tests through `DataTable`; they never import the library.

**Tech Stack:** TypeScript, React 19, Next.js App Router, `@tanstack/react-table` 9.3.8, Tailwind, vitest with jsdom and Testing Library, axe, ESLint flat config, Moon, pnpm catalog.

**Spec:** `docs/superpowers/specs/2026-12-30-sma-1133-ui-data-table-design.md`. Read it before each task. A section number below means a section of the spec.

## Global Constraints

- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Each file in `ts/packages/paigasus-ui/src/data-table/` starts with `'use client'` after the SPDX line. The two exceptions are `index.ts` and `types.ts`.
- Only files in `ts/packages/paigasus-ui/src/data-table/` import `@tanstack/react-table` or `@tanstack/table-core`. No test imports them.
- `ts/packages/paigasus-ui/src/index.ts` exports nothing from `data-table/`.
- The runtime exports of `data-table/index.ts` are exactly `DataTable` and `defineDataTable`.
- The catalog entry is `'@tanstack/react-table': 9.3.8`, exact, with no caret.
- `@paigasus/ui` imports nothing from `next/*` and nothing from a workspace package.
- Do not change the value of `SOURCE_PROBE` in `src/components/table.tsx`, and do not write that value in a different file.
- The layer renders with the `Table` primitives of `src/components/table.tsx` and with `Pager`, `EmptyState`, `Input` and `Label` of the package.
- React code is functional. No class components.
- Write user-facing text and comments in Simplified Technical English: short sentences, active voice, no idiom.
- Commits: conventional, scope `ts` (or `repo` for `.github/`), for example `feat(ts): add the table definition of the table layer`. End each message with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Do not change the git author. Do not use `--no-verify`. Do not amend a commit of an earlier task.
- Do not install host software. Do not run `git stash`. Do not use `git checkout --` to restore a file.
- Shell prefix for each command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1133-ui-data-table`.
- Test commands (a `pnpm --filter <pkg> test` call does nothing in this repository):
  - UI package: `cd ts/packages/paigasus-ui && pnpm exec vitest run tests/data-table` (one directory) or `moon run paigasus-ui-ts:test` (all).
  - Lint config package: `moon run paigasus-next-config-ts:test`.
  - A console: `moon run iam-console-ts:test`, `moon run agents-console-ts:test`.
  - Types: `moon run paigasus-ui-ts:typecheck` and the same target of each console.
  - Lint and format: `moon run ts:lint`, `moon run ts:fmt`. If a target id is wrong, read `moon query projects` and use the id that it gives.
- The TanStack Table 9 API differs from version 8. Before you write a library call, read the version 9 documents: `https://tanstack.com/table/latest/docs/framework/react/guide/migrating`, `.../guide/composable-tables`, `.../guide/grouping`, `.../guide/pagination`, and the types in `ts/node_modules/.pnpm/@tanstack+table-core@9.3.8/`. Do not use `useReactTable` or `@tanstack/react-table/legacy`.
- If a required behaviour cannot be built, stop and report. Do not change a public type or a test expectation of this plan to make a test pass.

## Review Focus

1. **A new `rows` array and a new `context` object on each render of the parent.** The table must not loop, must keep its sort, filter, page and closed groups, and must render the cells again. Test in Task 4 and Task 5.
2. **A row value that is `null`, `undefined` or an empty text in the first row.** The sort puts it last in both directions, and the filter still reads the column. Tests in Task 5.
3. **Two rows with the same `rowId`, or a `rowId` with a space or a quote.** The table must render both rows and must not throw. Outside production it logs one console error that names the id. Test in Task 4.
4. **A cell value or a group label with HTML text**, for example `<img src=x onerror=alert(1)>`. It stays text in the cell, in the group header and in the group select. Tests in Task 4 and Task 7.
5. **The rows change while the user is on the last page or has a closed group** (a Server Action removed rows). The table shows the last page that exists, and a closed group that comes back is still closed. Tests in Task 6 and Task 7.

## File Structure

```
ts/packages/paigasus-ui/
  package.json                      + dependency, + export "./data-table"
  src/data-table/
    index.ts                        public surface (no directive)
    types.ts                        public types (no directive, no runtime code)
    features.ts                     tableFeatures() + createTableHook()
    define.ts                       defineDataTable
    data-table.tsx                  DataTable
    header.tsx                      header row, sort button
    body.tsx                        bodies, rows, detail rows, group header rows
    toolbar.tsx                     text filter + group select + page toolbar slot
    pagination.tsx                  browser page controls
    empty.tsx                       empty, no-match and end states
    sort.ts                         compare function
    view.ts                         filter text, group order, closed-group keys
  tests/data-table/
    support.tsx                     'use client' fixture definitions and rows
    surface.test.ts                 guards (b), (c), (e)
    define.test-d.ts / define.test.tsx   types and definition keys
    render.test.tsx                 markup, server mode, states
    sort-filter.test.tsx
    pagination.test.tsx
    grouping.test.tsx
    partial-list.test.tsx           guard (d)
ts/packages/paigasus-next-config/
  src/eslint.mjs                    + rule, + libraryRules
  tests/no-table-library-import.test.ts
  tests/boundaries.test.ts          + pin of libraryRules
ts/eslint.config.js                 + ...libraryRules
ts/pnpm-workspace.yaml, ts/pnpm-lock.yaml, .github/dependabot.yml
ts/apps/iam-console/app/(console)/orgs/organizations-table.tsx      new
ts/apps/iam-console/app/(console)/orgs/page.tsx                     changed
ts/apps/iam-console/app/(console)/orgs/_members/invites-table.tsx   new
ts/apps/iam-console/app/(console)/orgs/_members/invited-section.tsx changed
ts/apps/agents-console/app/_components/memory-files-table.tsx       new
ts/apps/agents-console/app/_components/memory-files.tsx             changed
```

## Public interface (all tasks use these names)

`types.ts` holds these types. The builder of Task 1 writes the generic signatures; the names and the fields are fixed.

```ts
export type GroupValue = string | number | null;

/** The options of a column. Section 3 of the spec gives the meaning of each one. */
export type ColumnOptions<Row, Context, Value> = {
  readonly id?: string;                       // required for a function accessor and for col.display
  readonly header: string;
  readonly cell?: (args: CellArgs<Row, Context, Value>) => ReactNode;
  readonly sort?: boolean;
  readonly filter?: boolean;
  readonly filterText?: (row: Row) => string;
  readonly group?: boolean;
  readonly groupValue?: (row: Row) => GroupValue;
  readonly groupLabel?: (value: GroupValue) => string;
  readonly headerHidden?: boolean;
  readonly rowHeader?: boolean;
  readonly align?: 'start' | 'end';
  readonly cellProps?: (row: Row, context: Context) => CellAttributes;
};
/** `row.original` is the row object. `getValue()` gives the accessor value. `context` is the prop. */
export type CellArgs<Row, Context, Value> = { readonly row: { readonly id: string; readonly original: Row }; readonly getValue: () => Value; readonly context: Context };
export type CellAttributes = { readonly className?: string; readonly id?: string } & { readonly [key: `data-${string}` | `aria-${string}`]: string | undefined };

export type ColumnHelper<Row, Context> = {
  accessor<Key extends keyof Row & string>(key: Key, options: ColumnOptions<Row, Context, Row[Key]>): DataTableColumn<Row, Context>;
  accessor<Value>(fn: (row: Row) => Value, options: ColumnOptions<Row, Context, Value> & { readonly id: string }): DataTableColumn<Row, Context>;
  display(options: Omit<ColumnOptions<Row, Context, undefined>, 'sort' | 'filter' | 'filterText' | 'group' | 'groupValue' | 'groupLabel'> & { readonly id: string }): DataTableColumn<Row, Context>;
};

export type DataTableDefinitionInput<Row, Context> = {
  readonly rowId: (row: Row) => string;
  readonly columns: (col: ColumnHelper<Row, Context>) => readonly DataTableColumn<Row, Context>[];
  readonly rowProps?: (row: Row, context: Context) => RowAttributes;
  readonly detail?: (row: Row, context: Context) => ReactNode;
  readonly recordProps?: (row: Row, context: Context) => RowAttributes;
  readonly columnVisible?: (columnId: string, context: Context) => boolean;
};
/** Opaque. Only DataTable reads it. */
export type DataTableDefinition<Row, Context> = { readonly __row?: Row; readonly __context?: Context };

export type DataTableMode =
  | { readonly kind: 'complete'; readonly truncated: boolean; readonly pageSize?: number; readonly filterLabel?: string; readonly groupLabel?: string }
  | { readonly kind: 'server'; readonly pager: PagerProps | null };

export type DataTableEmpty = { readonly title: string; readonly description?: string; readonly headingLevel?: 2 | 3 | 4 };

export type DataTableProps<Row, Context> = {
  readonly table: DataTableDefinition<Row, Context>;
  readonly rows: readonly Row[];
  readonly mode: DataTableMode;
  readonly caption?: string;
  readonly empty?: DataTableEmpty;
  readonly toolbar?: ReactNode;
  readonly 'data-testid'?: string;
} & ({ readonly label: string; readonly labelledBy?: never } | { readonly labelledBy: string; readonly label?: never })
  & (undefined extends Context ? { readonly context?: Context } : { readonly context: Context });
```

- `defineDataTable<Row, Context = undefined>(input: DataTableDefinitionInput<Row, Context>): DataTableDefinition<Row, Context>`
- `DataTable<Row, Context>(props: DataTableProps<Row, Context>): ReactElement`
- Defaults: `pageSize` 50, `filterLabel` `'Filter'`, `groupLabel` `'Group by'`, `empty.headingLevel` 3.
- Fixed texts: `'Nothing matches this filter.'`, `'No more rows.'`, `'None'` (a `null` or empty group value), `'No grouping'` (the first option of the group select), `'Previous'`, `'Next'`, `` `Page ${n} of ${m}` ``, `` `${shown} of ${total} match` ``, and a group header `` `${header}: ${label} (${count})` ``.
- `FILTER_MIN_ROWS` is 10. Import it from `../components/table-filter`.

---

### Task 1: The package, the definition and the surface guards

**Files:**
- Modify: `ts/pnpm-workspace.yaml` (catalog, after the `'@tanstack/eslint-plugin-query'` line), `ts/pnpm-lock.yaml`, `ts/packages/paigasus-ui/package.json`, `.github/dependabot.yml:101-115`
- Create: `ts/packages/paigasus-ui/src/data-table/{index.ts,types.ts,features.ts,define.ts}`
- Test: `ts/packages/paigasus-ui/tests/data-table/{surface.test.ts,define.test-d.ts,support.tsx}`

**Interfaces:**
- Produces: the types of "Public interface", `defineDataTable`, and in `define.ts` an internal `readDefinition(definition): ResolvedDefinition` that later tasks use to get the TanStack columns, `rowId` and the other keys. `features.ts` exports the result of `createTableHook` under the names `useLayerTable` and `layerColumnHelper`.
- Produces: `tests/data-table/support.tsx` with `'use client'`, a row type `Person = { id: string; name: string; team: string | null; age: number | null; joined: string }`, 12 fixed rows `PEOPLE` (3 teams and 2 rows with `team: null`, one `age: null`, two equal names with different case), and `peopleTable`: columns `name` (sort, filter, `rowHeader`), `team` (sort, filter, group), `age` (sort, `align: 'end'`), `joined` (sort), and a display column `actions` (`headerHidden`).

- [ ] **Step 1:** Add the catalog entry with a comment that names SMA-1133 and ADR-0038. Add `"@tanstack/react-table": "catalog:"` to the dependencies of the UI package, and the export `"./data-table": "./src/data-table/index.ts"`. Run `pnpm -C ts install`. Expected: the lockfile gets `@tanstack/react-table`, `@tanstack/table-core` and `@tanstack/react-store`, and no install script warning.
- [ ] **Step 2:** In `.github/dependabot.yml`, add the group `tanstack-table` before `npm-minor-patch`, with the form of `napi-cli`, the patterns `@tanstack/react-table` and `@tanstack/table-core`, and a comment. Add both names to `exclude-patterns` of `npm-minor-patch`.
- [ ] **Step 3: Write the failing tests in `surface.test.ts`.**
  - `the root reaches no table layer file`: follow the relative imports from `src/index.ts` with a recursive read of each file; expect no path that contains `/data-table/`. Negative control: the same walk from a fixture file in `tests/fixtures/` that imports `../../src/data-table/index` must find one.
  - `the runtime exports are DataTable and defineDataTable`: `expect(Object.keys(await import('../../src/data-table/index')).sort()).toEqual(['DataTable', 'defineDataTable'])`. In this task `DataTable` is a stub that returns `null`; Task 4 replaces it.
  - `each layer file has the client directive, but index.ts and types.ts do not`: read each file in `src/data-table/`; the first line after the SPDX line (and blank lines) is `'use client';` for all but the two. Negative control: a helper `hasDirective(text)` returns `false` for a fixture text with no directive.
  - `types.ts has no runtime code and no library import`: its text matches no `from '@tanstack` and has no `export const` or `export function`.
- [ ] **Step 4:** Run `pnpm exec vitest run tests/data-table/surface.test.ts`. Expected: FAIL, the directory does not exist.
- [ ] **Step 5:** Write `types.ts`, `features.ts`, `define.ts` and `index.ts`. `features.ts` names only the features that this plan needs: sort, global filter, grouping, expanding, pagination, column visibility. `define.ts` maps `ColumnOptions` to TanStack column definitions; it keeps our options in the column `meta`, and it gives each cell function the `context` of the table. If the wrapper cannot keep the inference of `Value` for `col.accessor('key', …)`, stop and report.
- [ ] **Step 6: Write the type tests in `define.test-d.ts`** (vitest `expectTypeOf`; add `typecheck: { include: ['tests/**/*.test-d.ts'] }` to `vitest.config.ts` if no type test runs yet):
  - `col.accessor('age', { header: 'Age', cell: ({ getValue }) => … })`: `getValue()` is `number | null`.
  - A function accessor without `id` is a type error (`// @ts-expect-error`).
  - `col.display` with `sort: true` is a type error.
  - A column with `enableSorting: true` is a type error.
  - `DataTableProps<Person, { org: string }>` requires `context`; `DataTableProps<Person, undefined>` does not have it as a required key.
  - A props object with both `label` and `labelledBy`, and one with neither, is a type error.
  - `mode: { kind: 'server', pager: null, filterLabel: 'x' }` and `mode: { kind: 'complete' }` (no `truncated`) are type errors.
- [ ] **Step 7:** Write `support.tsx`. Run `pnpm exec vitest run tests/data-table` and `moon run paigasus-ui-ts:typecheck`. Expected: PASS.
- [ ] **Step 8:** Commit: `feat(ts): add TanStack Table and the table definition of the table layer`.

### Task 2: The lint rule

**Files:**
- Modify: `ts/packages/paigasus-next-config/src/eslint.mjs:400-404` (plugin) and after `sourceRules`; `ts/eslint.config.js:10,94`; `ts/packages/paigasus-next-config/tests/boundaries.test.ts`
- Create: `ts/packages/paigasus-next-config/tests/no-table-library-import.test.ts`

**Interfaces:**
- Produces: `export const noTableLibraryImport` (a rule), the plugin rule name `no-table-library-import`, and `export const libraryRules` (a flat-config array with one block named `paigasus/library/no-table-library-import`).

- [ ] **Step 1: Write the failing rule tests** with `RuleTester`, in the style of `tests/no-js-relative-specifier.test.ts`:
  - Invalid, each with `messageId: 'tableLibrary'`: `import { useTable } from '@tanstack/react-table'`; `import type { ColumnDef } from '@tanstack/react-table'`; `import x from '@tanstack/table-core'`; `import '@tanstack/react-table/legacy'`; `export * from '@tanstack/table-core'`; `export { useTable } from '@tanstack/react-table'`; `await import('@tanstack/react-table')`; ``await import(`@tanstack/react-table`)``; `type T = import('@tanstack/table-core').Row<unknown>`.
  - Valid: `@tanstack/react-tablex`, `@tanstack/eslint-plugin-query`, `@tanstack/charts`, `@paigasus/ui/data-table`, `./react-table`.
- [ ] **Step 2: Write the failing scope tests** in the same file, with `ESLint` and `overrideConfigFile: true`, `overrideConfig: libraryRules`: the import is refused in `apps/iam-console/app/x.tsx`, `packages/paigasus-ui/src/components/x.tsx`, `packages/paigasus-ui/tests/data-table/x.test.tsx` and `apps/iam-console/tests/unit/x.test.tsx`; it is allowed in `packages/paigasus-ui/src/data-table/features.ts`.
- [ ] **Step 3:** Run `moon run paigasus-next-config-ts:test`. Expected: FAIL, `noTableLibraryImport` is not exported.
- [ ] **Step 4:** Add the rule next to `noJsRelativeSpecifier`. It checks `ImportDeclaration`, `ExportNamedDeclaration`, `ExportAllDeclaration`, `ImportExpression` and `TSImportType`; a template literal with no expression counts as a text. The pattern is `/^@tanstack\/(react-table|table-core)(\/|$)/`. The message is `Do not import '{{specifier}}' here. Only packages/paigasus-ui/src/data-table/ imports the table library. Use DataTable of @paigasus/ui/data-table (SMA-1133, ADR-0038).` Register it in `paigasusPlugin`. Add `libraryRules` with `files: ['{apps,packages}/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}']`, `ignores: ['packages/paigasus-ui/src/data-table/**']` and a doc comment that says: PR 799 adds a chart block to the same array; the pull request that merges second keeps both blocks.
- [ ] **Step 5:** Spread `...libraryRules` in `ts/eslint.config.js` after `...sourceRules`. In `boundaries.test.ts` add `carries every libraryRules entry in its EXPORTED array` and `lints a table library import in an app through the REAL config`, in the form of the two `sourceRules` tests at lines 354-409.
- [ ] **Step 6:** Run `moon run paigasus-next-config-ts:test` and `moon run ts:lint`. Expected: PASS.
- [ ] **Step 7:** Commit: `feat(ts): allow the table library only in the table layer`.

### Task 3: The pure rules (`sort.ts`, `view.ts`)

**Files:**
- Create: `ts/packages/paigasus-ui/src/data-table/{sort.ts,view.ts}`
- Test: `ts/packages/paigasus-ui/tests/data-table/{sort.test.ts,view.test.ts}`

**Interfaces:**
- Produces: `compareValues(a: unknown, b: unknown, direction: 'ascending' | 'descending'): number`; `filterMatches(text: string, input: string): boolean`; `groupKey(columnId: string, value: GroupValue): string`; `groupsInOrder<Row>(rows: readonly Row[], valueOf: (row: Row) => GroupValue): readonly { readonly value: GroupValue; readonly rows: readonly Row[] }[]`; `clampPage(pageIndex: number, rowCount: number, pageSize: number): number`.

- [ ] **Step 1: Write the failing tests.**
  - `compareValues`: `('a', 'B')` ascending is negative and descending is positive; `('file2', 'file10')` ascending is negative; `(2, 10)` ascending is negative; `(null, 'a')` is positive in both directions; `(undefined, 1)` is positive in both directions; `(null, undefined)` is 0; `('Ada', 'ada')` is 0.
  - `filterMatches`: `('Ada Lovelace platform', '  LOVE ')` is true; `('x', '')` is true; `('Ada platform', 'ada plat')` is true; `('Ada', 'adaa')` is false.
  - `groupsInOrder`: rows with values `b, a, b, null, a` give the groups `b` (2 rows), `a` (2 rows), `null` (1 row), and the rows of a group keep the input order. An empty text value and `null` are one group.
  - `groupKey('team', 'a b')` differs from `groupKey('team a', 'b')`, and `groupKey('x', null)` differs from `groupKey('x', 'null')`.
  - `clampPage(4, 120, 50)` is 2; `clampPage(1, 0, 50)` is 0; `clampPage(0, 10, 50)` is 0.
- [ ] **Step 2:** Run the two test files. Expected: FAIL.
- [ ] **Step 3:** Implement. `compareValues` uses `new Intl.Collator('en', { numeric: true, sensitivity: 'base' })` for all pairs that are not two numbers. A `null` or `undefined` value is last, and `direction` does not apply to it.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit: `feat(ts): add the sort, filter and group rules of the table layer`.

### Task 4: `DataTable` rendering, server mode and the states

**Files:**
- Create: `ts/packages/paigasus-ui/src/data-table/{data-table.tsx,header.tsx,body.tsx,empty.tsx}`
- Modify: `ts/packages/paigasus-ui/src/data-table/index.ts`
- Test: `ts/packages/paigasus-ui/tests/data-table/{render.test.tsx,define.test.tsx}`; fixtures in `support.tsx`

**Interfaces:**
- Consumes: `readDefinition`, `useLayerTable` (Task 1).
- Produces: `DataTable`. In this task complete mode renders all rows with no control. Tasks 5 to 7 add the controls.
- Produces in `support.tsx`: `lettersTable`, a copy of the dead-letter shape with `detail`, `recordProps` (`data-testid="record"`), `rowProps` (`data-testid="letter-row"`), `columnVisible` (hides `owner` when `context.showOwner` is false), a `cell` that prints `context.org`, and `cellProps` on one column.

- [ ] **Step 1: Write the failing tests in `render.test.tsx`** (use `render` of Testing Library and the helper `axe` of `tests/axe.ts`):
  - `renders a native table with the label`: `getByRole('table', { name: 'People' })`; no `role="grid"`.
  - `uses labelledBy`, and `a caption names the table`.
  - `renders one tbody and one row for each record, in the input order`.
  - `a rowHeader column renders th scope=row`; `a headerHidden column has an sr-only header text`; `align end adds text-right to the header and the cells`.
  - `server mode renders the Pager with the hrefs` (wrap in `LinkProvider` as `tests/pager.test.tsx` does), for each of: both hrefs, only next, only previous, and `pager: null` (no `nav`).
  - `server mode with no rows and an empty prop shows the EmptyState at heading level 3 and no table`; `headingLevel: 2 gives an h2`.
  - `no rows and no empty prop renders no table and no heading`.
  - `server mode with no rows and a previousHref shows "No more rows." and the pager`.
  - `the toolbar renders with rows and with no rows`.
  - `data-testid is on the table element`.
  - `a cell value with HTML text stays text`: a row with `name: '<img src=x onerror=alert(1)>'`; expect no `img` element and the exact text.
  - `two rows with the same id both render, and one console error names the id` (spy on `console.error`).
  - `renderToString gives the table, and hydrateRoot gives no console error`.
  - `has no axe violations` in server mode with rows, and with the empty state.
- [ ] **Step 2: Write the failing tests in `define.test.tsx`** with `lettersTable`:
  - `rowProps attributes are on the tr of the record`; `recordProps attributes are on the tbody of the record`; `each record has its own tbody`.
  - `detail renders a second tr with one td that spans all visible columns`; `detail that returns null renders no second tr`.
  - `cellProps attributes are on the td`.
  - `columnVisible false removes the header and the cells of the column`.
  - `a cell reads context`, and `a new context object with the same rows renders the cells again` (rerender with `{ org: 'b' }`, expect the new text).
  - `a new rows array on each render does not loop`: a parent that passes `[...PEOPLE]` renders; count the renders of a cell with a ref counter and expect fewer than 10 after one parent render.
  - `the last row of each tbody keeps its bottom border when the table has more than one tbody` (assert the class that the builder chooses, and that a table with one `<tbody>` keeps today's classes).
- [ ] **Step 3:** Run both files. Expected: FAIL.
- [ ] **Step 4:** Implement. Server mode sets the manual options of the library for pagination, sort, filter and grouping. The key of a row element is its `rowId`. The empty states use `EmptyState`. The pager is in a footer `<div>` after the scroll container of the table, and server mode renders `<Pager {...mode.pager} />` there.
- [ ] **Step 5:** Run `pnpm exec vitest run tests/data-table` and `moon run paigasus-ui-ts:typecheck`. Expected: PASS.
- [ ] **Step 6:** Commit: `feat(ts): add DataTable with server mode and the row markup`.

### Task 5: Complete mode: sort and text filter

**Files:**
- Create: `ts/packages/paigasus-ui/src/data-table/toolbar.tsx`
- Modify: `data-table.tsx`, `header.tsx`
- Test: `ts/packages/paigasus-ui/tests/data-table/{sort-filter.test.tsx,partial-list.test.tsx}`

**Interfaces:**
- Consumes: `compareValues`, `filterMatches` (Task 3).

- [ ] **Step 1: Write the failing tests in `sort-filter.test.tsx`** with `peopleTable`, `mode={{ kind: 'complete', truncated: false }}` and `userEvent`:
  - `the first render keeps the input order`.
  - `a sortable header holds a button with the column name, and a column without sort holds none`.
  - `the first click sorts ascending and sets aria-sort="ascending" on that th only`; `the second click sorts descending`; `the third click sorts ascending again`.
  - `a number column also sorts ascending on the first click`.
  - `a Shift click does the same as a click, and one column sorts at a time` (click Name, Shift-click Team; only Team has `aria-sort`).
  - `null is last in both directions` (the `age: null` row is the last row after one click and after two clicks on Age).
  - `equal values keep the input order` (the two names that differ only in case).
  - `the sort arrow is aria-hidden`.
  - `the filter input is absent with 10 rows and present with 11`; `it stays after the rows go down to 5` (rerender); `it is absent when no column has filter`.
  - `the filter matches text of two columns with a trimmed, case-free input` (name and team of one row).
  - `the filter reads a column whose first value is null` (put a `team: null` row first).
  - `the live region shows "4 of 12 match"` for an input that matches 4 rows, and is empty for an empty input.
  - `no match shows "Nothing matches this filter." at heading level 3 and keeps the input`.
  - `filterText of a column replaces its value` (a fixture column with `filterText: () => 'zebra'`).
  - `the sort and the filter stay when new rows arrive` (rerender with one more row).
  - `a sort with no grouping keeps the DOM node of each row` (keep a reference to a `tr`, sort, expect the same node).
  - `filterLabel names the input`, default `'Filter'`.
  - `has no axe violations` with a sort and a filter active.
- [ ] **Step 2: Write the failing tests in `partial-list.test.tsx`** (guard (d)) with `peopleTable`:
  - For `mode={{ kind: 'server', pager: null }}` and for `mode={{ kind: 'complete', truncated: true }}`: no button in a column header, no `searchbox`, no `combobox`, and the row order is the input order.
  - Negative control, `mode={{ kind: 'complete', truncated: false }}`: header buttons exist and the `searchbox` exists. (Task 7 adds the `combobox` assertion to both parts.)
- [ ] **Step 3:** Run both files. Expected: FAIL.
- [ ] **Step 4:** Implement. The header markup is the markup of `src/components/sortable-table-head.tsx`; reuse `SortableTableHead` for a sortable column and `TableHead` for the others. The filter input reuses `TableFilter` if its text can change to "match"; if not, `toolbar.tsx` copies its rules and `TableFilter` stays unchanged. A change of the sort or the filter sets the page index to 0.
- [ ] **Step 5:** Run `pnpm exec vitest run tests/data-table`. Expected: PASS.
- [ ] **Step 6:** Commit: `feat(ts): add sort and the text filter to DataTable`.

### Task 6: Complete mode: pagination

**Files:**
- Create: `ts/packages/paigasus-ui/src/data-table/pagination.tsx`
- Modify: `data-table.tsx`
- Test: `ts/packages/paigasus-ui/tests/data-table/pagination.test.tsx`

**Interfaces:**
- Consumes: `clampPage` (Task 3).

- [ ] **Step 1: Write the failing tests** with a fixture of 120 generated rows (`makePeople(120)` in `support.tsx`):
  - `the footer is absent when the rows fit on one page` (50 rows, and 12 rows).
  - `page 1 shows rows 1 to 50 and the text "Page 1 of 3"`.
  - `Next shows rows 51 to 100`, `Previous goes back`.
  - `Previous has aria-disabled="true" on the first page, is not disabled, and a click does nothing`; the same for `Next` on the last page.
  - `the focus stays on the button after a click on Next at the last page change` (click Next two times; `document.activeElement` is the Next button).
  - `the page text is in a live region` (`aria-live="polite"`).
  - `pageSize: 10 gives "Page 1 of 12"`.
  - `a change of the sort goes to page 1`; `a change of the filter goes to page 1`.
  - `new rows keep the page` (on page 2, rerender with 121 rows; still "Page 2 of 3").
  - `fewer rows show the last page that exists` (on page 3, rerender with 60 rows; "Page 2 of 2").
  - `a truncated complete list still has pages` (`truncated: true`, 120 rows; the footer exists).
  - `the filter count reads all rows, not the page` (120 rows, an input that matches 70; "70 of 120 match" and "Page 1 of 2").
  - `has no axe violations`.
- [ ] **Step 2:** Run the file. Expected: FAIL.
- [ ] **Step 3:** Implement. The controls are two `<button type="button">` elements in a `<nav>` with the same classes as `Pager`, in the same footer `<div>` as the server pager. Switch off the automatic page reset of the library and reset in the sort and filter handlers.
- [ ] **Step 4:** Run `pnpm exec vitest run tests/data-table`. Expected: PASS.
- [ ] **Step 5:** Commit: `feat(ts): add browser pagination to DataTable`.

### Task 7: Complete mode: grouping

**Files:**
- Modify: `data-table.tsx`, `body.tsx`, `toolbar.tsx`
- Test: `ts/packages/paigasus-ui/tests/data-table/grouping.test.tsx`; `partial-list.test.tsx`

**Interfaces:**
- Consumes: `groupsInOrder`, `groupKey` (Task 3).

- [ ] **Step 1: Write the failing tests** with `peopleTable` (group column `team`; add to `support.tsx` a fixture column with `groupValue` and `groupLabel`, for example `joined` grouped by year with the label `` `Year ${value}` ``):
  - `the group select lists "No grouping" and each column with group: true`; its label is `groupLabel`, default `'Group by'`.
  - `the select is absent when no column has group, and when the table has fewer than 2 rows`.
  - `a grouping renders one tbody for each group, and its first row is the group header`.
  - `the header is one th scope="rowgroup" that spans all visible columns, with a button "Team: Platform (4)" and aria-expanded="true"`.
  - `a null or empty group value has the label "None"`.
  - `groupValue and groupLabel of a column make the groups and the header text`.
  - `the groups are in the order of their first row`, and `after a sort by name, the groups are in the order of their first sorted row, and the rows of a group are sorted`.
  - `a click on the header button hides the rows of the group and sets aria-expanded="false"`; a second click shows them.
  - `the count is the count after the filter`, and `a group with no matching row is absent`.
  - `a closed group stays closed after a change of the filter` and `after new rows arrive`; `a group that goes away and comes back is still closed` (rerender without its rows, then with them).
  - `a new group is open`.
  - `a change of the group column opens all groups`.
  - `a grouped table has no page footer` (120 rows), and `the footer comes back with "No grouping", on page 1`.
  - `columnVisible false for the group column drops the grouping`, and `for the sorted column drops the sort` (no `aria-sort`, input order).
  - `in a table with detail, a group header is alone in its own tbody, and its th has no scope` (`lettersTable` with a group column).
  - `a group label with HTML text stays text in the header and in the select`.
  - `has no axe violations` with open and with closed groups.
- [ ] **Step 2:** In `partial-list.test.tsx`, add the `combobox` assertions: absent in the two partial forms, present in the negative control.
- [ ] **Step 3:** Run both files. Expected: FAIL.
- [ ] **Step 4:** Implement. The select is a native `<select>` with a `<label>`, in the toolbar row next to the filter. Keep the set of closed groups as `groupKey` values in state; clear it when the group column changes. If the grouped row model of the library cannot give the group order of section 5, make the groups with `groupsInOrder` from the filtered and sorted rows of the library, and say so in a comment.
- [ ] **Step 5:** Run `moon run paigasus-ui-ts:test` and `moon run paigasus-ui-ts:typecheck`. Expected: PASS.
- [ ] **Step 6:** Commit: `feat(ts): add grouping to DataTable`.

### Task 8: Move the organizations table (server mode, server page)

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/organizations-table.tsx`
- Modify: `ts/apps/iam-console/app/(console)/orgs/page.tsx:25-52,83`, `ts/apps/iam-console/tests/unit/list-pages.test.tsx`, `ts/apps/iam-console/tests/e2e/forbidden.spec.ts` (R6, about line 135)

**Interfaces:**
- Consumes: `DataTable`, `defineDataTable`.
- Produces: `organizationsTable: DataTableDefinition<OrganizationTableRow, undefined>` and the type `OrganizationTableRow = { prn: string; orgId: string | null; name: string; slug: string; status: string }`.

- [ ] **Step 1:** Read `page.tsx`, its loader `load.ts`, `app/_components/pager-footer.tsx` and the tests of the page in `list-pages.test.tsx`.
- [ ] **Step 2: Change the tests first.** In `list-pages.test.tsx`, for the organizations page only: the test "puts the pager in the card footer" becomes `puts the pager in the table footer`: the `nav` is not inside the card footer element and is after the table. Keep the heading-level-3 assertion of the empty state. Add `an offset after the end shows "No more rows." and the Previous link` and `the page passes only the fields of the view type` (the serialized props of `DataTable` have exactly the 5 keys of `OrganizationTableRow`; assert through a mock of `@paigasus/ui/data-table` or through the rendered HTML, the way the file tests today).
- [ ] **Step 3:** Run `moon run iam-console-ts:test`. Expected: the changed tests FAIL.
- [ ] **Step 4:** Write `organizations-table.tsx` (`'use client'`): `rowId: (row) => row.prn`; columns Name (`rowHeader` no; the cell is the `ZoneLink` when `orgId` is not `null`, else the text), Slug, Status. The file imports only types from `load.ts`. In `page.tsx`, map `list.rows` to `OrganizationTableRow` on the server (`status` is `statusColumnLabel(row.lifecycle)`), render `<DataTable table={organizationsTable} rows={rows} label="All organizations" mode={{ kind: 'server', pager }} empty={{ title: 'No organizations' }} />`, and remove the pager from the `footer` prop of the `SectionCard`. `pager` is `{ label, previousHref, nextHref }` with the same label and hrefs that `pagerFooter` uses today, or `null` when both hrefs are `null`. Do not change `pager-footer.tsx`; the other pages still use it.
- [ ] **Step 5:** Run `moon run iam-console-ts:test`, `moon run iam-console-ts:typecheck` and `moon run ts:lint`. Expected: PASS.
- [ ] **Step 6:** In `forbidden.spec.ts` R6, after the row is visible: collect `console` messages of type `error` from the start of the test and expect none, then click the organization name link and expect the URL of the organization page. Run `moon run iam-console-ts:build`. Expected: the production build passes; this is the proof that the definition crosses the server boundary. If the build or the hydration fails, stop and report: the spec names the fallback (one client component for the table).
- [ ] **Step 7:** Run the e2e test if the local environment can (read `ts/CLAUDE.md` for the command and its needs). If it cannot, say so in the report; CI runs it.
- [ ] **Step 8:** Commit: `refactor(ts): move the organizations table to DataTable`.

### Task 9: Move the memory files table (complete mode, client parent)

**Files:**
- Create: `ts/apps/agents-console/app/_components/memory-files-table.tsx`
- Modify: `ts/apps/agents-console/app/_components/memory-files.tsx`, `ts/apps/agents-console/tests/unit/memory-files.test.tsx`, and `ts/apps/agents-console/tests/integration/inbox-page.test.tsx` only where it asserts on the changed header markup

**Interfaces:**
- Produces: `memoryFilesTable: DataTableDefinition<MemoryFileView, MemoryFilesOpen | undefined>` (use the file type of `MemoryListView['files']`).

- [ ] **Step 1:** Read `memory-files.tsx`, its unit test, and the assertions of `inbox-page.test.tsx` lines 340-360 and 760-770 and of `tests/e2e/layout.spec.ts` on `memory-files`.
- [ ] **Step 2: Change the tests first.** Keep each assertion on `data-testid="memory-files"`, `memory-file`, `memory-open`, `aria-current`, the `break-all` class, the caption text, the two empty states and the sort of Path. Add: `Size sorts as a number` (10 bytes is after 9 bytes), and `the filter reads the path`. Change an exact-markup regular expression only if the new markup differs, and list each change in the task report.
- [ ] **Step 3:** Run `moon run agents-console-ts:test`. Expected: the new tests FAIL.
- [ ] **Step 4:** Write `memory-files-table.tsx`: `rowId: (file) => file.path`; `rowProps: () => ({ 'data-testid': 'memory-file' })`; column Path (`sort`, `filter`, `cellProps: () => ({ className: 'break-all' })`, the cell is today's button when `context` is set, else `<Untrusted>`); column Size (accessor `sizeBytes`, `sort`, the cell is `bytesText`). In `memory-files.tsx`, replace the table block with `<DataTable table={memoryFilesTable} rows={list.files} context={open} caption="Memory files of the inbox" … mode={{ kind: 'complete', truncated: false, filterLabel: MEMORY_COPY.filterFiles }} empty={{ title: MEMORY_EMPTY }} data-testid="memory-files" />`. The caption is `sr-only` today: if `DataTable` shows a visible caption, use `label` with the same text, and change the test of the caption to the accessible name. The no-match text of the layer replaces `MEMORY_COPY.noMatch`; remove that key if it has no other user.
- [ ] **Step 5:** Run `moon run agents-console-ts:test`, `moon run agents-console-ts:typecheck` and `moon run ts:lint`. Expected: PASS.
- [ ] **Step 6:** Commit: `refactor(ts): move the memory files table to DataTable`.

### Task 10: Move the invites table (grouping, row actions, a cut list)

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/invites-table.tsx`
- Modify: `ts/apps/iam-console/app/(console)/orgs/_members/invited-section.tsx:46-50,117,206-275`, `ts/apps/iam-console/tests/unit/invited-section.test.tsx`

**Interfaces:**
- Produces: `invitesTable: DataTableDefinition<InviteRow, InvitesContext>`. `InvitesContext` holds what the action cells read today from the closure of `InvitedSection`: `canRenew`, `canCancel` (or the names that the code uses), `pending`, and the callbacks that open the cancel dialog and that make a link. Read lines 232-273 and name each field after the value that it carries.

- [ ] **Step 1:** Read `invited-section.tsx` completely, `invites.ts`, and the unit test.
- [ ] **Step 2: Change the tests first.** Keep each test of the dialogs, the focus return, the notices, the live region and the table name "Invited". Change `aria-sort` and header assertions only where the markup differs. Add:
  - `a complete list has sort buttons for Email, Role and Status and a group select with Role and Status`.
  - `a cut list has no sort button and no group select` (the fixture with `truncated: true`).
  - `a grouping by Status gives the groups "Status: Pending (n)" and "Status: Expired (n)"`.
  - `a grouping by Role uses the role label` (`roleLabel('org_admin')` in the header text, not the key).
  - `an invite with no expiry date sorts last in both directions`.
  - `the table has no filter input` (12 invites).
  - `the focus returns to the opener of a row after a cancel dialog closes while the table is grouped`.
- [ ] **Step 3:** Run `moon run iam-console-ts:test`. Expected: the new tests FAIL.
- [ ] **Step 4:** Write `invites-table.tsx` from the sample in section 3 of the spec: no column has `filter`. `InvitedSection` stays the client owner of the state, the refs and the one `ConfirmDialog`. It renders `<DataTable table={invitesTable} rows={invites.rows} context={…} labelledBy="invited-heading" mode={{ kind: 'complete', truncated: invites.truncated }} />` with no `empty` prop, in the place of the `Table`. Remove `COLUMNS` and the `useTableView` call. If the opener ref needs a stable row element, keep the ref logic in the cell component and pass the ref setter in `context`.
- [ ] **Step 5:** Run `moon run iam-console-ts:test`, `moon run iam-console-ts:typecheck` and `moon run ts:lint`. Expected: PASS.
- [ ] **Step 6:** Commit: `refactor(ts): move the invites table to DataTable`.

### Task 11: The README, the page weight and the full check

**Files:**
- Modify: `ts/packages/paigasus-ui/README.md` (line 40-41, and a new section after "Sort and filter")

- [ ] **Step 1:** Change the pager rule at lines 40-41 to: "A `DataTable` shows its own pager. Do not put a pager in `footer`. A list that is not a `DataTable` puts its pager in `footer`."
- [ ] **Step 2:** Add the section "Tables (SMA-1133)". It states, in short bullets: the import path; one client definition file for each table and its three import rules (section 3); the option table of a column; the two modes and when `truncated` is true; the rule "Rows" of section 4; the state rule for cells; that a server-paged table gets sort when SMA-1134 is complete; that only `src/data-table/` imports the library. Add one line to "Sort and filter": new tables use `DataTable`.
- [ ] **Step 3: Measure the page weight.** Build `iam-console` at the merge base and at HEAD (`moon run iam-console-ts:build`), and compare the gzip size of the script files that the organizations page loads (read `.next/app-build-manifest.json` or the build output for the route `/orgs`). Record both numbers and the method in the task report. Do not commit a measurement file.
- [ ] **Step 4:** Run `moon run ts:fmt` and fix the format. Run, with `/bin/bash` 3.2 as the shell of the session: `moon ci :build :test :lint :fmt :typecheck --base origin/main --include-relations`. Expected: PASS. Read `CLAUDE.md` "Diagnosing an unattributed moon ci failure" if a task fails with no output.
- [ ] **Step 5:** Run `node ci/tailwind-source/run.mjs --app <app directory>` for each console app that changed, only if its README says it runs locally; if not, CI covers it. Report what ran and what did not.
- [ ] **Step 6:** Commit: `docs(ts): describe the table layer in the README of the UI package`.

---

## Self-review record

- Spec coverage: sections 1 and 2 → Task 1; guard (a) → Task 2; guards (b), (c), (e) → Task 1; guard (d) → Tasks 5 and 7; section 3 → Tasks 1 and 4; section 4 → Task 4; section 5 → Tasks 3, 5, 6, 7; section 6 → Tasks 4, 5, 7; section 9 → Tasks 8, 9, 10; test plan "Browser" → Task 8; README → Task 11. Section 7 and guard (f) belong to later pull requests. The screenshots of the test plan need a running stack; the author takes them before the pull request opens.
- The plan gives no TanStack call on purpose. The spec leaves the calls to the builder, and the behaviour tests are the contract.
