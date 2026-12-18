// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]: the agents of one organization.
//
// The name of the organization comes from myScopes(), and the UUID is the fallback: the role
// `agent_admin` may not have the IAM permission for GetOrganization. An archived organization is not in
// the scopes, so its page shows the UUID.
//
// PageError is called as a function, so forbidden() and notFound() throw before the page renders.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { isUuid, switcherOrgs } from '@paigasus/console-core';
import { Link, EmptyState, Pager } from '@paigasus/ui';
import { AgentTable } from '../../../_components/agent-table';
import { PageError } from '../../../_components/page-error';
import { AGENTS_BASE_PATH } from '../../../../lib/nav';
import { myScopes } from '../../../../lib/console';
import { nextHref, parsePageToken } from '../../../../lib/page-token';
import { loadAgents } from './load';

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function AgentListPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const includeArchived = query['archived'] === '1';
  const pageToken = parsePageToken(query['pageToken']);
  const path = `${AGENTS_BASE_PATH}/orgs/${orgId}`;
  const keep = includeArchived ? { archived: '1' } : {};
  const firstPage = includeArchived ? `${path}?archived=1` : path;

  const [data, scopes] = await Promise.all([loadAgents({ orgId, includeArchived, pageToken }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  const name = switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;

  return (
    <div className="flex flex-col gap-4 p-8" data-testid="agent-list">
      <Breadcrumbs items={[{ label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` }, { label: name }]} />
      <h1 className="text-2xl font-semibold">{name}</h1>
      <p className="text-sm">
        <Link prefetch={false} href={includeArchived ? path : `${path}?archived=1`} className="hover:underline">
          {includeArchived ? 'Hide archived agents' : 'Show archived agents'}
        </Link>
      </p>
      {data.kind === 'unavailable' ? <EmptyState title="Agents are not available" description="The agent host does not offer the agent registry now. Try again in a moment." /> : null}
      {data.kind === 'bad-token' ? (
        <div data-testid="bad-token">
          <EmptyState title="This page link is not valid any more." />
          <Link prefetch={false} href={firstPage} className="text-sm hover:underline">
            First page
          </Link>
        </div>
      ) : null}
      {data.kind === 'ok' ? (
        <>
          {data.agents.length === 0 ? <EmptyState title="This organization has no agents." /> : <AgentTable orgId={orgId} agents={data.agents} />}
          <Pager label="Agents pages" previousHref={pageToken === '' ? null : firstPage} previousLabel="First page" nextHref={nextHref(path, data.nextPageToken, keep)} prefetch={false} />
        </>
      ) : null}
    </div>
  );
}
