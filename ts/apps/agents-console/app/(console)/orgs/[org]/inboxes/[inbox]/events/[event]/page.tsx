// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/inboxes/[inbox]/events/[event]: one event with its runs.
//
// A path segment that is not a UUID is not found, with no call to the agent host. The event must belong
// to the inbox of the URL (load.ts). The body, the subject, the last error and the output and error of
// each run are private. For an admin the page shows "Only the owner can see this" for each of them, from
// the ACCESS value of the answer. An owner with an empty field sees "None". An owner whose answer has no
// content at all sees "Not available": the page does not show "None" for a value that it never got.
//
// The body of an event is untrusted text from outside. It is plain text in a <pre>: no HTML, no
// Markdown, no link. The host cuts a large body and says so: the page shows its note. A body that is not
// JSON shows as the host sent it.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid, switcherOrgs } from '@paigasus/console-core';
import { EmptyState, Link } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../../../_components/agents-unavailable';
import { Time } from '../../../../../../../_components/event-table';
import { OperationsNotConfigured } from '../../../../../../../_components/operations-not-configured';
import { PageError } from '../../../../../../../_components/page-error';
import { ReplayButton } from '../../../../../../../_components/replay-button';
import { BODY_CUT_NOTE, PrivateField } from '../../../../../../../_components/private-field';
import { RunFacts, RunPrivateFields } from '../../../../../../../_components/run-table';
import { Untrusted } from '../../../../../../../_components/untrusted';
import { AGENTS_BASE_PATH, eventPath, inboxPath, orgPath } from '../../../../../../../../lib/nav';
import { myScopes } from '../../../../../../../../lib/console';
import { inboxPrn } from '../../../../../../../../lib/inbox-prn';
import { EVENT_RUNS_MAX } from '../../../../../../../../lib/operator-view';
import { eventProgressAction, replayEventAction } from '../../actions';
import { loadEvent } from './load';

type Props = { params: Promise<{ org: string; inbox: string; event: string }> };

const STATUS_TEXT = { pending: 'Pending', done: 'Done', dead: 'Dead', unknown: 'Unknown' } as const;

