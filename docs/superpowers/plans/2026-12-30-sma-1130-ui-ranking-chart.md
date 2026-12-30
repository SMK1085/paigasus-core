# Ranking chart (SMA-1130) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `RankingChart` to the chart layer of `@paigasus/ui`: horizontal bars for a breakdown, such as spend by
model.

**Architecture:** One pure module cleans the items and fits the labels. One wrapper adds the definition to the frame of
SMA-1123. The height comes from the number of items.

**Tech Stack:** React 19, TypeScript, `@tanstack/charts`, vitest with Testing Library and axe.

**Spec:** `docs/superpowers/specs/2026-12-30-ui-chart-layer-design.md`, sections 3, 4, 7 and 8. ADR-0037 (Notion).

**Branch:** `feature/sma-1130-ui-ranking-chart`, from `main` after SMA-1123 merged. This plan does not depend on
SMA-1129. The second of the two to merge must rebase, because both change the exports, their test and the README.

## Global Constraints

- Paths are relative to `ts/packages/paigasus-ui/`, unless they start with `ts/` or `ci/`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run commands from the root
  of the repository.
- Unit tests: `pnpm -C ts/packages/paigasus-ui exec vitest run <file>`. `pnpm --filter … test` runs nothing.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`. The wrapper has `'use client'`.
- Commits: `feat(ts): … (SMA-1130)`, lines of 100 characters or less, signed, with the co-author trailer of the
  session. No `--no-verify`, no amend followed by reset.
- The key of the parent issue must not appear in a branch name, a commit or a pull request text.
- Comments, documents and UI texts are in Simplified Technical English.
- Only `src/charts/` imports `@tanstack/charts`. Tests do not import it. No new dependency and no new token.
- The chart does not sort. The order of the caller is the order from top to bottom.
- No console page changes in a commit.
- The state of `src/charts/` in this plan is `4c6f9c0f2` (pull request 799). Read `src/charts/` first. If a name differs
  from "Consumes" below, use the name in the code and report it.
- The import path is `@paigasus/ui/charts`. Add the export to `src/charts/index.ts`. `package.json` does not change.

## Review Focus

1. Two items with the same name. Both have their own bar and their own row. Tasks 1 and 2.
2. A long model name on a narrow screen. The bars stay inside the drawing. The full name is in the tooltip and in the
   table. Task 2.
3. An item with no value between two items with a value. It keeps its position. Task 2.
4. A name that contains HTML. It stays text. Task 2.
5. 51 items (50 and "Other"). Each item has a label, and no label covers a different one. Task 2.
6. **Each library default that the wrapper does not set.** Three review rounds of SMA-1123 found four faults of this
   type: the tooltip distance, the focus ring, the value axis and the time labels. For each task with a wrapper:
   - List every option of the chart, of each mark, of each scale and of each axis that the wrapper leaves at the
     default. Write one line for each: why the default is right. Put the list into the pull request text.
   - Write a hover test that reads all SVG paints. Make a browser screenshot of a hover in light and in dark.
   - Write a test at the widths 320, 420, 470, 640 and 1000, and a test with extreme values. Task 2.

---

### Task 1: The items

**Files:**
- Create: `src/charts/ranking-items.ts`
- Create, if SMA-1129 did not: `src/charts/margin.ts`, with `export const MARGIN = { top: 10, bottom: 42 }`. Move the
  constant and its comment from `stacked-bars.tsx`. `stacked-bars.tsx` then imports it.
- Test: `tests/charts/ranking-items.test.ts`

**Interfaces:**
- Consumes (SMA-1123): `ChartItem` from `types.ts`; `chartColor(color: ChartColor | undefined, position: number)` from
  `colors.ts`; `cleanValue(value, allowNegative)` from `time-series.ts`.
- Produces:

```ts
export interface RankingRow {
  readonly index: number; // the position in `items`; the key of the row
  readonly label: string; // the full label
  readonly value: number | null;
  readonly color: string;
}
export function prepareRanking(items: readonly ChartItem[]): readonly RankingRow[];
/** The estimated width of an axis text in CSS pixels. It is a high estimate, for a wide system font. */
export function textWidth(text: string): number;
/** The label, or its longest start with "…" that is at most `pixels` wide. */
export function fitLabel(label: string, pixels: number): string;
/** 28 pixels for each item, and MARGIN.top + MARGIN.bottom (52). */
export function rankingHeight(count: number): number;
```

`textWidth` adds one number for each character of `Array.from(text)`: 14 for a code point above 0x2E7F, 11 for `m`, `w`,
`M`, `W`, `@`, `%` and `&`, 8 for the other capital letters, and 7 for all others. The axis text is 11 pixels high.
`fittingAxisLabels` also uses 7. The browser check of Task 3 compares these numbers with the real widths.

- [ ] **Step 1: Write the failing tests.**

```ts
it('uses colour 1, except for danger and other', …) // no colour and color: 4 give 'var(--pgs-chart-1)';
//   'danger' gives 'var(--pgs-destructive)'; 'other' gives 'var(--pgs-chart-other)'
it('cleans the values and keeps the order', …) // [10, null, -1, NaN, 0] gives [10, null, null, null, 0]
it('keeps items with the same label', …) // two rows with index 0 and 1
it('estimates the width of a text', …) // 'gpt-6' is 35; 'MW' is 22; '' is 0; '模型' is 28
it('cuts a long label', …) // fitLabel('gpt-6', 35) is 'gpt-6'; 60 letters 'a' and 70 pixels give 9 letters and '…';
//   an emoji is not cut in the middle; the result is never wider than the limit
it('calculates the height', …) // 1: 80; 11: 360; 51: 1480
```

- [ ] **Step 2: Run** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts/ranking-items.test.ts`.
  Expected: FAIL, the module does not exist.
