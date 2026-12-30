// SPDX-License-Identifier: Apache-2.0

/*
 * The data of a chart over time (SMA-1123). Pure functions: they clean the values before the chart
 * library sees them, and they make the names of the buckets.
 */
import { formatAxisDay, formatAxisHour, formatDate, formatDateTime, toDate } from '../lib/date-time';
import { chartColor } from './colors';
import { labelIndexes } from './label-indexes';
import type { TimeSeriesProps } from './types';

// Next replaces process.env.NODE_ENV in a build. This package has no types of Node.
declare const process: { readonly env: { readonly NODE_ENV?: string } };

export interface TimeRow {
  /** The position in `points`. It is the key of the bucket. */
  readonly index: number;
  /** null for an invalid `at`. */
  readonly time: Date | null;
  /** false for an invalid or a repeated time. */
  readonly drawn: boolean;
  /** "28 Dec 2026, 14:00 UTC", "28 Dec 2026", or the raw text of an invalid time. */
  readonly name: string;
  /** One value for each series. */
  readonly values: readonly (number | null)[];
}

export interface PreparedSeries {
  readonly label: string;
  readonly color: string;
}

export interface PreparedTimeSeries {
  readonly rows: readonly TimeRow[];
  readonly series: readonly PreparedSeries[];
  readonly timeLabel: 'Hour (UTC)' | 'Day (UTC)';
  /** A null in a drawn row. */
  readonly hasMissing: boolean;
  /** No drawn row has a value. */
  readonly isEmpty: boolean;
}

/** A missing or non-finite value is null. A negative value is null, unless it is permitted. */
export function cleanValue(value: number | null | undefined, allowNegative: boolean): number | null {
  if (value === null || value === undefined || !Number.isFinite(value) || (!allowNegative && value < 0)) return null;
  return value + 0; // -0 becomes 0
}

/** An error in development and in tests. In production the chart continues. */
function report(message: string): void {
  if (process.env.NODE_ENV !== 'production') throw new Error(message);
}

export function prepareTimeSeries(input: Pick<TimeSeriesProps, 'series' | 'points' | 'bucket'>, options: { readonly allowNegative: boolean }): PreparedTimeSeries {
  const series = input.series.map((entry, index) => ({ label: entry.label, color: chartColor(entry.color, index) }));
  const nameOf = input.bucket === 'hour' ? formatDateTime : formatDate;
  const times = new Set<number>();
  const rows = input.points.map((point, index): TimeRow => {
    const time = toDate(point.at);
    const epoch = time?.getTime();
    const repeated = epoch !== undefined && times.has(epoch);
    if (time === null) report(`The chart point ${String(index)} has "${point.at}", which is not a valid time.`);
    if (repeated) report(`The chart has more than one time "${point.at}".`);
    if (epoch !== undefined) times.add(epoch);
    return {
      index,
      time,
      drawn: time !== null && !repeated,
      name: nameOf(point.at) ?? point.at,
      values: series.map((_, position) => cleanValue(point.values[position], options.allowNegative)),
    };
  });
  const drawn = rows.filter((row) => row.drawn);
  return {
    rows,
    series,
    timeLabel: input.bucket === 'hour' ? 'Hour (UTC)' : 'Day (UTC)',
    hasMissing: drawn.some((row) => row.values.includes(null)),
    isEmpty: !drawn.some((row) => row.values.some((value) => value !== null)),
  };
}

/**
 * Row index to label, at most `limit` labels, for the drawn rows only. An hour label also has the
 * date at the first label of each day.
 */
export function axisLabels(rows: readonly TimeRow[], bucket: 'hour' | 'day', limit: number): ReadonlyMap<number, string> {
  const drawn = rows.filter((row) => row.drawn);
  const labels = new Map<number, string>();
  let lastDay: string | null = null;
  for (const position of labelIndexes(drawn.length, limit)) {
    const row = drawn[position];
    if (row === undefined || row.time === null) continue;
    const day = formatAxisDay(row.time) ?? '';
    const hour = formatAxisHour(row.time) ?? '';
    labels.set(row.index, bucket === 'day' ? day : day === lastDay ? hour : `${day} ${hour}`);
    lastDay = day;
  }
  return labels;
}
