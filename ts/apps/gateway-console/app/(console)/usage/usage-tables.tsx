// SPDX-License-Identifier: Apache-2.0
//
// The tables of the Usage page (SMA-1149). CLIENT module: a definition of a table holds functions, so
// it cannot cross from a server component. Each table gets its rows only. No column sorts, because a
// breakdown can be cut.
'use client';

import type { ReactElement } from 'react';
import { DataTable, defineDataTable, type DataTableDefinition } from '@paigasus/ui/data-table';
import { Estimated, Name } from './cells';
import { formatCount } from './format';
import { visibleName } from './names';
import type { BreakdownRowView } from './view';

type Row = BreakdownRowView;

const rowId = (row: Row): string => row.rowId;

const name = (row: Row): ReactElement => <Name text={row.name} mark={row.mark} />;

const NAME_OPTIONS = { rowHeader: true, cell: ({ row }: { row: { original: Row } }) => name(row.original) } as const;

const tokens = (row: Row): ReactElement => (
  <>
    {formatCount(row.totals.tokens)}
    {row.totals.estimated > 0 ? <Estimated /> : null}
  </>
);

const modelTable = defineDataTable<Row>({
  rowId,
  columns: (col) => [
    col.accessor('name', { header: 'Model', ...NAME_OPTIONS }),
    col.accessor((row) => row.totals.requests, { id: 'requests', header: 'Requests', align: 'end', cell: ({ row }) => formatCount(row.original.totals.requests) }),
    col.accessor((row) => row.totals.failed, { id: 'failed', header: 'Failed', align: 'end', cell: ({ row }) => formatCount(row.original.totals.failed) }),
    col.accessor((row) => row.totals.refused, { id: 'refused', header: 'Refused', align: 'end', cell: ({ row }) => formatCount(row.original.totals.refused) }),
    col.accessor((row) => row.totals.input, { id: 'input', header: 'Input', align: 'end', cell: ({ row }) => formatCount(row.original.totals.input) }),
    col.accessor((row) => row.totals.output, { id: 'output', header: 'Output', align: 'end', cell: ({ row }) => formatCount(row.original.totals.output) }),
    col.accessor((row) => row.totals.cacheRead, { id: 'cacheRead', header: 'Cache read', align: 'end', cell: ({ row }) => formatCount(row.original.totals.cacheRead) }),
    col.accessor((row) => row.totals.cacheWrite, { id: 'cacheWrite', header: 'Cache write', align: 'end', cell: ({ row }) => formatCount(row.original.totals.cacheWrite) }),
    col.accessor((row) => row.totals.estimated, { id: 'estimated', header: 'Estimated', align: 'end', cell: ({ row }) => formatCount(row.original.totals.estimated) }),
  ],
});

const keyTable = defineDataTable<Row>({
  rowId,
  columns: (col) => [
    col.accessor('name', { header: 'Service account', ...NAME_OPTIONS }),
    col.accessor('keyPrefix', { header: 'Key prefix', cell: ({ row }) => <bdi className="whitespace-nowrap">{visibleName(row.original.keyPrefix)}</bdi> }),
    col.accessor((row) => row.totals.requests, { id: 'requests', header: 'Requests', align: 'end', cell: ({ row }) => formatCount(row.original.totals.requests) }),
    col.accessor((row) => row.totals.tokens, { id: 'tokens', header: 'Tokens', align: 'end', cell: ({ row }) => formatCount(row.original.totals.tokens) }),
    col.accessor((row) => row.totals.estimated, { id: 'estimated', header: 'Estimated', align: 'end', cell: ({ row }) => formatCount(row.original.totals.estimated) }),
  ],
});

const nodeTable = defineDataTable<Row>({
  rowId,
  columns: (col) => [
    col.accessor('name', { header: 'Name', ...NAME_OPTIONS }),
    col.accessor((row) => row.totals.requests, { id: 'requests', header: 'Requests', align: 'end', cell: ({ row }) => formatCount(row.original.totals.requests) }),
    col.accessor((row) => row.totals.tokens, { id: 'tokens', header: 'Tokens', align: 'end', cell: ({ row }) => tokens(row.original) }),
  ],
});

type TableProps = { readonly label: string; readonly rows: readonly Row[] };

function breakdownTable(table: DataTableDefinition<Row, undefined>): (props: TableProps) => ReactElement {
  return function Breakdown({ label, rows }: TableProps): ReactElement {
    return <DataTable table={table} rows={rows} label={label} mode={{ kind: 'complete', truncated: true }} />;
  };
}

export const ModelTable = breakdownTable(modelTable);
export const KeyTable = breakdownTable(keyTable);
/** The tables by team and by project. */
export const NodeTable = breakdownTable(nodeTable);
