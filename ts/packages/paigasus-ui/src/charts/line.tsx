// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * One line for each series over time (SMA-1129), on a UTC time scale. A null breaks the line. A value
 * with no neighbour is a dot.
 */
import { defineChart, dot, lineY, text, type ChartFocusResolveContext, type ChartPoint, type ChartValue } from '@tanstack/charts';
import { whenFocused } from '@tanstack/charts/focus/mark';
import { Chart } from '@tanstack/charts/react/tooltip';
import { scaleLinear } from '@tanstack/charts/scales/linear';
import { scaleUtc } from '@tanstack/charts/scales/time';
import { tooltip } from '@tanstack/charts/tooltip';
import { useMemo, type ReactElement } from 'react';
import { NO_VALUE_COLOR } from './colors';
import { columnFocus } from './column-focus';
import { focusBand } from './focus-band';
import { formatAxisValue } from './format';
import { chartHeight } from './frame';
import { isolatedIndexes } from './isolated-indexes';
import { MARGIN } from './margin';
import { TimeChartFrame, timeTooltip } from './time-chart';
import { TOOLTIP_CARD_CLASS } from './tooltip-card';
import { fittingAxisLabels, prepareTimeSeries, type PreparedTimeSeries, type TimeRow } from './time-series';
import type { ChartFormat, TimeSeriesProps } from './types';
import { lineDomain } from './value-domain';

/** One value of one series, or the mark of a bucket with a missing value. */
interface Datum {
  /** The position of the bucket in `points`. */
  readonly index: number;
  /** The position of the series, as text. */
  readonly series: string;
  readonly time: Date;
  /** null breaks the line. */
  readonly value: number | null;
}

const NARROW = 420;
/** The radius of the focus ring. The first and the last point are on the edges of the plot. */
const RING_RADIUS = 6;

/**
 * The focus of a column, where the first point is the nearest one with a value. The first point gets the
 * focus ring.
 *
 * The "No value" mark is a point too, at the lowest value of the axis. So the tooltip opens at a bucket
 * with no value. Without this function, that mark gets the ring when the pointer is near the base line.
 */
function valuesFirst(focus: ReturnType<typeof columnFocus>['focus']) {
  return {
    ...focus,
    resolve<TDatum, TXValue extends ChartValue, TYValue extends ChartValue>(points: readonly ChartPoint<TDatum, TXValue, TYValue>[], context: ChartFocusResolveContext) {
      const column = focus.resolve(points, context);
      const present = column.filter((point) => (point.datum as Datum).value !== null);
      const distance = (point: (typeof present)[number]): number => Math.abs(point.y - context.y);
      const nearest = present.reduce<(typeof present)[number] | undefined>((best, point) => (best === undefined || distance(point) < distance(best) ? point : best), undefined);
      return nearest === undefined ? column : [nearest, ...present.filter((point) => point !== nearest)];
    },
  };
}

interface DefinitionInput {
  readonly data: PreparedTimeSeries;
  readonly bucket: 'hour' | 'day';
  readonly format: ChartFormat;
  readonly valueLabel: string;
}

function definitionOf({ data, bucket, format, valueLabel }: DefinitionInput) {
  // A drawn row always has a time.
  const drawn = data.rows.filter((row): row is TimeRow & { readonly time: Date } => row.drawn && row.time !== null);
  const epochs = drawn.map((row) => row.time.getTime());
  const first = Math.min(...epochs);
  const last = Math.max(...epochs);
  const positions = data.series.map((_, position) => String(position));
  const lines = positions.map((series, position) => drawn.map((row): Datum => ({ index: row.index, series, time: row.time, value: row.values[position] ?? null })));
  const dots = lines.flatMap((line) => isolatedIndexes(line.map((datum) => datum.value)).map((at) => line[at]!));
  const values = lines.flatMap((line) => line.flatMap((datum) => datum.value ?? []));
  const missing = drawn.filter((row) => row.values.includes(null)).map((row): Datum => ({ index: row.index, series: '', time: row.time, value: null }));
  // The position of a row on the time scale. A caller can leave out a bucket, so the distances can differ.
  const place = (row: TimeRow): number => (last > first ? (row.time!.getTime() - first) / (last - first) : 0.5);

  const column = columnFocus(RING_RADIUS);

  return defineChart(
    ({ width, height }) => {
      const { low, high, ticks } = lineDomain(values, height - MARGIN.top - MARGIN.bottom);
      const labels = fittingAxisLabels(data.rows, bucket, width, width < NARROW ? 4 : 8, place);
      const labelled = drawn.filter((row) => labels.has(row.index));
      const texts = new Map(labelled.map((row) => [row.time.getTime(), labels.get(row.index)!]));
      return {
        marks: [
          // First, so that it paints behind the lines.
          focusBand('x', drawn.length),
          lineY(lines.flat(), { x: (datum) => datum.time, y: 'value', z: 'series', color: 'series' }),
          dot(dots, { x: (datum) => datum.time, y: 'value', z: 'series', color: 'series', r: 2 }),
          text(missing, { x: (datum) => datum.time, y: () => low, text: () => '–', dy: 6, fill: NO_VALUE_COLOR }),
          // The focus ring of each series. It shows only at the focused value: the library finds that value
          // by its datum, so these marks take the data of the lines. The "No value" mark gets no ring.
          ...lines.map((line, position) => whenFocused(dot(line, { x: (datum) => datum.time, y: 'value', r: RING_RADIUS, fill: 'none', stroke: data.series[position]!.color, strokeWidth: 2 }))),
        ],
        scales: {
          x: {
            // The library infers no domain for a scale instance.
            scale: scaleUtc().domain([new Date(first), new Date(last)]),
            // No thinning: see `fittingAxisLabels`.
            axis: {
              label: data.timeLabel,
              ticks: { values: labelled.map((row) => row.time), format: (time: Date) => texts.get(time.getTime()) ?? '' },
              tickLabels: { thin: false },
            },
          },
          y: {
            scale: scaleLinear().domain([low, high]),
            grid: true,
            axis: { label: valueLabel, ticks: { values: ticks, format: (value: number) => formatAxisValue(value, format) } },
          },
        },
        color: { domain: positions, range: data.series.map((entry) => entry.color) },
        margin: MARGIN,
      };
    },
    // No library ring: it shows also on the "No value" mark. The marks above draw the ring.
    { ...column, focus: valuesFirst(column.focus), focusRing: false, keyboard: false, tooltip: { use: tooltip, sticky: false, className: TOOLTIP_CARD_CLASS } },
  );
}

export function LineChart(props: TimeSeriesProps): ReactElement {
  const { series, points, bucket, height: requested, ...frame } = props;
  const { title, valueLabel, format = 'number' } = frame;
  const height = chartHeight(requested);
  const data = useMemo(() => prepareTimeSeries({ series, points, bucket }, { allowNegative: true }), [series, points, bucket]);
  const definition = useMemo(() => definitionOf({ data, bucket, format, valueLabel }), [data, bucket, format, valueLabel]);
  return (
    <TimeChartFrame {...frame} data={data} height={height}>
      <Chart definition={definition} ariaLabel={title} height={height} initialWidth={640} renderTooltipBody={({ points: focused }) => timeTooltip(data, format, focused[0]?.datum.index)} />
    </TimeChartFrame>
  );
}
