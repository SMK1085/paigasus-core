// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents: the agents of one organization. A user with no ReadAgents gets a 403.
//
// PageError is called as a function, so forbidden() and notFound() throw before the page renders.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, Link, PageHeader, PRIMARY_BUTTON_CLASS, SectionCard } from '@paigasus/ui';
import { AgentTable } from '../../../../_components/agent-table';
import { AgentsUnavailable } from '../../../../_components/agents-unavailable';
import { BadToken } from '../../../../_components/bad-token';
import { listPager } from '../../../../_components/list-pager';
import { PageError } from '../../../../_components/page-error';
import { myScopes } from '../../../../../lib/console';
import { agentsCrumbs, orgNameOf } from '../../../../../lib/crumbs';
import { agentsPath, newAgentPath } from '../../../../../lib/nav';
import { nextHref, parsePageToken, pathWith } from '../../../../../lib/page-token';
import { loadAgentList } from './load';

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function AgentsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const includeArchived = query['archived'] === '1';
  const pageToken = parsePageToken(query['pageToken']);
  const path = agentsPath(orgId);

  const [{ agents, canCreate }, scopes] = await Promise.all([loadAgentList({ orgId, includeArchived, pageToken }), myScopes()]);
  if (agents.kind === 'error') return await PageError({ error: agents.error });

  const keep: Record<string, string> = includeArchived ? { archived: '1' } : {};
  const first = pathWith(path, keep);
  // The toggle drops the page token, because the token of the host is bound to the filter.
  const toggle = pathWith(path, includeArchived ? {} : { archived: '1' });

  const createLink = canCreate ? (
    <Link prefetch={false} href={newAgentPath(orgId)} className={`${PRIMARY_BUTTON_CLASS} inline-block`}>
      Create agent
    </Link>
  ) : undefined;

  return (
    <ConsolePage crumbs={agentsCrumbs(orgId, orgNameOf(scopes, orgId))} className="gap-6" data-testid="agent-list" header={<PageHeader title="Agents" actions={createLink} />}>
      {agents.kind === 'unavailable' ? (
        <AgentsUnavailable />
      ) : (
        <SectionCard
          title={includeArchived ? 'Active and archived agents' : 'Active agents'}
          data-testid="agents-section"
          actions={
            <Link prefetch={false} href={toggle} className="text-sm hover:underline">
              {includeArchived ? 'Hide archived agents' : 'Show archived agents'}
            </Link>
          }
          footer={agents.kind === 'ok' ? listPager({ label: 'Agents pages', firstHref: pageToken === '' ? null : first, nextHref: nextHref(path, agents.nextPageToken, keep) }) : undefined}
        >
          {agents.kind === 'bad-token' ? (
            <BadToken first={first} />
          ) : agents.agents.length === 0 ? (
            <EmptyState title="This organization has no agents." headingLevel={3} />
          ) : (
            <AgentTable orgId={orgId} agents={agents.agents} />
          )}
        </SectionCard>
      )}
    </ConsolePage>
  );
}
