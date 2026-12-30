# Line chart and sparkline (SMA-1129) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `LineChart` and `Sparkline` to the chart layer of `@paigasus/ui`.

**Architecture:** `LineChart` uses the frame, the time data and the tooltip card of SMA-1123 with a UTC time scale.
`Sparkline` uses only the library and one text for a screen reader.

**Tech Stack:** React 19, TypeScript, `@tanstack/charts`, vitest with Testing Library and axe.

**Spec:** `docs/superpowers/specs/2026-12-30-ui-chart-layer-design.md`, sections 3, 4, 7 and 8. ADR-0037 (Notion).

**Branch:** `feature/sma-1129-ui-line-chart-sparkline`, from `main` after SMA-1123 merged. This plan does not depend
on SMA-1130. The second of the two to merge must rebase, because both change the exports, their test and the README.

## Global Constraints

- Paths are relative to `ts/packages/paigasus-ui/`, unless they start with `ts/` or `ci/`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run commands from the root
  of the repository.
- Unit tests: `pnpm -C ts/packages/paigasus-ui exec vitest run <file>`. `pnpm --filter … test` runs nothing.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`. Each wrapper has `'use client'`.
- Commits: `feat(ts): … (SMA-1129)`, lines of 100 characters or less, signed, with the co-author trailer of the
  session. No `--no-verify`, no amend followed by reset.
- The key of the parent issue must not appear in a branch name, a commit or a pull request text.
- Comments, documents and UI texts are in Simplified Technical English.
- Only `src/charts/` imports `@tanstack/charts`. Tests do not import it. No new dependency and no new token.
- No console page changes in a commit.
- The state of `src/charts/` in this plan is `4c6f9c0f2` (pull request 799). Read `src/charts/` first. If a name differs
  from "Consumes" below, use the name in the code and report it.
- The import path is `@paigasus/ui/charts`. Add the export to `src/charts/index.ts`. `package.json` does not change.

## Review Focus

1. Values that are far from zero, first without and then with a `null`. The axis starts at zero in both. Task 1.
2. One value between two gaps. It shows as a dot. Task 1.
3. All values are negative, or all are zero. The axis is correct and has no `NaN`. Task 1.
4. A sparkline in a card that is one link. The link has no second tab stop, and its name contains `summary`. Task 2.
5. A sparkline with equal values. It is a line in the middle, not an empty box. Task 2.
6. **Each library default that the wrapper does not set.** Three review rounds of SMA-1123 found four faults of this
   type: the tooltip distance, the focus ring, the value axis and the time labels. For each task with a wrapper:
   - List every option of the chart, of each mark, of each scale and of each axis that the wrapper leaves at the
     default. Write one line for each: why the default is right. Put the list into the pull request text.
   - Write a hover test that reads all SVG paints. Make a browser screenshot of a hover in light and in dark.
   - Write a test at the widths 320, 420, 470, 640 and 1000, and a test with extreme values. Tasks 1 and 2.

## File map

| File | Responsibility |
|---|---|
| `src/charts/isolated-indexes.ts` | which values have no neighbour |
| `src/charts/margin.ts` | the fixed margins of all charts with axes, moved from `stacked-bars.tsx` |
| `src/charts/value-domain.ts` | one more function, `lineDomain` |
| `src/charts/time-series.ts` | one more optional parameter of `fittingAxisLabels` |
| `src/charts/line.tsx` | `LineChart` |
| `src/charts/sparkline.tsx` | `Sparkline` |

---

### Task 1: `LineChart`

**Files:**
- Create: `src/charts/isolated-indexes.ts`, `src/charts/line.tsx`
- Create, if SMA-1130 did not: `src/charts/margin.ts`
- Modify: `src/charts/value-domain.ts`, `src/charts/time-series.ts`, `src/charts/stacked-bars.tsx` (only the import of
  `MARGIN`), `src/charts/index.ts`, `tests/charts/public-surface.test.ts`
- Test: `tests/charts/isolated-indexes.test.ts`, `tests/charts/value-domain.test.ts`, `tests/charts/time-series.test.ts`,
  `tests/charts/line.test.tsx`

**Interfaces:**
- Consumes (SMA-1123), with the signatures of the code:

```ts
// types.ts: TimeSeriesProps, ChartFormat. colors.ts: NO_VALUE_COLOR.
// time-series.ts
prepareTimeSeries(input: Pick<TimeSeriesProps, 'series' | 'points' | 'bucket'>,
  options: { readonly allowNegative: boolean }): PreparedTimeSeries;
