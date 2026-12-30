// SPDX-License-Identifier: Apache-2.0
//
// The table of the holders of a role (SMA-1117, SMA-1137). The definition is at module scope, so it
// holds no state.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';

/** name and email are null for a principal that is not a user. */
export type HolderTableRow = {
  readonly grantId: string;
  readonly principalPrn: string;
  readonly name: string | null;
  readonly email: string | null;
};

export const holdersTable = defineDataTable<HolderTableRow>({
  rowId: (row) => row.grantId,
  columns: (col) => [
    // The value is the shown text, so the sort and the filter read "Service account".
    col.accessor((row) => row.name ?? 'Service account', {
      id: 'name',
      header: 'Name',
      sort: true,
      filter: true,
      cell: ({ row }) => (row.original.name === null ? 'Service account' : <span dir="auto">{row.original.name}</span>),
    }),
    col.accessor('email', { header: 'Email', sort: true, filter: true, cell: ({ row }) => row.original.email ?? '—' }),
    col.accessor('principalPrn', {
      header: 'Principal',
      sort: true,
      filter: true,
      cell: ({ row }) => <code className="text-xs">{row.original.principalPrn}</code>,
    }),
  ],
});
