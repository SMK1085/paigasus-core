// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * A small trend beside a number (SMA-1129). It has no axis, legend, table, tooltip or focus. It shows
 * only the direction, so the axis does not include zero. A screen reader gets `summary`.
 */
import { defineChart, dot, lineY } from '@tanstack/charts';
import { Chart } from '@tanstack/charts/react';
import { scaleLinear } from '@tanstack/charts/scales/linear';
import { useMemo, type ReactElement } from 'react';
import { cn } from '../lib/cn';
import { chartColor } from './colors';
import { isolatedIndexes } from './isolated-indexes';
import { cleanValue } from './time-series';
import type { SparklineProps } from './types';

/** The height in CSS pixels. A time chart has a lower limit of 120, so `chartHeight` is not used. */
const HEIGHT = 32;

interface Datum {
  readonly index: number;
  /** null breaks the line. */
  readonly value: number | null;
}

function definitionOf(values: readonly (number | null)[], color: string) {
  const data = values.map((value, index): Datum => ({ index, value }));
  const dots = isolatedIndexes(values).map((index) => data[index]!);
  const numbers = values.flatMap((value) => value ?? []);
  let low = Math.min(...numbers);
  let high = Math.max(...numbers);
  // Equal values are a line in the middle.
  if (low === high) {
    const step = Math.max(1, Math.abs(low) * 0.01);
    low -= step;
    high += step;
  }
  return defineChart(
    {
      marks: [lineY(data, { x: (datum) => datum.index, y: 'value', stroke: color }), dot(dots, { x: (datum) => datum.index, y: 'value', r: 2, fill: color })],
      scales: {
        x: { scale: scaleLinear().domain([0, values.length - 1]), axis: false },
        y: { scale: scaleLinear().domain([low, high]), axis: false },
      },
      margin: 2,
    },
    { focus: false, focusRing: false, pointer: false, keyboard: false, tooltip: false },
  );
}

export function Sparkline({ values, summary, color, className }: SparklineProps): ReactElement {
  const cleaned = useMemo(() => values.map((value) => cleanValue(value, true)), [values]);
  const stroke = chartColor(color, 0);
  const definition = useMemo(() => (cleaned.some((value) => value !== null) ? definitionOf(cleaned, stroke) : null), [cleaned, stroke]);
  return (
    // A span, so that it is valid inside a link.
    <span className={cn('block', className)}>
      <span className="sr-only">{summary}</span>
      {/* No focus for a click: the library gives its SVG a tabindex of -1. */}
      <span aria-hidden="true" className="block" style={{ height: HEIGHT }} onMouseDown={(event) => event.preventDefault()}>
        {definition === null ? null : <Chart definition={definition} ariaLabel={summary} height={HEIGHT} initialWidth={160} />}
      </span>
    </span>
  );
}
