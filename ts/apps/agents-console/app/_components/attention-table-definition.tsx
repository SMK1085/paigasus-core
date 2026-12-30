// SPDX-License-Identifier: Apache-2.0
//
// The definition of the attention table (SMA-1136). `attention-table.tsx` builds the rows and the links on
// the server. All the fields of a row go to the browser, so the view type holds only what the table reads.
// The text of an agent (its name) is a React text child.
'use client';

import { Badge, Link } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { Untrusted } from './untrusted';

export type AttentionTableRow = {
  readonly inboxId: string;
  readonly agentName: string;
  readonly agentArchived: boolean;
  /** The label of the principal, or its PRN when there is no label. */
  readonly principalLabel: string;
  readonly access: string;
  readonly deadEvents: string;
  readonly openApprovals: string;
  readonly href: string;
  readonly deadEventsHref: string;
  readonly openApprovalsHref: string;
};

// No prefetch: a prefetch of each row calls the agent host once for each inbox.
export const attentionTable = defineDataTable<AttentionTableRow>({
  rowId: (row) => row.inboxId,
  columns: (col) => [
    col.accessor('agentName', {
      header: 'Agent',
      cellProps: () => ({ className: 'min-w-40 wrap-anywhere' }),
      cell: ({ row }) => (
        <>
          <Link prefetch={false} href={row.original.href}>
            <Untrusted>{row.original.agentName}</Untrusted>
          </Link>
          {row.original.agentArchived ? (
            <>
              {' '}
              <Badge tone="muted">Archived</Badge>
            </>
          ) : null}
        </>
      ),
    }),
    col.accessor('principalLabel', { header: 'Principal', cellProps: () => ({ className: 'break-all' }) }),
    col.accessor('access', { header: 'Your access' }),
    col.accessor('deadEvents', {
      header: 'Dead events',
      cell: ({ row }) => (
        <Link prefetch={false} href={row.original.deadEventsHref}>
          {row.original.deadEvents}
        </Link>
      ),
    }),
    col.accessor('openApprovals', {
      header: 'Open approvals',
      cell: ({ row }) => (
        <Link prefetch={false} href={row.original.openApprovalsHref}>
          {row.original.openApprovals}
        </Link>
      ),
    }),
  ],
});
