# Chart layer: frame and stacked bars (SMA-1123) Implementation Plan

> **This plan is done (PR 799).** The design `docs/superpowers/specs/2026-12-30-ui-chart-layer-design.md` holds the built state.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the chart layer to `@paigasus/ui`: the library, the shared frame, the colours, the guards and
`StackedBarChart`.

**Architecture:** Only `src/charts/` imports TanStack Charts. Pure modules clean the data and make the texts.
`ChartFrame` draws the legend, the disclosure and the table. A wrapper adds one chart definition.

**Tech Stack:** React 19, TypeScript, `@tanstack/charts`, Tailwind v4, vitest with Testing Library and axe,
ESLint flat config.

**Spec:** `docs/superpowers/specs/2026-12-30-ui-chart-layer-design.md`. Read it first. ADR-0037 (Notion).

**Branch:** `feature/sma-1123-ui-chart-layer`, from `main`. This plan replaces
`2026-12-29-sma-1123-ui-bar-chart.md`. PR 786 does not merge.

## Global Constraints

- Paths are relative to `ts/packages/paigasus-ui/`, unless they start with `ts/`, `docs/` or `.github/`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run commands from
  the root of the repository.
- Unit tests: `pnpm -C ts/packages/paigasus-ui exec vitest run <file>`. `pnpm --filter … test` runs nothing.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commits: `feat(ts): … (SMA-1123)`, lines of 100 characters or less, signed, with the co-author trailer of
  the session. No `--no-verify`, no amend followed by reset.
- The key of the parent issue must not appear in a branch name, a commit or a pull request text.
- Comments, documents and UI texts are in Simplified Technical English.
- Only `src/charts/` imports `@tanstack/charts`. Nothing imports `@tanstack/react-charts`. Tests do not import
  the library.
- No library type and no function in a public prop. No `next/*` and no `@paigasus/*` import.
- No console page changes in a commit. The measurement in Task 6 changes one page and removes the change.
- Texts, exact: "Show data", "No data", "No value", "Hour (UTC)", "Day (UTC)", "Unit: <valueLabel>".
- Do not install host software. Do not commit a Playwright host configuration.

## Review Focus

1. Two series with the same label. Each one keeps its own bars, legend entry and table column. Task 5.
2. A label that contains HTML. It stays text in the axis, the tooltip and the table. Task 5.
3. New data after a filter change, with fewer points. No old bar and no old tooltip text stays. Task 5.
4. All spend is far below one cent. The axis labels differ, and no value shows as zero. Task 3.
5. A user clicks a bar and then uses Tab. The focus goes to "Show data", not into the drawing. Task 5.

## File map

| File | Responsibility |
|---|---|
| `src/charts/types.ts` | the public types, no import of the library |
| `src/charts/colors.ts` | `ChartColor` to a CSS variable |
| `src/charts/format.ts` | numbers and money |
| `src/charts/label-indexes.ts` | which buckets get a label (from PR 786) |
| `src/charts/time-series.ts` | clean time data, bucket names, axis texts |
| `src/charts/frame.tsx`, `src/charts/tooltip-card.tsx` | the shared parts |
| `src/charts/stacked-bars.tsx` | the first wrapper |
| `src/charts/index.ts` | the public surface (Task 6 decides if it stays) |
| `tests/charts/support.ts` | the test helpers for all wrappers |

Tasks run in order. Task 2 and Task 3 can run at the same time.

---

### Task 1: The dependency and the import rule

**Files:**
- Modify: `ts/pnpm-workspace.yaml` (catalog), `package.json`, `ts/pnpm-lock.yaml`, `.github/dependabot.yml`
- Modify: `ts/packages/paigasus-next-config/src/eslint.mjs`, `ts/eslint.config.js`
- Test: `ts/packages/paigasus-next-config/tests/no-chart-library-import.test.ts` (new),
  `ts/packages/paigasus-next-config/tests/boundaries.test.ts`

**Interfaces:**
- Produces: `noChartLibraryImport` (a rule module) and `libraryRules: import('eslint').Linter.Config[]`, both
  exported from `eslint.mjs`. The rule name is `paigasus/no-chart-library-import`.

