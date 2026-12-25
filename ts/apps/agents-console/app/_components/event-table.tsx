// SPDX-License-Identifier: Apache-2.0
//
// The events of one inbox as a table. An event has no body here: the body is on the page of the event.
// The type and the source come from the sender of the event, so they are React text children.
// A server component: it passes the Server Actions to the client ReplayButton (SMA-976).
import type { ReactElement } from 'react';
import { Badge, Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { eventProgressAction, replayEventAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import { eventPath, inboxPath } from '../../lib/nav';
import type { EventSummaryView, TimeView } from '../../lib/operator-view';
import { ReplayButton } from './replay-button';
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
  replay,
  reloadHref,
}: {
  readonly orgId: string;
  readonly inboxId: string;
  readonly events: readonly EventSummaryView[];
  readonly labels: ReadonlyMap<string, string>;
  /**
   * What the Replay button of a dead event needs. The host decides on access: `owner` only chooses what the page offers.
   * `canApprove`: the host says that the caller can decide an approval. Without it, the progress shows no link to the approvals.
   */
  readonly replay: { readonly inboxPrn: string; readonly owner: boolean; readonly archived: boolean; readonly canApprove: boolean };
  /** The link to this very page, with its page token, for the Reload links of the replay. */
  readonly reloadHref: string;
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
          <TableHead>Action</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {events.map((event) => (
          <TableRow key={event.eventId}>
            <TableCell id={`event-received-${event.eventId}`}>
              <Link prefetch={false} href={eventPath(orgId, inboxId, event.eventId.toLowerCase())}>
                {event.receivedAt === null ? 'Event' : <Time value={event.receivedAt} />}
              </Link>
            </TableCell>
            <TableCell id={`event-type-${event.eventId}`} className="min-w-32 wrap-anywhere">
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
            <TableCell className="min-w-40">
              {event.status === 'dead' ? (
                <ReplayButton
                  replayAction={replayEventAction}
                  progressAction={eventProgressAction}
                  key={`${event.eventId}:${String(event.replayCount)}:${event.status}`}
                  inboxPrn={replay.inboxPrn}
                  eventId={event.eventId.toLowerCase()}
                  screened={event.screened}
                  owner={replay.owner}
                  archived={replay.archived}
                  approvalsHref={replay.canApprove ? `${inboxPath(orgId, inboxId)}?tab=approvals` : null}
                  reloadHref={reloadHref}
                  openEventHref={eventPath(orgId, inboxId, event.eventId)}
                  describedBy={`event-type-${event.eventId} event-received-${event.eventId}`}
                  eventType={event.type}
                  receivedAt={event.receivedAt}
                />
              ) : null}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
