// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/approvals: every approval that waits for a decision in the inboxes of one
// organization.
//
// The owner with an approver client sees the request. An admin sees the row and the text "Only the owner
// can see this". A caller who owns the inbox but comes through a console that is not an approver client
// sees the text that says so. Without `agents.approvals` the page says that approvals are not
// configured. A page token that the host refuses shows the first page link.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { isUuid, switcherOrgs } from '@paigasus/console-core';
import { EmptyState, Link, Pager } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../_components/agents-unavailable';
import { PageError } from '../../../../_components/page-error';
import { APPROVALS_NOT_CONFIGURED, PendingApprovals } from '../../../../_components/pending-approvals';
import { AGENTS_BASE_PATH, approvalsPath, orgPath } from '../../../../../lib/nav';
import { myScopes } from '../../../../../lib/console';
import { nextHref, parsePageToken } from '../../../../../lib/page-token';
import { loadApprovals } from './load';

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function ApprovalsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const pageToken = parsePageToken(query['pageToken']);
  const path = approvalsPath(orgId);

  const [data, scopes] = await Promise.all([loadApprovals({ orgId, pageToken }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  const name = switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;
  return (
    <div className="flex flex-col gap-4 p-8" data-testid="approvals-page">
      <Breadcrumbs items={[{ label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` }, { label: name, href: orgPath(orgId) }, { label: 'Approvals' }]} />
      <h1 className="text-2xl font-semibold">Approvals</h1>
      {data.kind === 'unavailable' ? <AgentsUnavailable /> : null}
      {data.kind === 'not-configured' ? <EmptyState title={APPROVALS_NOT_CONFIGURED} /> : null}
      {data.kind === 'bad-token' ? (
        <div data-testid="bad-token">
          <EmptyState title="This page link is not valid any more." />
          <Link prefetch={false} href={path} className="text-sm hover:underline">
            First page
          </Link>
        </div>
      ) : null}
      {data.kind === 'ok' ? (
        <>
          {data.items.length === 0 ? (
            <EmptyState title="No approval waits for a decision." />
          ) : (
            <PendingApprovals orgId={orgId} items={data.items} headingLevel={2} linkInbox={data.operations} reloadHref={nextHref(path, pageToken) ?? path} />
          )}
          <Pager label="Approvals pages" previousHref={pageToken === '' ? null : path} previousLabel="First page" nextHref={nextHref(path, data.nextPageToken)} prefetch={false} />
        </>
      ) : null}
    </div>
  );
}
