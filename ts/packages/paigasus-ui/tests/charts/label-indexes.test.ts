// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { labelIndexes } from '../../src/charts/label-indexes';

describe('labelIndexes', () => {
  it('selects at most the limit, with the first index', () => {
    expect(labelIndexes(0, 8)).toEqual([]);
    expect(labelIndexes(5, 8)).toEqual([0, 1, 2, 3, 4]);
    expect(labelIndexes(48, 8)).toEqual([0, 6, 12, 18, 24, 30, 36, 42]);
    expect(labelIndexes(366, 8).length).toBeLessThanOrEqual(8);
    expect(labelIndexes(366, 8)[0]).toBe(0);
    expect(labelIndexes(5, 0)).toEqual([]);
  });
});
