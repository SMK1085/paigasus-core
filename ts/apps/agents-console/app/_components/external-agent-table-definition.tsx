// SPDX-License-Identifier: Apache-2.0
//
// The definition of the external agent table (SMA-1136). The label and the address are the input of an
// admin: they are plain text, and the address is never a link.
'use client';

import { DateTime, Link } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { ShownFramework } from '../../lib/external-framework';
import type { ExternalStatus } from '../../lib/external-status';
import { ExternalAgentFramework, ExternalAgentState, ExternalAgentStatus } from './external-agent-state';
import { Untrusted } from './untrusted';

export type ExternalAgentTableRow = {
  readonly id: string;
  readonly label: string;
  /** The scheme, the host and the port. `null` for a text that is no http address. */
  readonly origin: string | null;
  readonly protocol: string;
  readonly enabled: boolean;
  /** `null` for an older agent host. */
  readonly framework: ShownFramework | null;
  readonly archived: boolean;
  readonly status: ExternalStatus;
  readonly checked: string | null;
  readonly href: string;
};

export const externalAgentsTable = defineDataTable<ExternalAgentTableRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('label', {
      header: 'Label',
      cellProps: () => ({ className: 'min-w-40 wrap-anywhere' }),
      // No prefetch: a prefetch of each row calls the agent host once for each agent.
      cell: ({ row }) => (
        <Link prefetch={false} href={row.original.href}>
          <Untrusted>{row.original.label}</Untrusted>
        </Link>
      ),
    }),
    col.accessor('origin', {
      header: 'URL',
      cellProps: () => ({ className: 'min-w-40 wrap-anywhere' }),
      cell: ({ row }) => (row.original.origin === null ? 'Unknown' : <Untrusted>{row.original.origin}</Untrusted>),
    }),
    col.accessor('protocol', { header: 'Protocol' }),
    col.display({ id: 'state', header: 'State', cell: ({ row }) => <ExternalAgentState agent={row.original} /> }),
    col.display({ id: 'framework', header: 'Framework', cellProps: () => ({ className: 'min-w-32 wrap-anywhere' }), cell: ({ row }) => <ExternalAgentFramework framework={row.original.framework} /> }),
    col.display({ id: 'status', header: 'Status', cell: ({ row }) => <ExternalAgentStatus status={row.original.status} /> }),
    col.accessor('checked', { header: 'Last check', cell: ({ row }) => <DateTime value={row.original.checked} /> }),
  ],
});