// PreparedTimeSeries: rows, series ({ label, color }), timeLabel, hasMissing, isEmpty
// TimeRow: index, time (Date | null), drawn, name, values
fittingAxisLabels(rows: readonly TimeRow[], bucket: 'hour' | 'day', width: number, limit: number): ReadonlyMap<number, string>;
// column-focus.ts. Call it one time for each definition.
columnFocus(): { focus; spatialIndex; maxFocusDistance };
// focus-band.ts. The band behind the hovered bucket. It must be the first entry in `marks`.
focusBand(axis: 'x' | 'y', count: number);
BAND_PADDING; // 0.2, the padding of a band scale
// format.ts
formatAxisValue(value: number, format: ChartFormat): string;
// frame.tsx
chartHeight(height: number | undefined): number; // default 240, at least 120
ChartFrame(props: FrameProps): ReactElement;
// FrameProps: ChartFrameProps and legend, hasMissing, isEmpty, height, rowLabel, valueHeads, rows, children
// tooltip-card.tsx
TooltipCard({ heading, lines, format }): ReactElement; // a line is { label, color, value }
// tests/charts/support.ts: drawing, marks, axisTexts, movePointer, openTooltip, hover, stubWidth
```

- Produces:

```ts
/** The positions of the values that have no value directly before and after them. */
export function isolatedIndexes(values: readonly (number | null)[]): readonly number[];
/** margin.ts: the space above and below the plot. Moved from stacked-bars.tsx, with its comment. */
export const MARGIN = { top: 10, bottom: 42 };
/** value-domain.ts: the domain of a line. It includes zero. `ticks` are round, and they start at `low` and end at `high`. */
export function lineDomain(values: readonly number[], pixels: number):
  { readonly low: number; readonly high: number; readonly ticks: readonly number[] };
/** time-series.ts: `place` gives the place of a row in the plot, from 0 to 1. The default is equal distances. */
export function fittingAxisLabels(rows, bucket, width, limit, place?: (row: TimeRow) => number): ReadonlyMap<number, string>;
export function LineChart(props: TimeSeriesProps): ReactElement;
```

`lineDomain`:
- The start domain is from the smaller of 0 and the smallest value to the larger of 0 and the largest value. If both are
  0, it is 0 to 1.
- `count` is the same as in `stackDomain`. Then use `scaleLinear().domain(…).nice(count)` and `ticks(count)`.
- Add the first or the last tick if a floating point error removed it, with the same `TOLERANCE`, relative to
  `high - low`.
- **The line axis includes zero, and zero is always a tick.** The author ran this rule in Node, with 385 combinations of
  two values and a plot height. Zero was a tick in each case, and all steps were equal.

The definition:
- Data: `prepareTimeSeries(…, { allowNegative: true })`, drawn rows only, one long row for each series and time.
- `focusBand('x', number of drawn rows)` is the first entry in `marks`. A UTC scale has no band width. So the band has the
  plot width divided by this number, and at least 6 pixels. At the first and the last time, the plot cuts one half of it.
- `lineY` with `x` = the `Date`, `z` and `color` = the position of the series as text. `points` stays off.
- `dot` with radius 2 for `isolatedIndexes` of each series, in the colour of the series.
- Horizontal scale: `scaleUtc().domain([first, last])`, with the smallest and the largest time of the drawn rows. **The
  domain is necessary.** The library infers no domain for a scale instance. Without it, a Node test put all points at
  x = 9893 in a drawing of 640 pixels. One time gives a point in the middle.
- Horizontal axis: the label is `data.timeLabel`. The tick values are the `Date` of each row in
  `fittingAxisLabels(rows, bucket, width, width < 420 ? 4 : 8, place)`, and the format reads the text from that map.
  `tickLabels: { thin: false }`. `place` is the position of the row on the time scale, because a caller can leave out a
  bucket. Then the distances are not equal, and labels with an equal step can touch.
- Vertical scale: `scaleLinear().domain([low, high])` from `lineDomain(values, height - MARGIN.top - MARGIN.bottom)`,
  `grid: true`, and the exact `ticks`. Do not use the library option `nice`.
- `margin: MARGIN`. The library calculates the left and the right margin from the texts.
- The "No value" mark is the same as in `stacked-bars.tsx`, at the value `low`. So it is below the lowest grid line.
- `{ ...columnFocus(), focusRing: { radius: 6, strokeWidth: 2, fill: 'none' }, keyboard: false, tooltip: { use: tooltip,
  sticky: false } }`.
- **The focus ring has the fill `none`, not a colour token.** The library default is white in the dark theme. A token
  fill repairs that, but it still covers the "No value" mark, because the library also draws the ring on that mark. The
  stroke is the colour of the point, which is a token.
- The component: `chartHeight(height)` for the frame and for `Chart`, `initialWidth={640}`, and the legend rule and the
  tooltip body of `StackedBarChart`. If `line.tsx` repeats more than a few lines, move them to a module in `src/charts/`.
  Do not change the behaviour of `StackedBarChart`.

- [ ] **Step 1: Write the failing test of the positions.**

```ts
it.each([[[], []], [[5], [0]], [[1, 2], []], [[1, null, 2, null], [0, 2]], [[null, 1, 2, null, 3], [4]], [[0, null], [0]]])(
  'isolatedIndexes(%j)', (values, expected) => { expect(isolatedIndexes(values)).toEqual(expected); });
