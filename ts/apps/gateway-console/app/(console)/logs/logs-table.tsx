// SPDX-License-Identifier: Apache-2.0
//
// The table of the logs page (SMA-1162). CLIENT module, as usage-tables.tsx is: it gets plain rows. The
// order is fixed, newest first, because the server pages the list. So no header sorts.
'use client';

import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { Badge, DateTime, TruncatedText, type BadgeTone, type PagerProps } from '@paigasus/ui';
import { DataTable, defineDataTable } from '@paigasus/ui/data-table';
import { Estimated } from '../usage/cells';
import { formatCount } from '../usage/format';
import { visibleName } from '../usage/names';
import { LOGS_COPY, RESULT_TEXT } from './copy';
import { formatDuration, type LogRowView } from './view';

type Context = { readonly own: boolean; readonly mark: boolean };

/** The text takes the width of its column, and no more. */
const FILL = 'block max-w-full';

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

/** The time is the row header and the link to the record. No prefetch: a record page costs a call. */
function Time({ row }: { readonly row: LogRowView }): ReactElement {
  return (
    <ZoneLink href={row.href} prefetch={false} className="underline">
      <DateTime value={row.at} seconds zone={false} />
    </ZoneLink>
  );
}

/** A value and its mark `est.`. The mark goes below the value in a narrow window. */
function Value({ text, estimated }: { readonly text: string; readonly estimated: boolean }): ReactElement {
  return (
    <>
      <span className="whitespace-nowrap">{text}</span>
      {estimated ? (
        <span className="max-2xl:block">
          <Estimated />
        </span>
      ) : null}
    </>
  );
}

function Tokens({ value, estimated }: { readonly value: number | null; readonly estimated: boolean }): ReactElement {
  if (value === null) return <>–</>;
  return <Value text={formatCount(value)} estimated={estimated} />;
}

function Caller({ caller }: { readonly caller: LogRowView['caller'] }): ReactElement | null {
  if (caller === null) return null;
  return (
    <>
      <TruncatedText text={visibleName(caller.name)} className={FILL} />
      {caller.keyPrefix === null ? null : <bdi className="text-muted-foreground block text-xs">{visibleName(caller.keyPrefix)}</bdi>}
    </>
  );
}

// A name column shares the free width: `max-w-0` keeps a long name out of the width of the table, and
// the name is then cut. Each value stays on one line. Below 1536 px the mark `est.` goes below its value.
// So the table fits a window of about 1150 px, and a narrower window scrolls it to the side. The cell of
// the time is never cut, and it identifies the row.
const shared = (width: string) => (): { readonly className: string } => ({ className: `max-w-0 ${width}` });

const table = defineDataTable<LogRowView, Context>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('at', { header: 'Time (UTC)', nowrap: true, rowHeader: true, cell: ({ row }) => <Time row={row.original} /> }),
    col.accessor('result', { header: 'Result', nowrap: true, cell: ({ row }) => <Result row={row.original} /> }),
    col.accessor('model', {
      header: 'Model',
      nowrap: true,
      cellProps: shared('w-[12%] min-w-18'),
      cell: ({ row, context }) => (
        <>
          <TruncatedText text={visibleName(row.original.model)} className={FILL} />
          {/* A second line, so that the mark takes no width from the name. */}
          {row.original.system && context.mark ? <span className="text-muted-foreground block text-xs">system</span> : null}
        </>
      ),
    }),
    col.accessor((row) => row.caller?.name ?? '', { id: 'caller', header: 'Caller', nowrap: true, cellProps: shared('w-[14%] min-w-28'), cell: ({ row }) => <Caller caller={row.original.caller} /> }),
    col.accessor((row) => row.place ?? '', {
      id: 'place',
      header: 'Project',
      nowrap: true,
      cellProps: shared('w-[14%] min-w-16'),
      cell: ({ row }) => (row.original.place === null ? '–' : <TruncatedText text={visibleName(row.original.place)} className={FILL} />),
    }),
    col.accessor((row) => row.inputTokens, {
      id: 'input',
      header: 'Input tokens',
      align: 'end',
      cell: ({ row }) => <Tokens value={row.original.inputTokens} estimated={row.original.estimated} />,
    }),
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
      cell: ({ row }) => <Value text={row.original.cost.text} estimated={row.original.cost.estimated} />,
    }),
    col.accessor((row) => row.durationMs, { id: 'duration', header: 'Duration', nowrap: true, align: 'end', cell: ({ row }) => formatDuration(row.original.durationMs) }),
  ],
  rowProps: () => ({ 'data-testid': 'log-row' }),
  columnVisible: (column, context) => column !== 'caller' || !context.own,
});

/** `mark`: false when each row is a system call, and the line above the table says so. */
export function LogsTable({
  rows,
  pager,
  own,
  mark = true,
}: {
  readonly rows: readonly LogRowView[];
  readonly pager: PagerProps | null;
  readonly own: boolean;
  readonly mark?: boolean;
}): ReactElement {
  return <DataTable table={table} rows={rows} context={{ own, mark }} label={LOGS_COPY.tableLabel} mode={{ kind: 'server', pager }} />;
}
