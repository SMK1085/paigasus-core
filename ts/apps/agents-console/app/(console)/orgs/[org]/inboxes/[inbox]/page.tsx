// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/inboxes/[inbox]: one inbox, with the tabs Events, Runs, Approvals, Timers and Memory.
//
// `?tab=` is one of the five names (Timers and Memory only on a host with `agents.timers` and `agents.memory`), else Events. `?status=` is dead, pending or done, else dead. `?timers=` is live or failed, else live. A
// value that is an array or junk falls back to the default. A tab loads only its own data. A path
// segment that is not a UUID is not found, with no call to the agent host. An inbox of another
// organization is not found too (lib/operated-inbox.ts).
//
// The private fields of an event, a run and an approval come only through the views of
// lib/operator-view.ts. For an admin the host sends none of them, and the views carry none.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { Badge, EmptyState, Link, PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../_components/agents-unavailable';
import { BadToken } from '../../../../../_components/bad-token';
import { EventTable } from '../../../../../_components/event-table';
import { MemoryPanel } from '../../../../../_components/memory-panel';
import { EventStatusFilter, InboxTabs, TimerFilterNav } from '../../../../../_components/inbox-tabs';
import { listPager, tablePager, type ListLinks } from '../../../../../_components/list-pager';
import { PageError } from '../../../../../_components/page-error';
import { APPROVALS_NOT_CONFIGURED, PendingApprovals } from '../../../../../_components/pending-approvals';
import { RunTable } from '../../../../../_components/run-table';
import { TIMER_COPY } from '../../../../../_components/timer-copy';
import { TimerPanel } from '../../../../../_components/timer-panel';
import { Untrusted } from '../../../../../_components/untrusted';
import { SectionError } from '../../../../../_components/section-error';
import { OperationsNotConfigured } from '../../../../../_components/operations-not-configured';
import { inboxPath, orgPath } from '../../../../../../lib/nav';
import { myScopes } from '../../../../../../lib/console';
import { agentLabel, inboxesCrumbs, inboxLabel, orgNameOf } from '../../../../../../lib/crumbs';
import { inboxPrn } from '../../../../../../lib/inbox-prn';
import { nextHref, parsePageToken, pathWith, singleParam } from '../../../../../../lib/page-token';
import { changeTimerAction, deleteMemoryFileAction, getMemoryFileAction, listMemoryFilesAction, listTimersAction, putMemoryFileAction } from './actions';
import { filterOf, loadInbox, tabOf, timerFilterOf, type Section } from './load';

// The Server Actions of the memory panel. The page passes them, so no client module imports an action (SMA-976).
const MEMORY_ACTIONS = { list: listMemoryFilesAction, get: getMemoryFileAction, put: putMemoryFileAction, delete: deleteMemoryFileAction } as const;

// The Server Actions of the timer panel, passed as props for the same reason.
const TIMER_ACTIONS = { list: listTimersAction, change: changeTimerAction } as const;

