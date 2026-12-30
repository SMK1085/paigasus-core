// SPDX-License-Identifier: Apache-2.0
//
// The table of the access card (SMA-1073). A name is the input of a user or of an admin, so it is plain
// text in a <bdi>. The PRN is below the name, because two principals can have the same name.
'use client';

import { Button } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { AccessRow } from '../(console)/orgs/[org]/agents/external/access/access-state';
import { ACCESS_COPY } from './agent-access-copy';
import { Untrusted } from './untrusted';

export type AccessTableContext = {
  readonly canRevoke: boolean;
  /** False before hydration. */
  readonly enabled: boolean;
  readonly onRemove: (row: AccessRow, trigger: HTMLButtonElement) => void;
};

function scopeText(row: AccessRow): string {
  if (row.atAgent === null) return 'Organization (this agent: not known)';
  if (!row.atAgent) return 'Organization';
  return row.atOrganization === true ? 'This agent and organization' : 'This agent';
}

export const accessTable = defineDataTable<AccessRow, AccessTableContext>({
  rowId: (row) => row.principalPrn,
  rowProps: () => ({ 'data-testid': 'access-row' }),
  columnVisible: (id, context) => id !== 'change' || context.canRevoke,
  columns: (col) => [
    col.accessor('name', {
      header: 'Name',
      rowHeader: true,
      sort: true,
      filter: true,
      filterText: (row) => `${row.name} ${row.principalPrn}`,
      cellProps: () => ({ className: 'min-w-40 text-left font-normal wrap-anywhere' }),
      cell: ({ row: { original } }) => (
        <>
          <Untrusted>{original.name}</Untrusted>
          {original.name === original.principalPrn ? null : <div className="text-muted-foreground text-xs">{original.principalPrn}</div>}
        </>
      ),
    }),
    col.accessor((row) => (row.principal === 'person' ? 'Person' : 'Service account'), { id: 'type', header: 'Type', sort: true }),
    col.accessor(scopeText, { id: 'scope', header: 'Role at', sort: true }),
    col.display({
      id: 'change',
      header: 'Change',
      headerHidden: true,
      align: 'end',
      cell: ({ row: { original }, context }) =>
        original.grantId === null ? null : (
          <Button
            disabled={!context.enabled}
            aria-haspopup="dialog"
            aria-label={`${ACCESS_COPY.remove} ${original.name}`}
            data-testid="access-remove"
            onClick={(event) => {
              context.onRemove(original, event.currentTarget);
            }}
          >
            {ACCESS_COPY.remove}
          </Button>
        ),
    }),
  ],
});
