// SPDX-License-Identifier: Apache-2.0
//
// The table of the vendor keys (SMA-1138). One record is the facts of a key and, below them, its base
// URL and its controls.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';
import type { ReactNode } from 'react';
import { MODELS_COPY } from '../(console)/models/copy';
import type { KeyRow } from '../(console)/models/view';
import { plural, providerText, statusText } from './model-table-text';

export type ModelKeyContext = {
  readonly showUsedBy: boolean;
  /** The controls of one row. `undefined` for a person who cannot change a key. */
  readonly controls: ((row: KeyRow) => ReactNode) | undefined;
};

/** A long value with no space wraps. */
const wrap = () => ({ className: 'wrap-anywhere' });

export const modelKeyTable = defineDataTable<KeyRow, ModelKeyContext>({
  rowId: (row) => row.id,
  columnVisible: (id, { showUsedBy }) => id !== 'usedBy' || showUsedBy,
  recordProps: () => ({ 'data-testid': 'model-key-row' }),
  detail: (row, { controls }) => {
    const below = controls?.(row);
    if (row.baseUrl === null && (below === undefined || below === null)) return null;
    return (
      <div className="flex flex-col gap-1">
        {row.baseUrl === null ? null : <p className="text-muted-foreground break-all">{row.baseUrl}</p>}
        {below}
      </div>
    );
  },
  columns: (col) => [
    col.accessor('name', { header: MODELS_COPY.columnName, sort: true, filter: true, rowHeader: true, cellProps: wrap }),
    col.accessor((row) => providerText(row.provider), { id: 'provider', header: MODELS_COPY.columnProvider, sort: true, filter: true, group: true, cellProps: wrap }),
    col.accessor((row) => (row.hint === '' ? '' : `ends in ${row.hint}`), { id: 'hint', header: MODELS_COPY.columnKey, cellProps: wrap }),
    col.accessor((row) => statusText(row.active), { id: 'status', header: MODELS_COPY.columnStatus, sort: true, group: true, cellProps: wrap }),
    col.accessor((row) => row.usedBy.length, { id: 'usedBy', header: MODELS_COPY.columnUsedBy, sort: true, cell: ({ getValue }) => plural(getValue(), 'model'), cellProps: wrap }),
  ],
});
