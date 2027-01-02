// SPDX-License-Identifier: Apache-2.0
//
// The definitions of the two tables of the framework card (SMA-1054): the evidence and the earlier detected
// values. A name, a version, a rule and a value can come from the agent side: they are plain text, and
// nothing here makes a link or HTML from them.
'use client';

import { DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { Untrusted } from './untrusted';

export type EvidenceTableRow = {
  /** The place in the list: a report can hold two equal items. */
  readonly id: string;
  readonly signal: string;
  readonly rule: string;
  readonly value: string;
  readonly time: string | null;
};

export type FrameworkHistoryTableRow = {
  readonly id: string;
  readonly name: string;
  /** Empty when it is not known. */
  readonly version: string;
  readonly confidence: string;
  readonly first: string | null;
  readonly last: string | null;
};

const AGENT_TEXT = () => ({ className: 'min-w-32 wrap-anywhere' });

export const evidenceTable = defineDataTable<EvidenceTableRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('signal', { header: 'Signal' }),
    col.accessor('rule', { header: 'Rule', cellProps: AGENT_TEXT, cell: ({ row }) => <Untrusted>{row.original.rule}</Untrusted> }),
    col.accessor('value', { header: 'Value', cellProps: AGENT_TEXT, cell: ({ row }) => (row.original.value === '' ? 'None' : <Untrusted>{row.original.value}</Untrusted>) }),
    col.accessor('time', { header: 'Time', cell: ({ row }) => <DateTime value={row.original.time} /> }),
  ],
});

export const frameworkHistoryTable = defineDataTable<FrameworkHistoryTableRow>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('name', { header: 'Framework', cellProps: AGENT_TEXT, cell: ({ row }) => <Untrusted>{row.original.name}</Untrusted> }),
    col.accessor('version', { header: 'Version', cellProps: AGENT_TEXT, cell: ({ row }) => (row.original.version === '' ? 'Not known' : <Untrusted>{row.original.version}</Untrusted>) }),
    col.accessor('confidence', { header: 'Confidence' }),
    col.accessor('first', { header: 'First reported', cell: ({ row }) => <DateTime value={row.original.first} /> }),
    col.accessor('last', { header: 'Last reported', cell: ({ row }) => <DateTime value={row.original.last} /> }),
  ],
});
