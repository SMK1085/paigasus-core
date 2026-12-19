// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]: the inboxes that need attention, and the agents, of one organization.
//
// The name of the organization comes from myScopes(), and the UUID is the fallback: the role
// `agent_admin` may not have the IAM permission for GetOrganization. An archived organization is not in
// the scopes, so its page shows the UUID.
//
// The two sections are independent. A failure in one does not hide the other. A user with no ReadAgents
// still sees their own inboxes: a `forbidden` answer of ListAgents hides the agent section. The page is
// a 403 only when both answers are `forbidden`, or when the host has no `agents.operations` and
// ListAgents is `forbidden`. A host with only `agents.registry` has no attention section, and its
// errors are page errors, as they were before the operator pages.
//
// PageError is called as a function, so forbidden() and notFound() throw before the page renders.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { isUuid, switcherOrgs } from '@paigasus/console-core';
import { Link, EmptyState, Pager } from '@paigasus/ui';
import { AgentTable } from '../../../_components/agent-table';
import { AgentsUnavailable } from '../../../_components/agents-unavailable';
import { AttentionTable } from '../../../_components/attention-table';
import { PageError } from '../../../_components/page-error';
import { SectionError } from '../../../_components/section-error';
import { AGENTS_BASE_PATH, approvalsPath, orgPath } from '../../../../lib/nav';
import { myScopes } from '../../../../lib/console';
import { nextHref, pathWith, parsePageToken } from '../../../../lib/page-token';
import { loadOrg } from './load';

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
  const inboxPageToken = parsePageToken(query['inboxPageToken']);
  const path = orgPath(orgId);
  // Each pager keeps the token of the other section, so a click in one section does not reset the other.
  const archivedEntry: Record<string, string> = includeArchived ? { archived: '1' } : {};
  const agentsKeep: Record<string, string> = { ...archivedEntry, ...(inboxPageToken === '' ? {} : { inboxPageToken }) };
  const attentionKeep: Record<string, string> = { ...archivedEntry, ...(pageToken === '' ? {} : { pageToken }) };
  const agentsFirst = pathWith(path, agentsKeep);
  const attentionFirst = pathWith(path, attentionKeep);

  const [data, scopes] = await Promise.all([loadOrg({ orgId, includeArchived, pageToken, inboxPageToken }), myScopes()]);
  const { caps, agents, attention } = data;

  // The page-level answers, in the order of the rules above.
  const agentsForbidden = agents.kind === 'error' && agents.error.presentation === 'forbidden';
  const attentionForbidden = attention.kind === 'error' && attention.error.presentation === 'forbidden';
  if (agents.kind === 'error' && agentsForbidden && (attention.kind === 'absent' || attentionForbidden)) return await PageError({ error: agents.error });
  // The session is gone for both sections: one sign-in link, not two.
  if (agents.kind === 'error' && agents.error.presentation === 'relogin') return await PageError({ error: agents.error });
  if (attention.kind === 'error' && attention.error.presentation === 'relogin') return await PageError({ error: attention.error });
  // A host with no operations has one section, so its error is the error of the page.
  if (attention.kind === 'absent' && agents.kind === 'error') return await PageError({ error: agents.error });

  const name = switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;
  return (
    <div className="flex flex-col gap-6 p-8" data-testid="agent-list">
      <Breadcrumbs items={[{ label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` }, { label: name }]} />
      <h1 className="text-2xl font-semibold">{name}</h1>
      {caps.approvals ? (
        <p className="text-sm">
          <Link prefetch={false} href={approvalsPath(orgId)} className="hover:underline">
            Pending approvals
          </Link>
        </p>
      ) : null}
      {attention.kind === 'absent' ? null : (
        <section aria-labelledby="attention-title" className="flex flex-col gap-4" data-testid="attention-section">
          <h2 id="attention-title" className="text-lg font-semibold">
            Needs attention
          </h2>
          {attention.kind === 'ok' ? (
            <>
              {attention.rows.length === 0 ? <EmptyState title="No inbox needs attention." /> : <AttentionTable orgId={orgId} rows={attention.rows} labels={attention.labels} />}
              <Pager
                label="Inboxes pages"
                previousHref={inboxPageToken === '' ? null : attentionFirst}
                previousLabel="First page"
                nextHref={nextHref(path, attention.nextPageToken, attentionKeep, 'inboxPageToken')}
                prefetch={false}
              />
            </>
          ) : attention.kind === 'bad-token' ? (
            <div data-testid="attention-bad-token">
              <EmptyState title="This page link is not valid any more." />
              <Link prefetch={false} href={attentionFirst} className="text-sm hover:underline">
                First page
              </Link>
            </div>
          ) : (
            await SectionError({ error: attention.error })
          )}
        </section>
      )}
      {agentsForbidden ? null : (
        <section aria-labelledby="agents-title" className="flex flex-col gap-4" data-testid="agents-section">
          <h2 id="agents-title" className="text-lg font-semibold">
            Agents
          </h2>
          <p className="text-sm">
            <Link prefetch={false} href={includeArchived ? path : `${path}?archived=1`} className="hover:underline">
              {includeArchived ? 'Hide archived agents' : 'Show archived agents'}
            </Link>
          </p>
          {agents.kind === 'unavailable' ? <AgentsUnavailable /> : null}
          {agents.kind === 'bad-token' ? (
            <div data-testid="bad-token">
              <EmptyState title="This page link is not valid any more." />
              <Link prefetch={false} href={agentsFirst} className="text-sm hover:underline">
                First page
              </Link>
            </div>
          ) : null}
          {agents.kind === 'ok' ? (
            <>
              {agents.agents.length === 0 ? <EmptyState title="This organization has no agents." /> : <AgentTable orgId={orgId} agents={agents.agents} />}
              <Pager
                label="Agents pages"
                previousHref={pageToken === '' ? null : agentsFirst}
                previousLabel="First page"
                nextHref={nextHref(path, agents.nextPageToken, agentsKeep)}
                prefetch={false}
              />
            </>
          ) : null}
          {agents.kind === 'error' ? await SectionError({ error: agents.error }) : null}
        </section>
      )}
    </div>
  );
}
