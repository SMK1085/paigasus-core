# A central chart layer in `@paigasus/ui`

- **Date:** 2026-12-30
- **Linear:** SMA-1123 (pull request 1), SMA-1129 (pull request 2), SMA-1130 (pull request 3)
- **ADR:** ADR-0037, "TanStack Charts for console charts, behind wrappers in @paigasus/ui". Its status is
  accepted. It is in Notion, below "Architecture Decision Records". ADR-0036 is kept for the gateway usage
  record.
- **Base:** `main` at `2c0f66bb`
- **Status:** Approved by the user on 2026-12-30. The marks below show who made each decision first.
- **Touches:** `ts/packages/paigasus-ui`, one lint rule in `ts/packages/paigasus-next-config`,
  `ts/eslint.config.js`, `ts/pnpm-workspace.yaml`, the lockfile and `.github/dependabot.yml`. No proto,
  Rust or RPC change.
- **First consumers:** the Usage and Spend pages of
  `2026-12-29-sma-988-gateway-usage-record-design.md` ("the usage design").

**[P*n*]** marks a proposal of the author. **[Call]** marks a call of the author after a check by a
builder. **[Spike]** marks a result of a throwaway spike with `@tanstack/charts` 1.6.1 on 2026-12-30.
**[Run]** marks a result of a later throwaway test in jsdom or in Node. **[Built]** marks a fact of the first
build: the branch `feature/sma-1123-ui-chart-layer` at `4c6f9c0f2`, with its tests and its browser checks.
**[Not run]** marks a claim that nobody tested.

Path short form: `UI/` = `ts/packages/paigasus-ui/`.

## Decisions of the user (2026-12-30)

1. The chart library is TanStack Charts.
2. More chart types than bars are wanted.
3. Each chart type has a wrapper in `paigasus-ui`, so that charts are managed centrally. No console
   imports the library directly.
4. The wrappers are interactive client components (tooltips, resize). They are not static server SVG.
5. Three pull requests come now: stacked bars, line with sparkline, and ranking. Stacked area and donut come
   when a page needs them.
6. The decision gets an ADR (ADR-0037).

## Intent

A console page shows a chart with one component and plain data. All charts have the same colours,
number formats, legend, tooltip and data table. One directory knows the library.

## Goals

- A design for six wrappers: stacked bars, line, stacked area, donut, ranking and sparkline. Four of them
  are planned now ("Rollout").
- Each number of a chart is also in a table that a keyboard and a screen reader can reach. `Sparkline` is
  the one exception (section 4).
- A page without a chart loads no chart code.
- A change of the library changes no console and no public prop.

## Non-goals

- The Usage, Spend and Logs pages. The usage design owns them.
- Heatmaps, reference lines, zoom and brush.
- The export of a chart as an image.
- Keyboard navigation between the points of a chart. It is a later step with its own test.

## Anti-goals

- No library type, mark, scale or option in a public prop.
- No formatter function in a public prop. A server page cannot pass a function to a client component.
- No `null` that looks like zero, and no value that only a colour or a tooltip shows.
- No export of a chart from the package root.

## Constraints

| Constraint | Source |
|---|---|
| The usage design needs three charts: "Requests" (two stacked series), "Tokens" and "Spend". All are bars over time | its section 10 |
| Its report has hour buckets up to 48 hours, then UTC day buckets, at most 366 days. So a chart has up to 366 buckets | its section 7 |
| A breakdown has 10 rows by default (at most 50) and one "other" row | its section 7 |
| Each page is a server component with no `loading.tsx` and no Suspense boundary | its section 10, "States" |
| `@paigasus/ui` has no import from `next/*` or from a workspace package | `paigasus/boundaries/ui` |
| Each theme token exists in three blocks: light, system dark, explicit dark | `UI/src/styles/tokens.css` |
| All visible dates are UTC. The code uses its own month table, not `Intl` | `UI/src/lib/date-time.ts` |
| pnpm refuses a package version that is less than 24 hours old in CI | `ts/CLAUDE.md` |

The usage design says that no library is used and that `BarChart` renders with no client code. The
decisions of the user replace both statements. The first pull request corrects these lines of the file
(numbers at `2c0f66bb`): 116 (no chart component, no chart library), 970 to 974 (the paragraph "Charts"),
1040 (the tests) and 1065 (row 3 of "Delivery").

