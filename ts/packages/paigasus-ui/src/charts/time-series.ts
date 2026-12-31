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
  return labelsAt(drawn, labelIndexes(drawn.length, limit), bucket);
}

/** Row index to label for the drawn rows at `positions`, which are in time order. */
function labelsAt(drawn: readonly TimeRow[], positions: readonly number[], bucket: 'hour' | 'day'): ReadonlyMap<number, string> {
  const labels = new Map<number, string>();
  let lastDay: string | null = null;
  for (const position of positions) {
    const row = drawn[position];
    if (row === undefined || row.time === null) continue;
    const day = formatAxisDay(row.time) ?? '';
    const hour = formatAxisHour(row.time) ?? '';
    labels.set(row.index, bucket === 'day' ? day : day === lastDay ? hour : `${day} ${hour}`);
    lastDay = day;
  }
  return labels;
}

const BUCKET_MS = { hour: 3_600_000, day: 86_400_000 } as const;

/** true if each drawn row is one bucket after the drawn row before it. */
function isComplete(drawn: readonly TimeRow[], bucket: 'hour' | 'day'): boolean {
  return drawn.every((row, position) => position === 0 || row.time!.getTime() - drawn[position - 1]!.time!.getTime() === BUCKET_MS[bucket]);
}

/**
 * For left-out buckets: the positions of the rows that are nearest to equal steps of time, at most
 * `limit`. A step of positions is not sufficient then, because many rows can be in a short time.
 */
function timedPositions(drawn: readonly TimeRow[], bucket: 'hour' | 'day', limit: number): readonly number[] {
  const times = drawn.map((row) => row.time!.getTime());
  const first = Math.min(...times);
  const span = Math.max(...times) - first;
  const step = Math.ceil((span / BUCKET_MS[bucket] + 1) / limit) * BUCKET_MS[bucket];
  const nearest = (target: number): number => times.reduce((best, time, position) => (Math.abs(time - target) < Math.abs(times[best]! - target) ? position : best), 0);
  // A count, not a loop over a sum of steps.
  const positions = Array.from({ length: Math.floor(span / step) + 1 }, (_, index) => nearest(first + index * step));
  return [...new Set(positions)];
}

/*
 * The estimated sizes of the time axis in CSS pixels. The axis text is 11 px high. A wide system font
 * needs less than 7 px for each character of a label. The space beside the plot holds the value axis
 * and the half of a label that is wider than the last bucket.
 */
const CHARACTER = 7;
const GAP = 4;
const BESIDE_PLOT = 100;

/**
 * The labels of `axisLabels` that fit in a drawing of `width` pixels, at most `limit`.
 *
 * The library hides a label that collides with a different one. Only the first label of a day has the
 * date, and it is the longest one. A hidden date label would give the next hours no day. So the chart
 * shows each label that it gets, and this function gives only labels with space between them.
 *
 * `place` is the position of a row in the plot, from 0 to 1. The default is equal distances. A caller
 * with a time scale gives it. If that data leaves out buckets, the labels are at equal steps of time, and
 * a label that does not fit is left out.
 */
export function fittingAxisLabels(rows: readonly TimeRow[], bucket: 'hour' | 'day', width: number, limit: number, place?: (row: TimeRow) => number): ReadonlyMap<number, string> {
  const drawn = rows.filter((row) => row.drawn);
  const positions = new Map(drawn.map((row, position) => [row.index, place === undefined ? position / drawn.length : place(row)]));
  const plotWidth = width - BESIDE_PLOT;
  const fits = (labels: ReadonlyMap<number, string>): boolean => {
    const entries = [...labels];
    return entries.slice(1).every(([index, label], at) => {
      const [before, text] = entries[at]!;
      const distance = (positions.get(index)! - positions.get(before)!) * plotWidth;
      return distance >= ((text.length + label.length) / 2) * CHARACTER + GAP;
    });
  };
  if (place !== undefined && !isComplete(drawn, bucket)) {
    const kept: number[] = [];
    for (const position of timedPositions(drawn, bucket, limit)) {
      if (fits(labelsAt(drawn, [...kept, position], bucket))) kept.push(position);
    }
    return labelsAt(drawn, kept, bucket);
  }
  for (let count = limit; count > 1; count -= 1) {
    const labels = axisLabels(rows, bucket, count);
    if (fits(labels)) return labels;
  }
  return axisLabels(rows, bucket, 1);
}
