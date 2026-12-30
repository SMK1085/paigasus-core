// SPDX-License-Identifier: Apache-2.0
//
// The definition of the external agent table (SMA-1136). `external-agent-table.tsx` builds the rows on the
// server. All the fields of a row go to the browser, so the view type holds only what the table reads.
// The label and the address are the input of an admin: they are plain text, and the address is never a link.
'use client';

import { Link } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { ExternalAgentState, UNKNOWN_FRAMEWORK } from './external-agent-state';
import { Untrusted } from './untrusted';

export type ExternalAgentTableRow = {
  readonly id: string;
  readonly label: string;
  /** The scheme, the host and the port. `null` for a text that is no http address. */
  readonly origin: string | null;
  readonly protocol: string;
  readonly enabled: boolean;
  readonly archived: boolean;
  readonly health: string;
  readonly href: string;
};

export const externalAgentsTable = defineDataTable<ExternalAgentTableRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('label', {
      header: 'Label',
      cellProps: () => ({ className: 'min-w-40 wrap-anywhere' }),
      cell: ({ row }) => (
        <>
          {/* No prefetch: a prefetch of each row calls the agent host once for each agent. */}
          <Link prefetch={false} href={row.original.href}>
            <Untrusted>{row.original.label}</Untrusted>
          </Link>
        </>
      ),
    }),
    col.accessor('origin', {
      header: 'URL',
      cellProps: () => ({ className: 'min-w-40 wrap-anywhere' }),
      cell: ({ row }) => (row.original.origin === null ? 'Unknown' : <Untrusted>{row.original.origin}</Untrusted>),
    }),
    col.accessor('protocol', { header: 'Protocol' }),
    col.display({ id: 'state', header: 'State', cell: ({ row }) => <ExternalAgentState agent={row.original} /> }),
    col.display({ id: 'framework', header: 'Framework', cell: () => UNKNOWN_FRAMEWORK }),
    col.accessor('health', { header: 'Health' }),
  ],
});