## Approaches

| Approach | For | Against |
|---|---|---|
| **Interactive wrappers (chosen by the user)** | Tooltips, and a redraw at the real width. One way to build each chart | About 47 kB gzip on a page with a chart. A client boundary. The SVG is drawn again after mount |
| Static server SVG from the library | No client code, and the page is complete at the first byte | No tooltip and no resize, so the text scales with the width. Text sizes are estimates. [Not run] |
| Both forms of each wrapper | A small page can stay static | Two code paths, two sets of tests, and two results that can differ |
| Keep the hand-made SVG of PR 786 | It exists and has tests, no dependency, no client code | Each new chart type needs its own scales, axes and layout code. It has no tooltip |

## Design

### 1. Package **[P1]**

- The dependency is `@tanstack/charts`, not `@tanstack/react-charts`. The second one is a
  compatibility package. Its README sends new applications to `@tanstack/charts/react`.
- The catalog in `ts/pnpm-workspace.yaml` gets `'@tanstack/charts': 1.6.1`: an exact version with a
  comment and no caret. `UI/package.json` uses `catalog:`.
- **Refined:** `.github/dependabot.yml` gets a group `tanstack-charts`, like the group `napi-cli`. An
  exact pin does not stop Dependabot. The group has the exact pattern `@tanstack/charts`, and
  `npm-minor-patch` gets the same name in `exclude-patterns` **[Call]**.
- The directory `UI/src/charts/` owns the library. An upgrade is one pull request that runs its tests
  and has new screenshots in light and in dark.

### 2. Location and import path **[P2]**

- The directory is `UI/src/charts/`. It has one file for each wrapper, and `index.ts` (the public surface,
  no `'use client'`) and `types.ts` (the public types). The shared parts are `frame.tsx`, `legend-mark.tsx`,
  `tooltip-card.tsx`, `column-focus.ts`, `focus-band.ts`, `value-domain.ts`, `time-series.ts`, `label-indexes.ts`, `format.ts` and
  `colors.ts` **[Built]**.
- `UI/package.json` gets one more export: `"./charts": "./src/charts/index.ts"`.
- `UI/src/index.ts` never exports a chart. **[Spike]** A root export moved the chart code into a chunk
  that the manifests list for every page, the error and not-found pages included. With the subpath,
  only the page with the chart listed the chunk.
- Each wrapper file has its own `'use client'`.
- `@paigasus/app-shell` cannot import the new path. Its lint rule allows only `@paigasus/ui`, and a
  run of that rule refused `@paigasus/ui/charts`. The shell needs no chart, so the rule stays.

**One import path is sufficient [Built].** All wrappers come from `@paigasus/ui/charts`. The first build
measured this with a second, temporary wrapper (a donut). A page with bars did not load the donut code. A page
with both charts loaded it, so the check can find that code. No wrapper gets its own subpath.

### 3. Public props **[P3]**

```ts
/** 1 to 8 are the categorical colours. 'danger' is the destructive token. */
export type ChartColor = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 'danger' | 'other';
export type ChartFormat = 'number' | 'usd';

export interface ChartFrameProps {
  readonly title: string; // "Requests for each hour". The accessible name, not visible
  readonly valueLabel: string; // the unit: "Requests", "Tokens" or "USD"
  readonly format?: ChartFormat; // default 'number'
  readonly emptyTitle?: string; // default "No data"
  readonly dataLabel?: string; // default "Show data"
  readonly className?: string;
  readonly 'data-testid'?: string;
}

export interface ChartSeries {
  readonly label: string;
  readonly color?: ChartColor; // default: the position in the list
}

export interface TimePoint {
  readonly at: string; // the start of the bucket, an ISO text with a zone, unique
  readonly values: readonly (number | null)[]; // in the order of `series`. null: "no value"
}

export interface TimeSeriesProps extends ChartFrameProps {
  readonly series: readonly ChartSeries[];
  readonly points: readonly TimePoint[]; // all buckets in time order. The chart fills no gap
  readonly bucket: 'hour' | 'day';
  readonly height?: number; // CSS pixels, default 240, at least 120
}

export interface ChartItem {
  readonly label: string;
  readonly value: number | null;
  readonly color?: ChartColor;
}

export interface ItemChartProps extends ChartFrameProps {
  readonly items: readonly ChartItem[];
  readonly itemLabel: string; // the head of the first table column: "Model"
}

export interface SparklineProps {
  readonly values: readonly (number | null)[];
  readonly summary: string; // the text for a screen reader: "Requests, from 120 to 340"
  readonly color?: ChartColor; // default 1
  readonly className?: string;
}

export function StackedBarChart(props: TimeSeriesProps): ReactElement;
export function LineChart(props: TimeSeriesProps): ReactElement;
export function StackedAreaChart(props: TimeSeriesProps): ReactElement;
export function DonutChart(props: ItemChartProps & { readonly height?: number }): ReactElement;
export function RankingChart(props: ItemChartProps): ReactElement;
export function Sparkline(props: SparklineProps): ReactElement;
```