type Props = {
  params: Promise<{ org: string; inbox: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

/** The part of a tab that is not a list: an error, a refused token, or "not configured". `null` for a list. */
async function sectionProblem(section: Section<unknown>, first: string): Promise<ReactElement | null> {
  if (section.kind === 'bad-token') return <BadToken first={first} />;
  if (section.kind === 'not-configured') return <EmptyState title={APPROVALS_NOT_CONFIGURED} headingLevel={3} />;
  if (section.kind === 'error') return await SectionError({ error: section.error });
  return null;
}

export const metadata: Metadata = { title: 'Inbox' };

export default async function InboxPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org, inbox }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org) || !isUuid(inbox)) notFound();
  const orgId = org.toLowerCase();
  const inboxId = inbox.toLowerCase();
  const tab = tabOf(singleParam(query['tab']));
  const filter = filterOf(singleParam(query['status']));
  const timerFilter = timerFilterOf(singleParam(query['timers']));
  const pageToken = parsePageToken(query['pageToken']);
  const path = inboxPath(orgId, inboxId);

  const [data, scopes] = await Promise.all([loadInbox({ orgId, inboxId, tab, filter, timerFilter, pageToken }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();
  const crumbs = inboxesCrumbs(orgId, orgNameOf(scopes, orgId));
  if (data.kind === 'unavailable' || data.kind === 'no-operations') {
    return (
      <ConsolePage crumbs={[...crumbs, { label: 'Inbox' }]} className="gap-4" data-testid="inbox-page" header={<PageHeader title="Inbox" />}>
        {data.kind === 'unavailable' ? <AgentsUnavailable /> : <OperationsNotConfigured />}
      </ConsolePage>
    );
  }

  const { header, labels, content } = data;
  const keep: Record<string, string> =
    content.tab === 'events' ? { tab: 'events', status: content.filter } : content.tab === 'timers' ? { tab: 'timers', timers: content.filter } : { tab: content.tab };
  const first = pathWith(path, keep);
  const principal = labels.get(header.principalPrn) ?? header.principalPrn;
  const problem = await sectionProblem(content.section, first);
  const links: ListLinks | null =
    content.tab !== 'timers' && content.tab !== 'memory' && content.section.kind === 'ok'
      ? {
          label: content.tab === 'events' ? 'Events pages' : content.tab === 'runs' ? 'Runs pages' : 'Approvals pages',
          firstHref: pageToken === '' ? null : first,
          nextHref: nextHref(path, content.section.nextPageToken, keep),
        }
      : null;
  // The events tab and the approvals tab have their pager in the footer of the card. The runs tab has its
  // pager below the table. The timers tab has its pager in TimerPanel, and the memory tab has none.
  const footer = links !== null && content.tab !== 'runs' ? listPager(links) : undefined;
  const actions = content.tab === 'events' ? <EventStatusFilter path={path} filter={content.filter} /> : content.tab === 'timers' ? <TimerFilterNav path={path} filter={content.filter} /> : undefined;
  const pageHeader = (
    <div className="flex flex-col gap-4">
      <PageHeader
        title={agentLabel(header.agentName)}
        data-testid="inbox-title"
        className="wrap-anywhere"
        badge={
          header.agentArchived ? (
            <span data-testid="inbox-archived">
              <Badge tone="muted">Archived</Badge>
            </span>
          ) : undefined
        }
      />
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm" data-testid="inbox-header">
        <dt className="font-medium">Agent</dt>
        <dd className="min-w-0 break-words" data-testid="inbox-agent">
          {header.agentLink && header.agentId !== null ? (
            <Link prefetch={false} href={`${orgPath(orgId)}/agents/${header.agentId}`}>
              <Untrusted>{header.agentName}</Untrusted>
            </Link>
          ) : (
            <Untrusted>{header.agentName}</Untrusted>
          )}
        </dd>
        <dt className="font-medium">Principal</dt>
        <dd className="min-w-0 break-all" data-testid="inbox-principal">
          {principal}
        </dd>
        <dt className="font-medium">Your access</dt>
        <dd data-testid="inbox-access">{header.access.label}</dd>
        <dt className="font-medium">Dead events</dt>
        <dd>{header.deadEvents}</dd>
        <dt className="font-medium">Open approvals</dt>
        <dd>{header.openApprovals}</dd>
      </dl>
    </div>
  );
  return (
    <ConsolePage
      crumbs={[...crumbs, { label: inboxLabel(header.agentName, principal) }]}
      className="gap-6"
      data-testid="inbox-page"
      header={pageHeader}
      tabs={<InboxTabs path={path} tab={content.tab} memory={data.memory} timers={data.timers} />}
    >
      <SectionCard
        title={content.tab === 'events' ? 'Events' : content.tab === 'runs' ? 'Runs' : content.tab === 'memory' ? 'Memory' : content.tab === 'timers' ? TIMER_COPY.title : 'Approvals'}
        data-testid="inbox-tab-content"
        data-tab={content.tab}
        actions={actions}
        footer={footer}
      >
        {content.tab === 'memory' ? null : problem}
        {content.tab === 'events' && content.section.kind === 'ok' ? (
          content.section.value.length === 0 ? (
            <EmptyState title="No event has this status." headingLevel={3} />
          ) : (
            <EventTable
              orgId={orgId}
              inboxId={inboxId}
              events={content.section.value}
              labels={labels}
              reloadHref={pageToken === '' ? first : (nextHref(path, pageToken, keep) ?? first)}
              replay={{ inboxPrn: inboxPrn(orgId, inboxId), owner: header.access.owner, archived: header.agentArchived, canApprove: header.canApprove }}
            />
          )
        ) : null}
        {content.tab === 'runs' && content.section.kind === 'ok' ? <RunTable runs={content.section.value} pager={links === null ? null : tablePager(links)} /> : null}
        {content.tab === 'approvals' && content.section.kind === 'ok' ? (
          content.section.value.length === 0 ? (
            <EmptyState title="No approval waits for a decision." headingLevel={3} />
          ) : (
            <PendingApprovals orgId={orgId} items={content.section.value} linkInbox={false} reloadHref={pageToken === '' ? first : (nextHref(path, pageToken, keep) ?? first)} />
          )
        ) : null}
        {content.tab === 'timers' && content.section.kind === 'ok' ? (
          <>
            {header.agentArchived ? <p data-testid="timers-archived">{TIMER_COPY.archived}</p> : null}
            {content.section.value.timers.length === 0 || header.agentArchived || header.access.privateState === 'unknown' ? null : (
              <p data-testid="timers-what-pause-does">{TIMER_COPY.whatPauseDoes}</p>
            )}
            {/* The key resets the panel state (rows, notice) when the filter or the page changes: Next keeps client state when only the search params change. */}
            <TimerPanel
              key={`${content.filter}:${pageToken}`}
              actions={TIMER_ACTIONS}
              inboxPrn={inboxPrn(orgId, inboxId)}
              filter={content.filter}
              pageToken={pageToken}
              path={path}
              keep={keep}
              nextPageToken={content.section.nextPageToken}
              initial={content.section.value}
              archived={header.agentArchived}
              returnTo={pageToken === '' ? first : (nextHref(path, pageToken, keep) ?? first)}
              firstPage={first}
            />
          </>
        ) : null}
        {content.tab === 'memory' ? (
          // The panel stays mounted for every section state, so a render with a section error never unmounts an
          // open draft. The panel shows the error in place of the list. Without an open editor the page looks as
          // before: the section error. One component for every access: the panel decides what an owner, an admin
          // and an archived agent see.
          <MemoryPanel
            actions={MEMORY_ACTIONS}
            inboxPrn={inboxPrn(orgId, inboxId)}
            initial={content.section.kind === 'ok' ? content.section.value : null}
            error={problem}
            archived={header.agentArchived}
            returnTo={first}
          />
        ) : null}
      </SectionCard>
    </ConsolePage>
  );
}
