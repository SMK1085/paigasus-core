# @paigasus/ui

Shared, hand-written React component library for Paigasus's console and future zone apps: a
design-token layer (`src/styles/tokens.css`), components built on the unified `radix-ui`
package plus `cmdk`, and a jsdom test tier with `axe-core` assertions. Source-only exports — a
consumer resolves `@paigasus/ui` and `@paigasus/ui/styles.css` straight through
`moduleResolution: bundler`; there is no build step yet.

## What a consumer must do

1. Depend on `@paigasus/ui` (catalog / workspace version).
2. Import the token layer once, from the app's own global stylesheet:
   `@import '@paigasus/ui/styles.css';`
3. Add a Tailwind `@source` line covering this package's source — see "The per-consumer
   `@source` obligation" below. Skipping this is the single most likely way to break a new
   consumer, and the breakage looks like missing styling, not a build error.

## The page parts (SMA-1094)

These components give each console page the same parts.

| Component     | What it renders                                        | Component type |
| ------------- | ------------------------------------------------------ | -------------- |
| `PageHeader`  | the head of a page, with the one `h1`                  | shared         |
| `SectionCard` | a card that is one named section, with an `h2` title   | shared         |
| `StatCard`    | one number with its label                              | client         |
| `StatGrid`    | a grid for a row of `StatCard`: one, two, or four wide | client         |

A server page can render each of them.

### `PageHeader`

`title` is necessary. `badge` shows next to the title. `meta` is one line of
muted text below the title. `actions` shows at the right, and it wraps below the
title on a narrow screen. An empty slot renders no element.

### `SectionCard`

`title` is necessary. The card is a region, and the title is its accessible name.
`description`, `actions`, and `footer` are optional. Put buttons in `actions`.
A `DataTable` shows its own pager. Do not put a pager in `footer`. A list that is
not a `DataTable` puts its pager in `footer`. The card can shrink in a grid or
flex parent. The card adds no scroll area: a wide `Table` scrolls sideways in its
own wrapper.

`description` takes phrasing content only (text, links, inline elements). Do not
pass a `div`, a `p`, or a list, because it renders in a `p`.

Each `SectionCard` is a `region` landmark. Use a plain `Card` for a small or
repeated block. Use `headingLevel={3}` for an `EmptyState` in the card body.

### `StatCard` and `StatGrid`

`label` and `value` are necessary. Pass `value={null}` when there is no number.
The card then shows a dash, and a screen reader reads "No value". `note` is a
short line below the value. With an `href`, the whole card is one link. The link
uses `Link`, so an injected `LinkProvider` applies to it. The label is not a
heading.

## Buttons, dialogs, dates, toasts and table tools (SMA-1110)

| Export                                             | Use                                              | Component type |
| -------------------------------------------------- | ------------------------------------------------ | -------------- |
| `Button`                                           | each button that looks like a button             | shared         |
| `SubmitButton`                                     | the submit button of a form                      | client         |
| `ConfirmDialog`                                    | the question before a destructive action         | client         |
| `formatDateTime`, `formatDate`, `DateTime`         | each visible date and time                       | shared         |
| `ToastProvider`, `useToast`, `useToastAction`      | a success message when the form goes away        | client         |
| `SortableTableHead`, `TableFilter`, `useTableView` | sort and filter of a table that loads completely | client         |

`PRIMARY_BUTTON_CLASS` and `SECONDARY_BUTTON_CLASS` are old. A later cleanup removes them. Do not use
them in new code. Use `Button`.

### `Button` and `SubmitButton`

Use `Button` for an action. The default variant is `secondary`, and the default type is `button`. Use
`danger` only for the button that does the destructive action in a `ConfirmDialog`. The button that
opens the dialog is `secondary`. With `DialogTrigger` or `DialogClose`, set `asChild` and pass a
`Button`.

Use `SubmitButton` to submit a form. Below a `<form action>` it is pending while the action runs. A
form with `onSubmit` must pass `pending`. All submit buttons of one form become pending together. The
name of a button does not change while it is pending.

