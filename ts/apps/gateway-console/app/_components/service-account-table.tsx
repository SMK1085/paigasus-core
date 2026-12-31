// SPDX-License-Identifier: Apache-2.0
//
// The table of the service accounts (SMA-1138). One account is one row. The list comes from the
// server one page at a time, so no column has a sort, a filter or a group.
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { ServiceAccountRowView } from '../(console)/service-accounts/view';

export type ServiceAccountContext = {
  /** The `sa` search parameter. */
  readonly selectedId: string | null;
  readonly selectHref: (id: string) => string;
};

export const serviceAccountTable = defineDataTable<ServiceAccountRowView, ServiceAccountContext>({
  rowId: (row) => row.prn,
  // An account with no id is never selected. The first condition keeps `null === null` out.
  rowProps: (row, { selectedId }) => ({ 'data-testid': 'sa-row', 'data-selected': String(row.id !== null && row.id === selectedId) }),
  columns: (col) => [
    col.accessor('name', { header: 'Name', rowHeader: true }),
    col.accessor('created', { header: 'Created', cell: ({ row }) => <DateTime dateOnly value={row.original.created} fallback="" /> }),
    col.accessor('active', {
      header: 'Status',
      cell: ({ row }) =>
        row.original.active ? (
          'Active'
        ) : (
          <span data-testid="sa-row-archived" className="border-input text-muted-foreground rounded-pgs border px-2 py-0.5 text-xs font-medium">
            Archived
          </span>
        ),
    }),
    col.display({
      id: 'select',
      header: 'Select',
      headerHidden: true,
      cell: ({ row, context }) => {
        const { id, name } = row.original;
        return id === null ? null : (
          <ZoneLink prefetch={false} href={context.selectHref(id)} aria-label={`Select ${name}`} className="hover:underline">
            Select
          </ZoneLink>
        );
      },
    }),
  ],
});
