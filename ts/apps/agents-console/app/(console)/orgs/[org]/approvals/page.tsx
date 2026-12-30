// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/approvals: every approval that waits for a decision in the inboxes of one
// organization.
//
// The owner with an approver client sees the request. An admin sees the row and the text "Only the owner
// can see this". A caller who owns the inbox but comes through a console that is not an approver client
// sees the text that says so. Without `agents.approvals` the page says that approvals are not
// configured. A page token that the host refuses shows the first page link.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../_components/agents-unavailable';
import { BadToken } from '../../../../_components/bad-token';
import { listPager } from '../../../../_components/list-pager';
import { PageError } from '../../../../_components/page-error';
import { APPROVALS_NOT_CONFIGURED, PendingApprovals } from '../../../../_components/pending-approvals';
import { approvalsPath } from '../../../../../lib/nav';
import { myScopes } from '../../../../../lib/console';
import { orgCrumbs, orgNameOf } from '../../../../../lib/crumbs';
import { nextHref, parsePageToken } from '../../../../../lib/page-token';
import { loadApprovals } from './load';

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export const metadata: Metadata = { title: 'Approvals' };

export default async function ApprovalsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const pageToken = parsePageToken(query['pageToken']);
  const path = approvalsPath(orgId);

  const [data, scopes] = await Promise.all([loadApprovals({ orgId, pageToken }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  return (
    <ConsolePage crumbs={[...orgCrumbs(orgId, orgNameOf(scopes, orgId)), { label: 'Approvals' }]} className="gap-4" data-testid="approvals-page" header={<PageHeader title="Approvals" />}>
      {data.kind === 'unavailable' ? <AgentsUnavailable /> : null}
      {data.kind === 'not-configured' ? <EmptyState title={APPROVALS_NOT_CONFIGURED} /> : null}
      {data.kind === 'bad-token' || data.kind === 'ok' ? (
        <SectionCard
          title="Waiting for a decision"
          footer={data.kind === 'ok' ? listPager({ label: 'Approvals pages', firstHref: pageToken === '' ? null : path, nextHref: nextHref(path, data.nextPageToken) }) : undefined}
        >
          {data.kind === 'bad-token' ? (
            <BadToken first={path} />
          ) : data.items.length === 0 ? (
            <EmptyState title="No approval waits for a decision." headingLevel={3} />
          ) : (
            <PendingApprovals orgId={orgId} items={data.items} linkInbox={data.operations} reloadHref={nextHref(path, pageToken) ?? path} />
          )}
        </SectionCard>
      ) : null}
    </ConsolePage>
  );
}
