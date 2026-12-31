// SPDX-License-Identifier: Apache-2.0
//
// The tables of the Spend page (SMA-1150). CLIENT module, as usage-tables.tsx is. Each table gets its
// rows only. No column sorts, because a breakdown can be cut.
'use client';

import type { ReactElement } from 'react';
import { DataTable, defineDataTable, type ColumnHelper, type DataTableDefinition } from '@paigasus/ui/data-table';
import { Estimated, Name } from './cells';
import { formatCount, spendText } from './format';
import { visibleName } from './names';
import type { BreakdownRowView } from './view';

type Row = BreakdownRowView;

const rowId = (row: Row): string => row.rowId;

const name = (col: ColumnHelper<Row, undefined>, header: string) => col.accessor('name', { header, rowHeader: true, cell: ({ row }) => <Name text={row.original.name} mark={row.original.mark} /> });

/** The spend, with "est." when a part of it comes from estimated requests. */
const spend = (row: Row): ReactElement => (
  <>
    {spendText(row.totals)}
    {row.totals.estimated > 0 && row.totals.costUsd !== null ? <Estimated /> : null}
  </>
);

const numbers = (col: ColumnHelper<Row, undefined>) => [
  col.accessor((row) => row.totals.costUsd, { id: 'spend', header: 'Spend', align: 'end', cell: ({ row }) => spend(row.original) }),
  col.accessor((row) => row.totals.requests, { id: 'requests', header: 'Requests', align: 'end', cell: ({ row }) => formatCount(row.original.totals.requests) }),
  col.accessor((row) => row.totals.noPrice, { id: 'noPrice', header: 'No price', align: 'end', cell: ({ row }) => formatCount(row.original.totals.noPrice) }),
];

const modelTable = defineDataTable<Row>({ rowId, columns: (col) => [name(col, 'Model'), ...numbers(col)] });

const keyTable = defineDataTable<Row>({
  rowId,
  columns: (col) => [
    name(col, 'Service account'),
    col.accessor('keyPrefix', { header: 'Key prefix', cell: ({ row }) => <bdi className="whitespace-nowrap">{visibleName(row.original.keyPrefix)}</bdi> }),
    ...numbers(col),
  ],
});

const nameTable = defineDataTable<Row>({ rowId, columns: (col) => [name(col, 'Name'), ...numbers(col)] });

type TableProps = { readonly label: string; readonly rows: readonly Row[] };

function breakdownTable(table: DataTableDefinition<Row, undefined>): (props: TableProps) => ReactElement {
  return function Breakdown({ label, rows }: TableProps): ReactElement {
    return <DataTable table={table} rows={rows} label={label} mode={{ kind: 'complete', truncated: true }} />;
  };
}

export const SpendModelTable = breakdownTable(modelTable);
export const SpendKeyTable = breakdownTable(keyTable);
/** The tables by team, by project and by user. */
export const SpendNameTable = breakdownTable(nameTable);
