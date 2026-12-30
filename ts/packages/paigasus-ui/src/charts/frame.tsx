// SPDX-License-Identifier: Apache-2.0
'use client';

// A position is the only unique key: two series or two buckets can have the same text.
/* eslint-disable @eslint-react/no-array-index-key */

import type { ReactElement, ReactNode } from 'react';
import { EmptyState } from '../components/empty-state';
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/table';
import { cn } from '../lib/cn';
import { NO_VALUE_COLOR } from './colors';
import { formatValue } from './format';
import { LegendMark } from './legend-mark';
import type { ChartFrameProps } from './types';

/*
 * The parts that all charts share (SMA-1123): the legend, the drawing, the disclosure and the table.
 *
 * The drawing is hidden from a screen reader, and it takes no focus. The table holds the same
 * numbers, so a screen reader reads each number one time. A native disclosure shows that table to all
 * users. The table is a sibling of <details>, not its child, so a screen reader reads it while the
 * disclosure is closed. The disclosure is the only tab stop.
 */

/** The smallest height of a drawing in CSS pixels. Below it, the axis texts leave no useful plot. */
export const MIN_CHART_HEIGHT = 120;
const DEFAULT_CHART_HEIGHT = 240;

/** The height of a drawing. A wrapper uses it for the `height` prop. */
export function chartHeight(height: number | undefined): number {
  return height === undefined || Number.isNaN(height) ? DEFAULT_CHART_HEIGHT : Math.max(height, MIN_CHART_HEIGHT);
}

export interface FrameLegendEntry {
  readonly label: string;
  readonly color: string;
}

export interface FrameRow {
  readonly name: string;
  readonly values: readonly (number | null)[];
}

export interface FrameProps extends ChartFrameProps {
  /** Empty: no series entry. */
  readonly legend: readonly FrameLegendEntry[];
  /** It adds the entry "No value". */
  readonly hasMissing: boolean;
  /** EmptyState in place of the drawing. */
  readonly isEmpty: boolean;
  /** The height of the drawing in CSS pixels. */
  readonly height: number;
  /** The head of the first column. */
  readonly rowLabel: string;
  /** The heads of the value columns. */
  readonly valueHeads: readonly string[];
  readonly rows: readonly FrameRow[];
  /** The drawing. */
  readonly children: ReactNode;
}

export function ChartFrame({
  title,
  valueLabel,
  format = 'number',
  emptyTitle = 'No data',
  dataLabel = 'Show data',
  className,
  'data-testid': testId,
  legend,
  hasMissing,
  isEmpty,
  height,
  rowLabel,
  valueHeads,
  rows,
  children,
}: FrameProps): ReactElement {
  const entries = isEmpty ? [] : hasMissing ? [...legend, { label: 'No value', color: NO_VALUE_COLOR }] : legend;
  return (
    // `relative` holds the hidden table block in the figure, so it cannot make the page scroll.
    <figure data-testid={testId} className={cn('text-foreground relative flex flex-col gap-2', className)}>
      {entries.length === 0 ? null : (
        <ul className="flex flex-wrap gap-4 text-sm">
          {entries.map((entry, position) => (
            <li key={position} className="flex items-center gap-2">
              <LegendMark color={entry.color} dash={entry.color === NO_VALUE_COLOR} />
              {entry.label}
            </li>
          ))}
        </ul>
      )}
      {isEmpty ? (
        <div className="flex flex-col justify-center" style={{ height }}>
          <EmptyState title={emptyTitle} headingLevel={3} />
        </div>
      ) : (
        // No focus for a click: the library gives its SVG a tabindex of -1, and a hidden element
        // must not have the focus. The band of the focused bucket takes no pointer.
        <div aria-hidden="true" className="[&_[data-ts-focus-guide-layer]]:pointer-events-none" onMouseDown={(event) => event.preventDefault()}>
          {children}
        </div>
      )}
      {rows.length === 0 ? null : (
        <>
          <details className="peer self-start">
            <summary className="rounded-pgs focus-visible:ring-ring cursor-pointer text-sm font-medium focus-visible:ring-1 focus-visible:outline-hidden">{dataLabel}</summary>
          </details>
          <div className="sr-only peer-open:not-sr-only">
            {/* The unit of the values. The drawing that shows it is hidden from a screen reader. */}
            <p className="text-muted-foreground text-sm">Unit: {valueLabel}</p>
            {/* Not <Table>: its scroll container is a tab stop in Chromium, also while it is hidden. */}
            <table className="w-full text-sm">
              <caption className="sr-only">{title}</caption>
              <TableHeader>
                <TableRow>
                  <TableHead scope="col">{rowLabel}</TableHead>
                  {valueHeads.map((head, position) => (
                    <TableHead key={position} scope="col">
                      {head}
                    </TableHead>
                  ))}
                </TableRow>
              </TableHeader>
              <TableBody>
                {rows.map((row, position) => (
                  <TableRow key={position}>
                    <th scope="row" className="p-2 text-left align-middle font-normal">
                      {row.name}
                    </th>
                    {row.values.map((value, column) => (
                      <TableCell key={column}>{value === null ? 'No value' : formatValue(value, format)}</TableCell>
                    ))}
                  </TableRow>
                ))}
              </TableBody>
            </table>
          </div>
        </>
      )}
    </figure>
  );
}
