// SPDX-License-Identifier: Apache-2.0
//
// The compare function of the table layer (SMA-1133).
import { describe, expect, it } from 'vitest';
import { compareValues } from '../../src/data-table/sort';

describe('compareValues', () => {
  it('ignores case and follows the direction', () => {
    expect(compareValues('a', 'B', 'ascending')).toBeLessThan(0);
    expect(compareValues('a', 'B', 'descending')).toBeGreaterThan(0);
    expect(compareValues('Ada', 'ada', 'ascending')).toBe(0);
  });

  it('compares the numbers in a text and two numbers by their value', () => {
    expect(compareValues('file2', 'file10', 'ascending')).toBeLessThan(0);
    expect(compareValues(2, 10, 'ascending')).toBeLessThan(0);
    expect(compareValues(-2, -10, 'ascending')).toBeGreaterThan(0);
  });

  it('puts an accented letter at the position of its base letter', () => {
    expect(compareValues('älter', 'key', 'ascending')).toBeLessThan(0);
  });

  it.each(['ascending', 'descending'] as const)('puts an absent value last in the %s direction', (direction) => {
    expect(compareValues(null, 'a', direction)).toBeGreaterThan(0);
    expect(compareValues('a', null, direction)).toBeLessThan(0);
    expect(compareValues(undefined, 1, direction)).toBeGreaterThan(0);
    expect(compareValues(null, undefined, direction)).toBe(0);
  });

  it.each(['ascending', 'descending'] as const)('puts an empty text last in the %s direction', (direction) => {
    expect(compareValues('', 'a', direction)).toBeGreaterThan(0);
    expect(compareValues('a', '', direction)).toBeLessThan(0);
    expect(compareValues('', 0, direction)).toBeGreaterThan(0);
    expect(compareValues('', null, direction)).toBe(0);
  });
});
