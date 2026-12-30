// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/external/[agent]/call: a conversation with one external agent through the
// gateway (SMA-1069). An agent that nobody can call, and a console with no gateway, give an explanation and
// no input field. The page does not check the role of the person: the gateway decides, and the page then
// shows the text for its answer.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, PageHeader } from '@paigasus/ui';
import { AgentCall } from '../../../../../../../_components/agent-call';
import { NOT_CALLABLE_COPY, notCallable } from '../../../../../../../_components/agent-call-copy';
import { AgentsUnavailable } from '../../../../../../../_components/agents-unavailable';
import { PageError } from '../../../../../../../_components/page-error';
import { getRuntimeConfig } from '../../../../../../../../lib/config';
import { myScopes } from '../../../../../../../../lib/console';
import { agentLabel, agentsCrumbs, orgNameOf } from '../../../../../../../../lib/crumbs';
import { callExternalAgentPath, externalAgentPath } from '../../../../../../../../lib/nav';
import { loadExternalAgent } from '../../load';

type Props = { params: Promise<{ org: string; agent: string }> };

export const metadata: Metadata = { title: 'Call external agent' };

export default async function CallExternalAgentPage({ params }: Props): Promise<ReactElement> {
  const { org, agent: segment } = await params;
  if (!isUuid(org) || !isUuid(segment)) notFound();
  const orgId = org.toLowerCase();
  const agentId = segment.toLowerCase();
  const [data, scopes] = await Promise.all([loadExternalAgent({ orgId, agentId }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();

  const agent = data.kind === 'ok' ? data.agent : null;
  let content: ReactElement;
  if (agent === null) content = <AgentsUnavailable />;
  else {
    const reason = notCallable({ ...agent, hasGateway: getRuntimeConfig().PAIGASUS_SERVICES['gateway'] !== undefined });
    if (reason !== null) content = <EmptyState title={NOT_CALLABLE_COPY[reason].title} description={NOT_CALLABLE_COPY[reason].body} />;
    // Only the fields that the browser needs: never the address of the agent or of the gateway.
    else content = <AgentCall key={agent.id} orgId={orgId} label={agent.label} returnTo={callExternalAgentPath(orgId, agentId)} />;
  }
  return (
    <ConsolePage
      crumbs={[...agentsCrumbs(orgId, orgNameOf(scopes, orgId)), ...(agent === null ? [] : [{ label: agentLabel(agent.label), href: externalAgentPath(orgId, agentId) }]), { label: 'Call' }]}
      className="gap-6"
      data-testid="call-external-agent"
      header={<PageHeader title={agent === null ? 'Call external agent' : `Call ${agentLabel(agent.label)}`} className="wrap-anywhere" />}
    >
      {content}
    </ConsolePage>
  );
}
