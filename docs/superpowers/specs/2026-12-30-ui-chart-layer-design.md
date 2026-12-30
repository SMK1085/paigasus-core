# A central chart layer in `@paigasus/ui`

- **Date:** 2026-12-30
- **Linear:** SMA-1123
- **Base:** `main` at `2c0f66bb`
- **Status:** Draft for the user. The user made the decisions in "Decisions of the user". Everything
  else is a proposal of the author, and the user can reject each one.
- **Touches:** `ts/packages/paigasus-ui`, one lint rule in `ts/packages/paigasus-next-config`,
  `ts/eslint.config.js`, `ts/pnpm-workspace.yaml`, the lockfile and `.github/dependabot.yml`. No proto,
  Rust or RPC change.
- **First consumers:** the Usage and Spend pages of
  `2026-12-29-sma-988-gateway-usage-record-design.md` ("the usage design").

**[P*n*]** marks a proposal of the author. **[Spike]** marks a result of a throwaway spike with
`@tanstack/charts` 1.6.1 on 2026-12-30. **[Not run]** marks a claim that nobody tested.

Path short form: `UI/` = `ts/packages/paigasus-ui/`.

## Decisions of the user (2026-12-30)

1. The chart library is TanStack Charts.
2. More chart types than bars are wanted.
3. Each chart type has a wrapper in `paigasus-ui`, so that charts are managed centrally. No console
   imports the library directly.
4. The wrappers are interactive client components (tooltips, resize). They are not static server SVG.

## Intent

A console page shows a chart with one component and plain data. All charts have the same colours,
number formats, legend, tooltip and data table. One directory knows the library.

## Goals

- Six wrappers: stacked bars, line, stacked area, donut, ranking and sparkline.
- Each number of a chart is also in a table that a keyboard and a screen reader can reach.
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
decisions of the user replace both statements. The first pull request corrects that text.

## Approaches

| Approach | For | Against |
|---|---|---|
| **Interactive wrappers (chosen by the user)** | Tooltips, and a redraw at the real width. One way to build each chart | About 41 kB gzip on a page with a chart. A client boundary. The SVG is drawn again after mount |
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
  exact pin does not stop Dependabot. Without the group, a chart update arrives in the shared
  `npm-minor-patch` pull request.
- The directory `UI/src/charts/` owns the library. An upgrade is one pull request that runs its tests
  and has new screenshots in light and in dark.

### 2. Location and import path **[P2]**

- The directory is `UI/src/charts/`. It has one file for each wrapper, and `index.ts` (the public surface,
  no `'use client'`), `types.ts` (the public types), `frame.tsx`, `format.ts` and `colors.ts`.
- `UI/package.json` gets one more export: `"./charts": "./src/charts/index.ts"`.
- `UI/src/index.ts` never exports a chart. **[Spike]** A root export moved the chart code into a chunk
  that the manifests list for every page, the error and not-found pages included. With the subpath,
  only the page with the chart listed the chunk.
- Each wrapper file has its own `'use client'`.
- `@paigasus/app-shell` cannot import the new path. Its lint rule allows only `@paigasus/ui`, and a
  run of that rule refused `@paigasus/ui/charts`. The shell needs no chart, so the rule stays.

**One open measurement.** The spike had one wrapper behind the subpath. It did not measure if a page
with one wrapper also loads the code of the other wrappers. The second pull request measures this. If
the page loads all of them, each wrapper gets its own subpath, such as `@paigasus/ui/charts/donut`.

### 3. Public props **[P3]**

