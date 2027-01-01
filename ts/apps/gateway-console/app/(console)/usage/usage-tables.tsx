// SPDX-License-Identifier: Apache-2.0
//
// The tables of the Usage page (SMA-1149). CLIENT module: a definition of a table holds functions, so
// it cannot cross from a server component. Each table gets its rows only. No column sorts, because a
// breakdown can be cut.
'use client';

import type { ReactElement, ReactNode } from 'react';
import { DataTable, defineDataTable, type ColumnHelper, type DataTableDefinition } from '@paigasus/ui/data-table';
import type { RowLinks } from '../logs/links';
import { Estimated, Name, nameCell } from './cells';
import { formatCount } from './format';
import { visibleName } from './names';
import type { BreakdownRowView } from './view';

type Row = BreakdownRowView;
type Context = { readonly links: RowLinks };

const rowId = (row: Row): string => row.rowId;

const nameColumn = (col: ColumnHelper<Row, Context>, header: string) =>
  col.accessor('name', {
    header,
    rowHeader: true,
    nowrap: 'cells',
    cellProps: nameCell,
    cell: ({ row, context }) => <Name text={row.original.name} mark={row.original.mark} href={context.links[row.original.rowId]} />,
  });

/** A number column: one line, at the right, and never cut. */
const numberColumn = (col: ColumnHelper<Row, Context>, id: string, header: string, value: (row: Row) => number, cell: (row: Row) => ReactNode = (row) => formatCount(value(row))) =>
  col.accessor(value, { id, header, align: 'end', nowrap: 'cells', cell: ({ row }) => cell(row.original) });

const keyPrefixColumn = (col: ColumnHelper<Row, Context>) => col.accessor('keyPrefix', { header: 'Key prefix', nowrap: 'cells', cell: ({ row }) => <bdi>{visibleName(row.original.keyPrefix)}</bdi> });

const tokens = (row: Row): ReactElement => (
  <>
    {formatCount(row.totals.tokens)}
    {row.totals.estimated > 0 ? <Estimated /> : null}
  </>
);

const modelTable = defineDataTable<Row, Context>({
  rowId,
  columns: (col) => [
    nameColumn(col, 'Model'),
    numberColumn(col, 'requests', 'Requests', (row) => row.totals.requests),
    numberColumn(col, 'failed', 'Failed', (row) => row.totals.failed),
    numberColumn(col, 'refused', 'Refused', (row) => row.totals.refused),
    numberColumn(col, 'input', 'Input', (row) => row.totals.input),
    numberColumn(col, 'output', 'Output', (row) => row.totals.output),
    numberColumn(col, 'cacheRead', 'Cache read', (row) => row.totals.cacheRead),
    numberColumn(col, 'cacheWrite', 'Cache write', (row) => row.totals.cacheWrite),
    numberColumn(col, 'estimated', 'Estimated', (row) => row.totals.estimated),
  ],
});

const keyTable = defineDataTable<Row, Context>({
  rowId,
  columns: (col) => [
    nameColumn(col, 'Service account'),
    keyPrefixColumn(col),
    numberColumn(col, 'requests', 'Requests', (row) => row.totals.requests),
    numberColumn(col, 'tokens', 'Tokens', (row) => row.totals.tokens),
    numberColumn(col, 'estimated', 'Estimated', (row) => row.totals.estimated),
  ],
});

const nodeTable = defineDataTable<Row, Context>({
  rowId,
  columns: (col) => [nameColumn(col, 'Name'), numberColumn(col, 'requests', 'Requests', (row) => row.totals.requests), numberColumn(col, 'tokens', 'Tokens', (row) => row.totals.tokens, tokens)],
});

type TableProps = { readonly label: string; readonly rows: readonly Row[]; readonly links: RowLinks };

function breakdownTable(table: DataTableDefinition<Row, Context>): (props: TableProps) => ReactElement {
  return function Breakdown({ label, rows, links }: TableProps): ReactElement {
    return <DataTable table={table} rows={rows} context={{ links }} label={label} mode={{ kind: 'complete', truncated: true }} />;
  };
}

export const ModelTable = breakdownTable(modelTable);
export const KeyTable = breakdownTable(keyTable);
/** The tables by team and by project. */
export const NodeTable = breakdownTable(nodeTable);