- [ ] **Step 1: Select the version.** Run `pnpm view @tanstack/charts time --json`. Rule: take the newest 1.x
  version that is older than 24 hours. If it is not 1.6.1, read its release notes, and check in the type files
  that `renderTooltipBody`, `sticky`, `keyboard` and `ticks.values` still exist. Write the version and its
  release time in the pull request.
- [ ] **Step 2: Add the dependency.** Catalog: `'@tanstack/charts': <version>`, exact, no caret, with a comment
  that names ADR-0037 and the group in `dependabot.yml`. `package.json`: `"@tanstack/charts": "catalog:"` in
  `dependencies`. Run `pnpm -C ts install`, then `CI=true pnpm -C ts install --frozen-lockfile`.
  Expected: exit 0. The notice "Packages awaiting approval: @tanstack/charts skills" can appear. Do not run
  `pnpm approve`. Do not add an `allowBuilds` entry: the package has no install script.
- [ ] **Step 3: Check the licences of the new lockfile packages.** Read `license` in each installed
  `package.json`. Expected: only MIT, ISC and BSD-3-Clause. Write the count in the pull request.
- [ ] **Step 4: Dependabot.** Below the npm entry, add the group `tanstack-charts` with the shape of `napi-cli`
  (`applies-to: version-updates`, pattern `"@tanstack/charts"`, `minor` and `patch`). Add
  `"@tanstack/charts"` to `exclude-patterns` of `npm-minor-patch`.
- [ ] **Step 5: Write the failing rule test.** Use the structure of `no-js-relative-specifier.test.ts`.

```ts
ruleTester.run('paigasus/no-chart-library-import', noChartLibraryImport, {
  valid: ["import { StackedBarChart } from '@paigasus/ui/charts';", "import { x } from '@tanstack/charts-extra';",
    "import { useQuery } from '@tanstack/react-query';", "const m = import(name);"].map(valid),
  invalid: ["import { barY } from '@tanstack/charts';", "import '@tanstack/charts';",
    "import type { ChartDefinition } from '@tanstack/charts';", "import { Chart } from '@tanstack/charts/react';",
    "export { barY } from '@tanstack/charts';", "export * from '@tanstack/charts/polar';",
    "const m = import('@tanstack/charts');", "type C = import('@tanstack/charts').ChartDefinition;",
    "import { Chart } from '@tanstack/react-charts';"].map(invalid), // one error each, messageId 'chartLibrary'
});
```

  Scope test through `libraryRules`, one row for each path. Refused: `apps/gateway-console/app/page.tsx`,
  `apps/iam-console/tests/unit/a.test.ts`, `packages/paigasus-app-shell/src/a.tsx`,
  `packages/paigasus-ui/src/index.ts`, `packages/paigasus-ui/src/components/a.tsx`,
  `packages/paigasus-ui/tests/charts/a.test.tsx`. Allowed: `packages/paigasus-ui/src/charts/line.tsx`.
- [ ] **Step 6: Write the failing spread tests** in `boundaries.test.ts`: "carries every libraryRules entry in
  its EXPORTED array" (copy the assertion for `sourceRules`), and one test that lints a real file through the
  shipped config: `lintText` with an import of `@tanstack/charts` at
  `apps/gateway-console/app/(public)/page.tsx` gives one `paigasus/no-chart-library-import` message and no
  fatal message.
- [ ] **Step 7: Run** `pnpm -C ts/packages/paigasus-next-config exec vitest run`. Expected: FAIL, no export.
- [ ] **Step 8: Implement.** Match `/^@tanstack\/(charts|react-charts)(\/|$)/`. Add the rule to the present object
  `paigasusPlugin`, because ESLint refuses two different plugin objects with one name. The block is
  `paigasus/library/no-chart-library-import`, files
  `['{apps,packages}/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}']`, ignores `['packages/paigasus-ui/src/charts/**']`.
  Do not add it to `boundaryRules` or `sourceRules`: a test holds the length of `sourceRules`. Spread
  `...libraryRules` in `ts/eslint.config.js`.