### `ConfirmDialog`

Use it for each destructive action. Do not use `window.confirm` or a two-step button.

- The first focus is on Cancel. For a dialog with a field, `initialFocus` gives the field. Escape and
  Cancel close the dialog. A click outside does not.
- While `pending` is true, both buttons are disabled, and Escape does not close the dialog.
- `onConfirm` does not close the dialog. The caller closes it after a success and shows the toast.
  After a refusal the dialog stays open and shows `error`. The caller clears `error` when it opens the
  dialog again.
- A list has **one** `ConfirmDialog`, in the parent of the rows, with the row in state. A dialog inside
  a row unmounts when the row goes away. The caller keeps the row in state while the dialog closes.
- With no `trigger`, `onCloseAutoFocus` must call `preventDefault` and move the focus. If the row went
  away, move it to the heading of the section.
- Each trigger in a list has an accessible name with the object, for example "Delete key prod".

### Dates

Use `<DateTime>` for a date that is an element. Use `formatDateTime` or `formatDate` for a date inside
a sentence. The text is always UTC, for example `29 Dec 2026, 15:24 UTC` or `29 Dec 2026`. Seconds are
cut. The title of `<time>` holds the exact ISO time.

- The input is an ISO text with a zone, an ISO date, a `Date` or epoch milliseconds. A date and time
  with no zone gives `null`, and `<DateTime>` then shows `fallback`.
- A text that repeats an input value of the user stays ISO, so the user can compare it with the input.

### Toasts

Use a toast when the form or the dialog goes away after a success. A toast is one plain sentence with
no link. Keep the text inline for an error, for a result in a form that stays, and for a result that
holds a link, a token or a list of partial failures. Do not put a secret in a toast.

- `useToast` and `useToastAction` need a `ToastProvider` above them. They throw without one. The
  console shell will mount the provider (SMA-1111). The public, invite and approval pages have none.
- Call the toast in the client code that calls the action, when the promise resolves.
  `useToastAction` does this for `useActionState`. Do not call the toast in an effect that reads the
  state. A successful action can remove the component in the same commit, and the effect then never
  runs.
- Do not show a toast before a hard navigation (another zone, sign-in, sign-out). The navigation loses
  it.

### Sort and filter

New tables use `DataTable` (see "Tables (SMA-1133)").

Use these only for a list that loads completely. Do not add them to a list that the server pages or
cuts. A sort of one part of the data gives a wrong picture.

- The first render keeps the order of the server. The first click on a column sorts ascending. The
  next click sorts descending. `null` is last in both directions.
- A date column sorts by its ISO text or its number, never by the visible text.
- `TableFilter` renders nothing while the table has `FILTER_MIN_ROWS` rows or fewer and the value is
  empty. After it showed the input, it keeps the input, so the focus does not move.
- When no row matches, show `EmptyState` with "Nothing matches this filter." and keep the filter
  visible.
- The filter does not change the URL. A reload removes it.

## Charts (SMA-1123)

Charts have their own import path, `@paigasus/ui/charts`. The package root exports no chart. So a page
with no chart loads no chart code. Only `src/charts/` imports the chart library, TanStack Charts
(ADR-0037). The lint rule `paigasus/no-chart-library-import` holds this rule for all of `ts/`.
`@paigasus/app-shell` cannot import the chart path.

`StackedBarChart` shows numbers over time as vertical bars. The first series is at the bottom. One series
gives plain bars.

```tsx
import { StackedBarChart } from '@paigasus/ui/charts';

<StackedBarChart
  title="Requests for each hour"
  valueLabel="Requests"
  bucket="hour"
  series={[{ label: 'Succeeded' }, { label: 'Failed or refused', color: 'danger' }]}
  points={[{ at: '2026-12-28T14:00:00Z', values: [600, 300] }]}
/>;
```

- A chart is a client component. A server page can use it, because no prop is a function.
- `title` is not visible. It is the name of the table and of the drawing. The card around the chart shows
  the visible title, for example with `SectionCard`.
