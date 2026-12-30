// SPDX-License-Identifier: Apache-2.0
//
// The table of the system roles (SMA-1117, SMA-1137). The definition is at module scope, so it holds
// no state. The page loads the complete list, so the table sorts, filters and groups it. A cut list
// has no controls. A row holds no policy text: each field of a row goes to the browser.
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { defineDataTable } from '@paigasus/ui/data-table';

export type RoleTableRow = {
  readonly key: string;
  readonly label: string;
  readonly scope: string;
  readonly description: string;
  readonly actionsText: string;
  /** The sort value of "Actions". "All" is the highest number. An unreadable list is null, which sorts last. */
  readonly actionsRank: number | null;
};

export const rolesTable = defineDataTable<RoleTableRow>({
  rowId: (row) => row.key,
  columns: (col) => [
    col.accessor('label', {
      header: 'Role',
      sort: true,
      filter: true,
      filterText: (row) => `${row.label} ${row.key}`,
      cell: ({ row }) => (
        <ZoneLink href={`/iam/roles/${encodeURIComponent(row.original.key)}`} prefetch={false} className="hover:underline">
          {row.original.label}
        </ZoneLink>
      ),
    }),
    col.accessor('scope', { header: 'Can be granted on', sort: true, group: true }),
    col.accessor('actionsRank', { header: 'Actions', sort: true, cell: ({ row }) => row.original.actionsText }),
    col.accessor('description', { header: 'Description', sort: true, filter: true }),
  ],
});