- [ ] **Step 9: Run again.** Expected: PASS. Then `TSESTREE_SINGLE_RUN=false pnpm -C ts exec eslint .`.
  Expected: no error.
- [ ] **Step 10: Commit.** `feat(ts): add TanStack Charts and allow it only in the chart layer (SMA-1123)`

---

### Task 2: The colour tokens

**Files:**
- Modify: `src/styles/tokens.css` (all three theme blocks)
- Create: `src/charts/types.ts`, `src/charts/colors.ts`
- Test: `tests/charts/chart-tokens.test.ts`. Port the functions `values`, `luminance` and `contrast` from
  `origin/feature/sma-1123-ui-bar-chart:ts/packages/paigasus-ui/tests/bar-chart-contrast.test.ts`.

**Interfaces:**
- Produces: all types of section 3 of the spec in `types.ts`, exact names and fields, and:

```ts
/** `color`, or the colour of the position (0-based). A position after the eighth gives 'other'. */
export function chartColor(color: ChartColor | undefined, position: number): string; // 'var(--pgs-chart-1)'
export const NO_VALUE_COLOR = 'var(--pgs-chart-no-data)';
```

- [ ] **Step 1: Write the failing tests.** For each theme block (light, system dark, explicit dark):

```ts
expect(values(token)).toHaveLength(3); // chart-1 … chart-8, chart-other, chart-no-data
for (const surface of ['background', 'card', 'popover']) expect(contrast(color, surfaceColor)).toBeGreaterThanOrEqual(3);
expect(Math.abs(lightness(n + 1) - lightness(n))).toBeGreaterThanOrEqual(0.1); // n = 1 … 7
expect(hueDistance(hue(n), destructiveHue)).toBeGreaterThanOrEqual(45); // n = 1 … 8
```

  `chartColor(undefined, 0)` is `var(--pgs-chart-1)`. `chartColor(undefined, 8)` is `var(--pgs-chart-other)`.
  `chartColor('danger', 0)` is `var(--pgs-destructive)`. `chartColor(3, 0)` is `var(--pgs-chart-3)`. The two
  dark blocks have equal values. The file has no `--color-chart-`.
- [ ] **Step 2: Run the file.** Expected: FAIL.
- [ ] **Step 3: Add the tokens** `--pgs-<name>`. These start values pass the contrast rule on `background` and
  `card`:

| Token | Light `oklch` | Dark `oklch` (both blocks) |
|---|---|---|
| `chart-1` | `0.48 0.17 262` | `0.66 0.15 262` |
| `chart-2` | `0.64 0.12 75` | `0.82 0.13 80` |
| `chart-3` | `0.5 0.09 180` | `0.64 0.1 180` |
| `chart-4` | `0.62 0.17 310` | `0.78 0.13 310` |
| `chart-5` | `0.46 0.11 145` | `0.66 0.14 145` |
| `chart-6` | `0.64 0.11 225` | `0.83 0.09 225` |
| `chart-7` | `0.45 0.17 295` | `0.62 0.17 295` |
| `chart-8` | `0.62 0.12 120` | `0.82 0.14 120` |
| `chart-other` | `0.62 0.015 286.1` | `0.6 0.015 286.1` |
| `chart-no-data` | `0.552 0.016 285.9` | `0.705 0.015 286.1` |

- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add the chart colours to the token layer (SMA-1123)`

---

### Task 3: Texts and time data

**Files:**
- Create: `src/charts/format.ts`, `src/charts/label-indexes.ts`, `src/charts/time-series.ts`
- Modify: `src/lib/date-time.ts`
- Test: `tests/charts/format.test.ts`, `tests/charts/label-indexes.test.ts`, `tests/charts/time-series.test.ts`,
  `tests/date-time.test.tsx`
- Port: `labelIndexes` from the branch `origin/feature/sma-1123-ui-bar-chart`, file `src/lib/bar-scale.ts`, and its
  last test from `tests/bar-scale.test.ts`. Do not port `niceMax` and `axisTicks`.

**Interfaces:**
- Consumes: `types.ts`, `chartColor` (Task 2).
- Produces:

```ts
// format.ts
export function formatValue(value: number, format: ChartFormat): string; // tooltip and table
export function formatAxisValue(value: number, format: ChartFormat): string;
// label-indexes.ts
export function labelIndexes(count: number, limit: number): readonly number[];
// lib/date-time.ts, not exported from the package root
export function formatAxisHour(value: DateInput): string | null; // "14:00"
export function formatAxisDay(value: DateInput): string | null; // "28 Dec"
// time-series.ts
export interface TimeRow {
  readonly index: number; // the position in `points`; the key of the bucket
  readonly time: Date | null; // null for an invalid `at`
  readonly drawn: boolean; // false for an invalid or a repeated time
  readonly name: string; // "28 Dec 2026, 14:00 UTC", "28 Dec 2026", or the raw text
  readonly values: readonly (number | null)[]; // one for each series
}
export interface PreparedSeries { readonly label: string; readonly color: string }
export interface PreparedTimeSeries {
  readonly rows: readonly TimeRow[];
  readonly series: readonly PreparedSeries[];
  readonly timeLabel: 'Hour (UTC)' | 'Day (UTC)';
  readonly hasMissing: boolean; // a null in a drawn row
  readonly isEmpty: boolean; // no drawn row has a value
}
export function cleanValue(value: number | null | undefined, allowNegative: boolean): number | null;
export function prepareTimeSeries(
  input: Pick<TimeSeriesProps, 'series' | 'points' | 'bucket'>,
  options: { readonly allowNegative: boolean },
): PreparedTimeSeries;
/** Row index to label, at most `limit` labels, for the drawn rows only. */
export function axisLabels(rows: readonly TimeRow[], bucket: 'hour' | 'day', limit: number): ReadonlyMap<number, string>;
```

- [ ] **Step 1: Write the failing format tests.**

| Input | `formatValue` | `formatAxisValue` |
|---|---|---|
| `0` number, usd | `0`, `$0.00` | `0`, `$0` |
| `1234567` number, usd | `1,234,567`, `$1,234,567.00` | `1.23M`, `$1.23M` |
| `1234.56` usd | `$1,234.56` | `$1.23K` |
| `2.345` number | `2.35` | `2.35` |
| `0.004` number, usd | `< 0.01`, `< $0.01` | `0.004`, `$0.004` |
| `-0.004` number, usd | `> -0.01`, `> -$0.01` | `-0.004`, `-$0.004` |
| `-1200` number, usd | `-1,200`, `-$1,200.00` | `-1.2K`, `-$1.2K` |
| `0.00002` and `0.00004` usd | `< $0.01` | `$0.00002`, `$0.00004` |
| `0.0000001` number | `< 0.01` | `0.0000001` |
| `1.5e15` number | `1,500,000,000,000,000` | `1500T` |

- [ ] **Step 2: Write the failing date tests**, also with `TZ=America/New_York`:
  `formatAxisHour('2026-12-28T14:00:00Z')` is `14:00`. `formatAxisDay('2026-09-05T00:00:00Z')` is `5 Sep`. Both give
  `null` for `soon`.
- [ ] **Step 3: Write the failing time tests.**

```ts
it('names an hour and a day', …) // '28 Dec 2026, 14:00 UTC' with 'Hour (UTC)'; '28 Dec 2026' with 'Day (UTC)'
it('cleans the values', …) // [NaN, -1, Infinity] gives [null, null, null]; with allowNegative, -1 stays; -0 gives 0
it('fills a missing value and drops an extra one', …) // two series: [5] gives [5, null]; [1, 2, 3] gives [1, 2]
it.each(['soon', '2026-12-28T14:00:00'])('throws for the invalid time %s', …) // toThrow(/not a valid time/)
it('throws for a repeated time', …) // toThrow(/more than one time/), also for two texts of the same instant
it('keeps each row in production', …) // vi.stubEnv('NODE_ENV', 'production'): 'soon' has drawn false, time null and
//   name 'soon'; of two equal times the first has drawn true, the second drawn false; both keep their values
it('is empty when no drawn row has a value', …) // [] and all null: true; one zero: false
it('gives a day to the first label of each day', …) // 48 hours from 2026-12-28T14:00Z, limit 8:
//   ['28 Dec 14:00', '20:00', '29 Dec 02:00', '08:00', '14:00', '20:00', '30 Dec 02:00', '08:00']
it('gives at most the limit', …) // 366 days, limits 8 and 4; the first row has a label
```

- [ ] **Step 4: Run the four files.** Expected: FAIL.
- [ ] **Step 5: Implement.** `formatAxisValue` rounds to 3 significant digits first, then selects the suffix from a
  table K, M, B, T. The steps of the axis are 1, 2 or 5 times a power of ten, so 3 digits keep the labels
  different. Numbers use `Intl.NumberFormat('en-US')` only, no default locale and no exponent. Repeated times compare
  by epoch milliseconds. The error shows when `process.env.NODE_ENV !== 'production'`.
- [ ] **Step 6: Run again**, and once more with `TZ=America/New_York`. Expected: PASS.
- [ ] **Step 7: Commit.** `feat(ts): add the texts and the time data of the charts (SMA-1123)`

---

### Task 4: The frame

**Files:**
- Create: `src/charts/frame.tsx`, `src/charts/tooltip-card.tsx`, `tests/charts/support.ts`
- Test: `tests/charts/frame.test.tsx`. Port the tests for the table, the unit, the disclosure, the legend, the scroll
  container and axe from `origin/feature/sma-1123-ui-bar-chart:ts/packages/paigasus-ui/tests/bar-chart.test.tsx`.
  Port the table markup from `src/components/bar-chart.tsx` of the same branch.

**Interfaces:**
- Consumes: `ChartFrameProps` (public), `formatValue`, `NO_VALUE_COLOR`, `EmptyState`.
- Produces:

```tsx
export interface FrameLegendEntry { readonly label: string; readonly color: string }
export interface FrameRow { readonly name: string; readonly values: readonly (number | null)[] }
export interface FrameProps extends ChartFrameProps {
  readonly legend: readonly FrameLegendEntry[]; // empty: no series entry
  readonly hasMissing: boolean; // adds the entry "No value"
  readonly isEmpty: boolean; // EmptyState in place of the drawing
  readonly height: number;
  readonly rowLabel: string; // the head of the first column
  readonly valueHeads: readonly string[]; // the heads of the value columns
  readonly rows: readonly FrameRow[];
  readonly children: ReactNode; // the drawing
}
export function ChartFrame(props: FrameProps): ReactElement;

