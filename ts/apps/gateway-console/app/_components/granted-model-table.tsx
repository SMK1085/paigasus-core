// SPDX-License-Identifier: Apache-2.0
//
// The table of the granted models (SMA-1138). One record is one row.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';
import { MODELS_COPY } from '../(console)/models/copy';
import type { GrantedRow } from '../(console)/models/view';
import { providerText } from './model-table-text';

/** A long value with no space wraps. */
const wrap = () => ({ className: 'wrap-anywhere' });

/** `null` when the page cannot say if the model is usable. The cell is then empty, and a sort puts the row last. */
const statusValue = (row: GrantedRow): string | null => (row.statusKnown ? (row.notUsable ?? MODELS_COPY.usable) : null);

export const grantedModelTable = defineDataTable<GrantedRow>({
  rowId: (row) => row.modelId,
  rowProps: () => ({ 'data-testid': 'granted-row' }),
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
    // The layer writes "None" for a `null` group value. That reads as a fact, so the group has its own text.
    col.accessor(statusValue, { id: 'status', header: MODELS_COPY.columnStatus, sort: true, group: true, groupValue: (row) => statusValue(row) ?? 'Not known', cellProps: wrap }),
  ],
});
