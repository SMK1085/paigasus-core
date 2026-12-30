# Ranking chart (SMA-1130) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `RankingChart` to the chart layer of `@paigasus/ui`: horizontal bars for a breakdown, such as spend by
model.

**Architecture:** One pure module cleans the items and cuts the labels. One wrapper adds the definition to the frame of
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
- Read `src/charts/` first. If a name differs from "Consumes" below, use the name in the code and report it.
- The import path is the decision of SMA-1123. With `src/charts/index.ts`, add the export there. With one path for each
  wrapper, add `./charts/ranking` to `exports` in `package.json`.

## Review Focus

1. Two items with the same name. Both have their own bar and their own row. Tasks 1 and 2.
2. A long model name on a narrow screen. The bars stay inside the drawing. The full name is in the tooltip and in the
   table. Task 2.
3. An item with no value between two items with a value. It keeps its position. Task 2.
4. A name that contains HTML. It stays text. Task 2.
5. 51 items (50 and "Other"). Each item has a label, and no label covers a different one. Task 2.

---

### Task 1: The items

**Files:**
- Create: `src/charts/ranking-items.ts`
- Test: `tests/charts/ranking-items.test.ts`

**Interfaces:**
- Consumes (SMA-1123): `ChartItem`, `chartColor(color, position)`, `cleanValue(value, allowNegative)`.
- Produces:

```ts
export interface RankingRow {
  readonly index: number; // the position in `items`; the key of the row
  readonly label: string; // the full label
  readonly value: number | null;
  readonly color: string;
}
export function prepareRanking(items: readonly ChartItem[]): readonly RankingRow[];
/** The label with at most `limit` characters. A cut label ends with "…", and the sign counts. */
export function cutLabel(label: string, limit: number): string;
/** 28 pixels for each item, and 56 for the axis. */
export function rankingHeight(count: number): number;
```

- [ ] **Step 1: Write the failing tests.**

```ts
it('uses colour 1, except for danger and other', …) // no colour and color: 4 give 'var(--pgs-chart-1)';
//   'danger' gives 'var(--pgs-destructive)'; 'other' gives 'var(--pgs-chart-other)'
it('cleans the values and keeps the order', …) // [10, null, -1, NaN, 0] gives [10, null, null, null, 0]
it('keeps items with the same label', …) // two rows with index 0 and 1
it('cuts a long label', …) // cutLabel('gpt-6', 14) is 'gpt-6'; cutLabel('a-very-long-model-name', 14) is 'a-very-long-m…';
//   a label of 14 characters stays; an emoji is not cut in the middle
it('calculates the height', …) // 0: 56; 1: 84; 11: 364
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
- Modify: the exports, `tests/charts/public-surface.test.ts`, `README.md`
- Test: `tests/charts/ranking.test.tsx`

**Interfaces:**
- Consumes: Task 1; from SMA-1123: `ItemChartProps`, `ChartFrame`, `TooltipCard`, `formatAxisValue`, `NO_VALUE_COLOR`, and
  the test helpers `drawing`, `marks`, `axisTexts`, `hover` and `stubWidth` from `tests/charts/support.ts`.
- Produces: `export function RankingChart(props: ItemChartProps): ReactElement`.

The definition:
- `barX` with `y: String(row.index)`, `x` = the value and `fill` = `row.color`. Square corners.
- Vertical: a band scale with a padding of 0.2. The tick format gives `cutLabel(label, width < 420 ? 14 : 28)`. Without the
  cut, a long name moves the bars out of a drawing that is 320 pixels wide. A throwaway test showed this.
- Horizontal: `scaleLinear().domain([0, top])` with `nice`, `grid`, `formatAxisValue` and the text `valueLabel`. `top` is
  the largest value, or 1. The number of ticks is 3 below 420 pixels, or 5.
- A drawn value above zero is at least `top / (width * 0.3)`, so its bar is at least 1 pixel wide.
- The "No value" mark: a `text` mark with `x` 0, text `–`, `dx` 6, `anchor: 'start'` and `NO_VALUE_COLOR`.
- `focus: 'group-y'`. The tooltip, `sticky: false`, `keyboard: false` and `initialWidth` are the same as in
  `stacked-bars.tsx`. The tooltip has the full label as its heading, and one line with `valueLabel` and the true value.
- The frame: `legend` is empty, `hasMissing` is true for a `null`, `rowLabel` is `itemLabel`, `valueHeads` is
  `[valueLabel]`, `height` is `rankingHeight(items.length)`. The empty state uses a height of 140, because no item gives no
  height.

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
it('makes a small value visible', …) // 1_000_000 and 1: the small bar is >= 1 and <= 4 wide; the table has the true value
it('keeps two items with the same label', …) // two bars, two rows, no key error
it('keeps HTML in a label as text', …) // '<img src=x onerror=alert(1)>': no img element after hover
it('shows a label for each of 51 items', …) // 51 item labels; the height of the drawing is 1484
it('shows the item in the tooltip, also with no value', …)
it('does not pin the tooltip and does not take the focus', …) // as in stacked-bars.test.tsx
it('shows the empty state', …) // [] has no disclosure; all null has the disclosure and the table
it('draws zero as no bar and not as "No value"', …) // table '$0.00'; no mark in the no-data colour
it('follows new data, draws on the server, hydrates with no error, and has no axe violation', …) // four tests
```

- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement**, and add the export. The public surface test expects the exact names, so change it in the same
  step. If the library thins the item labels, turn `tickLabels.thin` off for this axis. If the position of an item with no
  value moves, give the band scale its full domain.
- [ ] **Step 4: Run all chart tests:** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/charts`. Expected: PASS.
- [ ] **Step 5: README.** In "Charts", add: the caller sorts, the "Other" row uses the colour `'other'`, a number as a colour
  has no effect, and a long label is cut at the axis only.
- [ ] **Step 6: Commit.** `feat(ts): add RankingChart (SMA-1130)`

---

### Task 3: Measurement and full verification

- [ ] **Step 1: Throwaway page.** Change `ts/apps/gateway-console/app/(public)/page.tsx` temporarily, as Task 6 of the
  SMA-1123 plan describes. Measure the gzip sum of the script responses for no chart, and for `RankingChart`. Make
  screenshots with 11 items and one long name: light, dark, 420 pixels wide, and the tooltip.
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
- Contents: the size numbers, the screenshots, and what was not tested.
- The text does not contain the key of the parent issue, and no file name that contains it.
