// SPDX-License-Identifier: Apache-2.0
//
// The events of one inbox as a table. An event has no body here: the body is on the page of the event.
// A server component: it makes each href, and it passes the Server Actions to the client table (SMA-976).
// The definition of the table is in `event-table-definition.tsx`.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { eventProgressAction, replayEventAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import { eventPath, inboxPath } from '../../lib/nav';
import type { EventSummaryView } from '../../lib/operator-view';
import { eventsTable, type EventTableRow } from './event-table-definition';

/** The person of the last replay, or `null` when there was no replay or the host gives no person. */
function replayedByLabel(event: EventSummaryView, labels: ReadonlyMap<string, string>): string | null {
  if (event.replayedAt === null || event.replayedBy === '') return null;
  return labels.get(event.replayedBy) ?? event.replayedBy;
}

function rowOf(orgId: string, inboxId: string, event: EventSummaryView, labels: ReadonlyMap<string, string>): EventTableRow {
  return {
    eventId: event.eventId,
    href: eventPath(orgId, inboxId, event.eventId.toLowerCase()),
    openEventHref: eventPath(orgId, inboxId, event.eventId),
    type: event.type,
    source: event.source,
    receivedAt: event.receivedAt,
    status: event.status,
    attempts: event.attempts,
    deadReason: event.deadReason,
    screened: event.screened,
    waitingOnApproval: event.waitingOnApproval,
    replayCount: event.replayCount,
    replayedAt: event.replayedAt,
    replayedByLabel: replayedByLabel(event, labels),
  };
}

export function EventTable({
  orgId,
  inboxId,
  events,
  labels,
  replay,
  reloadHref,
  pager = null,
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
  readonly pager?: PagerProps | null;
}): ReactElement {
  return (
    <DataTable
      table={eventsTable}
      rows={events.map((event) => rowOf(orgId, inboxId, event, labels))}
      context={{
        replayAction: replayEventAction,
        progressAction: eventProgressAction,
        inboxPrn: replay.inboxPrn,
        owner: replay.owner,
        archived: replay.archived,
        approvalsHref: replay.canApprove ? `${inboxPath(orgId, inboxId)}?tab=approvals` : null,
        reloadHref,
      }}
      label="Events of the inbox"
      mode={{ kind: 'server', pager }}
      empty={{ title: 'No event has this status.', headingLevel: 3 }}
      data-testid="event-table"
    />
  );
}
