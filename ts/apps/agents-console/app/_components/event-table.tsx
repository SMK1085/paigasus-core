// SPDX-License-Identifier: Apache-2.0
//
// The events of one inbox as a table. An event has no body here: the body is on the page of the event.
// The type and the source come from the sender of the event, so they are React text children.
import type { ReactElement } from 'react';
import { Badge, Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { eventPath } from '../../lib/nav';
import type { EventSummaryView, TimeView } from '../../lib/operator-view';
import { Untrusted } from './untrusted';

export function Time({ value }: { readonly value: TimeView }): ReactElement | null {
  return value === null ? null : <time dateTime={value.iso}>{value.text}</time>;
}

const STATUS_TEXT = { pending: 'Pending', done: 'Done', dead: 'Dead', unknown: 'Unknown' } as const;

export function EventTable({
  orgId,
  inboxId,
  events,
  labels,
}: {
  readonly orgId: string;
  readonly inboxId: string;
  readonly events: readonly EventSummaryView[];
  readonly labels: ReadonlyMap<string, string>;
}): ReactElement {
  return (
    <Table data-testid="event-table">
      <caption className="sr-only">Events of the inbox</caption>
      <TableHeader>
        <TableRow>
          <TableHead>Received</TableHead>
          <TableHead>Type</TableHead>
          <TableHead>Source</TableHead>
          <TableHead>Status</TableHead>
          <TableHead>Attempts</TableHead>
          <TableHead>Replays</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {events.map((event) => (
          <TableRow key={event.eventId}>
            <TableCell>
              <Link prefetch={false} href={eventPath(orgId, inboxId, event.eventId.toLowerCase())}>
                {event.receivedAt === null ? 'Event' : <Time value={event.receivedAt} />}
              </Link>
            </TableCell>
            <TableCell className="min-w-32 wrap-anywhere">
              <Untrusted>{event.type}</Untrusted>
            </TableCell>
            <TableCell className="min-w-32 wrap-anywhere">
              <Untrusted>{event.source}</Untrusted>
            </TableCell>
            <TableCell>
              {STATUS_TEXT[event.status]}
              {event.deadReason === null ? null : <span data-testid="dead-reason"> ({event.deadReason})</span>}
              {event.waitingOnApproval ? (
                <>
                  {' '}
                  <Badge tone="warning">Waits for an approval</Badge>
                </>
              ) : null}
            </TableCell>
            <TableCell>{String(event.attempts)}</TableCell>
            <TableCell data-testid="replays">
              {String(event.replayCount)}
              {event.replayedAt === null ? null : (
                <>
                  {' '}
                  (last <Time value={event.replayedAt} />
                  {event.replayedBy === '' ? '' : ` by ${labels.get(event.replayedBy) ?? event.replayedBy}`})
                </>
              )}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
