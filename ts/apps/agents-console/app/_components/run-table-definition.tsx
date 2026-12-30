// SPDX-License-Identifier: Apache-2.0
//
// The definition of the run table (SMA-1136). `run-table.tsx` passes each run view to the browser as it is.
// The output and the error of a run are private: run-parts.tsx shows them. The status, the error class and
// the report are fixed words of the host (the report is `message` or `silent`), so they need no isolation.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';
import type { RunView } from '../../lib/operator-view';
import { RunPrivateFields, tokensText } from './run-parts';
import { Time } from './time';

/** The id of the start time cell. The summary of the same row refers to it. */
const startedId = (runId: string): string => `run-started-${runId}`;

export const runsTable = defineDataTable<RunView>({
  rowId: (row) => row.runId,
  columns: (col) => [
    col.accessor('startedAt', {
      header: 'Started',
      cellProps: (row) => ({ id: startedId(row.runId) }),
      cell: ({ row }) => <Time value={row.original.startedAt} />,
    }),
    col.accessor('finishedAt', { header: 'Finished', cell: ({ row }) => <Time value={row.original.finishedAt} /> }),
    col.accessor('status', { header: 'Status', cellProps: () => ({ className: 'wrap-anywhere' }) }),
    col.accessor('errorClass', { header: 'Error class', cellProps: () => ({ className: 'wrap-anywhere' }) }),
    col.accessor(tokensText, { id: 'tokens', header: 'Tokens' }),
    col.accessor('report', { header: 'Report', cellProps: () => ({ className: 'min-w-32 whitespace-pre-wrap wrap-anywhere', 'data-testid': 'run-report' }) }),
    col.display({
      id: 'private',
      header: 'Output and error',
      cellProps: () => ({ className: 'min-w-48' }),
      cell: ({ row }) => (
        <details>
          <summary aria-describedby={startedId(row.original.runId)} className="cursor-pointer text-sm">
            Show
          </summary>
          <RunPrivateFields run={row.original} />
        </details>
      ),
    }),
  ],
});
