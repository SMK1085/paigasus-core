// SPDX-License-Identifier: Apache-2.0
//
// The filter, group and page rules of the table layer (SMA-1133).
import { describe, expect, it } from 'vitest';
import { clampPage, filterMatches, groupKey, groupsInOrder } from '../../src/data-table/view';
import type { GroupValue } from '../../src/data-table/types';

describe('filterMatches', () => {
  it('trims the input and ignores case', () => {
    expect(filterMatches('Ada Lovelace platform', '  LOVE ')).toBe(true);
    expect(filterMatches('Ada platform', 'ada plat')).toBe(true);
  });

  it('matches each text for an empty input', () => {
    expect(filterMatches('x', '')).toBe(true);
    expect(filterMatches('x', '   ')).toBe(true);
  });

  it('rejects a text that does not contain the input', () => {
    expect(filterMatches('Ada', 'adaa')).toBe(false);
  });
});

type Item = { readonly id: number; readonly team: GroupValue };
const items = (...teams: GroupValue[]): Item[] => teams.map((team, id) => ({ id, team }));
const summary = (rows: readonly Item[]): [GroupValue, number[]][] => groupsInOrder(rows, (row) => row.team).map((group) => [group.value, group.rows.map((row) => row.id)]);

describe('groupsInOrder', () => {
  it('keeps the order of the first row of each group and the order of the rows', () => {
    expect(summary(items('b', 'a', 'b', null, 'a'))).toEqual([
      ['b', [0, 2]],
      ['a', [1, 4]],
      [null, [3]],
    ]);
  });

  it('puts an empty text and null in one group with the value null', () => {
    expect(summary(items('', 'a', null))).toEqual([
      [null, [0, 2]],
      ['a', [1]],
    ]);
  });

  it('gives no group for no row', () => {
    expect(summary([])).toEqual([]);
  });
});

describe('groupKey', () => {
  it('differs for different pairs of column and value', () => {
    expect(groupKey('team', 'a b')).not.toBe(groupKey('team a', 'b'));
    expect(groupKey('x', null)).not.toBe(groupKey('x', 'null'));
    expect(groupKey('x', 1)).not.toBe(groupKey('x', '1'));
  });

  it('is the same for an empty text and null', () => {
    expect(groupKey('x', '')).toBe(groupKey('x', null));
  });
});

describe('clampPage', () => {
  it('keeps the page index inside the pages of the rows', () => {
    expect(clampPage(4, 120, 50)).toBe(2);
    expect(clampPage(1, 120, 50)).toBe(1);
    expect(clampPage(1, 0, 50)).toBe(0);
    expect(clampPage(0, 10, 50)).toBe(0);
    expect(clampPage(1, 50, 50)).toBe(0);
  });
});
