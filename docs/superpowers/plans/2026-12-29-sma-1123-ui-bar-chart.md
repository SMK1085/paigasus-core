# Bar chart in the UI package (SMA-1123) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `BarChart` to `@paigasus/ui`: vertical bars in SVG, one or two stacked series, with a data
table for screen readers.

**Architecture:** One pure module calculates the scale. One component draws the SVG and the table. It
renders on the server and has no hook, no handler and no client code.

**Tech Stack:** React 19, TypeScript, Tailwind v4, vitest with Testing Library and axe. No chart
library (spec section 10, "Charts").

**Spec:** `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, section 10.

**Order:** Independent of SMA-1121, SMA-1122 and SMA-1124. It shares no file with them.

## Global Constraints

- Write only the key SMA-1123 in commit messages and in the pull request. Do not write the key of the
  parent issue. Linear closes a parent on the first pull request that names it.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: `feat(ts): …`, each line 100 characters or less, with the attribution trailer of
  your session. No `--no-verify`, no amend followed by reset.
- Only files under `ts/packages/paigasus-ui/` change. All paths in this plan are relative to it.
- No new dependency, no `next/*` import, no `@paigasus/*` import, no new token, no shadcn CLI.
- No `'use client'` in the new files. `components/table.tsx` has it, so do not import `Table`. Use plain
  `<table>` markup.
- Colours: only the classes `fill-primary`, `fill-destructive` and `fill-muted-foreground`, and
  `stroke-border` for lines. No literal colour. So light and dark come from the token layer.
- Do not copy the literal value of the source probe in `components/table.tsx`.
- Gates: `ts:fmt`, the `lint`, `typecheck` and `test` tasks of the package, `repo:affected-smoke` (no
  new gate input). No proto, metric, chart value or error code changes.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.

## Parallel task map

| Wave | Tasks | Reason |
|---|---|---|
| 1 | 1 scale | No dependency |
| 2 | 2 component | Uses Task 1 |
| 3 | 3 export, README, full check | Needs all |

## Review Focus

1. All values are zero, one value only, and an empty list. No `NaN` in the SVG. Tasks 1 and 2.
2. A missing value (`null`) looks different from zero in the table. Task 2.
3. The meaning of a series without colour: legend, position and table. Task 2.
4. 48 hour buckets and 366 day buckets: the axis labels must not overlap. Task 1.

---

### Task 1: The scale

**Files:**
- Create: `src/lib/bar-scale.ts`
- Test: `tests/bar-scale.test.ts`

**Interfaces:**
- Produces:

```ts
/** The top of the axis: 1, 2 or 5 times a power of ten, at least `max`. 1 for a max of 0 or less. */
export function niceMax(max: number): number;
/** From 0 to `top`, in steps of equal size: 3 values, or 5 when `top / 4` is a clean step. */
export function axisTicks(top: number): readonly number[];
/** The indexes that get a label, at most `limit`. The first index is always there, the step is equal. */
export function labelIndexes(count: number, limit: number): readonly number[];
```

- [ ] **Step 1: Write the failing test**

```ts
it.each([[0, 1], [-3, 1], [0.004, 0.005], [1, 1], [7, 10], [10, 10], [11, 20], [340, 500], [1_200_000, 2_000_000]])(
  'niceMax(%d) is %d', (max, top) => { expect(niceMax(max)).toBeCloseTo(top, 10); });
it('gives 1 for a value that is not finite', () => { expect(niceMax(Number.NaN)).toBe(1); });
it.each([[1, [0, 0.5, 1]], [20, [0, 5, 10, 15, 20]], [500, [0, 250, 500]]])('axisTicks(%d)', (top, ticks) => {
  expect(axisTicks(top)).toEqual(ticks);
});
it('selects at most the limit, with the first index', () => {
  expect(labelIndexes(0, 8)).toEqual([]);
  expect(labelIndexes(5, 8)).toEqual([0, 1, 2, 3, 4]);
  expect(labelIndexes(48, 8)).toEqual([0, 6, 12, 18, 24, 30, 36, 42]);
  expect(labelIndexes(366, 8).length).toBeLessThanOrEqual(8);
});
```

A step is clean when it is 1, 2 or 5 times a power of ten. 20 / 4 = 5 is clean. 500 / 4 = 125 and
1 / 4 = 0.25 are not.

- [ ] **Step 2: Run** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/bar-scale.test.ts`.
  Expected: FAIL, the module does not exist.
