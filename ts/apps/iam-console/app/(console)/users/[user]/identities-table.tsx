// SPDX-License-Identifier: Apache-2.0
//
// The table of the external identities of a user (SMA-1118, SMA-1137). The definition is at module
// scope, so it holds no state.
'use client';

import { DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { Identity } from './load';

// The issuer and the subject come from an identity provider: isolate their text direction.
export const identitiesTable = defineDataTable<Identity>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('issuer', {
      header: 'Issuer',
      sort: true,
      filter: true,
      cellProps: () => ({ className: 'break-all' }),
      cell: ({ row }) => <bdi dir="ltr">{row.original.issuer}</bdi>,
    }),
    col.accessor('subject', {
      header: 'Subject',
      sort: true,
      filter: true,
      cellProps: () => ({ className: 'break-all' }),
      cell: ({ row }) => <bdi dir="ltr">{row.original.subject}</bdi>,
    }),
    col.accessor('linkedAt', { header: 'Linked', sort: true, cell: ({ row }) => <DateTime value={row.original.linkedAt} /> }),
  ],
});
