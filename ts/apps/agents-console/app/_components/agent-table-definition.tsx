// SPDX-License-Identifier: Apache-2.0
//
// The definition of the agent table (SMA-1136). `agent-table.tsx` builds the rows on the server. All the
// fields of a row go to the browser, so the view type holds only what the table reads. The text of an
// agent (name, model) is an organization admin's input. It is a React text child here, so React escapes it.
'use client';

import { Badge, DateTime, Link } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { Untrusted } from './untrusted';

export type AgentTableRow = {
  readonly prn: string;
  /** `null`: the PRN is not an agent PRN, so the name has no link. */
  readonly href: string | null;
  readonly name: string;
  readonly model: string;
  readonly version: string;
  readonly archived: boolean;
  /** ISO text. `null`: the host gave no time. */
  readonly updated: string | null;
};

export const agentsTable = defineDataTable<AgentTableRow>({
  rowId: (row) => row.prn,
  columns: (col) => [
    col.accessor('name', {
      header: 'Name',
      cellProps: () => ({ className: 'min-w-40 wrap-anywhere' }),
      cell: ({ row }) => (
        <>
          {/* No prefetch: a prefetch of each row calls the agent host once for each agent. */}
          {row.original.href === null ? (
            <Untrusted>{row.original.name}</Untrusted>
          ) : (
            <Link prefetch={false} href={row.original.href}>
              <Untrusted>{row.original.name}</Untrusted>
            </Link>
          )}
          {row.original.archived ? (
            <>
              {' '}
              <Badge tone="muted">Archived</Badge>
            </>
          ) : null}
        </>
      ),
    }),
    col.accessor('model', { header: 'Model', cellProps: () => ({ className: 'min-w-32 wrap-anywhere' }) }),
    col.accessor('version', { header: 'Version' }),
    col.accessor('updated', { header: 'Updated', cell: ({ row }) => <DateTime value={row.original.updated} fallback="" /> }),
  ],
});
