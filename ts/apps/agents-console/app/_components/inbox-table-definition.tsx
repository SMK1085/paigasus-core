// SPDX-License-Identifier: Apache-2.0
//
// The definition of the inbox table (SMA-1136). `inbox-table.tsx` builds the rows on the server and decides
// which row has a link. All the fields of a row go to the browser, so the view type holds only what the
// table reads.
'use client';

import { DateTime, Link } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';

export type InboxTableRow = {
  readonly inboxPrn: string;
  readonly principalPrn: string;
  /** `null`: the caller may not open the inbox from this row, so the principal has no link. */
  readonly href: string | null;
  /** ISO text. `null`: the host gave no time. */
  readonly created: string | null;
};

export const inboxesTable = defineDataTable<InboxTableRow>({
  rowId: (row) => row.inboxPrn,
  columns: (col) => [
    col.accessor('principalPrn', {
      header: 'Principal',
      cellProps: () => ({ className: 'break-all' }),
      cell: ({ row }) =>
        row.original.href === null ? (
          row.original.principalPrn
        ) : (
          <Link prefetch={false} href={row.original.href}>
            {row.original.principalPrn}
          </Link>
        ),
    }),
    col.accessor('created', { header: 'Created', cell: ({ row }) => <DateTime value={row.original.created} fallback="" /> }),
  ],
});
