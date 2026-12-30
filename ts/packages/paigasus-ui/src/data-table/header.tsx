// SPDX-License-Identifier: Apache-2.0
'use client';

import type { Column } from '@tanstack/react-table';
import type { ReactElement } from 'react';
import { TableHead, TableHeader, TableRow } from '../components/table';
import type { LayerFeatures, LayerRow } from './features';

export type LayerColumn = Column<LayerFeatures, LayerRow>;

export type HeaderProps = {
  /** The visible columns, in their order. */
  readonly columns: readonly LayerColumn[];
};

function HeaderCell({ column }: { readonly column: LayerColumn }): ReactElement | null {
  const options = column.columnDef.meta?.options;
  if (options === undefined) return null;
  return <TableHead className={options.align === 'end' ? 'text-right' : undefined}>{options.headerHidden === true ? <span className="sr-only">{options.header}</span> : options.header}</TableHead>;
}

/** The header row of the table. */
export function Header({ columns }: HeaderProps): ReactElement {
  return (
    <TableHeader>
      <TableRow>
        {columns.map((column) => (
          <HeaderCell key={column.id} column={column} />
        ))}
      </TableRow>
    </TableHeader>
  );
}
