// SPDX-License-Identifier: Apache-2.0

/*
 * The public types of the charts (SMA-1123). This file imports nothing from the chart library, so no
 * public prop can have a library type. A server page can pass each prop to a client component: there
 * is no function and no formatter.
 */

/** 1 to 8 are the categorical colours. 'danger' is the destructive token. */
export type ChartColor = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 'danger' | 'other';

export type ChartFormat = 'number' | 'usd';

export interface ChartFrameProps {
  /** "Requests for each hour". It is the accessible name. It is not visible. */
  readonly title: string;
  /** The unit: "Requests", "Tokens" or "USD". */
  readonly valueLabel: string;
  /** The default is 'number'. */
  readonly format?: ChartFormat;
  /** The title of the empty state. The default is "No data". */
  readonly emptyTitle?: string;
  /** The name of the disclosure that shows the table. The default is "Show data". */
  readonly dataLabel?: string;
  readonly className?: string;
  readonly 'data-testid'?: string;
}

export interface ChartSeries {
  readonly label: string;
  /** The default is the position in the list. */
  readonly color?: ChartColor;
}

export interface TimePoint {
  /** The start of the bucket, an ISO text with a zone. It is unique in the chart. */
  readonly at: string;
  /** One value for each series, in the order of `series`. null means "no value". */
  readonly values: readonly (number | null)[];
}

export interface TimeSeriesProps extends ChartFrameProps {
  readonly series: readonly ChartSeries[];
  /**
   * All buckets in time order, with null values for a bucket with no data. The chart fills no gap. A line
   * chart connects the values at each side of a left-out bucket, so the reader sees no gap.
   */
  readonly points: readonly TimePoint[];
  readonly bucket: 'hour' | 'day';
  /** The height of the drawing in CSS pixels. The default is 240. A value below 120 counts as 120. */
  readonly height?: number;
}

export interface ChartItem {
  readonly label: string;
  readonly value: number | null;
  readonly color?: ChartColor;
}

export interface ItemChartProps extends ChartFrameProps {
  readonly items: readonly ChartItem[];
  /** The head of the first table column, for example "Model". */
  readonly itemLabel: string;
}

export interface SparklineProps {
  readonly values: readonly (number | null)[];
  /** The text for a screen reader, for example "Requests, from 120 to 340". */
  readonly summary: string;
  /** The default is 1. */
  readonly color?: ChartColor;
  readonly className?: string;
}
