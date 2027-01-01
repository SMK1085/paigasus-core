// SPDX-License-Identifier: Apache-2.0
//
// The tables of the Spend page (SMA-1150). CLIENT module, as usage-tables.tsx is. Each table gets its
// rows only. No column sorts, because a breakdown can be cut.
'use client';

import type { ReactElement } from 'react';
import { DataTable, defineDataTable, type ColumnHelper, type DataTableDefinition } from '@paigasus/ui/data-table';
import type { RowLinks } from '../logs/links';
import { Estimated, Name, nameCell } from './cells';
import { formatCount, hasEstimatedSpend, spendText } from './format';
import { visibleName } from './names';
import type { BreakdownRowView } from './view';

type Row = BreakdownRowView;
type Context = { readonly links: RowLinks };

const rowId = (row: Row): string => row.rowId;

const name = (col: ColumnHelper<Row, Context>, header: string) =>
  col.accessor('name', {
    header,
    rowHeader: true,
    nowrap: 'cells',
    cellProps: nameCell,
    cell: ({ row, context }) => <Name text={row.original.name} mark={row.original.mark} href={context.links[row.original.rowId]} />,
  });

/** The spend, with "est." when a part of it comes from estimated requests. */
const spend = (row: Row): ReactElement => (
  <>
    {spendText(row.totals)}
    {hasEstimatedSpend(row.totals) ? <Estimated /> : null}
  </>
);

const numbers = (col: ColumnHelper<Row, Context>) => [
  col.accessor((row) => row.totals.costUsd, { id: 'spend', header: 'Spend', align: 'end', nowrap: 'cells', cell: ({ row }) => spend(row.original) }),
  col.accessor((row) => row.totals.requests, { id: 'requests', header: 'Requests', align: 'end', nowrap: 'cells', cell: ({ row }) => formatCount(row.original.totals.requests) }),
  col.accessor((row) => row.totals.noPrice, { id: 'noPrice', header: 'No price', align: 'end', nowrap: 'cells', cell: ({ row }) => formatCount(row.original.totals.noPrice) }),
];

const modelTable = defineDataTable<Row, Context>({ rowId, columns: (col) => [name(col, 'Model'), ...numbers(col)] });

const keyTable = defineDataTable<Row, Context>({
  rowId,
  columns: (col) => [
    name(col, 'Service account'),
    col.accessor('keyPrefix', { header: 'Key prefix', nowrap: 'cells', cell: ({ row }) => <bdi>{visibleName(row.original.keyPrefix)}</bdi> }),
    ...numbers(col),
  ],
});

const nameTable = defineDataTable<Row, Context>({ rowId, columns: (col) => [name(col, 'Name'), ...numbers(col)] });

type TableProps = { readonly label: string; readonly rows: readonly Row[]; readonly links?: RowLinks | undefined };

function breakdownTable(table: DataTableDefinition<Row, Context>): (props: TableProps) => ReactElement {
  return function Breakdown({ label, rows, links = {} }: TableProps): ReactElement {
    return <DataTable table={table} rows={rows} context={{ links }} label={label} mode={{ kind: 'complete', truncated: true }} />;
  };
}

export const SpendModelTable = breakdownTable(modelTable);
export const SpendKeyTable = breakdownTable(keyTable);
/** The tables by team, by project and by user. */
export const SpendNameTable = breakdownTable(nameTable);