| Wrapper | Use | Notes |
|---|---|---|
| `StackedBarChart` | sums for each bucket | Replaces `BarChart` of PR 786. One series gives plain bars |
| `LineChart` | a trend, and a comparison of series that do not add up | A UTC time scale |
| `StackedAreaChart` | the share of series in a total over time | A UTC time scale |
| `DonutChart` | the share of a few parts | The legend shows each share in percent |
| `RankingChart` | a breakdown, such as spend by model | The order of the caller, height from the number of rows. All bars have colour 1. An item colour has an effect only for `'danger'` and `'other'` **[Call]** |
| `Sparkline` | a small trend beside a number | No axis, legend, tooltip or table |

Example, in a server page:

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

The props differ from `BarChart` of PR 786. A point has the time and not two texts, and `format` is a
name and not a function. So the wrapper owns all texts, and a server page can use it. The usage API
sends money as a decimal string. The page converts it to a number for the chart.

### 4. The shared frame **[P4]**

The frame is a `<figure>`. From top to bottom it has the legend, the drawing, the disclosure and the
table.

- **Texts [Call].** `title` is not visible. It is the caption of the table and the label that the library
  needs. The card around the chart shows the visible title, for example with `SectionCard`. `valueLabel`
  stands at the value axis, and the table has the line "Unit: Requests". The text below the time axis and
  the head of the time column are "Hour (UTC)" or "Day (UTC)", from `bucket`. This agrees with the usage
  design: a label for each axis, and all times with the label "UTC". `RankingChart` has no text at its item
  axis. `itemLabel` is the head of the item column.
- **Legend.** HTML, drawn by the frame. The library legend stays off. One series gets no entry of its own. The
  entry "No value" has a dash, not a square. A grey square looks the same as the colour `'other'`. The empty state
  has no legend **[Built]**.
- **Table.** One table for all users, as in PR 786. It is a sibling of a native `<details>` with the
  name "Show data". CSS hides it while the disclosure is closed, and a screen reader reads it in both
  states. It holds the full numbers.
- **Empty state.** `EmptyState` with heading level 3, in a box with the height of the chart.
- **Height.** The drawing has a fixed height in CSS pixels, so the page does not move after mount. In a time
  chart, the smallest height is 120. `chartHeight()` draws a smaller value as 120, because the axis texts then
  leave no useful plot **[Built]**. `RankingChart` and `Sparkline` have their own rules (section 7). The
  server draws at a width of 640. The client then draws at the real width.
- **Changed: no loading state in version 1.** The first consumers are server pages with no Suspense
  boundary. They have their data before the first byte, and the server HTML contains the SVG. So no
  page can show a loading state. The first chart that gets its data in the browser adds the prop.
- **Changed: `Sparkline` does not use the frame.** It stands beside its number, for example in a
  `StatCard`. That card can be one link, and a link must not contain a disclosure. The prop `summary`
  is necessary, and it is the text for a screen reader. The drawing is `aria-hidden`, 32 CSS pixels high and
  as wide as its container. With no value, it is an empty box of the same height, and `summary` stays
  **[Call]**.

### 5. Colours **[P5]**

- `tokens.css` gets `--pgs-chart-1` to `--pgs-chart-8`, `--pgs-chart-other`, `--pgs-chart-no-data` and
  `--pgs-chart-band` (section 7), in all three theme blocks.
