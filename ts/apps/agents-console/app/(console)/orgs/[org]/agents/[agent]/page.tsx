// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/[agent]: one agent with its inboxes.
//
// A path segment that is not a UUID is not found. An unknown agent id gets PermissionDenied from the
// host, and PageError turns it into forbidden(). An agent of another organization is not found, and
// the page shows no text of it. That answer is for a caller who can read both organizations. A caller
// without rights in the other organization gets PermissionDenied from the host, and sees the 403
// page. When ListInboxes fails, the definition still shows and the inbox section shows the error.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { toSessionView } from '@paigasus/auth/server';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../_components/agents-unavailable';
import { AgentDefinition } from '../../../../../_components/agent-definition';
import { BadToken } from '../../../../../_components/bad-token';
import { BindInbox } from '../../../../../_components/bind-inbox';
import { InboxTable } from '../../../../../_components/inbox-table';
import { listPager } from '../../../../../_components/list-pager';
import { PageError } from '../../../../../_components/page-error';
import { SectionError } from '../../../../../_components/section-error';
import { agentsPath, orgPath } from '../../../../../../lib/nav';
import { currentSession, myScopes } from '../../../../../../lib/console';
import { agentLabel, agentsCrumbs, orgNameOf } from '../../../../../../lib/crumbs';
import { nextHref, parsePageToken } from '../../../../../../lib/page-token';
import { bindInboxAction, listBindableServiceAccountsAction } from '../actions';
import { loadAgent } from './load';

type Props = {
  params: Promise<{ org: string; agent: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export const metadata: Metadata = { title: 'Agent' };

export default async function AgentDetailPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org, agent }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org) || !isUuid(agent)) notFound();
  const orgId = org.toLowerCase();
  const agentId = agent.toLowerCase();
  const pageToken = parsePageToken(query['pageToken']);
  const path = `${agentsPath(orgId)}/${agentId}`;

  const [data, scopes] = await Promise.all([loadAgent({ orgId, agentId, pageToken }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();
  const crumbs = agentsCrumbs(orgId, orgNameOf(scopes, orgId));
  if (data.kind === 'unavailable') {
    return (
      <ConsolePage crumbs={[...crumbs, { label: 'Agent' }]} className="gap-4" data-testid="agent-detail" header={<PageHeader title="Agent" />}>
        <AgentsUnavailable />
      </ConsolePage>
    );
  }

  const inboxes = data.inboxes;
  // The name in the choice "Me". The action reads the PRN itself.
  const caller = data.canBind ? toSessionView(await currentSession()) : null;
  // In the header of the card, at a fixed place: the message of a bind stays through router.refresh().
  const bind =
    caller === null ? undefined : (
      <BindInbox
        key={data.agent.agentPrn}
        action={bindInboxAction}
        listAction={listBindableServiceAccountsAction}
        orgId={orgId}
        orgHref={orgPath(orgId)}
        agentPrn={data.agent.agentPrn}
        agentName={data.agent.name}
        callerName={caller.displayName ?? caller.email}
        returnTo={path}
      />
    );
  return (
    <ConsolePage
      crumbs={[...crumbs, { label: agentLabel(data.agent.name) }]}
      className="gap-6"
      data-testid="agent-detail"
      header={<PageHeader title={agentLabel(data.agent.name)} className="wrap-anywhere" />}
    >
      <AgentDefinition agent={data.agent} />
      <SectionCard
        title="Inboxes"
        data-testid="agent-inboxes"
        actions={bind}
        footer={inboxes.ok ? listPager({ label: 'Inboxes pages', firstHref: pageToken === '' ? null : path, nextHref: nextHref(path, inboxes.value.nextPageToken) }) : undefined}
      >
        {inboxes.ok ? (
          inboxes.value.inboxes.length === 0 ? (
            <EmptyState title="This agent has no inboxes." headingLevel={3} />
          ) : (
            <InboxTable inboxes={inboxes.value.inboxes} {...(data.operations ? { linkOrgId: orgId, openable: data.openable } : {})} />
          )
        ) : inboxes.error.rawReason === 'invalid-cursor' ? (
          <BadToken first={path} />
        ) : (
          await SectionError({ error: inboxes.error })
        )}
      </SectionCard>
    </ConsolePage>
  );
}