- `format` is `'number'` (default) or `'usd'`. `bucket` is `'hour'` or `'day'`. All times are UTC.
- `null` is not zero. The table and the tooltip show "No value" for `null`. The drawing has a short mark
  below the base line, and the legend has the entry "No value". A negative or non-finite value counts as
  `null`.
- The caller gives all buckets in time order. The chart fills no gap. `at` is an ISO text with a zone,
  and it is unique. An invalid or a repeated time is an error in development and in tests.
- There are 8 series colours. `color` can name a number from 1 to 8, `'danger'` or `'other'`. A series
  after the eighth gets the colour `'other'`. Group such series before the call.
- A value above zero and below 0.01 shows as `< 0.01`. The drawing shows a very small value as a bar of
  at least 1 pixel, also with up to 30 series. The table and the tooltip show the true value.
- A disclosure below the chart shows a table with each number. Its default name is "Show data" (prop
  `dataLabel`). It is a native `<details>` element.
- The disclosure is the only tab stop. The drawing is hidden from a screen reader and takes no focus, also
  on a click. A screen reader reads the legend, the unit and the table. The table is the keyboard path to
  a value. The tooltip does not pin.
- The pointer on a column shows the tooltip and a soft band behind the column. The band is at least 6
  pixels wide.
- A chart with no value shows an `EmptyState`. The table stays if there are buckets.
- There is no loading state. The server draws the chart at a width of 640 pixels, and the client draws it
  again at the real width. The height is fixed (`height`, default 240). The smallest height is 120 pixels.
  The chart draws a smaller value as 120.

### `LineChart` and `Sparkline` (SMA-1129)

`LineChart` shows a trend, and a comparison of series that do not add up, for example latency
percentiles. Use `StackedBarChart` for sums. The props are the same as for `StackedBarChart`.

- The value axis always includes zero. A line chart also takes negative values.
- A `null` breaks the line. A value with no value before and after it shows as a dot.
- Give each bucket, also a bucket with no data. Only a `null` breaks the line. If you leave out a bucket,
  the line connects the values at each side of it, and the reader sees no gap.

`Sparkline` is a small trend beside a number, for example in a `StatCard`. It is 32 pixels high and as wide
as its container.

```tsx
import { Sparkline } from '@paigasus/ui/charts';

<Sparkline values={[120, 200, null, 340]} summary="Requests, from 120 to 340" />;
```

- It has no axis, legend, tooltip, table or focus. So show its number beside it.
- `summary` is the text for a screen reader. The drawing is hidden from it.
- Its vertical axis goes from the smallest to the largest value. It does not include zero.
- It has only `<span>` and `<svg>` elements. So it is valid inside a link and inside a paragraph.

### `RankingChart` (SMA-1130)

`RankingChart` shows a breakdown, such as spend by model, as horizontal bars.

```tsx
import { RankingChart } from '@paigasus/ui/charts';

<RankingChart
  title="Spend by model"
  valueLabel="USD"
  format="usd"
  itemLabel="Model"
  items={[
    { label: 'gpt-6', value: 10 },
    { label: 'Other', value: 3, color: 'other' },
  ]}
/>;
```

- The chart does not sort. The order of `items` is the order from top to bottom.
- All bars have colour 1. Give the "Other" row the colour `'other'`, and a failed item the colour
  `'danger'`. A number as a colour has no effect.
- A long label is cut at the axis only. The label space is at most 40 % of the drawing width. The table and
  the tooltip show the full label. The heading of the tooltip card has at most three lines, in each chart.
- The label widths are estimates, not measurements. Some characters are wider than the estimate. Then
  the start of a long label can go out of the drawing on the left. It does not cover another row. The
  table has the full label. With the macOS system font, the limit is:
  - Latin, Greek and Cyrillic: 73 rare characters are wider, by 40 % at most (for example "Ѡ", "©").
  - Other scripts and symbols below U+2E80: a character can be four times its estimate (for example
    Myanmar "ဪ", Kannada "ೋ", the long dash U+2E3B).
  - At U+2E80 and above: CJK text and emoji are inside the estimate. Some Arabic ligatures are not
    (U+FDFD is 35 pixels wide, the estimate is 14).