```

  In the same step, write the tests of `lineDomain` and of `place`:

```ts
it('includes zero, ends at round ticks and has equal steps', …) // values 0, ±1e-9, ±0.3, 7, 99.998, ±4.2e9; heights 68, 188, 548
it('has a domain from 0 to 1 for no value and for zeros', …)
it('gives no labels that touch when a bucket is missing', …) // 24 hours, then one hour 10 days later, width 640
```

- [ ] **Step 2: Write the failing component tests** with hours from 2026-12-28T20:00Z and the values
  `[5, null, 7, null, null, 6, 6.5]`.

```tsx
it('breaks the line at a gap and shows single values as dots', …) // 2 dots; the path of the last two values has an 'L'
it('marks each bucket with no value', …) // 3 text marks in the no-data colour; legend entry 'No value'
it('draws one line for each series in its colour', …) // two series: marks 'line' for chart-1 and for chart-2
it('starts the axis at zero with and without a gap', …) // [1000, 1010] and [1000, null, 1010]: axisTexts contain '0'
it('keeps a negative value', …) // [-5, 3]: the axis has a label below '0', the table shows '-5'
it('draws only negative values, and only zeros', …) // no NaN; zeros give one line and no empty state
it('shows the day at the first label of each day', …) // axisTexts contain '28 Dec 20:00' and '29 Dec 00:00'
it('shows the bucket in the tooltip, also where it has no value', …) // hover at the x of the mark: '28 Dec 2026, 21:00 UTC'
it('opens the tooltip far from a point, and only in the plot area', …) // stubWidth(1000), 3 buckets: 100 px from a point it
//   opens; above the plot, below the axis and left of the axis it does not, as in stacked-bars.test.tsx
it('uses only colour tokens during a hover', …) // read `fill` and `stroke` of the drawing and of all its elements; each one
//   matches /^(none|currentColor|var\(--pgs-[a-z0-9-]+\))$/, as in stacked-bars.test.tsx. Hover a value,
//   a dot and a bucket with no value
it('shows the soft band behind the line with the tooltip', …) // rect.ts-chart__crosshair-band in var(--pgs-chart-band), before
//   the marks in the DOM, centred on the time; none before a hover; at least 6 px wide with 366 days
it('keeps the "No value" mark visible in the focus ring', …) // the ring at that bucket has fill 'none'
it('shows the correct day for each hour label', …) // widths 320, 420, 470, 640, 1000 with 24, 48 and 72 hours
it('draws extreme values inside the drawing', …) // [1e-9, 4.2e9], [-4.2e9, 1], [0.001, 0.002]: no NaN, different axis labels
it('draws the height 40 as 120', …) // the viewBox
it('uses the whole width for the times', …) // the first point is at the left edge of the plot, the last one at the right edge
it('does not pin the tooltip and does not take the focus', …) // as in stacked-bars.test.tsx
it('shows the empty state', …) // [] has no disclosure; all null has the disclosure and the table
it('follows new data, draws on the server, hydrates with no error, and has no axe violation', …) // four tests
```

- [ ] **Step 3: Run both files.** Expected: FAIL, the modules do not exist.
- [ ] **Step 4: Implement**, and add `LineChart` to the exports. The public surface test expects the exact names, so
  change it in the same step: `['LineChart', 'StackedBarChart']`, in alphabetical order.
- [ ] **Step 5: Run all chart tests:** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts`. Expected: PASS.
- [ ] **Step 6: Commit.** `feat(ts): add LineChart (SMA-1129)`

---

### Task 2: `Sparkline`

**Files:**
- Create: `src/charts/sparkline.tsx`
- Modify: `src/charts/index.ts`, `tests/charts/public-surface.test.ts`, `README.md`
- Test: `tests/charts/sparkline.test.tsx`

**Interfaces:**
- Consumes: `SparklineProps`; `chartColor(color, position)` from `colors.ts`, with position 0; `cleanValue(value, true)` from
  `time-series.ts`; `isolatedIndexes` (Task 1).
- Produces: `export function Sparkline(props: SparklineProps): ReactElement`.

The definition:
- `lineY` over the position, and `dot` with radius 2 for single values. Both have the colour in `stroke` or `fill`.
- Both scales are linear with `axis: false`, and `margin: 2`. Both have an explicit domain. Horizontal: 0 to the last
  position. Vertical: the smallest to the largest value. If they are equal, the domain is `value - step` to
  `value + step`, with `step = Math.max(1, Math.abs(value) * 0.01)`.
