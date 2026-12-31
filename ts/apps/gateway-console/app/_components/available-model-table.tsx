// SPDX-License-Identifier: Apache-2.0
//
// The table of the available models (SMA-1138). One record is one row.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';
import { MODELS_COPY } from '../(console)/models/copy';
import type { AvailableRow } from '../(console)/models/view';
import { providerText } from './model-table-text';

/** A long value with no space wraps. */
const wrap = () => ({ className: 'wrap-anywhere' });

export const availableModelTable = defineDataTable<AvailableRow>({
  rowId: (row) => row.name,
  rowProps: () => ({ 'data-testid': 'available-row' }),
  columns: (col) => [
    col.accessor('name', { header: MODELS_COPY.columnName, sort: true, filter: true, rowHeader: true, cellProps: wrap }),
    col.accessor((row) => providerText(row.provider), { id: 'provider', header: MODELS_COPY.columnProvider, sort: true, filter: true, group: true, cellProps: wrap }),
    // The layer writes "None" for an empty group value. "Owner: None" reads as a fact.
    col.accessor('ownerLabel', {
      id: 'owner',
      header: MODELS_COPY.columnOwner,
      sort: true,
      filter: true,
      group: true,
      groupValue: (row) => (row.ownerLabel === '' ? 'Not known' : row.ownerLabel),
      cellProps: wrap,
    }),
  ],
});
