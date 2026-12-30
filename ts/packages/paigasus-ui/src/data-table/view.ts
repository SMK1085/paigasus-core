// SPDX-License-Identifier: Apache-2.0
'use client';

import type { GroupValue } from './types';

/** True when the text contains the input. The input has no outer spaces, and case does not count. */
export function filterMatches(text: string, input: string): boolean {
  return text.toLowerCase().includes(input.trim().toLowerCase());
}

/** An empty text and `null` are the same group value. */
const normalised = (value: GroupValue): GroupValue => (value === '' ? null : value);

/** The key of one group of one column. JSON keeps the two parts and the type of the value apart. */
export function groupKey(columnId: string, value: GroupValue): string {
  return JSON.stringify([columnId, normalised(value)]);
}

/** The groups in the order of their first row. The rows of a group keep their order. */
export function groupsInOrder<Row>(rows: readonly Row[], valueOf: (row: Row) => GroupValue): readonly { readonly value: GroupValue; readonly rows: readonly Row[] }[] {
  const groups = new Map<GroupValue, Row[]>();
  for (const row of rows) {
    const value = normalised(valueOf(row));
    const group = groups.get(value);
    if (group === undefined) {
      groups.set(value, [row]);
    } else {
      group.push(row);
    }
  }
  return Array.from(groups, ([value, members]) => ({ value, rows: members }));
}

/** The page index, moved into the range of pages that the rows give. With no row, it is 0. */
export function clampPage(pageIndex: number, rowCount: number, pageSize: number): number {
  return Math.max(0, Math.min(pageIndex, Math.ceil(rowCount / pageSize) - 1));
}
