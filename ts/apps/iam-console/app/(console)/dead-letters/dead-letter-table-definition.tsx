// SPDX-License-Identifier: Apache-2.0
//
// The table of the dead letters (SMA-1137). `DeadLetterTable` passes this definition to `DataTable`,
// so this file is a client module and imports no server-only module. All the fields of a row go to the
// browser. The payload and the last error render as TEXT in a <pre>: React escapes them, and the page
// never parses the payload and never renders it as HTML. The payload has no size bound (only
// last_error has one, 1 KB), so each <pre> has a maximum height and scrolls.
'use client';

import type { ReactElement } from 'react';
import { DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { DeadLetterRowControls } from './dead-letters-frame';
import type { DeadLetterRow } from './load';

export type DeadLetterContext = { readonly canReplay: boolean };

const NONE = '—';
const PRE_CLASS = 'bg-muted max-h-64 overflow-auto rounded-pgs p-2 text-xs break-all whitespace-pre-wrap';

function Code({ value }: { readonly value: string | null }): ReactElement {
  return value === null ? <>{NONE}</> : <code className="text-xs">{value}</code>;
}

export const deadLetterTable = defineDataTable<DeadLetterRow, DeadLetterContext>({
  rowId: (row) => row.id,
  rowProps: (row) => ({ 'data-testid': 'dead-letter-row', 'data-id': row.id }),
  columns: (col) => [
    col.accessor('id', { header: 'Event id', cell: ({ row }) => <Code value={row.original.id} /> }),
    col.accessor('parkedAt', { header: 'Parked', cell: ({ row }) => <DateTime value={row.original.parkedAt} /> }),
    col.accessor('eventType', { header: 'Event type' }),
    col.accessor('aggregatePrn', { header: 'Aggregate', cell: ({ row }) => <Code value={row.original.aggregatePrn} /> }),
    col.accessor('attempts', { header: 'Attempts' }),
    col.accessor('correlationId', { header: 'Correlation id', cell: ({ row }) => <Code value={row.original.correlationId} /> }),
    col.display({ id: 'actions', header: 'Actions', cell: ({ row, context }) => <DeadLetterRowControls canReplay={context.canReplay} id={row.original.id} /> }),
  ],
  detail: (row) => (
    <details>
      <summary className="cursor-pointer text-sm">{`Details of event ${row.id}`}</summary>
      <dl className="mt-2 grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
        <dt>Occurred</dt>
        <dd>
          <DateTime value={row.occurredAt} />
        </dd>
        <dt>Schema version</dt>
        <dd>{row.schemaVersion}</dd>
        <dt>Actor</dt>
        <dd>
          <Code value={row.actorPrn} />
        </dd>
      </dl>
      <p className="mt-2 text-sm font-medium">Payload</p>
      <pre data-testid="dead-letter-payload" className={PRE_CLASS}>
        {row.payload}
      </pre>
      <p className="mt-2 text-sm font-medium">Last error</p>
      <pre data-testid="dead-letter-last-error" className={PRE_CLASS}>
        {row.lastError ?? NONE}
      </pre>
    </details>
  ),
});
