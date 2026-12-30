// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/external/[agent]: one external agent (SMA-1041). The host answers an unknown
// id, and the id of a hosted agent, with PermissionDenied: that is the 403 page. The page has no Bind
// inbox. The controls show only when the host says that the caller can manage external agents.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { Link, PageHeader, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../../_components/agents-unavailable';
import { ExternalAgentActions } from '../../../../../../_components/external-agent-actions';
import { ExternalAgentDetails } from '../../../../../../_components/external-agent-details';
import { PageError } from '../../../../../../_components/page-error';
import { myScopes } from '../../../../../../../lib/console';
import { agentLabel, agentsCrumbs, orgNameOf } from '../../../../../../../lib/crumbs';
import { editExternalAgentPath, externalAgentPath } from '../../../../../../../lib/nav';
import { archiveExternalAgentAction, setExternalAgentEnabledAction } from '../actions';
import { loadExternalAgent } from '../load';

type Props = { params: Promise<{ org: string; agent: string }> };

export const metadata: Metadata = { title: 'External agent' };

export default async function ExternalAgentPage({ params }: Props): Promise<ReactElement> {
  const { org, agent: segment } = await params;
  if (!isUuid(org) || !isUuid(segment)) notFound();
  const orgId = org.toLowerCase();
  const agentId = segment.toLowerCase();
  const [data, scopes] = await Promise.all([loadExternalAgent({ orgId, agentId }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();
  const crumbs = agentsCrumbs(orgId, orgNameOf(scopes, orgId));
  if (data.kind === 'unavailable') {
    return (
      <ConsolePage crumbs={[...crumbs, { label: 'External agent' }]} className="gap-4" data-testid="external-agent" header={<PageHeader title="External agent" />}>
        <AgentsUnavailable />
      </ConsolePage>
    );
  }

  const { agent, canManage } = data;
  const edit =
    canManage && !agent.archived ? (
      <Link prefetch={false} href={editExternalAgentPath(orgId, agentId)} className={`${SECONDARY_BUTTON_CLASS} inline-block`}>
        Edit
      </Link>
    ) : undefined;
  // Mounted for an archived agent too: the message of an archive stays through router.refresh().
  const actions = canManage ? (
    <ExternalAgentActions
      key={agent.prn}
      setEnabledAction={setExternalAgentEnabledAction}
      archiveAction={archiveExternalAgentAction}
      agentPrn={agent.prn}
      label={agent.label}
      version={agent.version}
      enabled={agent.enabled}
      archived={agent.archived}
      returnTo={externalAgentPath(orgId, agentId)}
    />
  ) : undefined;
  return (
    <ConsolePage
      crumbs={[...crumbs, { label: agentLabel(agent.label) }]}
      className="gap-6"
      data-testid="external-agent"
      header={<PageHeader title={agentLabel(agent.label)} className="wrap-anywhere" actions={edit} />}
    >
      <ExternalAgentDetails agent={agent} actions={actions} />
    </ConsolePage>
  );
}