- [ ] **Step 3: Implement.** Pure functions. No `Intl`, no `Date`.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add the scale of the bar chart (SMA-1123)`

---

### Task 2: `BarChart`

**Files:**
- Create: `src/components/bar-chart.tsx`
- Test: `tests/bar-chart.test.tsx`

**Interfaces:**
- Consumes: `niceMax`, `axisTicks`, `labelIndexes` (Task 1), `cn`.
- Produces:

```ts
export type BarChartTone = 'primary' | 'destructive' | 'muted';

export type BarChartSeries = {
  readonly label: string;
  readonly tone: BarChartTone;
};

export type BarChartPoint = {
  /** The full name of the bucket, for the table: "28 Dec 2026, 14:00 UTC". Unique in the chart. */
  readonly label: string;
  /** The short text at the axis: "14:00". */
  readonly shortLabel: string;
  /** One value for each series, in the order of `series`. null means "no value". */
  readonly values: readonly (number | null)[];
};

export type BarChartProps = {
  /** The name of the chart: "Requests for each hour". It is the caption of the table. */
  readonly title: string;
  /** The first series is at the bottom. */
  readonly series: readonly [BarChartSeries] | readonly [BarChartSeries, BarChartSeries];
  readonly points: readonly BarChartPoint[];
  /** The label of the horizontal axis: "Hour (UTC)". It is also the head of the first column. */
  readonly xLabel: string;
  /** The label of the vertical axis: "Requests" or "USD". */
  readonly yLabel: string;
  /** The text of a value at the axis and in the table. The default is en-US with grouping. */
  readonly formatValue?: (value: number) => string;
  readonly className?: string;
  readonly 'data-testid'?: string;
};

export function BarChart(props: BarChartProps): ReactElement;
```

- Markup: a `<figure>` that holds the legend, the SVG and the table. The SVG has `aria-hidden="true"`
  and `focusable="false"`. The table is in a `sr-only` wrapper, with `<caption>`, `<th scope="col">` and
  `<th scope="row">`. So a screen reader reads each number one time.
- The SVG has a fixed `viewBox` (640 by 240) and the class `h-auto w-full`. It has no scroll box.
- **Keyboard:** the chart has no interactive element, so it has no tab stop. Do not add `tabIndex`, a
  tooltip or a handler. The exact numbers are in the table and in the tables of the page.
- The legend shows for two series only. Each entry has a square of the tone and the label as text.
- Each `<rect>` has `data-series` with its index. A bar with a value of 0 or `null` has no `<rect>`.
  A value above zero is at least 1 unit high, so it is visible.
- A negative or non-finite value counts as `null`.
- With no points, or with all values 0 or `null`, the axes show with the top 1. The page shows its own
  `EmptyState` when there are no records, so the chart has no empty text.
- A `null` in the table reads "No value".

- [ ] **Step 1: Write the failing tests**

```tsx
const series = [{ label: 'Succeeded', tone: 'primary' }, { label: 'Failed or refused', tone: 'destructive' }] as const;
const points = [
  { label: '28 Dec 2026, 13:00 UTC', shortLabel: '13:00', values: [1200, 0] },
  { label: '28 Dec 2026, 14:00 UTC', shortLabel: '14:00', values: [600, 300] },
  { label: '28 Dec 2026, 15:00 UTC', shortLabel: '15:00', values: [null, null] },
];
const chart = <BarChart title="Requests for each hour" series={series} points={points} xLabel="Hour (UTC)" yLabel="Requests" />;