- The wrappers use `var(--pgs-chart-…)` in SVG attributes. **[Spike]** The browser resolves such
  variables, and dark mode works with CSS only. The test used the system preference, not
  `[data-theme]`.
- **Refined:** the tokens get no `--color-chart-*` alias in `@theme`. Tailwind can drop an unused
  alias, and no Tailwind class needs one. A legend mark is a small SVG with the same attribute.
- `'danger'` uses the present token `--pgs-destructive`. So "failed" has the same red everywhere.
- **Corrected: the tooltip body draws its own card**, with the popover tokens, the border token and the surface
  radius. The variables `--ts-chart-tooltip-*` have no effect here. With a custom body, the library makes its
  own card transparent, with no border and no padding **[Run]**.
- **Rules for the values.** Each colour has at least 3:1 contrast on `background`, `card` and `popover`,
  in each theme block. None of the eight looks like the destructive red. Neighbours in the list differ in
  lightness too: at least 0.1 in `oklch`. The hue is at least 45 degrees from the red. The present theme has no hue except the red, so the user looks at the palette in the
  first pull request.
- **The palette [Built].** It replaces the first palette, because two pairs looked alike. The tokens are `oklch` values.
  The table shows them as rounded sRGB values. The two dark blocks are the same.

| Token | Hue | Light | Dark |
|---|---|---|---|
| `--pgs-chart-1` | blue | `#2256bb` | `#5e8fed` |
| `--pgs-chart-2` | amber | `#b07b22` | `#ecbe7d` |
| `--pgs-chart-3` | olive | `#676707` | `#979824` |
| `--pgs-chart-4` | green | `#115119` | `#b8eeb8` |
| `--pgs-chart-5` | teal | `#008070` | `#15bfa8` |
| `--pgs-chart-6` | violet | `#521797` | `#895ed8` |
| `--pgs-chart-7` | magenta | `#99338f` | `#fe8ef0` |
| `--pgs-chart-8` | cyan | `#0092bb` | `#3486a5` |

- **Distance of any two of the eight [Built].** The measure is the distance in OKLab. A test requires at least 0.11 for
  normal vision, and 0.06 for deuteranopia, protanopia and tritanopia. The hues are at least 35 degrees apart. The
  smallest distance for normal vision is 0.117 in light and 0.120 in dark. For the three deficiencies it is 0.0647 in light
  and 0.0709 in dark **[Run]**.
- **Open point for the user: amber beside the destructive red.** In light, with deuteranopia, their distance is only
  0.028. With protanopia, olive and green have 0.047 and 0.050 to the red **[Run]**. No test covers the distance to the
  red. The user has not decided on this.
- Colour is never the only carrier. The legend, the tooltip and the table name each series.

**Refined: more parts than colours.** A breakdown can have 11 rows, and there are 8 colours. A donut
with more than 8 parts draws the 7 largest and adds the rest to one "Other" part. An item with the
colour `'other'` joins that part. The table lists every item. The ranking has one colour, so it has no
limit. In a time chart, a series after the eighth gets the colour `'other'`. The caller must group such
series.

### 6. Accessibility in version 1 **[P6]**

- The definition has `keyboard: false`. **[Spike]** With the keyboard on, the default announcement was
  raw text, such as `okx2026-12-29T10:00:00.000ZRequests10`. No screen reader test exists.
- **Refined: the drawing is no tab stop, and it is `aria-hidden`.** The first idea was "one tab stop or
  none". A focusable drawing with no keys has no use. PR 786 has the same rule: a screen reader reads
  each number one time. The library puts the tooltip into the chart container, so the wrapper hides
  its live region too **[Built]**.
- **A click does not pin the tooltip and does not move the focus [Call].** Each definition has
  `tooltip.sticky: false`. By default, a click pins the tooltip, and a pinned tooltip with a custom body
  gets `role="dialog"` **[Built]**. A dialog must not be inside an `aria-hidden` parent.
  - This option alone is not sufficient. The `<svg>` has `tabindex="-1"`, so a click still moves the focus
    into it **[Built]**. The frame calls `preventDefault` on `mousedown` in the drawing. Then the focus stays
    outside **[Built]**.