export interface TooltipLine { readonly label: string; readonly color: string; readonly value: number | null }
export interface TooltipCardProps {
  readonly heading: string;
  readonly lines: readonly TooltipLine[];
  readonly format: ChartFormat;
}
export function TooltipCard(props: TooltipCardProps): ReactElement;
```

```ts
// tests/charts/support.ts
export function drawing(container: HTMLElement): SVGSVGElement; // svg.ts-chart
/** The elements of one mark type below .ts-chart__marks with this value in `fill` or `stroke`. */
export function marks(container: HTMLElement, type: 'bar' | 'line' | 'dot' | 'text', color: string): SVGElement[];
export function axisTexts(container: HTMLElement): string[];
/** Gives the drawing a rectangle of the size of its viewBox, moves the pointer, and waits for the tooltip. */
export function hover(container: HTMLElement, x: number, y: number): Promise<HTMLElement>;
/** The library reads its width from getBoundingClientRect. Call it before render. Undo it in afterEach. */
export function stubWidth(width: number): () => void;
```

- [ ] **Step 1: Write the failing tests** with a plain `<p>drawing</p>` as the child.
  - Ported, same assertions: the table with its column heads, row heads and numbers; zero against "No value"; one
    reading of each number; the closed and open disclosure; `dataLabel`; no scroll container; no legend for one series
    with no missing value; axe.
  - `Unit: Requests` is readable, and `title` is the name of the table and not visible elsewhere.
  - The drawing has an `aria-hidden="true"` parent. `fireEvent.mouseDown` on the child gives
    `defaultPrevented === true`.
  - `isEmpty` with no rows: the heading "No data" with level 3, a box with the height of the chart, no `<details>`, no
    drawing. `isEmpty` with rows: the heading, the `<details>` and the table. `emptyTitle` replaces the text.
  - Two rows with equal names: both are in the table, and React logs no key error.
  - `TooltipCard` shows the heading, one line for each entry, and "No value" for `null`. It has the classes
    `bg-popover`, `text-popover-foreground`, `border-border` and `rounded-pgs`.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.** Both files have `'use client'`. Use plain `<table>` markup, because the scroll container
  of `Table` is a tab stop. A legend mark is a small SVG with `fill={color}`. React keys are positions. The card
  carries its own colours: with a custom body, the library makes its own card transparent.
- [ ] **Step 4: Run again.** Expected: PASS. Run eslint on the package: `jsx-a11y` must accept `onMouseDown` on the
  hidden element with no suppression.
- [ ] **Step 5: Commit.** `feat(ts): add the shared frame of the charts (SMA-1123)`

---

### Task 5: `StackedBarChart`

**Files:**
- Create: `src/charts/stacked-bars.tsx`
- Test: `tests/charts/stacked-bars.test.tsx`

**Interfaces:**
- Consumes: Tasks 2 to 4.
- Produces: `export function StackedBarChart(props: TimeSeriesProps): ReactElement`.

The definition, checked in a throwaway test with 1.6.1:
- `defineChart(({ width, height }) => …, { focus: 'group-x', tooltip: { use: tooltip, sticky: false } })`, with
  `keyboard: false` in the first argument.
- `barY` with `x: String(row.index)`, `z` and `color` = the position of the series as text, and
  `layout: stack({ order })`. The band scale has a padding of 0.2.
- The vertical scale is `scaleLinear().domain([0, top])` with `nice` and `grid`. `top` is the largest sum, or 1.
- The tick values come from `axisLabels(rows, bucket, width < 420 ? 4 : 8)`.
- A drawn value above zero is at least `top / (height - 64)`. This gives 1.07 pixels at a height of 240.
- The "No value" mark: a `text` mark with one entry for each drawn row that has a `null`, `y` 0, text `–`, `dy` 6 and
  `NO_VALUE_COLOR`.
- `Chart` from `@tanstack/charts/react/tooltip`, `initialWidth={640}`, `height` 240 by default. `renderTooltipBody`
  reads the row by the `index` of the first point and gives `TooltipCard` the clean values, not the raised ones.

- [ ] **Step 1: Write the failing tests** with the data of PR 786: 13:00 `[1200, 0]`, 14:00 `[600, 300]`, 15:00
  `[null, null]` on 2026-12-28, series "Succeeded" and "Failed or refused" (`'danger'`).

```tsx
it('stacks the second series on the first', …) // at 14:00 the lower edge of the danger bar is the upper edge of the
//   first bar (toBeCloseTo), and its height is half. Zero gives a bar of height 0.
it('marks a bucket with no value below the base line', …) // one text mark in the no-data colour, y above the base line value
it('marks a bucket with one null and draws the other series', …)
it('makes a small value visible', …) // 1_000_000 and 1: the small bar is >= 1 and <= 2 high; the table shows '1'
it('shows both axis texts and the bucket labels', …) // 'Requests', 'Hour (UTC)', '28 Dec 13:00', '14:00'
it('shows at most 8 labels, and 4 when it is narrow', …) // 366 days; the second case uses stubWidth(320)
it('shows the whole bucket in the tooltip', …) // at 14:00: '28 Dec 2026, 14:00 UTC', 'Succeeded', '600', '300'
it('opens the tooltip at a bucket with no value', …) // 'No value' two times
it('does not pin the tooltip and does not take the focus', …) // user.click on the drawing: no role="dialog",
//   document.body has the focus; then user.tab() gives the focus to 'Show data'
it('hides the drawing and its live region', …) // drawing and tooltip have an aria-hidden ancestor; tabindex is '-1'
it('uses only colour tokens', …) // no /#[0-9a-f]{3,8}\b|rgb\(|oklch\(/ in the drawing
it('keeps two series with the same label', …) // two legend entries, two columns, two bars in one bucket
it('keeps HTML in a label as text', …) // series label '<img src=x onerror=alert(1)>': no img element after hover
it('follows new data', …) // rerender with one point: one bar in the first colour, and one table row
it.each(…)('draws no NaN with %s', …) // [], zeros, one value, [NaN, -1]; [] shows 'No data'
it('draws on the server and hydrates with no error', …) // renderToString contains 'ts-chart__bar'; console.error not called
it('has no axe violation', …)
```

- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.** The file has `'use client'`. Let TypeScript infer the type of the definition:
  `Chart` refuses an annotation with `ChartDefinition`. Keep the definition in `useMemo`.
- [ ] **Step 4: Run again.** Expected: PASS. Then `pnpm -C ts/packages/paigasus-ui exec tsc --noEmit`.
- [ ] **Step 5: Prove that the tests bite.** Remove each of these alone, see a red test, and put it back:
  `sticky: false`, the `mousedown` guard, the minimum value, the null mark. Write the four results in the task report.
- [ ] **Step 6: Commit.** `feat(ts): add StackedBarChart (SMA-1123)`

---

### Task 6: The import path, the export guards and the README

**Files:**
- Create: `src/charts/index.ts` (or subpaths, see the rule), `tests/charts/public-surface.test.ts`
- Modify: `package.json` (`exports`), `README.md`
- Temporary, never committed: `src/charts/donut-probe.tsx`, `ts/apps/gateway-console/app/(public)/page.tsx`, one
  Playwright spec and one Playwright host configuration

**Interfaces:**
- Produces: the public import path. Plans SMA-1129 and SMA-1130 add their wrapper in the same form.

- [ ] **Step 1: Prepare the measurement.** `index.ts` has no `'use client'`. It exports `StackedBarChart`, the public
  types and, for now, `DonutProbe`: a client component that draws `polar` with `pie` and `radialArc` from
  `@tanstack/charts/polar`. Add `"./charts": "./src/charts/index.ts"` to `exports`. The page `/gateway/` needs no
  sign-in, so it shows the chart.
- [ ] **Step 2: Measure four builds** of gateway-console: (a) no chart, (b) `StackedBarChart` only, (c) both charts,
  (d) the page of (b) with `DonutProbe` not exported. For each build: `rm -rf .next/static`,
  `pnpm exec next build`, and copy `.next/static` to `.next/standalone/apps/gateway-console/.next/static`. Load the
  page through the e2e harness (`tests/e2e/support/harness.ts`). Collect each response with the resource type
  `script`. Record the sum of `gzipSync(body, { level: 9 }).length`, and if a body contains
  `pie: value at index`. This text is only in the polar code.
- [ ] **Step 3: Decide the import path before you commit `exports`.** Build (c) must contain the text. If not, the
  measurement is not valid.

| Build (b) | Decision |
|---|---|
| does not contain the text | One path `@paigasus/ui/charts` with `index.ts` |
| contains the text | No `index.ts`. One path for each wrapper: `"./charts/stacked-bars": "./src/charts/stacked-bars.tsx"`. The public types come from `"./charts/types": "./src/charts/types.ts"` |

  If the browser does not run on the host, stop and report. Do not decide without the measurement. If the second row
  applies, also correct the import path in sections 2 and 3 of the design and in the two later plans.
- [ ] **Step 4: Remove the temporary export and files.** The page stays changed until Task 7 and is not staged.
- [ ] **Step 5: Write the failing guard tests.**

```ts
/** All files that the relative imports and re-exports of `entry` reach. `read` gives undefined for no file. */
function reachable(entry: string, read: (path: string) => string | undefined): ReadonlySet<string>;

