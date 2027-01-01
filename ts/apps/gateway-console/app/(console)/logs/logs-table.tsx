// SPDX-License-Identifier: Apache-2.0
//
// The table of the logs page (SMA-1162). CLIENT module, as usage-tables.tsx is: it gets plain rows. The
// order is fixed, newest first, because the server pages the list. So no header sorts.
'use client';

import type { ReactElement } from 'react';
import { Badge, DateTime, type BadgeTone, type PagerProps } from '@paigasus/ui';
import { DataTable, defineDataTable } from '@paigasus/ui/data-table';
import { Estimated, Name } from '../usage/cells';
import { formatCount } from '../usage/format';
import { visibleName } from '../usage/names';
import { LOGS_COPY, RESULT_TEXT } from './copy';
import { formatDuration, type LogRowView } from './view';

type Context = { readonly own: boolean };

const TONES: Readonly<Record<LogRowView['result'], BadgeTone>> = {
  succeeded: 'neutral',
  'upstream-error': 'warning',
  'gateway-error': 'warning',
  refused: 'warning',
  cancelled: 'muted',
  unknown: 'muted',
};

/** The text names the result, so the color is not the only sign. */
function Result({ row }: { readonly row: LogRowView }): ReactElement {
  return (
    <Badge tone={TONES[row.result]} className="whitespace-nowrap">
      {row.result === 'unknown' ? 'Unknown' : RESULT_TEXT[row.result]}
      {row.httpStatus === null ? null : ` ${String(row.httpStatus)}`}
    </Badge>
  );
}

function Tokens({ value, estimated }: { readonly value: number | null; readonly estimated: boolean }): ReactElement {
  if (value === null) return <>–</>;
  return (
    <>
      {formatCount(value)}
      {estimated ? <Estimated /> : null}
    </>
  );
}

function Caller({ caller }: { readonly caller: LogRowView['caller'] }): ReactElement | null {
  if (caller === null) return null;
  return (
    <>
      <Name text={caller.name} />
      {caller.keyPrefix === null ? null : <bdi className="text-muted-foreground ml-2 whitespace-nowrap text-xs">{visibleName(caller.keyPrefix)}</bdi>}
    </>
  );
}

const table = defineDataTable<LogRowView, Context>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('at', { header: 'Time', rowHeader: true, cell: ({ row }) => <DateTime value={row.original.at} seconds className="whitespace-nowrap" /> }),
    col.accessor('result', { header: 'Result', cell: ({ row }) => <Result row={row.original} /> }),
    col.accessor('model', { header: 'Model', cell: ({ row }) => <Name text={row.original.model} mark={row.original.system ? 'system' : null} /> }),
    col.accessor((row) => row.caller?.name ?? '', { id: 'caller', header: 'Caller', cell: ({ row }) => <Caller caller={row.original.caller} /> }),
    col.accessor((row) => row.place ?? '', { id: 'place', header: 'Project', cell: ({ row }) => (row.original.place === null ? '–' : <Name text={row.original.place} />) }),
    col.accessor((row) => row.inputTokens, { id: 'input', header: 'Input tokens', align: 'end', cell: ({ row }) => <Tokens value={row.original.inputTokens} estimated={row.original.estimated} /> }),
    col.accessor((row) => row.outputTokens, {
      id: 'output',
      header: 'Output tokens',
      align: 'end',
      cell: ({ row }) => <Tokens value={row.original.outputTokens} estimated={row.original.estimated} />,
    }),
    col.accessor((row) => row.cost.text, {
      id: 'cost',
      header: 'Cost',
      align: 'end',
      cell: ({ row }) => (
        <span className="whitespace-nowrap">
          {row.original.cost.text}
          {row.original.cost.estimated ? <Estimated /> : null}
        </span>
      ),
    }),
    col.accessor((row) => row.durationMs, {
      id: 'duration',
      header: 'Duration',
      align: 'end',
      cell: ({ row }) => <span className="whitespace-nowrap">{formatDuration(row.original.durationMs)}</span>,
    }),
  ],
  rowProps: () => ({ 'data-testid': 'log-row' }),
  columnVisible: (column, context) => column !== 'caller' || !context.own,
});

export function LogsTable({ rows, pager, own }: { readonly rows: readonly LogRowView[]; readonly pager: PagerProps | null; readonly own: boolean }): ReactElement {
  return <DataTable table={table} rows={rows} context={{ own }} label={LOGS_COPY.tableLabel} mode={{ kind: 'server', pager }} />;
}