- The disclosure "Show data" is the only tab stop of a chart. The table is the accessible way to read
  a value.
- The frame draws no motion.

### 7. Tooltip and formats **[P7]**

- The wrappers use `Chart` from `@tanstack/charts/react/tooltip` with `renderTooltipBody`. The same
  prop on `@tanstack/charts/react` does nothing **[Spike]**.
- In a time chart, the tooltip shows the whole bucket: the full date and one line for each series. The
  frame reads the lines from its own data, so a missing value shows as "No value". The mark for `null` is
  a point too. So the tooltip also opens at a bucket with no value at all **[Built]**.
- **The tooltip opens in the whole column of a bucket, and only inside the plot area [Built].** The shared helper
  `columnFocus()` in `column-focus.ts` holds this rule. The library default opens the tooltip only within 48 pixels of
  a point, so it does not reach the edge of a wide column. Without a distance limit, the pointer on an axis also
  opens it. `RankingChart` uses the same rule for rows.
- **The focus ring is set in each wrapper.** The library draws a ring on the focused point. Its default fill is the
  system colour `Canvas`. The first build showed it white in the dark theme. A filled ring also hides the mark for
  `null` **[Built]**.

| Wrapper | Focus and tooltip | Focus ring | Band |
|---|---|---|---|
| `StackedBarChart` | `columnFocus()` | Off **[Built]** | `focusBand('x', …)` **[Built]** |
| `LineChart`, `StackedAreaChart` | `columnFocus()` | On, with the fill `none` and the stroke of the series. It covers no mark **[Call]** | `focusBand('x', …)` **[Call]** |
| `RankingChart` | The row form of the helper | Off | `focusBand('y', …)` **[Call]** |
| `DonutChart` | The part below the pointer | Off **[Call]** | None |
| `Sparkline` | None: `focus: false`, `pointer: false`, no tooltip | Off | None |

- **A soft band shows the hovered column [Built].** `focusBand(axis, count)` in `focus-band.ts` makes it, with `'x'` for
  columns and `'y'` for rows. `count` is the number of buckets or rows. The band is the crosshair mark of the library, so
  it shows in the same cases as the tooltip.
  - The colour is the token `--pgs-chart-band`: the foreground at 6 % opacity, in all three theme blocks. Each chart
    colour and the destructive red have at least 3:1 contrast on the band.
  - The mark must be the first entry in `marks`. Then it paints behind the bars.
  - It has the full step of a column, and at least 6 pixels. The library clips it to the plot area. The frame lets it take
    no pointer.

| Place | `number` | `usd` | Date |
|---|---|---|---|
| Axis | `1.2M` | `$1.2K` | `14:00` for an hour, `28 Dec` for a day |
| Tooltip and table | `1,234,567`, at most 2 fraction digits | `$1,234.56`, always 2 fraction digits | `28 Dec 2026, 14:00 UTC` or `28 Dec 2026` |

- **Small values [Call].** Zero is `0` and `$0.00`. A value above zero and below 0.01 is `< 0.01` or
  `< $0.01`, so it never looks like zero. A negative one is `> -0.01` or `> -$0.01`. An axis label has at most 3
  significant digits **[Built]**.
- **Changed: there is no separate token-count format.** A token count is a whole number, and
  `valueLabel` gives the unit. Two names for one result can only drift.
- The full dates use `formatDateTime` and `formatDate`. The two short forms are new functions in
  `UI/src/lib/date-time.ts`, with the same month table.
- The numbers use the fixed locale `en-US`. The suffixes K, M, B and T come from a table in the code.
  **[Spike]** A difference between the server and the client in the SVG gives no React warning, so a
  default locale is not safe.
- **Time labels [Built].** `fittingAxisLabels` selects them, at equal steps from the first bucket. It estimates
  the width of each label and gives only labels that fit. The upper limit is 8, or 4 in a drawing that is less than
  420 pixels wide. A narrow drawing can have 2 labels.
- The axis has `tickLabels: { thin: false }`, so the library hides no label. Only the first label of a day has the
  date, for example `28 Dec 14:00`. If the library hides that label, the next hours have no day.
