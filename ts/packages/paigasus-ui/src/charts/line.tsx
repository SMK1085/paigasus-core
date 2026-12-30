// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * One line for each series over time (SMA-1129), on a UTC time scale. A null breaks the line. A value
 * with no neighbour is a dot.
 */
import { defineChart, dot, lineY, text } from '@tanstack/charts';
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
    // The ring has no fill: the library default is white in the dark theme, and a filled ring hides the
    // mark of a missing value. Its stroke is the colour of the point.
    { ...columnFocus(), focusRing: { radius: 6, strokeWidth: 2, fill: 'none' }, keyboard: false, tooltip: { use: tooltip, sticky: false } },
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