- An emoji of many parts is estimated too wide. Its label is cut earlier than necessary.
- The height comes from the number of items: 28 pixels for each item and 52 pixels for the margins. There
  is no `height` prop. There is no limit of 120 pixels, but the empty state uses at least that height.
- A value above zero has a bar at least 1 pixel wide. The table and the tooltip show the true value.
- A chart of 1 to 3 items has no tooltip. The soft band
  stays. The exact values and the complete names are then only in the table ("Show data").
- A chart of 4 or more items has a tooltip. The card is in the top layer of the page (the `portal`
  option of the chart library), so it can extend below the chart. It opens below the hovered row, or
  above it if the viewport has no room below. It does not cover the hovered row.
- The left side of the card is at one place, 14 px from the left side of the drawing. If that side is
  out of the viewport (a scrolled or a zoomed page), the card starts at the left side of the viewport.
  The card is at most as wide as the drawing less 24 px, and it stays in the viewport. It covers labels
  and bars of other rows.
- The card is hidden from a screen reader. The table holds the same numbers.
- A browser with no popover support (for example Safari 16) gets the card at the end of `<body>`. The
  place and the width limit are the same there. A theme that is set on a part of the page, and not on
  `<html>` or `<body>`, does not apply to that card.
- A row can be partly visible, with its centre out of the viewport. Then the card opens at the side of
  the row that is visible. A scroll does not move the anchor point. The next pointer move does.
- A card above its row can be at a wrong height for one frame, when its heading gets more or fewer
  lines. This occurs only if the viewport has no room below the row.
- `itemLabel` is the head of the item column in the table. The item axis has no text.

To upgrade the library, change the exact version in the catalog of `ts/pnpm-workspace.yaml`. Dependabot
opens a separate pull request for it. Run the tests of this package, and add new screenshots of a chart in
light and in dark to that pull request.

## Tables (SMA-1133)

Use `DataTable` for a console table. It has one look for the header, the sort, the filter, the group
rows, the pages and the empty state.

- Import `DataTable` and `defineDataTable` from `@paigasus/ui/data-table`. The package root does not
  export them.
- Only the files in `src/data-table/` import the table library, `@tanstack/react-table`. A lint rule
  refuses the import in all other files.

### The definition file

Each table has one client file. It starts with `'use client'` and it exports one definition. A server
page can pass this definition to `DataTable`.

```tsx
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';

export type MemberRow = { readonly id: string; readonly email: string; readonly role: string };

export const membersTable = defineDataTable<MemberRow>({
  rowId: (row) => row.id,
  columns: (col) => [col.accessor('email', { header: 'Email', sort: true, filter: true, rowHeader: true }), col.accessor('role', { header: 'Role', sort: true, group: true })],
});
```

Obey these three import rules:

- Do not import a Server Action. The action comes in through `context`.
- Import only types from a module that imports `server-only`.
- Use the link component of the console, for example `ZoneLink`.

### Columns

`col.accessor(key, options)` reads one key of the row. `col.accessor(fn, options)` computes a value,
and it needs an `id`. `col.display(options)` has no value, for example for row actions. It needs an
`id`, and it cannot sort, filter or group.

A column takes these options. It takes no option of the library.

