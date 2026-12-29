// SPDX-License-Identifier: Apache-2.0

import type { ReactElement } from 'react';
import { axisTicks, labelIndexes, niceMax } from '../lib/bar-scale';
import { cn } from '../lib/cn';
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from './table';

/*
 * Hand-written, not shadcn-generated — see the package README. Vertical bars in SVG, one or two
 * stacked series. It renders on the server: no hook and no handler.
 *
 * The drawing is hidden from a screen reader. The table below it holds the same numbers, so a screen
 * reader reads each number one time. A native disclosure shows that table to all users. The table is
 * a sibling of <details>, not its child, so a screen reader reads it when the disclosure is closed.
 * The disclosure is the only tab stop. A bar has a <title> for hover, but no tab stop.
 */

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
  /** The name of the disclosure that shows the table. */
  readonly dataLabel?: string;
  readonly className?: string;
  readonly 'data-testid'?: string;
};

const FILL: Record<BarChartTone, string> = {
  primary: 'fill-primary',
  destructive: 'fill-destructive',
  muted: 'fill-muted-foreground',
};

const SWATCH_BOX = 'size-3 shrink-0';

/* The units of the viewBox. */
const WIDTH = 640;
const HEIGHT = 240;
const TOP = 24;
const BOTTOM = 200;
const RIGHT = 8;
const MIN_LEFT = 40;
/*
 * The font size of the drawing, in units of the viewBox. A rem size does not scale with the viewBox,
 * so a large default font size of the browser cuts the labels at the left edge.
 */
const FONT_SIZE = 12;
/** The width of one character of an axis label. A digit of a common font is at most 0.64 em. */
const CHARACTER = FONT_SIZE * 0.65;
const MAX_X_LABELS = 8;
/*
 * The mark of a bucket with no value is a short dash below the base line. A bar goes up from that
 * line, so the mark cannot look like a small value.
 */
const MARK_Y = BOTTOM + 3;
const MARK_HEIGHT = 3;

// Ten fraction digits keep a small cost visible and remove the error of binary floating point.
const NUMBER = new Intl.NumberFormat('en-US', { maximumFractionDigits: 10 });

function formatNumber(value: number): string {
  return NUMBER.format(value);
}

/** A negative or non-finite value counts as no value. */
function clean(value: number | null | undefined): number | null {
  if (value === null || value === undefined || !Number.isFinite(value) || value < 0) return null;
  return value + 0; // -0 becomes 0
}

