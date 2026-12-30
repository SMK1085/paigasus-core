// SPDX-License-Identifier: Apache-2.0
//
// The table of "All organizations" (SMA-1133). The server page passes this definition to
// `DataTable`, so this file is a client module and imports no server-only module. The page builds the
// rows. All the fields of a row go to the browser, so the view type holds only what the table reads.
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { defineDataTable } from '@paigasus/ui/data-table';

export type OrganizationTableRow = {
  readonly prn: string;
  /** `null`: the PRN is not an organization PRN, so the name has no link. */
  readonly orgId: string | null;
  readonly name: string;
  readonly slug: string;
  readonly status: string;
};

export const organizationsTable = defineDataTable<OrganizationTableRow>({
  rowId: (row) => row.prn,
  columns: (col) => [
    col.accessor('name', {
      header: 'Name',
      cell: ({ row }) =>
        row.original.orgId === null ? (
          row.original.name
        ) : (
          <ZoneLink href={`/iam/orgs/${row.original.orgId}`} className="hover:underline">
            {row.original.name}
          </ZoneLink>
        ),
    }),
    col.accessor('slug', { header: 'Slug' }),
    col.accessor('status', { header: 'Status' }),
  ],
});
