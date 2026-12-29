// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { axisTicks, labelIndexes, niceMax } from '../src/lib/bar-scale';

describe('the scale of the bar chart', () => {
  it.each([
    [0, 1],
    [-3, 1],
    [0.004, 0.005],
    [1, 1],
    [7, 10],
    [10, 10],
    [11, 20],
    [340, 500],
    [1_200_000, 2_000_000],
  ])('niceMax(%d) is %d', (max, top) => {
    expect(niceMax(max)).toBeCloseTo(top, 10);
  });

  it('gives 1 for a value that is not finite', () => {
    expect(niceMax(Number.NaN)).toBe(1);
    expect(niceMax(Number.POSITIVE_INFINITY)).toBe(1);
  });

  it.each([
    [1, [0, 0.5, 1]],
    [2, [0, 0.5, 1, 1.5, 2]],
    [20, [0, 5, 10, 15, 20]],
    [500, [0, 250, 500]],
  ])('axisTicks(%d)', (top, ticks) => {
    expect(axisTicks(top)).toEqual(ticks);
  });

  it('selects at most the limit, with the first index', () => {
    expect(labelIndexes(0, 8)).toEqual([]);
    expect(labelIndexes(5, 8)).toEqual([0, 1, 2, 3, 4]);
    expect(labelIndexes(48, 8)).toEqual([0, 6, 12, 18, 24, 30, 36, 42]);
    expect(labelIndexes(366, 8).length).toBeLessThanOrEqual(8);
    expect(labelIndexes(366, 8)[0]).toBe(0);
  });
});