- **Value axis [Built].** The wrapper gives the domain and the ticks to the library (`value-domain.ts`). It does not use
  the library option `nice`. The helper itself uses the method `nice` of the scale to get round numbers. The last tick
  is the top of the plot. The margins above (10) and below (42) are fixed, so the plot height is exact.
- **Sizes of the other wrappers [Call].** A row of `RankingChart` is 28 pixels high. So its height is 28 for each item
  and 52 for the margins, with no lower limit of 120. It has fixed margins on all four sides, because the smallest bar
  needs the exact plot width. A long item label is cut to an estimated width. `Sparkline` is always 32 pixels high.

### 8. Edge data **[P8]**

The wrapper cleans the data before the library sees it. `NaN` and infinite values become `null`. A
negative value becomes `null` in all charts except `LineChart` and `Sparkline`.

| Data | Result |
|---|---|
| No points or items | The empty state. No axes, no disclosure |
| All values `null` | The empty state. The disclosure and the table stay |
| Zero in all buckets | The axes and no bars. Zero is a value |
| `null` in bars | No bar, a short mark below the base line, and the legend entry "No value" |
| Values in a line chart that are far from zero | The axis still includes zero, and zero has a label. The mark for `null` is at the base line, so an axis that starts at a different value would move when a `null` arrives **[Call]** |
| `null` in a line or an area | A gap, the same mark, and the same legend entry **[Call]** |
| A point with no neighbour | A dot. Without it, a line or an area draws nothing **[Spike]** |
| A very small value in a bar | A bar at least 1 pixel high, or 1 pixel wide in a ranking. The tooltip and the table show the true value |
| A value of zero or `null` in a donut | Not in the ring. It is in the table |
| A donut with no positive value | The empty state, and the table |
| Too few or too many `values` in a point | A missing one is `null`. An extra one is ignored **[Call]** |
| An invalid `at` | An error in development and in tests. In production the point is not drawn, and the table shows its raw text and values **[Call]** |
| A duplicate `at` | An error in development and in tests. In production the first one is drawn, and the table has both rows **[Call]** |
| Duplicate labels of items or series | Allowed. Each one has its own bar, part or line, and its own table entry **[Call]** |

- **Refined:** the legend says "No value", not "No data". PR 786 uses this text. "No data" is the title
  of the empty state.
- **[Spike]** `pie` throws on a negative value. The clean step runs first, so the donut never throws.
- The library has no option for a minimum bar height. The wrapper raises the drawn value, not the shown
  one. `stackDomain` also makes the domain high enough for the raised stack, because the library does not clip a mark.
  In a browser, the value 1 beside 1,000,000 gives a bar of 1.09 pixels **[Built]**.
- This minimum holds with up to 30 series at each permitted height. A calculation with the built function gives a limit
  of 34 series at 120 pixels **[Run]**. With more series, the raised segments take at most half of the plot.
- The mark for `null` is a second mark in the definition: a `text` mark with an offset. It draws below the
  base line **[Built]**.
- **Why duplicate labels are no error.** A label is a name that a user can choose, and two projects can have
  the same name. The wrapper uses the position as the key, so no number is lost.

### 9. Guards **[P9]**

- **(a) No import of the library outside `UI/src/charts/`. Changed: a lint rule, not a unit test.** A
  test in `paigasus-ui` does not run when only a console file changes, because Moon keys it on the files
  of the package. `ts:lint` keys on the whole tree.
  - The rule is a custom rule in `ts/packages/paigasus-next-config/src/eslint.mjs`, next to
    `no-js-relative-specifier`. A second `no-restricted-imports` block replaces the options of the
    first one and switches off a boundary with no error.
  - **A new export `libraryRules` holds it [Call].** Its scope is `apps/**` and `packages/**`, tests
    included. It ignores only `packages/paigasus-ui/src/charts/**`. `ts/eslint.config.js` spreads it, and a
    test in `boundaries.test.ts` pins the spread, as for `sourceRules`.
  - It registers the same plugin object `paigasusPlugin`. The test that `sourceRules` has one block stays
    unchanged, because the new block is not in that array.
  - So the tests of `paigasus-ui` do not import the library. They test the wrappers.
  - It covers `@tanstack/charts`, its subpaths and `@tanstack/react-charts`: static, type-only and
    dynamic imports (also with a template literal), and re-exports. pnpm already makes the package unresolvable in an app, but only
    as a side effect.