it('reaches no chart from the package root', …) // no path contains 'src/charts/'; the set has more than 30 files
it('finds an indirect import (negative control)', …) // in-memory files: index -> components/a -> ../charts/line
it('has no library import in types.ts', …) // and the check reports a text that has one
it('exports types only from types.ts', …) // each `type` export of index.ts names './types'; a control text fails
it('exports exactly the public names', …) // Object.keys(charts) equals ['StackedBarChart']
```

- [ ] **Step 6: Run, implement `index.ts` in its final form, run again.** Expected: FAIL, then PASS.
- [ ] **Step 7: README.** Add the section "Charts (SMA-1123)": the import path, the example of the spec, the visible
  title in the card, `null` against zero, all buckets from the caller, the 8 colours, "Show data" as the only tab stop,
  no loading state, the upgrade rule, and the rule that only `src/charts/` imports the library.
- [ ] **Step 8: Commit.** `feat(ts): export the charts through their own import path (SMA-1123)`. Check with
  `git status` that no temporary file is staged.

---

### Task 7: Browser checks, the usage design and the full verification

**Files:**
- Modify: `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, lines 116, 970 to 974, 1040 and
  1065 (numbers at `2c0f66bb`)

- [ ] **Step 1: Screenshots** of the throwaway page, for the review of the palette by the user: light, dark, dark with
  `[data-theme='dark']` on a light system, 420 pixels wide, and the open tooltip. Show all 8 colours, `'danger'` and
  `'other'`. Check: the "No value" mark does not touch a tick label, and the tooltip is dark in dark mode.
