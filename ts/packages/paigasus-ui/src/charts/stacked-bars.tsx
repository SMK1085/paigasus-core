// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * Stacked vertical bars over time (SMA-1123). The first series is at the bottom. One series gives
 * plain bars.
 */
import { barY, defineChart, stack, text } from '@tanstack/charts';
import { Chart } from '@tanstack/charts/react/tooltip';
import { scaleBand } from '@tanstack/charts/scales/band';
import { scaleLinear } from '@tanstack/charts/scales/linear';
import { tooltip } from '@tanstack/charts/tooltip';
import { useMemo, type ReactElement } from 'react';
import { NO_VALUE_COLOR } from './colors';
import { columnFocus } from './column-focus';
import { BAND_PADDING, focusBand } from './focus-band';
import { formatAxisValue } from './format';
import { ChartFrame, chartHeight } from './frame';
import { fittingAxisLabels, prepareTimeSeries, type PreparedTimeSeries } from './time-series';
import { TooltipCard } from './tooltip-card';
import type { ChartFormat, TimeSeriesProps } from './types';
import { stackDomain } from './value-domain';

/** One bar segment, or the mark of a bucket with a missing value. */
interface Datum {
  /** The position of the bucket in `points`. */
  readonly index: number;
  /** The position of the series, as text. */
  readonly series: string;
  /** The drawn value. It can be higher than the true value, so that a small bar is visible. */
  readonly drawn: number;
}

/*
 * The space above and below the plot, in CSS pixels. It is fixed, so the plot height is exact. The axis
 * texts have a fixed size of 11 px, so the space does not depend on the data.
 */
const MARGIN = { top: 10, bottom: 42 };
const NARROW = 420;

interface DefinitionInput {
  readonly data: PreparedTimeSeries;
  readonly bucket: 'hour' | 'day';
  readonly format: ChartFormat;
  readonly valueLabel: string;
}

function definitionOf({ data, bucket, format, valueLabel }: DefinitionInput) {
  const drawn = data.rows.filter((row) => row.drawn);
  const ids = drawn.map((row) => String(row.index));
  const positions = data.series.map((_, position) => String(position));
  const stacks = drawn.map((row) => row.values.map((value) => value ?? 0));
  const missing: Datum[] = drawn.filter((row) => row.values.includes(null)).map((row) => ({ index: row.index, series: '', drawn: 0 }));

  return defineChart(
    ({ width, height }) => {
      // A value above zero is at least 1 pixel high.
      const { top, floor, ticks } = stackDomain(stacks, height - MARGIN.top - MARGIN.bottom);
      const bars: Datum[] = drawn.flatMap((row) =>
        row.values.flatMap((value, position) => (value === null ? [] : [{ index: row.index, series: String(position), drawn: value > 0 ? Math.max(value, floor) : 0 }])),
      );
      const labels = fittingAxisLabels(data.rows, bucket, width, width < NARROW ? 4 : 8);
      return {
        marks: [
          // First, so that it paints behind the bars.
          focusBand('x', ids.length),
          barY(bars, {
            x: (datum) => String(datum.index),
            y: 'drawn',
            z: 'series',
            color: 'series',
            layout: stack({ order: positions }),
          }),
          text(missing, { x: (datum) => String(datum.index), y: () => 0, text: () => '–', dy: 6, fill: NO_VALUE_COLOR }),
        ],
        scales: {
          x: {
            scale: scaleBand<string>().domain(ids).padding(BAND_PADDING),
            // No thinning: see `fittingAxisLabels`.
            axis: { label: data.timeLabel, ticks: { values: [...labels.keys()].map(String), format: (id: string) => labels.get(Number(id)) ?? '' }, tickLabels: { thin: false } },
          },
          y: {
            scale: scaleLinear().domain([0, top]),
            grid: true,
            axis: { label: valueLabel, ticks: { values: ticks, format: (value: number) => formatAxisValue(value, format) } },
          },
        },
        color: { domain: positions, range: data.series.map((entry) => entry.color) },
        margin: MARGIN,
      };
    },
    // No focus ring: its default fill is white also in the dark theme, and it hides the mark of a
    // missing value. A bar needs no point marker.
    { ...columnFocus(), focusRing: false, keyboard: false, tooltip: { use: tooltip, sticky: false } },
  );
}

export function StackedBarChart(props: TimeSeriesProps): ReactElement {
  const { series, points, bucket, height: requested, ...frame } = props;
  const { title, valueLabel, format = 'number' } = frame;
  const height = chartHeight(requested);
  const data = useMemo(() => prepareTimeSeries({ series, points, bucket }, { allowNegative: false }), [series, points, bucket]);
  const definition = useMemo(() => definitionOf({ data, bucket, format, valueLabel }), [data, bucket, format, valueLabel]);
  return (
    <ChartFrame
      {...frame}
      // One series needs no legend entry. Its name is in the title of the chart.
      legend={data.series.length > 1 ? data.series : []}
      hasMissing={data.hasMissing}
      isEmpty={data.isEmpty}
      height={height}
      rowLabel={data.timeLabel}
      valueHeads={data.series.map((entry) => entry.label)}
      rows={data.rows}
    >
      <Chart
        definition={definition}
        ariaLabel={title}
        height={height}
        initialWidth={640}
        renderTooltipBody={({ points: focused }) => {
          const index = focused[0]?.datum.index;
          const row = index === undefined ? undefined : data.rows[index];
          if (row === undefined) return null;
          return <TooltipCard heading={row.name} format={format} lines={data.series.map((entry, position) => ({ ...entry, value: row.values[position] ?? null }))} />;
        }}
      />
    </ChartFrame>
  );
}
