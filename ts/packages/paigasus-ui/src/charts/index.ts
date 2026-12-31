// SPDX-License-Identifier: Apache-2.0

/*
 * The public surface of the charts (SMA-1123), the import path `@paigasus/ui/charts`.
 *
 * The package root (src/index.ts) never exports a chart: a page with no chart must load no chart
 * code. This file has no 'use client' directive. Each wrapper has its own.
 */
export { LineChart } from './line';
export { RankingChart } from './ranking';
export { Sparkline } from './sparkline';
export { StackedBarChart } from './stacked-bars';
export type { ChartColor, ChartFormat, ChartFrameProps, ChartItem, ChartSeries, ItemChartProps, SparklineProps, TimePoint, TimeSeriesProps } from './types';