- [ ] **Step 3: Implement.** Count characters with `Array.from(label)`.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): prepare the items of the ranking chart (SMA-1130)`

---

### Task 2: `RankingChart`

**Files:**
- Create: `src/charts/ranking.tsx`
- Modify: `src/charts/column-focus.ts`, `src/charts/index.ts`, `tests/charts/public-surface.test.ts`, `README.md`
- Test: `tests/charts/ranking.test.tsx`

**Interfaces:**
- Consumes: Task 1, and from SMA-1123, with the signatures of the code:

```ts
// types.ts: ItemChartProps. colors.ts: NO_VALUE_COLOR. margin.ts: MARGIN (Task 1)
// column-focus.ts: columnFocus(): { focus; spatialIndex; maxFocusDistance }. It uses focusGroupX.
// focus-band.ts. The band behind the hovered bucket. It must be the first entry in `marks`.
focusBand(axis: 'x' | 'y', count: number);
BAND_PADDING; // 0.2, the padding of a band scale
// value-domain.ts
stackDomain(stacks: readonly (readonly number[])[], pixels: number): { top: number; floor: number; ticks: readonly number[] };
// format.ts
formatAxisValue(value: number, format: ChartFormat): string;
// frame.tsx
MIN_CHART_HEIGHT; // 120
ChartFrame(props: FrameProps): ReactElement;
// FrameProps: ChartFrameProps and legend, hasMissing, isEmpty, height, rowLabel, valueHeads, rows ({ name, values }), children
// tooltip-card.tsx
TooltipCard({ heading, lines, format }): ReactElement; // a line is { label, color, value }
// tests/charts/support.ts: drawing, marks, axisTexts, movePointer, openTooltip, hover, stubWidth
```

- Produces:

```ts
/** column-focus.ts: the same rule as columnFocus, for one row for each y value. It uses focusGroupY. */
export function rowFocus(): { focus; spatialIndex; maxFocusDistance };
export function RankingChart(props: ItemChartProps): ReactElement;
```

`rowFocus`: move the body of `columnFocus` to one internal function that gets `focusGroupX` or `focusGroupY`. Both exports
call it. `columnFocus()` keeps its behaviour, and the tests of `StackedBarChart` do not change. The tooltip opens in the
whole row, and only inside the plot area. The item labels are outside the plot area, so they do not open it.

The definition:
- `focusBand('y', rows.length)` is the first entry in `marks`. It is a soft band behind the hovered row, 28 pixels high.
- `barX` with `y: String(row.index)`, `x` = the drawn value and `fill` = `row.color`. Square corners.
- **Four fixed margins.** Above and below: `MARGIN`. The plot width is then exact, and the smallest bar needs it.
  - Left: the label space and 12 pixels (tick 4, gap 4, edge 4). The label space is the largest `textWidth` of all labels,
    but at most 40 % of the drawing width.
  - Right: half of the `textWidth` of the top tick text, and 4 pixels. The ticks need the plot width. So calculate with a
    first right margin of 0, and then again with the result.
- Vertical: a band scale over all rows (also rows with no value) with the padding `BAND_PADDING`. The tick values are all row ids.
  The format gives `fitLabel(label, label space)`. `tickLabels: { thin: false }`: the row height gives each label its space,
  so the library must hide none.
- Horizontal: `stackDomain(rows.map((row) => [row.value ?? 0]), plot width)` gives `top`, `floor` and `ticks`. The scale is
  `scaleLinear().domain([0, top])` with `grid: true`, the exact ticks and the text `valueLabel`. Do not use the library
  option `nice`.
- **Value labels: fit by measurement, not by the library.** Use `tickLabels: { thin: false }`. The necessary
  distance between two ticks is the largest `textWidth` of the tick texts and 4 pixels. If the real distance is less, only
  zero and the top tick have a text. The grid lines stay.
- **The minimum size is a width:** a value above zero has the drawn value `Math.max(value, floor)`. So its bar is at
  least 1 pixel wide. The table and the tooltip show the true value.
- The "No value" mark: a `text` mark with `x` 0, text `–`, `dx` 6, `anchor: 'start'` and `NO_VALUE_COLOR`.
- `{ ...rowFocus(), focusRing: false, keyboard: false, tooltip: { use: tooltip, sticky: false } }`. A bar needs no point
  marker, and the ring hides the "No value" mark. `initialWidth` is 640, as in `stacked-bars.tsx`.
- The tooltip has the full label as its heading, and one line with `valueLabel` and the true value.
- The frame: `legend` is empty, `hasMissing` is true for a `null`, `rowLabel` is `itemLabel`, `valueHeads` is
  `[valueLabel]`.
- **The height is `rankingHeight(items.length)`, with no `chartHeight()`.** The lower limit of 120 is for a time chart. One
  item needs only 80. The empty state uses at least `MIN_CHART_HEIGHT`.

- [ ] **Step 1: Write the failing tests** with "gpt-6" 10, "claude" 4, "none" `null`, "Other" 3 (`'other'`), `format="usd"`,
  `valueLabel="USD"` and `itemLabel="Model"`.

```tsx
it('draws one bar for each value, in the order of the caller', …) // 2 bars in chart-1, 1 in chart-other; y goes up;
//   the width of 'claude' is 0.4 of the width of 'gpt-6'
it('keeps the position of an item with no value', …) // axisTexts have 'gpt-6','claude','none','Other' from top to bottom;
//   the mark is between the bars of 'claude' and 'Other'; legend entry 'No value'
it('has the full label and the value in the table', …) // heads 'Model' and 'USD'; '$10.00'; 'No value'
it('cuts a long label at the axis only', …) // 60 characters: axis text ends with '…'; table and tooltip have the full text
it('keeps the bars inside a narrow drawing', …) // stubWidth(320), 60 characters: the largest bar ends at <= 320
//   and is more than 100 wide
it('fits the labels and the bars at each width', …) // widths 320, 420, 470, 640, 1000 with short, long and mixed names:
//   each item label is at most 40 % of the width by textWidth; each bar ends inside the drawing; '0' and the top tick show
it('makes a small value visible', …) // 1_000_000 and 1: the small bar is >= 0.999 and < 2 wide, at the widths
//   320 and 1000; the table has the true value
it('draws extreme values inside the drawing', …) // [1e-9], [4.2e9, 1e-9] and 51 items with 0.001 beside 100: no NaN, the
//   largest bar ends at or before the last grid line
it('keeps two items with the same label', …) // two bars, two rows, no key error
it('keeps HTML in a label as text', …) // '<img src=x onerror=alert(1)>': no img element after hover
it('shows a label for each of 51 items', …) // 51 item labels; the height of the drawing is 1480
it('shows the item in the tooltip, also with no value', …)
it('opens the tooltip in the whole row, and only in the plot area', …) // stubWidth(1000): far to the right of a short bar, at
//   the upper and the lower edge of a row; not on an item label, above the plot or below the axis
it('shows the soft band behind the hovered row with the tooltip', …) // rect.ts-chart__crosshair-band in var(--pgs-chart-band),
//   before the marks in the DOM; it covers the row and the plot width; none before a hover; also for an item with no value
it('uses only colour tokens during a hover', …) // read `fill` and `stroke` of the drawing and of all its elements; each one
//   matches /^(none|currentColor|var\(--pgs-[a-z0-9-]+\))$/, as in stacked-bars.test.tsx. Hover a bar
//   and an item with no value. No focus ring shows
it('does not pin the tooltip and does not take the focus', …) // as in stacked-bars.test.tsx
it('shows the empty state', …) // [] has no disclosure; all null has the disclosure and the table
it('draws zero as no bar and not as "No value"', …) // table '$0.00'; no mark in the no-data colour
it('follows new data, draws on the server, hydrates with no error, and has no axe violation', …) // four tests
```

- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement**, and add the export. The public surface test expects the exact names, so change it in the same
  step, in alphabetical order.
- [ ] **Step 4: Run all chart tests:** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts`. Expected: PASS.
- [ ] **Step 5: README.** In "Charts", add: the caller sorts, the "Other" row uses the colour `'other'`, a number as a colour
  has no effect, a long label is cut at the axis only, and the height comes from the number of items.
- [ ] **Step 6: Commit.** `feat(ts): add RankingChart (SMA-1130)`

---

### Task 3: Measurement and full verification

- [ ] **Step 1: Throwaway page.** Change `ts/apps/gateway-console/app/(public)/page.tsx` temporarily, as Task 6 of the
  SMA-1123 plan describes. Measure the gzip sum of the script responses for no chart, and for `RankingChart`. Make
  screenshots with 11 items and one long name: light, dark, 420 pixels wide, and a hover in light and in dark.
  Compare the size with SMA-1123: 253,910 for no chart, and +46,725 for stacked bars. Read the real width of each axis
  text with `getBBox()`. No text is wider than its `textWidth`. If one is, correct the numbers of `textWidth`.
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

- Title: `feat(ts): add the ranking chart to paigasus-ui (SMA-1130)`.
- Sections: a summary, `## Acceptance criteria` (from the issue, checked only with proof) and `## Checklist` (from the
  template). Last line: `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- Contents: the size numbers, the screenshots, the list of the library defaults, and what was not tested.
- The text does not contain the key of the parent issue, and no file name that contains it.
