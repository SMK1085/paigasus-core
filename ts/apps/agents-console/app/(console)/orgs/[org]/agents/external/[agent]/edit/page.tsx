// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/external/[agent]/edit: change an external agent (SMA-1041). The label cannot
// change. A caller without ManageExternalAgents gets the 403 page: the host gives such a caller an address
// with no path, so a form with that address could write it back and lose the path.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { forbidden, notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { EmptyState, PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../../../_components/agents-unavailable';
import { EditExternalAgentForm } from '../../../../../../../_components/external-agent-form';
import { EXTERNAL_FAILURE_COPY } from '../../../../../../../_components/external-copy';
import { PageError } from '../../../../../../../_components/page-error';
import { myScopes } from '../../../../../../../../lib/console';
import { agentLabel, agentsCrumbs, orgNameOf } from '../../../../../../../../lib/crumbs';
import { editExternalAgentPath, externalAgentPath } from '../../../../../../../../lib/nav';
import { updateExternalAgentAction } from '../../actions';
import { loadExternalAgent } from '../../load';

type Props = { params: Promise<{ org: string; agent: string }> };

export const metadata: Metadata = { title: 'Edit external agent' };

export default async function EditExternalAgentPage({ params }: Props): Promise<ReactElement> {
  const { org, agent: segment } = await params;
  if (!isUuid(org) || !isUuid(segment)) notFound();
  const orgId = org.toLowerCase();
  const agentId = segment.toLowerCase();
  const [data, scopes] = await Promise.all([loadExternalAgent({ orgId, agentId }), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  if (data.kind === 'not-found') notFound();
  if (data.kind === 'ok' && data.agent.address === null) forbidden();

  const agent = data.kind === 'ok' ? data.agent : null;
  let content: ReactElement;
  if (data.kind !== 'ok' || agent === null || agent.address === null) content = <AgentsUnavailable />;
  else if (agent.archived) content = <EmptyState title={EXTERNAL_FAILURE_COPY.archived} />;
  else {
    const { description, entryPaths, allowSystemMessages, address } = agent;
    content = (
      <SectionCard title="Registration">
        <EditExternalAgentForm
          action={updateExternalAgentAction}
          orgId={orgId}
          agentId={agentId}
          agentPrn={agent.prn}
          version={agent.version}
          initial={{ description, entryPaths, allowSystemMessages, url: address.url, healthPath: address.healthPath }}
          canSetCredential={data.canSetCredential}
          credentialSet={agent.credentialSet}
          backHref={externalAgentPath(orgId, agentId)}
          returnTo={editExternalAgentPath(orgId, agentId)}
        />
      </SectionCard>
    );
  }
  const title = agent === null ? 'Edit external agent' : `Edit ${agentLabel(agent.label)}`;
  return (
    <ConsolePage
      crumbs={[...agentsCrumbs(orgId, orgNameOf(scopes, orgId)), ...(agent === null ? [] : [{ label: agentLabel(agent.label), href: externalAgentPath(orgId, agentId) }]), { label: 'Edit' }]}
      className="gap-6"
      data-testid="edit-external-agent"
      header={<PageHeader title={title} className="wrap-anywhere" />}
    >
      {content}
    </ConsolePage>
  );
}