export function BarChart({ title, series, points, xLabel, yLabel, formatValue = formatNumber, dataLabel = 'Show data', className, 'data-testid': testId }: BarChartProps): ReactElement {
  const rows = points.map((point) => ({ ...point, values: series.map((_, index) => clean(point.values[index])) }));
  const top = niceMax(
    rows.reduce(
      (max, row) =>
        Math.max(
          max,
          row.values.reduce<number>((sum, value) => sum + (value ?? 0), 0),
        ),
      0,
    ),
  );
  const ticks = axisTicks(top).map((value) => ({ value, text: formatValue(value), y: BOTTOM - (value / top) * (BOTTOM - TOP) }));
  const left = Math.max(MIN_LEFT, ...ticks.map((tick) => tick.text.length * CHARACTER + 12));
  const slot = (WIDTH - left - RIGHT) / Math.max(rows.length, 1);
  const barWidth = slot * 0.8;
  const someMissing = rows.some((row) => row.values.includes(null));
  const missingText = series.length === 1 ? 'No value' : 'No value in one or more series';

  return (
    // `relative` holds the hidden table block in the figure, so it cannot make the page scroll.
    <figure data-testid={testId} className={cn('text-foreground relative flex flex-col gap-2', className)}>
      {series.length === 1 && !someMissing ? null : (
        <ul className="flex flex-wrap gap-4 text-sm">
          {/* One series needs no legend entry. Its name is in the title of the chart. */}
          {(series.length === 1 ? [] : series).map((entry) => (
            <li key={entry.label} className="flex items-center gap-2">
              <svg aria-hidden="true" focusable="false" viewBox="0 0 1 1" className={SWATCH_BOX}>
                <rect width="1" height="1" className={FILL[entry.tone]} />
              </svg>
              {entry.label}
            </li>
          ))}
          {someMissing ? (
            <li className="flex items-center gap-2">
              <svg aria-hidden="true" focusable="false" viewBox="0 0 4 4" className={SWATCH_BOX}>
                <rect y="1.5" width="4" height="1" className="fill-muted-foreground" />
              </svg>
              {missingText}
            </li>
          ) : null}
        </ul>
      )}
      <svg aria-hidden="true" focusable="false" viewBox={`0 0 ${String(WIDTH)} ${String(HEIGHT)}`} fontSize={FONT_SIZE} className="h-auto w-full">
        <text x={0} y={12} className="fill-muted-foreground">
          {yLabel}
        </text>
        {ticks.map((tick) => (
          <g key={tick.value}>
            <line x1={left} x2={WIDTH - RIGHT} y1={tick.y} y2={tick.y} className="stroke-border" />
            <text data-slot="y-tick" x={left - 8} y={tick.y + 4} textAnchor="end" className="fill-muted-foreground">
              {tick.text}
            </text>
          </g>
        ))}
        {rows.map((row, pointIndex) => {
          let base = BOTTOM;
          const x = left + slot * pointIndex + (slot - barWidth) / 2;
          const missing = series.filter((_, index) => row.values[index] === null).map((entry) => entry.label);
          // The title names the series only if a different series of the bucket has a value.
          const missingTitle = missing.length === series.length ? row.label : `${missing.join(', ')}, ${row.label}`;
          return (
            <g key={row.label}>
              {missing.length === 0 ? null : (
                <rect data-slot="no-value" x={x} y={MARK_Y} width={barWidth} height={MARK_HEIGHT} className="fill-muted-foreground">
                  <title>{`${missingTitle}: No value`}</title>
                </rect>
              )}
              {series.map((entry, index) => {
                const value = row.values[index] ?? 0;
                if (value === 0) return null;
                // A value above zero is at least 1 unit high, so it is visible.
                const height = Math.max((value / top) * (BOTTOM - TOP), 1);
                base -= height;
                return (
                  <rect key={entry.label} data-series={index} x={x} y={base} width={barWidth} height={height} className={FILL[entry.tone]}>
                    <title>{`${entry.label}, ${row.label}: ${formatValue(value)}`}</title>
                  </rect>
                );
              })}
            </g>
          );
        })}
        {labelIndexes(rows.length, MAX_X_LABELS).map((pointIndex) => (
          <text key={pointIndex} data-slot="x-tick" x={left + slot * (pointIndex + 0.5)} y={BOTTOM + 16} textAnchor="middle" className="fill-muted-foreground">
            {rows[pointIndex]?.shortLabel}
          </text>
        ))}
        <text x={(left + WIDTH - RIGHT) / 2} y={HEIGHT - 4} textAnchor="middle" className="fill-muted-foreground">
          {xLabel}
        </text>
      </svg>
      <details className="peer self-start">
        <summary className="rounded-pgs focus-visible:ring-ring cursor-pointer text-sm font-medium focus-visible:ring-1 focus-visible:outline-hidden">{dataLabel}</summary>
      </details>
      <div className="sr-only peer-open:not-sr-only">
        {/* The unit of the values. The drawing that shows it is hidden from a screen reader. */}
        <p className="text-muted-foreground text-sm">Unit: {yLabel}</p>
        {/* Not <Table>: its scroll container is a tab stop in Chromium, also while it is hidden. */}
        <table className="w-full text-sm">
          <caption className="sr-only">{title}</caption>
          <TableHeader>
            <TableRow>
              <TableHead scope="col">{xLabel}</TableHead>
              {series.map((entry) => (
                <TableHead key={entry.label} scope="col">
                  {entry.label}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((row) => (
              <TableRow key={row.label}>
                <th scope="row" className="p-2 text-left align-middle font-normal">
                  {row.label}
                </th>
                {series.map((entry, index) => {
                  const value = row.values[index] ?? null;
                  return <TableCell key={entry.label}>{value === null ? 'No value' : formatValue(value)}</TableCell>;
                })}
              </TableRow>
            ))}
          </TableBody>
        </table>
      </div>
    </figure>
  );
}
