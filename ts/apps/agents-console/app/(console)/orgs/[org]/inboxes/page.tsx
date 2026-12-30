// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/inboxes: the inboxes that the caller operates in one organization, all of them or
// those that need attention (`?inboxes=`). The default is all. A user with no ReadAgents sees their own
// inboxes here.
//
// PageError is called as a function, so forbidden() and notFound() throw before the page renders.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../_components/agents-unavailable';
import { AttentionTable } from '../../../../_components/attention-table';
import { BadToken } from '../../../../_components/bad-token';
import { InboxFilter } from '../../../../_components/inbox-filter';
import { listPager } from '../../../../_components/list-pager';
import { OperationsNotConfigured } from '../../../../_components/operations-not-configured';
import { PageError } from '../../../../_components/page-error';
import { myScopes } from '../../../../../lib/console';
import { inboxesCrumbs, orgNameOf } from '../../../../../lib/crumbs';
import { inboxesPath } from '../../../../../lib/nav';
import { nextHref, parsePageToken, pathWith } from '../../../../../lib/page-token';
import { inboxFilterOf } from '../load';
import { loadInboxList } from './load';

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export const metadata: Metadata = { title: 'Inboxes' };

export default async function InboxListPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const filter = inboxFilterOf(query['inboxes']) ?? 'all';
  const pageToken = parsePageToken(query['inboxPageToken']);
  const path = inboxesPath(orgId);

  const [list, scopes] = await Promise.all([loadInboxList({ orgId, filter, pageToken }), myScopes()]);
  if (list.kind === 'error') return await PageError({ error: list.error });

  // The filter is in each link of the list, because the host binds the page token to it.
  const keep: Record<string, string> = { inboxes: filter };
  const first = pathWith(path, keep);

  return (
    <ConsolePage crumbs={inboxesCrumbs(orgId, orgNameOf(scopes, orgId))} className="gap-6" data-testid="inbox-list" header={<PageHeader title="Inboxes" />}>
      {list.kind === 'unavailable' ? (
        <AgentsUnavailable />
      ) : list.kind === 'no-operations' ? (
        <OperationsNotConfigured />
      ) : (
        <SectionCard
          title={filter === 'all' ? 'All inboxes' : 'Needs attention'}
          data-testid="inboxes-section"
          actions={<InboxFilter path={path} filter={filter} />}
          footer={
            list.kind === 'ok' ? listPager({ label: 'Inboxes pages', firstHref: pageToken === '' ? null : first, nextHref: nextHref(path, list.nextPageToken, keep, 'inboxPageToken') }) : undefined
          }
        >
          {list.kind === 'bad-token' ? (
            <BadToken first={first} />
          ) : list.rows.length === 0 ? (
            <EmptyState title={filter === 'attention' ? 'No inbox needs attention.' : 'You operate no inbox in this organization.'} headingLevel={3} />
          ) : (
            <AttentionTable orgId={orgId} rows={list.rows} labels={list.labels} caption={filter === 'attention' ? 'Inboxes that need attention' : 'Inboxes'} />
          )}
        </SectionCard>
      )}
    </ConsolePage>
  );
}
