// SPDX-License-Identifier: Apache-2.0
//
// The definition of the event table (SMA-1136). `event-table.tsx` makes the rows and the context. The type
// and the source come from the sender of the event, so they are React text children. This module imports no
// Server Action: the server component passes the actions in the context (SMA-976).
'use client';

import type { ReactElement } from 'react';
import { Badge, Link } from '@paigasus/ui';
import { defineDataTable, type CellArgs } from '@paigasus/ui/data-table';
import type { EventStatusName, TimeView } from '../../lib/operator-view';
import { ReplayButton, type ReplayButtonProps } from './replay-button';
import { Time } from './time';
import { Untrusted } from './untrusted';

export type EventTableRow = {
  readonly eventId: string;
  /** The page of the event, with the lower-case id. */
  readonly href: string;
  /** The same page for the replay, with the id as the host sent it. */
  readonly openEventHref: string;
  readonly type: string;
  readonly source: string;
  readonly receivedAt: TimeView;
  readonly status: EventStatusName;
  readonly attempts: number;
  readonly deadReason: string | null;
  readonly screened: boolean;
  readonly waitingOnApproval: boolean;
  readonly replayCount: number;
  readonly replayedAt: TimeView;
  /** `null`: there was no replay, or the host gives no person. */
  readonly replayedByLabel: string | null;
};

export type EventTableContext = Pick<ReplayButtonProps, 'replayAction' | 'progressAction' | 'inboxPrn' | 'owner' | 'archived' | 'approvalsHref' | 'reloadHref'>;

const STATUS_TEXT = { pending: 'Pending', done: 'Done', dead: 'Dead', unknown: 'Unknown' } as const;

/**
 * The "Action" cell. The layer makes a component from this function, and the button is its only child. The
 * `key` must stay on the root element of the cell: a changed key then mounts a new button with a new state.
 * A wrapper element around the button would keep the old state.
 */
export function replayCell({ row, context }: CellArgs<EventTableRow, EventTableContext, undefined>): ReactElement<ReplayButtonProps> | null {
  const event = row.original;
  if (event.status !== 'dead') return null;
  return (
    <ReplayButton
      key={`${event.eventId}:${String(event.replayCount)}:${event.status}`}
      replayAction={context.replayAction}
      progressAction={context.progressAction}
      inboxPrn={context.inboxPrn}
      eventId={event.eventId.toLowerCase()}
      screened={event.screened}
      owner={context.owner}
      archived={context.archived}
      approvalsHref={context.approvalsHref}
      reloadHref={context.reloadHref}
      openEventHref={event.openEventHref}
      describedBy={`event-type-${event.eventId} event-received-${event.eventId}`}
      eventType={event.type}
      receivedAt={event.receivedAt}
    />
  );
}

export const eventsTable = defineDataTable<EventTableRow, EventTableContext>({
  rowId: (row) => row.eventId,
  columns: (col) => [
    col.accessor('receivedAt', {
      header: 'Received',
      cellProps: (row) => ({ id: `event-received-${row.eventId}` }),
      cell: ({ row }) => (
        <Link prefetch={false} href={row.original.href}>
          {row.original.receivedAt === null ? 'Event' : <Time value={row.original.receivedAt} />}
        </Link>
      ),
    }),
    col.accessor('type', {
      header: 'Type',
      cellProps: (row) => ({ id: `event-type-${row.eventId}`, className: 'min-w-32 wrap-anywhere' }),
      cell: ({ row }) => <Untrusted>{row.original.type}</Untrusted>,
    }),
    col.accessor('source', {
      header: 'Source',
      cellProps: () => ({ className: 'min-w-32 wrap-anywhere' }),
      cell: ({ row }) => <Untrusted>{row.original.source}</Untrusted>,
    }),
    col.accessor('status', {
      header: 'Status',
      cell: ({ row }) => (
        <>
          {STATUS_TEXT[row.original.status]}
          {row.original.deadReason === null ? null : <span data-testid="dead-reason"> ({row.original.deadReason})</span>}
          {row.original.waitingOnApproval ? (
            <>
              {' '}
              <Badge tone="warning">Waits for an approval</Badge>
            </>
          ) : null}
        </>
      ),
    }),
    col.accessor('attempts', { header: 'Attempts' }),
    col.accessor('replayCount', {
      header: 'Replays',
      cellProps: () => ({ 'data-testid': 'replays' }),
      cell: ({ row }) => (
        <>
          {String(row.original.replayCount)}
          {row.original.replayedAt === null ? null : (
            <>
              {' '}
              (last <Time value={row.original.replayedAt} />
              {row.original.replayedByLabel === null ? '' : ` by ${row.original.replayedByLabel}`})
            </>
          )}
        </>
      ),
    }),
    col.display({ id: 'action', header: 'Action', cellProps: () => ({ className: 'min-w-40' }), cell: replayCell }),
  ],
});