- **(b) Refined: the root reaches no chart.** A test follows the relative imports from
  `UI/src/index.ts`. It fails when it reaches a file in `src/charts/`. This also finds an indirect
  import through a different component.
- **(c) No library type in a public prop.** A test fails when `types.ts` imports the library, or when
  `index.ts` exports a type from a different file.
- **(d) Wrapper tests in jsdom.** The bar, line, area, dot and text marks have no option for a class
  name. So a test selects a mark by its library class and its colour token **[Call]**. An example is
  `.ts-chart__marks .ts-chart__bar rect[fill="var(--pgs-chart-1)"]`. A line has the token in `stroke`. The
  "No value" mark is the only one with `--pgs-chart-no-data`. The tooltip is `.ts-chart-tooltip`. No test
  uses `data-ts-key`, because its format is internal.

Each guard has a negative control: a fixture that breaks the rule and must fail.

### 10. PR 786 **[P10]**

PR 786 does not merge. The first pull request of this design replaces it, and PR 786 closes with a link.
No console uses `BarChart` yet, so nothing needs a migration.

**The code is not on `main` [Call].** It is on the branch `feature/sma-1123-ui-bar-chart`. The builder
ports `labelIndexes` (from `src/lib/bar-scale.ts`), its test, the contrast test and the frame tests. The
new work uses a new branch, `feature/sma-1123-ui-chart-layer`.

| Tests of PR 786 | What happens |
|---|---|
| Table content, zero against "No value", unit, one reading for each number, disclosure, `dataLabel`, no scroll container, legend rules, axe | Move to the frame with the same assertions |
| Stack order, small value, no `NaN`, mark for `null` | Move to `StackedBarChart`. The selectors change from `rect[data-series]` and `data-slot` to the selectors of section 9 |
| "No points" shows axes | Changes: it shows the empty state |
| One tab stop, at most 8 labels, the test of `labelIndexes` | Stay. The drawing now has `tabindex="-1"` and an `aria-hidden` parent |
| Token classes such as `fill-primary` | Changes: the attributes contain `var(--pgs-…)` and no raw colour |
| `formatValue` at the axis and in the table | Changes: `format="usd"` |
| `<title>` of each bar | Removed. A tooltip test replaces it |
| "Renders on the server without client code" | Changes: the server HTML contains the SVG, and the file has `'use client'` |
| Label width and font size in viewBox units, `niceMax`, `axisTicks` | Removed. The library owns the scale and the margins |
| Contrast of the chart colours | Stays, with the new tokens |

## Costs and risks

| Cost or risk | What is known | Answer |
|---|---|---|
| Page weight | **[Built]** +46,725 bytes gzip for a page with stacked bars: from 253,910 to 300,635. This includes the band. The spike gave +40,776 without the React tooltip entry, and +50,657 with most chart types | Subpath export. Each pull request reports the new number, with the same method: the gzip sum of all script responses of a throwaway page |
| Lockfile | 42 new packages **[Built]**: 25 ISC, 10 MIT, 6 BSD-3-Clause and 1 Unlicense. The last one is `robust-predicates` (public domain), from `d3-delaunay`. No install script | `repo:osv` checks them. No npm licence gate exists |
| Young library | 1.0.0 on 2026-10-03. 1.7.0, 1.7.1 and 1.7.2 all on 2026-12-30 | Exact pin, own update group, wrappers |
| pnpm notice | **[Spike]** Each install prints "Packages awaiting approval: @tanstack/charts skills". A frozen install with `CI=true` exits 0. The real CI passes with it **[Built]** | Do not approve |
| Types | A definition with the type `ChartDefinition` does not fit `Chart`. One array of different definitions does not type-check | The type is inferred in each wrapper. No shared "any chart" helper |
| Pointer speed | Library issues #186, #187 and #188 are open. With 366 buckets, the tooltip text changed within 21 ms **[Built]**. This measurement is from before the band | The browser check of each wrapper |
| Library defaults | Three review rounds of the first build found four faults. All were in the area where the library has its own default | Each plan lists each default that the wrapper does not set, with one reason for each ("Test plan") |
| Open drawing defects | Issue #197: a radius distorts narrow bars. Issue #228: a printed chart keeps the screen width | Bars have square corners. The print defect is accepted |

