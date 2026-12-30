// SPDX-License-Identifier: Apache-2.0
//
// The table of the audit entries (SMA-1137). The server page passes this definition to `DataTable`,
// so this file is a client module and imports no server-only module. The row type is the view type of
// `load.ts`, which holds only what the table reads. All the fields of a row go to the browser.
'use client';

import { DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { AuditRow } from './load';

export const auditTable = defineDataTable<AuditRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('occurredAt', { header: 'Time', cell: ({ row }) => <DateTime value={row.original.occurredAt} /> }),
    col.accessor('actorPrn', { header: 'Actor', cell: ({ row }) => <code className="text-xs">{row.original.actorPrn}</code> }),
    col.accessor('action', { header: 'Action' }),
    col.accessor('resourcePrn', { header: 'Resource', cell: ({ row }) => <code className="text-xs">{row.original.resourcePrn}</code> }),
    col.accessor('outcome', { header: 'Outcome' }),
    col.accessor('correlationId', { header: 'Correlation id', cell: ({ row }) => <code className="text-xs">{row.original.correlationId}</code> }),
  ],
});
