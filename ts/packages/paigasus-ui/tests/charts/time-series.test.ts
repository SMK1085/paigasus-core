// SPDX-License-Identifier: Apache-2.0
import { afterEach, describe, expect, it, vi } from 'vitest';
import { axisLabels, cleanValue, fittingAxisLabels, prepareTimeSeries } from '../../src/charts/time-series';
import type { TimePoint, TimeSeriesProps } from '../../src/charts/types';

const series = [{ label: 'Succeeded' }, { label: 'Failed or refused', color: 'danger' }] as const;

function prepare(points: readonly TimePoint[], options: { bucket?: TimeSeriesProps['bucket']; allowNegative?: boolean; series?: TimeSeriesProps['series'] } = {}) {
  return prepareTimeSeries({ series: options.series ?? series, points, bucket: options.bucket ?? 'hour' }, { allowNegative: options.allowNegative ?? false });
}

const at = (time: string, ...values: (number | null)[]): TimePoint => ({ at: time, values });

const HOUR_MS = 3_600_000;

/** `count` points, one for each `step` hours from `start`. */
function points(count: number, start: string, step: number): TimePoint[] {
  return Array.from({ length: count }, (_, index) => at(new Date(Date.parse(start) + index * step * HOUR_MS).toISOString(), index));
}

afterEach(() => vi.unstubAllEnvs());

describe('cleanValue', () => {
  it.each([null, undefined, Number.NaN, Number.POSITIVE_INFINITY, -1])('gives null for %s', (value) => {
    expect(cleanValue(value, false)).toBeNull();
  });

  it('keeps a negative value only if it is permitted, and gives 0 for -0', () => {
    expect(cleanValue(-1, true)).toBe(-1);
    expect(Object.is(cleanValue(-0, false), 0)).toBe(true);
  });
});

describe('prepareTimeSeries', () => {
  it('names an hour and a day', () => {
    const hour = prepare([at('2026-12-28T14:00:00Z', 1, 2)]);
    expect(hour.rows[0]?.name).toBe('28 Dec 2026, 14:00 UTC');
    expect(hour.timeLabel).toBe('Hour (UTC)');
    const day = prepare([at('2026-12-28T00:00:00Z', 1, 2)], { bucket: 'day' });
    expect(day.rows[0]?.name).toBe('28 Dec 2026');
    expect(day.timeLabel).toBe('Day (UTC)');
  });

  it('gives each series a label and a colour', () => {
    expect(prepare([]).series).toEqual([
      { label: 'Succeeded', color: 'var(--pgs-chart-1)' },
      { label: 'Failed or refused', color: 'var(--pgs-destructive)' },
    ]);
  });

  it('cleans the values', () => {
    const three = [{ label: 'a' }, { label: 'b' }, { label: 'c' }];
    const input = [at('2026-12-28T14:00:00Z', Number.NaN, -1, Number.POSITIVE_INFINITY)];
    expect(prepare(input, { series: three }).rows[0]?.values).toEqual([null, null, null]);
    expect(prepare(input, { series: three, allowNegative: true }).rows[0]?.values).toEqual([null, -1, null]);
  });

  it('fills a missing value and drops an extra one', () => {
    expect(prepare([at('2026-12-28T14:00:00Z', 5)]).rows[0]?.values).toEqual([5, null]);
    expect(prepare([at('2026-12-28T14:00:00Z', 1, 2, 3)]).rows[0]?.values).toEqual([1, 2]);
  });

  it.each(['soon', '2026-12-28T14:00:00'])('throws for the invalid time %s', (text) => {
    expect(() => prepare([at(text, 1, 2)])).toThrow(/not a valid time/);
  });

  it('throws for a repeated time', () => {
    expect(() => prepare([at('2026-12-28T14:00:00Z', 1), at('2026-12-28T14:00:00Z', 2)])).toThrow(/more than one time/);
    expect(() => prepare([at('2026-12-28T14:00:00Z', 1), at('2026-12-28T16:00:00+02:00', 2)])).toThrow(/more than one time/);
  });

  it('keeps each row in production', () => {
    vi.stubEnv('NODE_ENV', 'production');
    const { rows } = prepare([at('soon', 1, 2), at('2026-12-28T14:00:00Z', 3, 4), at('2026-12-28T14:00:00Z', 5, 6)]);
    expect(rows.map((row) => [row.index, row.drawn, row.name])).toEqual([
      [0, false, 'soon'],
      [1, true, '28 Dec 2026, 14:00 UTC'],
      [2, false, '28 Dec 2026, 14:00 UTC'],
    ]);
    expect(rows[0]?.time).toBeNull();
    expect(rows.map((row) => row.values)).toEqual([
      [1, 2],
      [3, 4],
      [5, 6],
    ]);
  });

  it('reports a missing value of a drawn row only', () => {
    vi.stubEnv('NODE_ENV', 'production');
    expect(prepare([at('2026-12-28T14:00:00Z', 1, 2)]).hasMissing).toBe(false);
    expect(prepare([at('2026-12-28T14:00:00Z', 1, null)]).hasMissing).toBe(true);
    expect(prepare([at('2026-12-28T14:00:00Z', 1, 2), at('soon', null, null)]).hasMissing).toBe(false);
  });

  it('is empty when no drawn row has a value', () => {
    expect(prepare([]).isEmpty).toBe(true);
    expect(prepare([at('2026-12-28T14:00:00Z', null, null)]).isEmpty).toBe(true);
    expect(prepare([at('2026-12-28T14:00:00Z', 0, null)]).isEmpty).toBe(false);
  });
});