**Content Security Policy.** The server HTML of the library has `style=` attributes on two `div`
elements and on the `<svg>`. A `style-src` without `'unsafe-inline'` blocks them. The library issue #281
is open. The user stated that no deployment sets a strict policy outside this repository.

A search of `main` on 2026-12-30 covered all tracked files outside `docs/`, except lockfiles. Result:

- The only CSP header is on the "store unavailable" page (`store-unavailable.ts` in `paigasus-auth`). It
  does not affect a console page.
- The Helm chart and the Next configurations of the consoles set no such header.
- The consoles already use inline `style` attributes, for example in `global-error.tsx`. So a strict
  `style-src` needs more work than the charts.

## Test plan

In jsdom, in `paigasus-ui`:

- The frame: each assertion of the table in section 10, the empty state and the fixed height.
- Each wrapper: normal data, each row of the table in section 8, new data after a rerender, and axe.
- The donut: 11 parts give 8 arcs, and the table has 11 rows.
- The tooltip: the text for a bucket, "No value" for `null` and for a bucket with no value at all, and no
  readable live region. A click does not pin it, and the focus does not move into the drawing.
- The texts: both axes, the unit line, the column heads, and the date at the first hour label of a day.
- The library defaults: a hover test that reads all paints of the SVG, and a test with extreme values. A third test
  uses the widths 320, 420, 470, 640 and 1000. The paints are tokens, so one jsdom test covers both themes. The browser
  screenshots of a hover show the real colours in light and in dark.
- A label with HTML text, such as `<img onerror=…>`, stays text in the axis, the tooltip and the table.
  A model name comes from a user.
- The formats: fixed expected texts, also with `TZ=America/New_York`. A spend below one cent does not
  show as `$0.00`, and an axis below one cent has different labels.
- The server: `renderToString` gives the SVG, and hydration gives no error. React cannot report a different
  text in the SVG. So the fixed-text tests with `TZ` are the control for that **[Call]**.
- Each chart token, in the three theme blocks: the contrast, the lightness step and the distances of
  section 5. These numbers do not prove that the palette looks right. The review by the user decides that
  **[Call]**.

**Lint rule, in `paigasus-next-config`:** each import form, allowed and refused. The paths are an app, a
package, a test file and `src/charts/`. One more test pins the spread in `ts/eslint.config.js`.

**Browser.** No page uses a chart in the first pull requests. So the builder uses a throwaway page that
is not committed. The pull request gets screenshots: light, dark, `[data-theme]`, 420 pixels wide, and
the tooltip.

**Result of the first build [Built].** Chromium 160 showed all bars of `StackedBarChart` with 366 buckets and 2 series
in a drawing of 900 pixels. Each bar was 1.85 pixels wide. In a page that is 420 pixels wide, such bars are below 1 pixel
and merge visually. The first permanent Playwright test comes with the Usage page.

**Not covered:** a real screen reader, Safari, Firefox and `next dev`. A manual check with VoiceOver is useful
before the Usage page merges.

## Rollout

Three pull requests come now. Each one can merge alone, after number 1.

1. **SMA-1123, base and stacked bars:** dependency, Dependabot group, tokens, frame, formats, guards,
   `StackedBarChart`, README, the measurement of section 2, and the correction of the usage design. Closes
   PR 786. It is built, in PR 799.
2. **SMA-1129, `LineChart` and `Sparkline`.**
3. **SMA-1130, `RankingChart`.**

`StackedAreaChart` and `DonutChart` are designed and not planned. They come when a page needs them. The donut
adds the polar code of the library.

The Usage and Spend pages need only number 1. The three issues have a parent issue. Its key must not appear in
a branch name, a commit message or a pull request text. Linear closes a parent on the first pull request that
names it.

## Left to the builder

- Changes of the colour values, within the rules of section 5, for example after a decision on its open point.
- The radius of the focus ring of `LineChart`, if the mark for `null` stays visible in it.
- A newer version than 1.6.1. Read the release notes, and run the edge data and hover tests again.