| Option         | Type                                | Meaning                                                                       |
| -------------- | ----------------------------------- | ----------------------------------------------------------------------------- |
| `id`           | `string`                            | necessary for a function accessor and for `col.display`                       |
| `header`       | `string`                            | necessary; the header, the group control and the group row use it             |
| `cell`         | `({ row, getValue, context })`      | the renderer; the default prints the value                                    |
| `sort`         | `boolean`                           | the column can sort the table by the accessor value                           |
| `filter`       | `boolean`                           | the text filter reads this column                                             |
| `filterText`   | `(row) => string`                   | the text that the filter reads; the default is the value as text              |
| `group`        | `boolean`                           | the column can group the table                                                |
| `groupValue`   | `(row) => string \| number \| null` | the value that makes the groups; the default is the accessor value            |
| `groupLabel`   | `(value) => string`                 | the text of a group value; a `null` or empty value always has the text "None" |
| `headerHidden` | `boolean`                           | only a screen reader reads the header                                         |
| `rowHeader`    | `boolean`                           | the cell is a `<th scope="row">`                                              |
| `align`        | `'start' \| 'end'`                  | the alignment of the header and the cells                                     |
| `cellProps`    | `(row, context) => attributes`      | `className`, `id`, `data-*` and `aria-*` of the `<td>`                        |

A definition also has these keys:

- `rowId(row)` is necessary. It gives a stable and unique id.
- `rowProps(row, context)` gives attributes of the `<tr>`.
- `detail(row, context)` renders an area below the row. `null` means no area.
- `recordProps(row, context)` gives attributes of the `<tbody>` of a record. It needs `detail`.
- `columnVisible(columnId, context)` hides a column on a condition. A hidden column does not sort or
  group the table, and the text filter does not read it.

Obey these rules for a header and for the sort:

- A hidden header (`headerHidden`) has no sort button, also with `sort: true`.
- An empty text sorts last in both directions, like `null` and `undefined`. In `useTableView`, an empty
  text is first in the ascending direction.

The second type parameter of `defineDataTable` is the type of `context`. When you set it, `DataTable`
needs the `context` prop. A server page passes only serializable values and Server Actions in
`context`. A client parent can also pass callbacks and state.

### `DataTable` and its two modes

`table`, `rows` and `mode` are necessary. Give the table an accessible name with `label` or
`labelledBy`. `caption`, `empty`, `toolbar` and `data-testid` are optional.

```tsx
<DataTable table={membersTable} rows={rows} label="Members" mode={{ kind: 'complete', truncated }} />
```

```tsx
<DataTable table={membersTable} rows={rows} label="Members" mode={{ kind: 'server', pager: { label: 'Member pages', previousHref, nextHref } }} empty={{ title: 'No members' }} />
```

- Use `complete` when the browser has the list. `truncated` is necessary.
- `truncated` is true when the server cut the list. The table then has pages, but no sort, no filter
  and no grouping. A sort of one part of the data gives a wrong picture. The page shows its own note
  about the cut.
- With `truncated: false`, the table sorts, filters, groups and pages the rows. A grouped table has no
  pages.
- `mode` takes three optional keys in `complete`:
  - `pageSize` is the number of rows of a page. The default is 50. It also replaces a number below 1.
  - `filterLabel` is the label of the filter input. The default is `'Filter'`.
  - `groupLabel` is the label of the group control. The default is `'Group by'`. It is not the column
    option of the same name.
- The filter input shows when the table has more than `FILTER_MIN_ROWS` (10) rows and a visible column
  has `filter: true`. After it showed, it stays when the rows become fewer.
- The filter reads only visible columns. When the last visible filter column hides, the input goes away
  and the table removes the filter.
- The sort, the filter and the grouping are not in the URL. A reload removes them.
- Use `server` when the browser has one page. The table shows the `Pager` with the hrefs of the page.
  It ignores `sort`, `filter` and `group`. Use `pager: null` for a list with no pages.
- A server-paged table gets sort when SMA-1134 is complete.

With no rows and an `empty` prop, the table shows an `EmptyState`. `empty` has the shape
`{ title, description?, headingLevel? }`. `headingLevel` is 2, 3 or 4, and the default is 3. With no
rows and no `empty` prop, the table shows only the toolbar and the pager. In server mode, a page after
the end of the list has no rows and a `previousHref`. The table then shows "No more rows.".

### Rows

