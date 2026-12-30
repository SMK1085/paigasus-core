// SPDX-License-Identifier: Apache-2.0
//
// The table of the memberships of a user (SMA-1118, SMA-1137). The definition is at module scope, so it
// holds no state.
'use client';

import { DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';

/** orgId and organization are null for a node PRN that the console cannot read. */
export type MembershipTableRow = {
  readonly id: string;
  readonly nodePrn: string;
  readonly orgId: string | null;
  readonly organization: string | null;
  readonly node: string;
  readonly since: string | null;
};

export const membershipsTable = defineDataTable<MembershipTableRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('organization', {
      header: 'Organization',
      sort: true,
      filter: true,
      group: true,
      // Two organizations can have one name. So the group value also holds the id, and the label cuts it off.
      groupValue: (row) => (row.orgId === null ? null : `${row.organization ?? ''} ${row.orgId}`),
      groupLabel: (value) => String(value).slice(0, String(value).lastIndexOf(' ')),
      cell: ({ row }) => <bdi>{row.original.organization ?? '—'}</bdi>,
    }),
    col.accessor('node', { header: 'Node', sort: true, filter: true, cell: ({ row }) => <span title={row.original.nodePrn}>{row.original.node}</span> }),
    col.accessor('since', { header: 'Since', sort: true, cell: ({ row }) => <DateTime value={row.original.since} /> }),
  ],
});