- The axis does not include zero, because a sparkline shows only the direction. `lineDomain` is not used.
- **No focus and no tooltip:** `focus: false`, `focusRing: false`, `pointer: false`, `keyboard: false`, `tooltip: false`. A
  hover changes nothing. `columnFocus()` and `focusBand()` are not used.
- The height is always 32. `chartHeight()` is not used, because its lower limit is 120.

Use `Chart` from `@tanstack/charts/react`, `height={32}` and `initialWidth={160}`. The root is a `<span>` with
`display: block`, so it is valid inside a link. The drawing is `aria-hidden`, and `summary` is `sr-only` text. The
`mousedown` guard of the frame is necessary here too: the library gives its SVG a `tabindex` of -1. Call `preventDefault`
on the box of the drawing. A click still opens the link.

- [ ] **Step 1: Write the failing tests.**

```tsx
it('draws one line in the colour', …) // [1, 4, 2]: one line in chart-1; color={3}: chart-3
it('gives the summary to a screen reader and hides the drawing', …) // text not hidden; drawing has an aria-hidden parent
it('has no axis, legend, table, tooltip or tab stop', …) // axisTexts empty; no table, list, details; user.tab() leaves it
it('draws a gap, and a dot for one value', …) // [1, 2, null, 5]: one dot; [5]: one dot
it('draws equal values as a line in the middle', …) // [3, 3, 3], [0, 0] and [4.2e9, 4.2e9]: all y values are 16 (toBeCloseTo)
it('changes nothing during a hover', …) // movePointer: openTooltip is null, and the outerHTML of the drawing is the same
it('uses only colour tokens', …) // all `fill` and `stroke` values before and during a hover, as for LineChart
it('stays inside the drawing', …) // widths 60, 160, 320 and 1000; values 1e-9, -4.2e9 and 4.2e9: no NaN, y from 0 to 32
it('takes no focus on a click', …) // the click event of a parent link still fires
it.each([[[]], [[null, null]], [[Number.NaN]]])('keeps an empty box of the same height for %j', …)
//   no svg.ts-chart, a box with a height of 32px, and the summary
it('works in a card that is one link', …) // <a href="/x">Requests <Sparkline …/></a>: one tab stop, name has the summary
it('has no axe violation', …)
```

- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement**, and add the export.
- [ ] **Step 4: Run all chart tests.** Expected: PASS. The library uses a `<div>` in the `<span>`. Check that React logs no
  nesting error. If it does, use a `<div>` as the root, and say in the README that the caller must not put it in a `<p>`.
- [ ] **Step 5: README.** In "Charts", add when to use a line (series that do not add up) and not stacked bars, that its
  axis includes zero, and that a sparkline has no table, so its number must be visible beside it.
- [ ] **Step 6: Commit.** `feat(ts): add Sparkline (SMA-1129)`

---

### Task 3: Measurement and full verification

- [ ] **Step 1: Throwaway page.** Change `ts/apps/gateway-console/app/(public)/page.tsx` temporarily, as Task 6 of the
  SMA-1123 plan describes. Measure the gzip sum of the script responses for: no chart, `StackedBarChart`, and `LineChart`
  with `Sparkline`. Compare them with SMA-1123: 253,910 for no chart, and +46,725 for stacked bars. Make screenshots: light,
  dark, 420 pixels wide, and a hover in light and in dark. One hover is at a bucket with no value. Check that its mark is
  visible in the ring, and that the ring covers no tick label. Change the radius if necessary.
- [ ] **Step 2: Remove each temporary file.** `git status --short` shows no file below `ts/apps/`.
- [ ] **Step 3: Full verification.** Record each command and its real result.

```bash
pnpm -C ts/packages/paigasus-ui exec vitest run
TZ=America/New_York pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts
pnpm -C ts/packages/paigasus-ui exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts exec eslint .
pnpm -C ts exec prettier --check .
(cd ts/apps/gateway-console && rm -rf .next/static && pnpm exec next build)
node ci/tailwind-source/run.mjs --app ts/apps/gateway-console
git diff --check origin/main...HEAD
```

  Expected: exit 0 for each one.

## Pull request

- Title: `feat(ts): add the line chart and the sparkline to paigasus-ui (SMA-1129)`.
- Sections: a summary, `## Acceptance criteria` (from the issue, checked only with proof) and `## Checklist` (from the
  template). Last line: `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- Contents: the three size numbers, the screenshots, the list of the library defaults, and what was not tested.
- The text does not contain the key of the parent issue, and no file name that contains it.
