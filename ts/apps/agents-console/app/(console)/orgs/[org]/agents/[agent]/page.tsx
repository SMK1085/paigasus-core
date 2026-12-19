// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/[agent]: one agent with its inboxes.
//
// A path segment that is not a UUID is not found. An unknown agent id gets PermissionDenied from the
// host, and PageError turns it into forbidden(). An agent of another organization is not found, and
// the page shows no text of it. That answer is for a caller who can read both organizations. A caller
// without rights in the other organization gets PermissionDenied from the host, and sees the 403
// page. When ListInboxes fails, the definition still shows and the inbox section shows the error.
// Runs arrive with a later change.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { isUuid, switcherOrgs } from '@paigasus/console-core';
import { EmptyState, Link, Pager } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../_components/agents-unavailable';
import { AgentDefinition } from '../../../../../_components/agent-definition';
import { InboxTable } from '../../../../../_components/inbox-table';
import { PageError } from '../../../../../_components/page-error';
import { SectionError } from '../../../../../_components/section-error';
import { AGENTS_BASE_PATH } from '../../../../../../lib/nav';
import { myScopes } from '../../../../../../lib/console';
import { nextHref, parsePageToken } from '../../../../../../lib/page-token';
import { loadAgent } from './load';

type Props = {
  params: Promise<{ org: string; agent: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function AgentDetailPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org, agent }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org) || !isUuid(agent)) notFound();
  const orgId = org.toLowerCase();
  const agentId = agent.toLowerCase();
  const pageToken = parsePageToken(query['pageToken']);
  const orgPath = `${AGENTS_BASE_PATH}/orgs/${orgId}`;
  const path = `${orgPath}/agents/${agentId}`;

  const [data, scopes] = await Promise.all([loadAgent({ orgId, agentId, pageToken }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();
  const orgName = switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;
  if (data.kind === 'unavailable') {
    return (
      <div className="flex flex-col gap-4 p-8" data-testid="agent-detail">
        <Breadcrumbs items={[{ label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` }, { label: orgName, href: orgPath }, { label: 'Agent' }]} />
        <AgentsUnavailable />
      </div>
    );
  }

  const inboxes = data.inboxes;
  return (
    <div className="flex flex-col gap-6 p-8" data-testid="agent-detail">
      <Breadcrumbs items={[{ label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` }, { label: orgName, href: orgPath }, { label: data.agent.name }]} />
      <h1 className="break-words text-2xl font-semibold">{data.agent.name}</h1>
      <AgentDefinition agent={data.agent} />
      <section aria-labelledby="agent-inboxes-title" className="flex flex-col gap-4" data-testid="agent-inboxes">
        <h2 id="agent-inboxes-title" className="text-lg font-semibold">
          Inboxes
        </h2>
        {inboxes.ok ? (
          <>
            {inboxes.value.inboxes.length === 0 ? (
              <EmptyState title="This agent has no inboxes." />
            ) : (
              <InboxTable inboxes={inboxes.value.inboxes} {...(data.operations ? { linkOrgId: orgId, openable: data.openable } : {})} />
            )}
            <Pager label="Inboxes pages" previousHref={pageToken === '' ? null : path} previousLabel="First page" nextHref={nextHref(path, inboxes.value.nextPageToken)} prefetch={false} />
          </>
        ) : inboxes.error.rawReason === 'invalid-cursor' ? (
          <div data-testid="bad-token">
            <EmptyState title="This page link is not valid any more." />
            <Link prefetch={false} href={path} className="text-sm hover:underline">
              First page
            </Link>
          </div>
        ) : (
          await SectionError({ error: inboxes.error })
        )}
      </section>
    </div>
  );
}
