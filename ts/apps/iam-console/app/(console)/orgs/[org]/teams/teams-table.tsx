// SPDX-License-Identifier: Apache-2.0
//
// The table of the team list (SMA-1137).
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { defineDataTable } from '@paigasus/ui/data-table';

export type TeamTableRow = {
  readonly prn: string;
  /** `null`: the PRN is not a team PRN, so the name has no link. */
  readonly href: string | null;
  readonly name: string;
  readonly slug: string;
  readonly status: string;
};

export const teamsTable = defineDataTable<TeamTableRow>({
  rowId: (row) => row.prn,
  columns: (col) => [
    col.accessor('name', {
      header: 'Name',
      cell: ({ row }) =>
        row.original.href === null ? (
          row.original.name
        ) : (
          <ZoneLink href={row.original.href} className="hover:underline">
            {row.original.name}
          </ZoneLink>
        ),
    }),
    col.accessor('slug', { header: 'Slug' }),
    col.accessor('status', { header: 'Status' }),
  ],
});