it('has a table with every number', () => {
  render(chart);
  const table = screen.getByRole('table', { name: 'Requests for each hour' });
  expect(within(table).getAllByRole('columnheader').map((c) => c.textContent)).toEqual(['Hour (UTC)', 'Succeeded', 'Failed or refused']);
  expect(within(table).getByRole('row', { name: /13:00 UTC/ })).toHaveTextContent('1,200');
  expect(within(table).getByRole('row', { name: /15:00 UTC/ })).toHaveTextContent(/No value.*No value/);
});
it('stacks the second series on the first', () => {
  const { container } = render(chart);
  const bars = [...container.querySelectorAll('rect[data-series]')];
  expect(bars).toHaveLength(3); // 1200, 600, 300: no bar for 0 or null
  const [, low, high] = bars.map((b) => ({ y: Number(b.getAttribute('y')), h: Number(b.getAttribute('height')) }));
  expect(high!.y + high!.h).toBeCloseTo(low!.y);
  expect(low!.h / high!.h).toBeCloseTo(2);
});
it('uses the token classes', () => {
  const { container } = render(chart);
  expect(container.querySelector('rect[data-series="0"]')).toHaveClass('fill-primary');
  expect(container.querySelector('rect[data-series="1"]')).toHaveClass('fill-destructive');
  expect(container.innerHTML).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(|oklch\(/i);
});
it('has no tab stop and hides the drawing', () => {
  const { container } = render(chart);
  expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true');
  expect(container.querySelector('[tabindex], button, a')).toBeNull();
});
it.each([['no points', []], ['zeros', [{ label: 'a', shortLabel: 'a', values: [0, 0] }]], ['not finite', [{ label: 'a', shortLabel: 'a', values: [Number.NaN, -1] }]]])('draws no NaN with %s', (_name, p) => {
  const { container } = render(<BarChart title="t" series={series} points={p} xLabel="x" yLabel="y" />);
  expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
  expect(container.querySelectorAll('rect[data-series]')).toHaveLength(0);
});
it('renders on the server without client code', () => {
  expect(renderToStaticMarkup(chart)).toContain('<figure');
  expect(readFileSync(join(process.cwd(), 'src/components/bar-chart.tsx'), 'utf8')).not.toContain("'use client'");
});
it('has no axe violation', async () => { const { container } = render(chart); await expectNoAxeViolations(container); });
```

`import.meta.url` is not a file URL in jsdom, so the test uses `process.cwd()`, as
`no-next-imports.test.ts` does. Add three more cases. One series shows no legend. `formatValue` gives the text at the axis and in the
table. 366 points show at most 8 labels at the horizontal axis.

- [ ] **Step 2: Run** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/bar-chart.test.tsx`.
  Expected: FAIL, the component does not exist.
- [ ] **Step 3: Implement.** Start the file with the SPDX line and a comment as in `stat-card.tsx`:
  hand-written, not shadcn-generated. The default formatter uses `Intl.NumberFormat('en-US')`, so the
  server and the client give the same text.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add the bar chart (SMA-1123)`

---

### Task 3: Export, README and the full check

**Files:**
- Modify: `src/index.ts`, `README.md`
- Test: `tests/exports.test.ts`

**Interfaces:**
- Produces: `BarChart`, `BarChartProps`, `BarChartSeries`, `BarChartPoint` and `BarChartTone` from
  `@paigasus/ui`. The scale functions stay private.

- [ ] **Step 1: Write the failing test.** Add `'BarChart'` to the list of `exports.test.ts`.
- [ ] **Step 2: Run it.** Expected: FAIL for `BarChart`.
- [ ] **Step 3: Export and document.** Add the section "`BarChart` (SMA-1123)" to the README after the
  section of SMA-1110. It says when to use the chart, and that labels are unique and name the time zone.
  It says that `null` is not zero. It says that a page with no data shows an `EmptyState`. Say that axe
  does not check contrast here. Look at the chart in light and in dark before the merge.
- [ ] **Step 4: Full check**

```bash
pnpm -C ts/packages/paigasus-ui exec vitest run
pnpm -C ts/packages/paigasus-ui exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts/packages/paigasus-ui exec eslint .
pnpm -C ts exec prettier --check packages/paigasus-ui
for app in iam gateway agents; do pnpm -C ts/apps/$app-console exec tsc --noEmit && pnpm -C ts/apps/$app-console exec vitest run; done
git diff --stat origin/main -- ts/pnpm-lock.yaml ts/pnpm-workspace.yaml ts/packages/paigasus-ui/package.json   # empty
```

Expected: all green, and no dependency change.
- [ ] **Step 5: Commit.** `feat(ts): export the bar chart (SMA-1123)`