- [ ] **Step 2: 366 buckets.** Data for 366 days at a width of 900. Move the pointer to 20 buckets. Pass rule: all bars
  are visible in the screenshot, and the tooltip shows the new bucket within 100 ms after each move. Write the result,
  the browser and the width in the pull request.
- [ ] **Step 3: Remove the temporary page, spec and configuration.** `git status --short` shows no file below
  `ts/apps/`.
- [ ] **Step 4: Correct the usage design.** Line 116: the chart layer exists, with a link to its design. Lines 970 to
  974: `StackedBarChart` from `@paigasus/ui/charts`, a client component with a tooltip and a data table; the library
  is TanStack Charts by decision of the user on 2026-12-30 (ADR-0037); the colours are the chart tokens. Lines 1040 and
  1065: `StackedBarChart` in place of `BarChart`. `grep -n "BarChart\|hand-written" <file>` then shows no old statement.
- [ ] **Step 5: Commit.** `docs(ts): name the chart layer in the usage design (SMA-1123)`
- [ ] **Step 6: Full verification.** Record each command and its real result.

```bash
CI=true pnpm -C ts install --frozen-lockfile
pnpm -C ts/packages/paigasus-ui exec vitest run
TZ=America/New_York pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts tests/date-time.test.tsx
pnpm -C ts/packages/paigasus-next-config exec vitest run
pnpm -C ts/packages/paigasus-ui exec tsc --noEmit
pnpm -C ts/packages/paigasus-next-config exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts exec eslint .
pnpm -C ts exec prettier --check .
(cd ts/apps/gateway-console && rm -rf .next/static && pnpm exec next build)
node ci/tailwind-source/run.mjs --app ts/apps/gateway-console
git diff --check origin/main...HEAD
```

  Expected: exit 0 for each one. `repo:osv` and the other repository gates get their verdict in CI.

## Pull request

- Title: `feat(ts): add the chart layer with stacked bars to paigasus-ui (SMA-1123)`.
- Sections: a summary, `## Acceptance criteria` (from the issue, checked only with proof) and `## Checklist` (from the
  template). Last line: `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- Contents: the library version and its age, the licence count, the size of builds (a) to (d), the import path decision,
  the result for 366 buckets, the screenshots, what was not tested, and "Replaces PR 786".
- The text does not contain the key of the parent issue, and no file name that contains it.
- The coordinator closes PR 786 with a link after this pull request is open. The builder does not close it.
- The user looks at the palette before the merge.