describe('axisLabels', () => {
  it('gives a day to the first label of each day', () => {
    const { rows } = prepare(points(48, '2026-12-28T14:00:00Z', 1));
    expect([...axisLabels(rows, 'hour', 8).values()]).toEqual(['28 Dec 14:00', '20:00', '29 Dec 02:00', '08:00', '14:00', '20:00', '30 Dec 02:00', '08:00']);
  });

  it.each([8, 4])('gives at most %d labels', (limit) => {
    const { rows } = prepare(points(366, '2026-01-01T00:00:00Z', 24), { bucket: 'day' });
    const labels = axisLabels(rows, 'day', limit);
    expect(labels.size).toBeLessThanOrEqual(limit);
    expect(labels.get(0)).toBe('1 Jan');
  });

  it('gives no label to a row that is not drawn', () => {
    vi.stubEnv('NODE_ENV', 'production');
    const { rows } = prepare([at('soon', 1), at('2026-12-28T14:00:00Z', 2)]);
    expect([...axisLabels(rows, 'hour', 8)]).toEqual([[1, '28 Dec 14:00']]);
  });
});

describe('fittingAxisLabels', () => {
  const hours = (count: number) =>
    prepareTimeSeries(
      { series: [{ label: 's' }], bucket: 'hour', points: Array.from({ length: count }, (_, index) => ({ at: new Date(Date.UTC(2026, 11, 28, 14) + index * 3_600_000).toISOString(), values: [1] })) },
      { allowNegative: false },
    ).rows;

  it('takes all labels of the limit in a wide drawing', () => {
    expect([...fittingAxisLabels(hours(48), 'hour', 1000, 8)]).toEqual([...axisLabels(hours(48), 'hour', 8)]);
  });

  it('takes fewer labels in a narrow drawing', () => {
    expect([...fittingAxisLabels(hours(48), 'hour', 420, 8).values()]).toEqual(['28 Dec 14:00', '29 Dec 06:00', '22:00']);
  });

  it('keeps the first label when no two labels fit', () => {
    expect([...fittingAxisLabels(hours(48), 'hour', 50, 4).values()]).toEqual(['28 Dec 14:00']);
  });

  it('gives no labels that touch when a bucket is missing', () => {
    // 24 hours, then one hour 10 days later (SMA-1129).
    const list = [...points(24, '2026-12-28T14:00:00Z', 1), at('2027-01-07T14:00:00Z', 1)];
    const { rows } = prepare(list);
    const first = rows[0]!.time!.getTime();
    const span = rows.at(-1)!.time!.getTime() - first;
    const place = (row: (typeof rows)[number]): number => (row.time!.getTime() - first) / span;
    const width = 640;
    const entries = [...fittingAxisLabels(rows, 'hour', width, 8, place)];
    entries.slice(1).forEach(([index, label], at) => {
      const [before, text] = entries[at]!;
      const distance = (place(rows[index]!) - place(rows[before]!)) * (width - 100);
      expect(distance).toBeGreaterThanOrEqual(((text.length + label.length) / 2) * 7 + 4);
    });
    // Without the place, the labels would touch.
    expect(fittingAxisLabels(rows, 'hour', width, 8).size).toBeGreaterThan(entries.length);
  });

  /*
   * The contract is all buckets, with null for no data. A caller can still leave out buckets. Then a time
   * scale needs labels by time: rows with an equal index step can all be at one end.
   */
  it.each([640, 1000])('gives more than one label when buckets are left out, at %s px', (width) => {
    const list = [...points(24, '2026-12-28T20:00:00Z', 1), at('2027-01-08T20:00:00Z', 1)];
    const { rows } = prepare(list);
    const first = rows[0]!.time!.getTime();
    const span = rows.at(-1)!.time!.getTime() - first;
    const place = (row: (typeof rows)[number]): number => (row.time!.getTime() - first) / span;
    const entries = [...fittingAxisLabels(rows, 'hour', width, 8, place)];
    expect(entries.map(([, label]) => label)).toEqual(['28 Dec 20:00', '8 Jan 20:00']);
    entries.slice(1).forEach(([index, label], at) => {
      const [before, text] = entries[at]!;
      expect((place(rows[index]!) - place(rows[before]!)) * (width - 100)).toBeGreaterThanOrEqual(((text.length + label.length) / 2) * 7 + 4);
    });
  });

  it('spreads the labels over the time when a long part is left out', () => {
    // 24 hours, then 24 hours two days later.
    const { rows } = prepare([...points(24, '2026-12-28T00:00:00Z', 1), ...points(24, '2026-12-31T00:00:00Z', 1)]);
    const first = rows[0]!.time!.getTime();
    const span = rows.at(-1)!.time!.getTime() - first;
    const labels = fittingAxisLabels(rows, 'hour', 1000, 8, (row) => (row.time!.getTime() - first) / span);
    // Labels at both parts, and none with a wrong day.
    expect([...labels.values()].filter((label) => label.startsWith('28 Dec')).length).toBeGreaterThan(0);
    expect([...labels.values()].filter((label) => label.startsWith('31 Dec')).length).toBe(1);
    expect(labels.size).toBeGreaterThanOrEqual(4);
  });

  it('has no label with no drawn row', () => {
    expect(fittingAxisLabels([], 'hour', 640, 8).size).toBe(0);
  });
});
