// SPDX-License-Identifier: Apache-2.0
//
// The table of the logs page (SMA-1162). CLIENT module, as usage-tables.tsx is: it gets plain rows. The
// order is fixed, newest first, because the server pages the list. So no header sorts.
'use client';

import type { ReactElement } from 'react';
import { Badge, DateTime, TruncatedText, type BadgeTone, type PagerProps } from '@paigasus/ui';
import { DataTable, defineDataTable } from '@paigasus/ui/data-table';
import { Estimated } from '../usage/cells';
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
    <Badge tone={TONES[row.result]}>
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
      <TruncatedText text={visibleName(caller.name)} className="max-w-48" />
      {caller.keyPrefix === null ? null : <bdi className="text-muted-foreground ml-2 text-xs">{visibleName(caller.keyPrefix)}</bdi>}
    </>
  );
}

// Each column is one line, so one request is one row. The names are cut, and a narrow window scrolls
// the table to the side.
const table = defineDataTable<LogRowView, Context>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('at', { header: 'Time', nowrap: true, rowHeader: true, cell: ({ row }) => <DateTime value={row.original.at} seconds /> }),
    col.accessor('result', { header: 'Result', nowrap: true, cell: ({ row }) => <Result row={row.original} /> }),
    col.accessor('model', {
      header: 'Model',
      nowrap: true,
      cell: ({ row }) => (
        <>
          <TruncatedText text={visibleName(row.original.model)} />
          {row.original.system ? <span className="text-muted-foreground ml-2 text-xs">system</span> : null}
        </>
      ),
    }),
    col.accessor((row) => row.caller?.name ?? '', { id: 'caller', header: 'Caller', nowrap: true, cell: ({ row }) => <Caller caller={row.original.caller} /> }),
    col.accessor((row) => row.place ?? '', {
      id: 'place',
      header: 'Project',
      nowrap: true,
      cell: ({ row }) => (row.original.place === null ? '–' : <TruncatedText text={visibleName(row.original.place)} className="max-w-48" />),
    }),
    col.accessor((row) => row.inputTokens, {
      id: 'input',
      header: 'Input tokens',
      nowrap: true,
      align: 'end',
      cell: ({ row }) => <Tokens value={row.original.inputTokens} estimated={row.original.estimated} />,
    }),
    col.accessor((row) => row.outputTokens, {
      id: 'output',
      header: 'Output tokens',
      nowrap: true,
      align: 'end',
      cell: ({ row }) => <Tokens value={row.original.outputTokens} estimated={row.original.estimated} />,
    }),
    col.accessor((row) => row.cost.text, {
      id: 'cost',
      header: 'Cost',
      nowrap: true,
      align: 'end',
      cell: ({ row }) => (
        <>
          {row.original.cost.text}
          {row.original.cost.estimated ? <Estimated /> : null}
        </>
      ),
    }),
    col.accessor((row) => row.durationMs, { id: 'duration', header: 'Duration', nowrap: true, align: 'end', cell: ({ row }) => formatDuration(row.original.durationMs) }),
  ],
  rowProps: () => ({ 'data-testid': 'log-row' }),
  columnVisible: (column, context) => column !== 'caller' || !context.own,
});

export function LogsTable({ rows, pager, own }: { readonly rows: readonly LogRowView[]; readonly pager: PagerProps | null; readonly own: boolean }): ReactElement {
  return <DataTable table={table} rows={rows} context={{ own }} label={LOGS_COPY.tableLabel} mode={{ kind: 'server', pager }} />;
}
