// SPDX-License-Identifier: Apache-2.0
'use client';

import { useState } from 'react';
import type { SortableTableHeadProps, SortDirection } from '../components/sortable-table-head';

export type SortValue = string | number | null;

export type TableViewOptions<T, K extends string> = {
  /** The sort value of each column. A date column gives its ISO text or its number. */
  readonly columns: Readonly<Record<K, (row: T) => SortValue>>;
  readonly filterText?: (row: T) => string;
};

export type TableView<T, K extends string> = {
  readonly rows: readonly T[];
  readonly sortProps: (column: K) => Pick<SortableTableHeadProps, 'direction' | 'onSort'>;
  readonly filter: string;
  readonly setFilter: (value: string) => void;
};

const collator = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });

/** null is last in both directions, so the direction does not apply to it. */
function compare(a: SortValue, b: SortValue, direction: SortDirection): number {
  if (a === null || b === null) {
    return Number(a === null) - Number(b === null);
  }
  const ascending = typeof a === 'number' && typeof b === 'number' ? a - b : collator.compare(String(a), String(b));
  return direction === 'ascending' ? ascending : -ascending;
}

/**
 * The sort and the filter of a table that loads completely. The first render keeps the order of the
 * server, and equal rows keep it too. The state stays when new rows arrive. It is not in the URL.
 */
export function useTableView<T, K extends string>(rows: readonly T[], options: TableViewOptions<T, K>): TableView<T, K> {
  const [sort, setSort] = useState<{ readonly column: K; readonly direction: SortDirection } | null>(null);
  const [filter, setFilter] = useState('');
  const { columns, filterText } = options;

  const needle = filter.trim().toLowerCase();
  let view = needle === '' || filterText === undefined ? rows : rows.filter((row) => filterText(row).toLowerCase().includes(needle));
  if (sort !== null) {
    const value = columns[sort.column];
    view = [...view].sort((a, b) => compare(value(a), value(b), sort.direction));
  }

  const sortProps = (column: K): Pick<SortableTableHeadProps, 'direction' | 'onSort'> => ({
    direction: sort?.column === column ? sort.direction : null,
    onSort: () => {
      setSort((current) => ({ column, direction: current?.column === column && current.direction === 'ascending' ? 'descending' : 'ascending' }));
    },
  });

  return { rows: view, sortProps, filter, setFilter };
}
