// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * The parts that the charts over time share (SMA-1129): the frame with its legend rule, and the body of
 * the tooltip.
 */
import type { ReactElement, ReactNode } from 'react';
import { ChartFrame } from './frame';
import type { PreparedTimeSeries } from './time-series';
import { TooltipCard } from './tooltip-card';
import type { ChartFormat, ChartFrameProps } from './types';

export interface TimeChartFrameProps extends ChartFrameProps {
  readonly data: PreparedTimeSeries;
  /** The height of the drawing in CSS pixels. */
  readonly height: number;
  /** The drawing. */
  readonly children: ReactNode;
}

export function TimeChartFrame({ data, height, children, ...frame }: TimeChartFrameProps): ReactElement {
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
      {children}
    </ChartFrame>
  );
}

/** The card of one bucket: the full date and one line for each series. */
export function timeTooltip(data: PreparedTimeSeries, format: ChartFormat, index: number | undefined): ReactElement | null {
  const row = index === undefined ? undefined : data.rows[index];
  if (row === undefined) return null;
  return <TooltipCard heading={row.name} format={format} lines={data.series.map((entry, position) => ({ ...entry, value: row.values[position] ?? null }))} />;
}
