// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * A small trend beside a number (SMA-1129). It has no axis, legend, table, tooltip or focus. It shows
 * only the direction, so the axis does not include zero. A screen reader gets `summary`.
 */
import { defineChart, dot, lineY } from '@tanstack/charts';
import { createChartAdapter } from '@tanstack/charts/adapter';
import { scaleLinear } from '@tanstack/charts/scales/linear';
import { useId, useLayoutEffect, useMemo, useRef, useState, type ReactElement } from 'react';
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

/*
 * The drawing in a <span>. The React component of the library renders two <div> elements, and a <p> or
 * an inline <a> permits no <div>. So this component uses the adapter below that component. The adapter
 * draws only the <svg> into its container.
 */
function Drawing({ definition, label }: { readonly definition: ReturnType<typeof definitionOf>; readonly label: string }): ReactElement {
  const id = useId().replaceAll(/[^a-zA-Z0-9_-]/g, '');
  const options = useMemo(() => ({ definition, ariaLabel: label, height: HEIGHT, initialWidth: 160, idPrefix: `pgs-sparkline-${id}` }), [definition, label, id]);
  // The markup of the server and of the first client render. React writes it one time only, because the
  // object stays the same. After the mount, the library owns the content.
  const [markup] = useState(() => {
    const adapter = createChartAdapter(options);
    const html = adapter.prerender();
    adapter.destroy();
    return { __html: html };
  });
  const containerRef = useRef<HTMLSpanElement>(null);
  // It draws at the width of the container, and it follows a change of that width.
  useLayoutEffect(() => {
    const adapter = createChartAdapter(options);
    adapter.mount(containerRef.current!);
    return () => adapter.destroy();
  }, [options]);
  // The markup is the SVG of the library. The library escapes the label, the only text of a caller.
  // eslint-disable-next-line @eslint-react/dom-no-dangerously-set-innerhtml
  return <span ref={containerRef} className="block h-full w-full" dangerouslySetInnerHTML={markup} />;
}

export function Sparkline({ values, summary, color, className }: SparklineProps): ReactElement {
  const cleaned = useMemo(() => values.map((value) => cleanValue(value, true)), [values]);
  const stroke = chartColor(color, 0);
  const definition = useMemo(() => (cleaned.some((value) => value !== null) ? definitionOf(cleaned, stroke) : null), [cleaned, stroke]);
  return (
    // Only <span> and <svg> elements, so it is valid inside a link and inside a paragraph.
    <span className={cn('block', className)}>
      <span className="sr-only">{summary}</span>
      {/* No focus for a click: the library gives its SVG a tabindex of -1. */}
      <span aria-hidden="true" className="block" style={{ height: HEIGHT }} onMouseDown={(event) => event.preventDefault()}>
        {definition === null ? null : <Drawing definition={definition} label={summary} />}
      </span>
    </span>
  );
}
