// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents: the agents of one organization.
//
// The rights for the two lists are independent. The role `external_agent_registrar` has ManageExternalAgents
// and no ReadAgents: it gets a no-access text in place of the hosted agents, and the external agents. The
// page is a 403 only when the hosted list is `forbidden` and the external list is `forbidden` or absent.
// A host with no `agents.external` has one list, so its error is the error of the page.
//
// The external agents have a section of their own below the hosted agents (SMA-1041), with a page token of
// their own. The link of one list keeps the token of the other list. A failure of that section does not
// hide the hosted agents. The archive filter is for both sections.
//
// PageError is called as a function, so forbidden() and notFound() throw before the page renders.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, Link, PageHeader, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, SectionCard } from '@paigasus/ui';
import { AgentTable } from '../../../../_components/agent-table';
import { AgentsUnavailable } from '../../../../_components/agents-unavailable';
import { BadToken } from '../../../../_components/bad-token';
import { ExternalAgentTable } from '../../../../_components/external-agent-table';
import { listPager } from '../../../../_components/list-pager';
import { PageError } from '../../../../_components/page-error';
import { SectionError } from '../../../../_components/section-error';
import { myScopes } from '../../../../../lib/console';
import { agentsCrumbs, orgNameOf } from '../../../../../lib/crumbs';
import { agentsPath, newAgentPath, newExternalAgentPath } from '../../../../../lib/nav';
import { nextHref, parsePageToken, pathWith } from '../../../../../lib/page-token';
import { loadAgentList } from './load';

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

/** The query parameter of the page token of the external agents. */
const EXTERNAL_TOKEN = 'externalPageToken';

export const metadata: Metadata = { title: 'Agents' };

export default async function AgentsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const includeArchived = query['archived'] === '1';
  const pageToken = parsePageToken(query['pageToken']);
  const externalPageToken = parsePageToken(query[EXTERNAL_TOKEN]);
  const path = agentsPath(orgId);

  const [{ agents, canCreate, external, canRegister }, scopes] = await Promise.all([loadAgentList({ orgId, includeArchived, pageToken, externalPageToken }), myScopes()]);
  // The page-level answers, in the order of the rules above.
  const externalForbidden = external.kind === 'error' && external.error.presentation === 'forbidden';
  if (agents.kind === 'error' && (external.kind === 'absent' || (externalForbidden && agents.error.presentation === 'forbidden'))) return await PageError({ error: agents.error });
  // The session is gone for both answers: one sign-in link, not two.
  if (agents.kind === 'error' && agents.error.presentation === 'relogin') return await PageError({ error: agents.error });
  if (external.kind === 'error' && external.error.presentation === 'relogin') return await PageError({ error: external.error });

  const filter: Record<string, string> = includeArchived ? { archived: '1' } : {};
  // Each list keeps the token of the other list in its links.
  const keep = externalPageToken === '' ? filter : { ...filter, [EXTERNAL_TOKEN]: externalPageToken };
  const first = pathWith(path, keep);
  const externalKeep = pageToken === '' ? filter : { ...filter, pageToken };
  const externalFirst = pathWith(path, externalKeep);
  // The toggle drops both page tokens, because a token of the host is bound to the filter.
  const toggle = pathWith(path, includeArchived ? {} : { archived: '1' });

  const createLink = canCreate ? (
    <Link prefetch={false} href={newAgentPath(orgId)} className={`${PRIMARY_BUTTON_CLASS} inline-block`}>
      Create agent
    </Link>
  ) : undefined;
  const registerLink = canRegister ? (
    <Link prefetch={false} href={newExternalAgentPath(orgId)} className={`${SECONDARY_BUTTON_CLASS} inline-block`}>
      Register external agent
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
          {agents.kind === 'error' ? (
            await SectionError({ error: agents.error })
          ) : agents.kind === 'bad-token' ? (
            <BadToken first={first} />
          ) : agents.agents.length === 0 ? (
            <EmptyState title="This organization has no agents." headingLevel={3} />
          ) : (
            <AgentTable orgId={orgId} agents={agents.agents} />
          )}
        </SectionCard>
      )}
      {external.kind === 'absent' ? null : (
        <SectionCard
          title="External agents"
          data-testid="external-agents-section"
          actions={registerLink}
          footer={
            external.kind === 'ok'
              ? listPager({
                  label: 'External agents pages',
                  firstHref: externalPageToken === '' ? null : externalFirst,
                  nextHref: nextHref(path, external.nextPageToken, externalKeep, EXTERNAL_TOKEN),
                })
              : undefined
          }
        >
          {external.kind === 'error' ? (
            await SectionError({ error: external.error })
          ) : external.kind === 'bad-token' ? (
            <BadToken first={externalFirst} />
          ) : external.agents.length === 0 ? (
            <EmptyState title="This organization has no external agents." headingLevel={3} />
          ) : (
            <ExternalAgentTable orgId={orgId} agents={external.agents} />
          )}
        </SectionCard>
      )}
    </ConsolePage>
  );
}