export default async function EventPage({ params }: Props): Promise<ReactElement> {
  const { org, inbox, event } = await params;
  if (!isUuid(org) || !isUuid(inbox) || !isUuid(event)) notFound();
  const orgId = org.toLowerCase();
  const inboxId = inbox.toLowerCase();
  const eventId = event.toLowerCase();

  const [data, scopes] = await Promise.all([loadEvent({ orgId, inboxId, eventId }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();
  const orgName = switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;
  const base = [
    { label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` },
    { label: orgName, href: orgPath(orgId) },
  ];
  if (data.kind === 'unavailable' || data.kind === 'no-operations') {
    return (
      <ConsolePage crumbs={[...base, { label: 'Event' }]} className="gap-4" data-testid="event-page">
        {data.kind === 'unavailable' ? <AgentsUnavailable /> : <OperationsNotConfigured />}
      </ConsolePage>
    );
  }

  const { event: summary, access, content, runs, labels } = data;
  // An owner (or an admin of a service account) with no content in the answer: the value is not available, which is not "None".
  const state = access.privateState === 'visible' && content === null ? 'unknown' : access.privateState;
  return (
    <ConsolePage crumbs={[...base, { label: data.agentName, href: inboxPath(orgId, inboxId) }, { label: 'Event' }]} className="gap-6" data-testid="event-page">
      <h1 className="break-words text-2xl font-semibold">Event</h1>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm" data-testid="event-facts">
        <dt className="font-medium">Agent</dt>
        <dd className="min-w-0 break-words">
          <Untrusted>{data.agentName}</Untrusted>
        </dd>
        <dt className="font-medium">Principal</dt>
        <dd className="min-w-0 break-all">{labels.get(data.principalPrn) ?? data.principalPrn}</dd>
        <dt className="font-medium">Your access</dt>
        <dd data-testid="event-access">{access.label}</dd>
        <dt className="font-medium">Type</dt>
        <dd id="event-type" className="min-w-0 break-words">
          <Untrusted>{summary.type}</Untrusted>
        </dd>
        <dt className="font-medium">Source</dt>
        <dd className="min-w-0 break-words">
          <Untrusted>{summary.source}</Untrusted>
        </dd>
        <dt className="font-medium">Received</dt>
        <dd id="event-received">
          <Time value={summary.receivedAt} />
        </dd>
        <dt className="font-medium">Status</dt>
        <dd data-testid="event-status">{STATUS_TEXT[summary.status]}</dd>
        {summary.deadReason === null ? null : (
          <>
            <dt className="font-medium">Reason</dt>
            <dd data-testid="event-dead-reason">{summary.deadReason}</dd>
          </>
        )}
        <dt className="font-medium">Attempts</dt>
        <dd>{String(summary.attempts)}</dd>
        {summary.waitingOnApproval ? (
          <>
            <dt className="font-medium">Approval</dt>
            <dd>This event waits for an approval in its thread.</dd>
          </>
        ) : null}
        <dt className="font-medium">Replays</dt>
        <dd data-testid="event-replays">
          {String(summary.replayCount)}
          {summary.replayedAt === null ? null : (
            <>
              {' '}
              (last <Time value={summary.replayedAt} />
              {summary.replayedBy === '' ? '' : ` by ${labels.get(summary.replayedBy) ?? summary.replayedBy}`})
            </>
          )}
        </dd>
      </dl>
      {access.owner && data.approvals && data.canApprove && (summary.waitingOnApproval || runs[0]?.status === 'deferred') ? (
        <p className="text-sm" data-testid="event-approvals-link">
          <Link prefetch={false} href={`${inboxPath(orgId, inboxId)}?tab=approvals`} className="underline">
            Go to the approvals of this inbox
          </Link>
        </p>
      ) : null}
      {summary.status === 'dead' ? (
        <section aria-label="Replay" data-testid="event-replay">
          <ReplayButton
            replayAction={replayEventAction}
            progressAction={eventProgressAction}
            key={`${summary.eventId}:${String(summary.replayCount)}:${summary.status}`}
            inboxPrn={inboxPrn(orgId, inboxId)}
            eventId={eventId}
            screened={summary.screened}
            owner={access.owner}
            archived={data.agentArchived}
            approvalsHref={data.canApprove ? `${inboxPath(orgId, inboxId)}?tab=approvals` : null}
            reloadHref={eventPath(orgId, inboxId, eventId)}
            openEventHref={null}
            describedBy="event-type event-received"
            eventType={summary.type}
            receivedAt={summary.receivedAt}
          />
        </section>
      ) : null}
      <section aria-labelledby="event-content-title" className="flex flex-col gap-4" data-testid="event-content">
        <h2 id="event-content-title" className="text-lg font-semibold">
          Content
        </h2>
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm">
          <dt className="font-medium">Subject</dt>
          <dd className="min-w-0" data-testid="event-subject">
            <PrivateField state={state} value={content === null ? null : content.subject} />
          </dd>
          <dt className="font-medium">Body</dt>
          <dd className="min-w-0" data-testid="event-body">
            {content?.dataTruncated === true ? (
              <p className="mb-1 text-xs" data-testid="event-body-cut">
                {BODY_CUT_NOTE}
              </p>
            ) : null}
            <PrivateField state={state} value={content === null ? null : content.dataJson} block />
          </dd>
          <dt className="font-medium">Last error</dt>
          <dd className="min-w-0" data-testid="event-last-error">
            <PrivateField state={state} value={content === null ? null : content.lastError} block />
          </dd>
        </dl>
      </section>
      <section aria-labelledby="event-runs-title" className="flex flex-col gap-4" data-testid="event-runs">
        <h2 id="event-runs-title" className="text-lg font-semibold">
          Runs
        </h2>
        {runs.length === 0 ? (
          <EmptyState title="No run has claimed this event." />
        ) : (
          <>
            {runs.length >= EVENT_RUNS_MAX ? (
              <p className="text-sm" data-testid="event-runs-limit">
                {`Only the last ${EVENT_RUNS_MAX} runs are shown.`}
              </p>
            ) : null}
            <ul className="flex flex-col gap-4">
              {runs.map((run) => (
                <li key={run.runId} className="bg-card flex flex-col gap-2 rounded border p-4" data-testid="event-run">
                  <RunFacts run={run} />
                  <RunPrivateFields run={run} />
                </li>
              ))}
            </ul>
          </>
        )}
      </section>
      <p className="text-sm">
        <Link prefetch={false} href={inboxPath(orgId, inboxId)} className="hover:underline">
          Back to the inbox
        </Link>
      </p>
    </ConsolePage>
  );
}