Each field of `rows` goes into the page payload, also a field that no column shows. Make a view type
that holds only the fields that the definition reads. Do not pass a proto message.

### State in a cell

A cell and a detail area hold no state that must stay after a change of the page, the grouping or the
filter. The parent holds such state. For example, a list has one `ConfirmDialog` in the parent.

## The approval view (`src/approval/`)

`ApprovalDetails`, `DecisionForm` and the texts in `APPROVAL_COPY` are shared by the gateway console and
the agents console. Only `decision-form.tsx` is a `'use client'` module. `state.ts` and
`approval-details.tsx` can run in a server component. `DecisionForm` takes the hidden inputs as
`fields` and rejects a field named `decision`. A server component cannot pass `failureTail` to it, so
a console wraps the form in its own client component (see gateway-console's `decision-form.tsx`).
`tests/approval-structure.test.ts` bans next, SDK and `server-only` imports, `console.*` and the IAM
runtime names in that directory, because the approval path holds a token.

## The axe limit: contrast is not covered

The jsdom test tier runs `axe-core` against rendered components (see
`expectNoAxeViolations` in the test harness) and asserts on roles, accessible names, ARIA state
and ARIA labelling. It does **not**, and cannot, assert on `color-contrast`: axe's
`color-contrast` rule needs real layout (computed styles, actual pixel geometry, font
rendering) to measure contrast ratios, and jsdom performs no layout at all — every element
reports a zero-size box. axe silently skips (does not fail) any rule it cannot evaluate in that
environment, so a green `expectNoAxeViolations()` run says nothing about whether a token pairing
is readable. Do not read the green as covering contrast. Contrast is a design responsibility,
decided once in the token layer (`src/styles/tokens.css`), not re-verified per component.

## The per-consumer `@source` obligation

Tailwind v4 does not scan `node_modules` by default, which is how pnpm resolves
`@paigasus/ui` into a consumer's tree. A green `iam-console-ts:test` — the
`ci/tailwind-source/run.mjs` guard described in that directory's own README — proves only that
**the console** still reaches this package's classes in production. It says nothing about a
second zone app.

Every new consumer must add, to its own global stylesheet:

- its own `@source` line resolving to `ts/packages/paigasus-ui/src`. **Tailwind resolves an
  `@source` path relative to the stylesheet that declares it, not to the repository root**, so
  each consumer must work out its own relative path rather than copying another app's. The
  console's stylesheet sits at `ts/apps/iam-console/app/globals.css` and therefore writes
  `@source '../../../packages/paigasus-ui/src';` — an app at a different depth needs a different
  number of `../` segments. Copying that line verbatim points Tailwind at a path that does not
  exist, and a non-existent `@source` is not an error: it scans nothing and the package's classes
  are silently absent from the production build, which is the exact failure this section exists to
  prevent.
- its own `@import '@paigasus/ui/styles.css'`, and
- its own probe assertion (a copy of, or a task wired the same way as,
  `ci/tailwind-source/run.mjs` against that app's own build output).

Without all three, the app's production build silently drops this package's classes — the
failure surfaces as broken styling in the browser, not as a build error, and no existing CI gate
catches it for an app other than the console. See `ci/tailwind-source/README.md` for the guard
mechanics and CLAUDE.md's Gotchas section for why the scan root is CWD-relative.

## The `shadcn` CLI is not usable in this package

`components.json` is committed, configured for shadcn's monorepo mode, per ADR-0021's
"configured once" instruction. **Running it is still not safe.** Do not run `pnpm dlx shadcn add
<component>` and commit its output without reading this section first.

**Measured against `shadcn@latest`, 2026-09 (Task 9, fix round 1).** Two separate defects, and
fixing one does not fix the other:

1. **Wrong file location**, caused by this package's `tsconfig.json` carrying no `@/*` path — the
   CLI's `aliases.components`/`aliases.utils` in `components.json` are `@/...` specifiers, and
   with nothing to resolve them the CLI writes to a **literal** `./@/components/` directory
   instead of `src/components/`. Verified fixable: adding a `paths: { "@/*": ["./src/*"] }`
   mapping to `tsconfig.json` and re-running (`shadcn add tooltip`) does land the file at
   `src/components/tooltip.tsx`.
2. **A spurious dependency, unaffected by the above fix.** Even with file placement corrected,
   the generated component still contains `import { cn } from "cn"` and `package.json` gains
   `"cn": "^0.2.6"` — a real, unrelated package on the npm registry that happens to share a name
   with this package's own `cn` utility (`src/lib/cn.ts`). This is baked into the shadcn registry
   item's source, not a resolvable consequence of `aliases.utils`. Generated components also
   pull in `lucide-react` (not a dependency here) and expect a sibling `Button` component that
   does not exist in this package.

Every component in `src/components/` — `Dialog` (`dialog.tsx`), `DropdownMenu`
(`dropdown-menu.tsx`), `Popover` (`popover.tsx`), `Command` (`command.tsx`), `Combobox`
(`combobox.tsx`), `Label`/`Input`/`Field` (`form.tsx`), `EmptyState` (`empty-state.tsx`) and
`ErrorState` (`error-state.tsx`), alongside the `Table` family (`table.tsx`) this list's shape
follows — was therefore **hand-written** against the unified `radix-ui` package, following the shape and
comment density of `src/components/table.tsx`, rather than generated and normalised. If a future
task uses the CLI as a starting point regardless, it must still, at minimum:

- delete the spurious `cn` dependency from `package.json` and re-point the import at `../lib/cn`;
- remove any individual `@radix-ui/react-*` packages the CLI adds and re-point imports at the
  unified `radix-ui` package;
- replace any `lucide-react` icon and any dependency on a local `Button` component that does not
  exist here;
- add the SPDX header above `'use client'`, and do the type-level rework `tsconfig.base.json`'s
  `exactOptionalPropertyTypes`, `verbatimModuleSyntax`, `noUncheckedIndexedAccess` and
  `isolatedModules` demand — shadcn output satisfies none of the first three.

## `cmdk` and `radix-ui` can split Radix's Dialog — `Command.Dialog` is banned

`cmdk` depends on `@radix-ui/react-dialog`, `@radix-ui/react-id`, `@radix-ui/react-primitive`
and `@radix-ui/react-compose-refs` individually, while this package depends on the unified
`radix-ui`, which declares the same modules as ordinary dependencies of its own.

**Today there is exactly ONE copy of each.** `ts/pnpm-lock.yaml` holds a single
`@radix-ui/react-dialog@1.1.23` resolution and a single snapshot, shared by `radix-ui@1.6.7`,
`cmdk@1.1.1` and `@radix-ui/react-alert-dialog`. `radix-ui` declares no `bundledDependencies`.
An earlier revision of this section, and of the spec, claimed two copies already existed; that
was wrong, and the lockfile is what settles it.

**The hazard is latent, not present.** `radix-ui` pins its Radix dependencies **exactly**
(`"@radix-ui/react-dialog": "1.1.23"`), while `cmdk` uses a **caret** (`"^1.1.6"`). They
deduplicate only because the exact pin happens to fall inside the caret. A `radix-ui` bump past
cmdk's range splits them into two resolutions, with no install error and no warning.

**So the ban stands.** Nothing here may compose across Radix copies: a trigger from one copy
does not open content from the other, the failure is silent at runtime (no error, no warning),
and jsdom tests may not surface it either. cmdk's own Radix modules are reachable only through
`Command.Dialog`, so `Command.Dialog` is **banned** — do not use it, even though `cmdk` exports
it. It costs nothing today, and it is what makes the split above a non-event when it happens.
`Combobox` (`src/components/combobox.tsx`) composes `radix-ui`'s own `Popover` with cmdk's
plain `Command`; `Dialog` (`src/components/dialog.tsx`) comes from `radix-ui` only. See the
header comment in `src/components/command.tsx` for the fuller version of this rule.
