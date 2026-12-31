// SPDX-License-Identifier: Apache-2.0
//
// The table of the custom policies and of the system policies (SMA-1119). The page loads the complete
// list, so the table sorts and filters it. A cut list has no controls. A row holds no policy text.
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { Badge } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { MarkedText } from './marked-text';
import { policyHref, type PolicyRow } from './model';

export const policiesTable = defineDataTable<PolicyRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('id', {
      header: 'Id',
      sort: true,
      filter: true,
      cell: ({ row }) => (
        <span className="flex flex-wrap items-center gap-2">
          <ZoneLink href={policyHref(row.original.id)} prefetch={false} className="break-all hover:underline">
            <MarkedText text={row.original.id} />
          </ZoneLink>
          {row.original.known ? null : <Badge tone="warning">Not known to this console</Badge>}
        </span>
      ),
    }),
    col.accessor('kind', { header: 'Kind', sort: true }),
    col.accessor('description', {
      header: 'Description',
      sort: true,
      filter: true,
      cell: ({ row }) => (row.original.description === '' ? '—' : <MarkedText text={row.original.description} />),
    }),
  ],
});
