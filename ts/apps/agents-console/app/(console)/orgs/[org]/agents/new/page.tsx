// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/new: create an agent (SMA-1001). The host decides who may: a `forbidden`
// answer of GetAgentOptions is the 403 page. The form offers only the values of that answer.
//
// The static segment `new` comes before `[agent]`, and it is not a UUID, so it hides no agent.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid, switcherOrgs } from '@paigasus/console-core';
import { EmptyState } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../_components/agents-unavailable';
import { CreateAgentForm } from '../../../../../_components/create-agent-form';
import { PageError } from '../../../../../_components/page-error';
import { CREATE_FAILURE_COPY, NO_MODEL_TEXT } from '../../../../../_components/setup-copy';
import { AGENTS_BASE_PATH, newAgentPath, orgPath } from '../../../../../../lib/nav';
import { myScopes } from '../../../../../../lib/console';
import { createAgentAction } from '../actions';
import { loadNewAgent } from './load';

type Props = { params: Promise<{ org: string }> };

export default async function NewAgentPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const [data, scopes] = await Promise.all([loadNewAgent(orgId), myScopes()]);
  if (data.kind === 'error') return await PageError({ error: data.error });
  const orgName = switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;

  let content: ReactElement;
  if (data.kind === 'unavailable') content = <AgentsUnavailable />;
  else if (data.models.length === 0) content = <EmptyState title={NO_MODEL_TEXT} />;
  else if (data.gatewayOrgTaken) content = <EmptyState title={CREATE_FAILURE_COPY['gateway-org-taken']} />;
  else {
    content = (
      <CreateAgentForm
        action={createAgentAction}
        orgId={orgId}
        orgHref={orgPath(orgId)}
        returnTo={newAgentPath(orgId)}
        models={data.models}
        tools={data.tools}
        egressAllowDomains={data.egressAllowDomains}
      />
    );
  }

  return (
    <ConsolePage crumbs={[{ label: 'Overview', href: `${AGENTS_BASE_PATH}/overview` }, { label: orgName, href: orgPath(orgId) }, { label: 'Create agent' }]} className="gap-6" data-testid="new-agent">
      <h1 className="text-2xl font-semibold">Create agent</h1>
      {content}
    </ConsolePage>
  );
}
