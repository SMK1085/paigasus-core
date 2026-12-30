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
- Read `src/charts/` first. If a name differs from "Consumes" below, use the name in the code and report it.
- The import path is the decision of SMA-1123. With `src/charts/index.ts`, add the export there. With one path for each
  wrapper, add `./charts/line` and `./charts/sparkline` to `exports` in `package.json`.

## Review Focus

1. Values that are far from zero, first without and then with a `null`. The axis starts at zero in both. Task 1.
2. One value between two gaps. It shows as a dot. Task 1.
3. All values are negative, or all are zero. The axis is correct and has no `NaN`. Task 1.
4. A sparkline in a card that is one link. The link has no second tab stop, and its name contains `summary`. Task 2.
5. A sparkline with equal values. It is a line in the middle, not an empty box. Task 2.

## File map

| File | Responsibility |
|---|---|
| `src/charts/isolated-indexes.ts` | which values have no neighbour |
| `src/charts/line.tsx` | `LineChart` |
| `src/charts/sparkline.tsx` | `Sparkline` |

---

### Task 1: `LineChart`

**Files:**
- Create: `src/charts/isolated-indexes.ts`, `src/charts/line.tsx`
- Modify: the exports, `tests/charts/public-surface.test.ts`
- Test: `tests/charts/isolated-indexes.test.ts`, `tests/charts/line.test.tsx`

**Interfaces:**
- Consumes (SMA-1123): `TimeSeriesProps`; `prepareTimeSeries(input, { allowNegative })`, `axisLabels(rows, bucket,
  limit)`, `TimeRow` from `time-series.ts`; `formatAxisValue` from `format.ts`; `NO_VALUE_COLOR` from `colors.ts`;
  `ChartFrame`; `TooltipCard`; the test helpers `drawing`, `marks`, `axisTexts`, `hover` and `stubWidth` from
  `tests/charts/support.ts`.
- Produces:

```ts
/** The positions of the values that have no value directly before and after them. */
export function isolatedIndexes(values: readonly (number | null)[]): readonly number[];
export function LineChart(props: TimeSeriesProps): ReactElement;
```

The definition:
- Data: `prepareTimeSeries(props, { allowNegative: true })`, drawn rows only, one long row for each series and time.
- `lineY` with `x` = the `Date`, `z` and `color` = the position of the series as text. `points` stays off.
- `dot` with radius 2 for `isolatedIndexes` of each series, in the colour of the series.
- Horizontal scale `scaleUtc`, tick values = the `Date` of each row in `axisLabels(…, width < 420 ? 4 : 8)`.
- Vertical scale `scaleLinear().domain([low, high])` with `nice` and `grid`. `low` is the smaller of 0 and the smallest
  value. `high` is the larger of 0 and the largest value. If both are 0, `high` is 1.
- The "No value" mark, the tooltip, `sticky: false`, `keyboard: false`, `focus: 'group-x'` and the sizes are the same as
  in `stacked-bars.tsx`. The mark is at `low`. If `line.tsx` repeats more than a few lines of `stacked-bars.tsx`, move
  them to a module in `src/charts/`. Do not change the behaviour of `StackedBarChart`.

- [ ] **Step 1: Write the failing test of the positions.**

```ts
it.each([[[], []], [[5], [0]], [[1, 2], []], [[1, null, 2, null], [0, 2]], [[null, 1, 2, null, 3], [4]], [[0, null], [0]]])(
  'isolatedIndexes(%j)', (values, expected) => { expect(isolatedIndexes(values)).toEqual(expected); });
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
it('shows the bucket in the tooltip, also where it has no value', …) // hover at 135: '28 Dec 2026, 21:00 UTC', 'No value'
it('does not pin the tooltip and does not take the focus', …) // as in stacked-bars.test.tsx
it('shows the empty state', …) // [] has no disclosure; all null has the disclosure and the table
it('follows new data, draws on the server, hydrates with no error, and has no axe violation', …) // four tests
```

- [ ] **Step 3: Run both files.** Expected: FAIL, the modules do not exist.
- [ ] **Step 4: Implement**, and add `LineChart` to the exports. The public surface test expects the exact names, so
  change it in the same step.
- [ ] **Step 5: Run all chart tests:** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts`. Expected: PASS.
- [ ] **Step 6: Commit.** `feat(ts): add LineChart (SMA-1129)`

---

### Task 2: `Sparkline`

**Files:**
- Create: `src/charts/sparkline.tsx`
- Modify: the exports, `tests/charts/public-surface.test.ts`, `README.md`
- Test: `tests/charts/sparkline.test.tsx`

**Interfaces:**
- Consumes: `SparklineProps`, `chartColor`, `cleanValue(value, true)`, `isolatedIndexes` (Task 1).
- Produces: `export function Sparkline(props: SparklineProps): ReactElement`.

The definition: `lineY` over the position, `dot` with radius 2 for single values, both scales linear with
`axis: false`, `margin: 2`, `keyboard: false`, no tooltip. The axis does not include zero, because a sparkline shows only
the direction. Use `Chart` from `@tanstack/charts/react`, `height={32}` and `initialWidth={160}`. The root is a `<span>`
with `display: block`, so it is valid inside a link. The drawing is `aria-hidden`, and `summary` is `sr-only` text.

- [ ] **Step 1: Write the failing tests.**

```tsx
it('draws one line in the colour', …) // [1, 4, 2]: one line in chart-1; color={3}: chart-3
it('gives the summary to a screen reader and hides the drawing', …) // text not hidden; drawing has an aria-hidden parent
it('has no axis, legend, table, tooltip or tab stop', …) // axisTexts empty; no table, list, details; user.tab() leaves it
it('draws a gap, and a dot for one value', …) // [1, 2, null, 5]: one dot; [5]: one dot
it('draws equal values as a line in the middle', …) // [3, 3, 3]: all y values are 16 (toBeCloseTo)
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
  with `Sparkline`. Make screenshots: light, dark, 420 pixels wide, and the tooltip.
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
- Contents: the three size numbers, the screenshots, and what was not tested.
- The text does not contain the key of the parent issue, and no file name that contains it.
