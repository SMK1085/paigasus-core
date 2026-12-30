// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]: the overview of one organization. Stat cards, then the inboxes that need
// attention. The lists are on the Agents and Inboxes pages. The page reads no query.
//
// The name of the organization comes from myScopes(), and the UUID is the fallback: the role
// `agent_admin` may not have the IAM permission for GetOrganization. An archived organization is not in
// the scopes, so its page shows the UUID.
//
// The two answers are independent. A failure of one does not hide the other. A user with no ReadAgents
// still sees their own inboxes that need attention: a `forbidden` answer of ListAgents gives the agent
// card "No access". The page is a 403 only when both answers are `forbidden`, or when the host has no
// `agents.operations` and ListAgents is `forbidden`. A host with only `agents.registry` has no attention
// section, and its errors are page errors.
//
// PageError is called as a function, so forbidden() and notFound() throw before the page renders.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, Link, PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../_components/agents-unavailable';
import { AttentionTable } from '../../../_components/attention-table';
import { BadToken } from '../../../_components/bad-token';
import { OrgStats } from '../../../_components/org-stats';
import { PageError } from '../../../_components/page-error';
import { SectionError } from '../../../_components/section-error';
import { myScopes } from '../../../../lib/console';
import { orgCrumbs, orgNameOf } from '../../../../lib/crumbs';
import { inboxesPath, orgPath } from '../../../../lib/nav';
import { loadOrg } from './load';

type Props = {
  params: Promise<{ org: string }>;
};

export const metadata: Metadata = { title: 'Organization' };

export default async function OrgPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();

  const [{ caps, agents, attention }, scopes] = await Promise.all([loadOrg(orgId), myScopes()]);

  // The page-level answers, in the order of the rules above.
  const agentsForbidden = agents.kind === 'error' && agents.error.presentation === 'forbidden';
  const attentionForbidden = attention.kind === 'error' && attention.error.presentation === 'forbidden';
  if (agents.kind === 'error' && agentsForbidden && (attention.kind === 'absent' || attentionForbidden)) return await PageError({ error: agents.error });
  // The session is gone for both answers: one sign-in link, not two.
  if (agents.kind === 'error' && agents.error.presentation === 'relogin') return await PageError({ error: agents.error });
  if (attention.kind === 'error' && attention.error.presentation === 'relogin') return await PageError({ error: attention.error });
  // A host with no operations has one answer, so its error is the error of the page.
  if (attention.kind === 'absent' && agents.kind === 'error') return await PageError({ error: agents.error });

  const name = orgNameOf(scopes, orgId);
  return (
    <ConsolePage crumbs={orgCrumbs(orgId, name)} className="gap-6" data-testid="org-page" header={<PageHeader title={name} className="wrap-anywhere" />}>
      {agents.kind === 'unavailable' && attention.kind === 'absent' ? (
        <AgentsUnavailable />
      ) : (
        <>
          <OrgStats orgId={orgId} caps={caps} agents={agents} attention={attention} />
          {attention.kind === 'absent' ? null : (
            <SectionCard
              title="Needs attention"
              data-testid="attention-section"
              actions={
                <Link prefetch={false} href={inboxesPath(orgId)} className="text-sm hover:underline">
                  All inboxes
                </Link>
              }
            >
              {attention.kind === 'bad-token' ? (
                <BadToken first={orgPath(orgId)} />
              ) : attention.kind === 'error' ? (
                await SectionError({ error: attention.error })
              ) : attention.rows.length === 0 ? (
                <EmptyState title="No inbox needs attention." headingLevel={3} />
              ) : (
                <AttentionTable orgId={orgId} rows={attention.rows} labels={attention.labels} />
              )}
            </SectionCard>
          )}
        </>
      )}
    </ConsolePage>
  );
}
