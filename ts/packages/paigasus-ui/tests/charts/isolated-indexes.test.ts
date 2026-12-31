// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { isolatedIndexes } from '../../src/charts/isolated-indexes';

describe('isolatedIndexes', () => {
  it.each<[readonly (number | null)[], readonly number[]]>([
    [[], []],
    [[5], [0]],
    [[1, 2], []],
    [
      [1, null, 2, null],
      [0, 2],
    ],
    [[null, 1, 2, null, 3], [4]],
    [[0, null], [0]],
  ])('isolatedIndexes(%j)', (values, expected) => {
    expect(isolatedIndexes(values)).toEqual(expected);
  });
});
