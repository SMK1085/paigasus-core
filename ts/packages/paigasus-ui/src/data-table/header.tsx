// SPDX-License-Identifier: Apache-2.0
'use client';

import type { Column, ColumnSort } from '@tanstack/react-table';
import type { ReactElement } from 'react';
import { TableHead, TableHeader, TableRow } from '../components/table';
import { cn } from '../lib/cn';
import type { LayerFeatures, LayerRow } from './features';
import { SortableTableHead } from './sortable-head';

export type LayerColumn = Column<LayerFeatures, LayerRow>;

export type HeaderSort = {
  /** The column that sorts the table. `undefined` means the input order. */
  readonly current: ColumnSort | undefined;
  readonly onSort: (columnId: string) => void;
};

export type HeaderProps = {
  /** The visible columns, in their order. */
  readonly columns: readonly LayerColumn[];
  /** `null` when the user cannot sort the table. */
  readonly sort: HeaderSort | null;
};

function HeaderCell({ column, sort }: { readonly column: LayerColumn; readonly sort: HeaderSort | null }): ReactElement | null {
  const options = column.columnDef.meta?.options;
  if (options === undefined) return null;
  const className = cn(options.align === 'end' && 'text-right', options.nowrap === true && 'whitespace-nowrap', options.nowrap === 'cells' && 'sm:whitespace-nowrap') || undefined;
  // A hidden name would give a button that the user cannot see.
  if (options.headerHidden === true) {
    return (
      <TableHead className={className}>
        <span className="sr-only">{options.header}</span>
      </TableHead>
    );
  }
  if (sort === null || !column.getCanSort()) return <TableHead className={className}>{options.header}</TableHead>;
  const { current, onSort } = sort;
  const direction = current?.id !== column.id ? null : current.desc ? 'descending' : 'ascending';
  return (
    <SortableTableHead
      className={className}
      label={options.header}
      direction={direction}
      onSort={() => {
        onSort(column.id);
      }}
    />
  );
}

/** The header row of the table. */
export function Header({ columns, sort }: HeaderProps): ReactElement {
  return (
    <TableHeader>
      <TableRow>
        {columns.map((column) => (
          <HeaderCell key={column.id} column={column} sort={sort} />
        ))}
      </TableRow>
    </TableHeader>
  );
}