```ts
/** 1 to 8 are the categorical colours. 'danger' is the destructive token. */
export type ChartColor = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 'danger' | 'other';
export type ChartFormat = 'number' | 'usd';

export interface ChartFrameProps {
  readonly title: string; // "Requests for each hour". The caption of the table
  readonly valueLabel: string; // the unit: "Requests", "Tokens" or "USD"
  readonly format?: ChartFormat; // default 'number'
  readonly emptyTitle?: string; // default "No data"
  readonly dataLabel?: string; // default "Show data"
  readonly className?: string;
  readonly 'data-testid'?: string;
}

export interface ChartSeries {
  readonly label: string; // unique in the chart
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
  readonly height?: number; // CSS pixels, default 240
}

export interface ChartItem {
  readonly label: string; // unique in the chart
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
| `RankingChart` | a breakdown, such as spend by model | One colour, the order of the caller, height from the number of rows |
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

- **Legend.** HTML, drawn by the frame. The library legend stays off. One series with no missing value
  needs no legend.
- **Table.** One table for all users, as in PR 786. It is a sibling of a native `<details>` with the
  name "Show data". CSS hides it while the disclosure is closed, and a screen reader reads it in both
  states. It holds the full numbers.
- **Empty state.** `EmptyState` with heading level 3, in a box with the height of the chart.
- **Height.** The drawing has a fixed height in CSS pixels, so the page does not move after mount. The
  server draws at a width of 640. The client then draws at the real width.
- **Changed: no loading state in version 1.** The first consumers are server pages with no Suspense
  boundary. They have their data before the first byte, and the server HTML contains the SVG. So no
  page can show a loading state. The first chart that gets its data in the browser adds the prop.
- **Changed: `Sparkline` does not use the frame.** It stands beside its number, for example in a
  `StatCard`. That card can be one link, and a link must not contain a disclosure. The prop `summary`
  is necessary, and it is the text for a screen reader.

### 5. Colours **[P5]**

- `tokens.css` gets `--pgs-chart-1` to `--pgs-chart-8`, `--pgs-chart-other` and
  `--pgs-chart-no-data`, in all three theme blocks.
- The wrappers use `var(--pgs-chart-…)` in SVG attributes. **[Spike]** The browser resolves such
  variables, and dark mode works with CSS only. The test used the system preference, not
  `[data-theme]`.
- **Refined:** the tokens get no `--color-chart-*` alias in `@theme`. Tailwind can drop an unused
  alias, and no Tailwind class needs one. A legend mark is a small SVG with the same attribute.
- `'danger'` uses the present token `--pgs-destructive`. So "failed" has the same red everywhere.
- The variables `--ts-chart-tooltip-background`, `-color`, `-border`, `-border-radius`, `-shadow` and
  `-font` get the popover tokens, the surface radius and the page font. **[Spike]** Without them the
  tooltip is white in dark mode.
- **Rules for the values.** Each colour has at least 3:1 contrast on `background` and on `card`, in
  each theme block. None of the eight looks like the destructive red. Neighbours in the list differ in
  lightness too. The present theme has no hue except the red, so the user looks at the palette in the
  first pull request.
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
  its live region too. A test proves this.
- The disclosure "Show data" is the only tab stop of a chart. The table is the accessible way to read
  a value.
- The frame draws no motion.

### 7. Tooltip and formats **[P7]**

- The wrappers use `Chart` from `@tanstack/charts/react/tooltip` with `renderTooltipBody`. The same
  prop on `@tanstack/charts/react` does nothing **[Spike]**.
- In a time chart, the tooltip shows the whole bucket: the full date and one line for each series. The
  frame reads the lines from its own data, so a missing value shows as "No value". A bucket with no
  value at all has no point, so it has no tooltip.
- Known limit: a custom body is one frame late (library issue #239, open).

| Place | `number` | `usd` | Date |
|---|---|---|---|
| Axis | `1.2M` | `$1.2K`, with as many digits as the axis step needs | `14:00` for an hour, `28 Dec` for a day |
| Tooltip and table | `1,234,567` | `$1,234.56`, and `< $0.01` below one cent | `28 Dec 2026, 14:00 UTC` or `28 Dec 2026` |

- **Changed: there is no separate token-count format.** A token count is a whole number, and
  `valueLabel` gives the unit. Two names for one result can only drift.
- The full dates use `formatDateTime` and `formatDate`. The two short forms are new functions in
  `UI/src/lib/date-time.ts`, with the same month table.
- The numbers use the fixed locale `en-US`. The suffixes K, M, B and T come from a table in the code.
  **[Spike]** A difference between the server and the client in the SVG gives no React warning, so a
  default locale is not safe.
- The horizontal axis has at most 8 labels, at equal steps, and the first bucket has one. The wrapper
  passes exact tick values. The present function `labelIndexes` selects them.

### 8. Edge data **[P8]**

The wrapper cleans the data before the library sees it. `NaN` and infinite values become `null`. A
negative value becomes `null` in all charts except `LineChart` and `Sparkline`.

| Data | Result |
|---|---|
| No points or items | The empty state. No axes, no disclosure |
| All values `null` | The empty state. The disclosure and the table stay |
| Zero in all buckets | The axes and no bars. Zero is a value |
| `null` in bars | No bar, a short mark at the base line, and the legend entry "No value" |
| `null` in a line or an area | A gap, and the legend entry "No value" |
| A point with no neighbour | A dot. Without it, a line or an area draws nothing **[Spike]** |
| A very small value in a bar | A bar at least 1 pixel high. The tooltip and the table show the true value |
| A value of zero or `null` in a donut | Not in the ring. It is in the table |
| A donut with no positive value | The empty state, and the table |

- **Refined:** the legend says "No value", not "No data". PR 786 uses this text. "No data" is the title
  of the empty state.
- **[Spike]** `pie` throws on a negative value. The clean step runs first, so the donut never throws.
- The library has no option for a minimum bar height. The wrapper raises the drawn value, not the shown
  one. The mark for `null` is a second mark in the definition. Both are **[Not run]**, and the first
  pull request proves them.

### 9. Guards **[P9]**

- **(a) No import of the library outside `UI/src/charts/`. Changed: a lint rule, not a unit test.** A
  test in `paigasus-ui` does not run when only a console file changes, because Moon keys it on the files
  of the package. `ts:lint` keys on the whole tree.
  - The rule is a custom rule in `ts/packages/paigasus-next-config/src/eslint.mjs`, next to
    `no-js-relative-specifier`. A second `no-restricted-imports` block replaces the options of the
    first one and switches off a boundary with no error.
  - It covers `@tanstack/charts`, its subpaths and `@tanstack/react-charts`: static, type-only and
    dynamic imports, and re-exports. pnpm already makes the package unresolvable in an app, but only
    as a side effect.
- **(b) Refined: the root reaches no chart.** A test follows the relative imports from
  `UI/src/index.ts`. It fails when it reaches a file in `src/charts/`. This also finds an indirect
  import through a different component.
- **(c) No library type in a public prop.** A test fails when `types.ts` imports the library, or when
  `index.ts` exports a type from a different file.
- **(d) Wrapper tests in jsdom.** The stable selectors are `.ts-chart__bar`, `.ts-chart__line`,
  `.ts-chart__area`, `.ts-chart__arc`, `.ts-chart__dot` and `.ts-chart-tooltip`. No test uses
  `data-ts-key`, because its format is internal.

Each guard has a negative control: a fixture that breaks the rule and must fail.

### 10. PR 786 **[P10]**

PR 786 does not merge. The first pull request of this design replaces it, and PR 786 closes with a link.
No console uses `BarChart` yet, so nothing needs a migration.

| Tests of PR 786 | What happens |
|---|---|
| Table content, zero against "No value", unit, one reading for each number, disclosure, `dataLabel`, no scroll container, legend rules, axe | Move to the frame with the same assertions |
| Stack order, small value, no `NaN`, mark for `null` | Move to `StackedBarChart`. The selectors change from `rect[data-series]` and `data-slot` to the `.ts-chart__*` classes |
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
| Page weight | **[Spike]** +40,776 bytes gzip for a page with stacked bars, +50,657 with most chart types. The base page has 253,130. The spike did not use the React tooltip entry | Subpath export. Each pull request reports the new number |
| Lockfile | 42 new packages: MIT, ISC or BSD-3-Clause. No install script | `repo:osv` checks them. No npm licence gate exists |
| Young library | 1.0.0 on 2026-10-03. 1.7.0, 1.7.1 and 1.7.2 all on 2026-12-30 | Exact pin, own update group, wrappers |
| pnpm notice | **[Spike]** Each install prints "Packages awaiting approval: @tanstack/charts skills". A frozen install with `CI=true` exits 0. The real CI is not proven | Do not approve. The first pull request proves CI |
| Types | A definition with the type `ChartDefinition` does not fit `Chart`. One array of different definitions does not type-check | The type is inferred in each wrapper. No shared "any chart" helper |
| Pointer speed | Library issues #186, #187 and #188 are open | The first pull request tests 366 buckets in a browser |
| Open drawing defects | Issue #197: a radius distorts narrow bars. Issue #228: a printed chart keeps the screen width | Bars have square corners. The print defect is accepted |

**Content Security Policy.** The server HTML of the library has `style=` attributes on two `div`
elements and on the `<svg>`. A `style-src` without `'unsafe-inline'` blocks them. The library issue #281
is open.

A search of `main` on 2026-12-30 covered all tracked files outside `docs/`, except lockfiles. Result:

- The only CSP header is on the "store unavailable" page (`store-unavailable.ts` in `paigasus-auth`). It
  does not affect a console page.
- `charts/paigasus`: the Ingress template sets no header. `ingress.annotations` is empty by default. The
  HTTPRoute template has no filter, and `httpRoute.annotations` is empty by default.
- No Next configuration of a console sets a header.
- An operator can add a CSP with an annotation, at the ingress controller or at a proxy. Nobody checked
  a real deployment.
- The consoles already use inline `style` attributes, for example in `global-error.tsx` and in
  `approval-details.tsx`. So a strict `style-src` needs more work than the charts.

## Test plan

In jsdom, in `paigasus-ui`:

- The frame: each assertion of the table in section 10, the empty state and the fixed height.
- Each wrapper: normal data, each row of the table in section 8, new data after a rerender, and axe.
- The donut: 11 parts give 8 arcs, and the table has 11 rows.
- The tooltip: the text for a bucket, "No value" for `null`, and no readable live region.
- A label with HTML text, such as `<img onerror=…>`, stays text in the axis, the tooltip and the table.
  A model name comes from a user.
- The formats: fixed expected texts, also with `TZ=America/New_York`. A spend below one cent does not
  show as `$0.00`, and an axis below one cent has different labels.
- The server: `renderToString` gives the SVG, and hydration gives no error.
- The contrast of each chart token, in the three theme blocks.

**Lint rule, in `paigasus-next-config`:** each import form, allowed and refused, and the spread in
`ts/eslint.config.js`.

**Browser.** No page uses a chart in the first pull requests. So the builder uses a throwaway page that
is not committed. The pull request gets screenshots: light, dark, `[data-theme]`, 420 pixels wide, and
the tooltip. The first permanent Playwright test comes with the Usage page.

**Not covered:** a real screen reader, Safari, Firefox and `next dev`. A manual check with VoiceOver is useful
before the Usage page merges.

## Rollout

Each pull request can merge alone.

1. **Base and stacked bars** (SMA-1123): dependency, Dependabot group, tokens, frame, formats, guards,
   `StackedBarChart`, README, and the correction of the usage design. Closes PR 786.
2. **`LineChart` and `Sparkline`**, with the measurement of section 2.
3. **`RankingChart`**.
4. **`StackedAreaChart` and `DonutChart`**. The donut adds the polar code.

The Usage and Spend pages need only number 1. Linear can close SMA-1123 when the first pull request that
names it merges. So numbers 2 to 4 need their own sub-issues.

## Open questions for the user

1. **Must all six wrappers exist before a page needs them?** The usage design needs only stacked bars.
   Recommendation: do pull requests 1 to 3 now, because a ranking fits the breakdowns of that design. Do
   pull request 4 when a page needs it.
2. **Does this need an ADR?** The repository rule asks for a Notion ADR for a significant choice. The
   chart library adds 42 packages and a client boundary. Recommendation: one short ADR before pull
   request 1.
3. **Does a deployment set a CSP outside this repository?** If its `style-src` is strict, the charts
   lose their layout styles until the library issue #281 is closed.

## Left to the builder

- The colour values, within the rules of section 5. The user looks at them in pull request 1.
- The shape of the "No value" mark, if it cannot look like a small value.
- How the wrapper calculates the 1 pixel minimum and the axis digits.
- The row height of the ranking, and where a long label is cut. The table shows the full label.
- Version 1.6.1 or a newer one. Read the 1.7 release notes, and run the edge data tests again.
