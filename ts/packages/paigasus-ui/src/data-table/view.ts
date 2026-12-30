// SPDX-License-Identifier: Apache-2.0
'use client';

import type { Row } from '@tanstack/react-table';
import type { LayerColumnMeta, LayerFeatures, LayerRow } from './features';
import { textOf } from './sort';
import type { GroupValue } from './types';

/** True when the text contains the input. The input has no outer spaces, and case does not count. */
export function filterMatches(text: string, input: string): boolean {
  return text.toLowerCase().includes(input.trim().toLowerCase());
}

/** The filter value of the library: the input of the user and the ids of the columns that the filter reads. */
export type FilterValue = { readonly input: string; readonly columnIds: readonly string[] };

/**
 * The text filter of the library, for a row. The library calls it for one column at a time. It ignores
 * that column and reads all columns of the filter value, so an input can span two columns.
 *
 * The library keeps the filtered rows until the rows or the filter value change. It does not look at
 * the visible columns. So this function takes the columns from the filter value, not from the table.
 */
export function rowMatchesFilter(row: Row<LayerFeatures, LayerRow>, _columnId: string, { input, columnIds }: FilterValue): boolean {
  const texts = columnIds.flatMap((id) => {
    const filterText = row.table.getColumn(id)?.columnDef.meta?.options.filterText;
    if (filterText !== undefined) return [filterText(row.original)];
    const value: unknown = row.getValue(id);
    return value === null || value === undefined ? [] : [textOf(value)];
  });
  return filterMatches(texts.join(' '), input);
}

/** The group value of a row: `groupValue` of the column, or else the accessor value. */
export function groupValueOf(row: Row<LayerFeatures, LayerRow>, columnId: string, options: LayerColumnMeta['options']): GroupValue {
  if (options.groupValue !== undefined) return options.groupValue(row.original);
  const value: unknown = row.getValue(columnId);
  if (value === null || value === undefined) return null;
  return typeof value === 'number' ? value : textOf(value);
}

/** The text of the header of a group, for example "Role: Admin (3)". */
export function groupHeaderText(options: LayerColumnMeta['options'], value: GroupValue, count: number): string {
  const label = value === null ? 'None' : (options.groupLabel?.(value) ?? String(value));
  return `${options.header}: ${label} (${String(count)})`;
}

/** An empty text, a number that is not finite and `null` are the same group value. JSON has no `NaN`. */
const normalised = (value: GroupValue): GroupValue => (value === '' || (typeof value === 'number' && !Number.isFinite(value)) ? null : value);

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

/**
 * A unique element key for each row. The first row with an id keeps the id as its key. A repeated id
 * gets a number, and that key is never the id or the key of a different row. With two equal keys,
 * React can leave a row of the old list in the page after an update.
 */
export function elementKeys(ids: readonly string[]): readonly string[] {
  const seen = new Set<string>();
  const used = new Set(ids);
  return ids.map((id) => {
    if (!seen.has(id)) {
      seen.add(id);
      return id;
    }
    let count = 2;
    while (used.has(`${id}#${String(count)}`)) count += 1;
    const key = `${id}#${String(count)}`;
    used.add(key);
    return key;
  });
}

/** The page index, moved into the range of pages that the rows give. With no row, it is 0. */
export function clampPage(pageIndex: number, rowCount: number, pageSize: number): number {
  return Math.max(0, Math.min(pageIndex, Math.ceil(rowCount / pageSize) - 1));
}
