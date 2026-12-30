// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/external/new: register an external agent (SMA-1041). The page makes no call to
// the agent host. A definite "no" of IAM for ManageExternalAgents gives the 403 page. mayI() fails open, so
// the host still decides at the submit.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { forbidden, notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { PageHeader, SectionCard } from '@paigasus/ui';
import { AgentsUnavailable } from '../../../../../../_components/agents-unavailable';
import { RegisterExternalAgentForm } from '../../../../../../_components/external-agent-form';
import { agentsCapabilities } from '../../../../../../../lib/capabilities';
import { myScopes } from '../../../../../../../lib/console';
import { agentsCrumbs, orgNameOf } from '../../../../../../../lib/crumbs';
import { agentsPath, newExternalAgentPath } from '../../../../../../../lib/nav';
import { loadCanRegister } from '../../../load';
import { registerExternalAgentAction } from '../actions';

type Props = { params: Promise<{ org: string }> };

export const metadata: Metadata = { title: 'Register external agent' };

export default async function NewExternalAgentPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const orgId = org.toLowerCase();
  const caps = await agentsCapabilities();
  const available = caps.reachable && caps.external;
  const [canRegister, scopes] = await Promise.all([loadCanRegister(orgId, caps), myScopes()]);
  if (available && !canRegister) forbidden();

  return (
    <ConsolePage
      crumbs={[...agentsCrumbs(orgId, orgNameOf(scopes, orgId)), { label: 'Register external agent' }]}
      className="gap-6"
      data-testid="new-external-agent"
      header={<PageHeader title="Register external agent" />}
    >
      {available ? (
        <SectionCard title="Registration">
          <RegisterExternalAgentForm
            action={registerExternalAgentAction}
            orgId={orgId}
            canSetCredential={caps.externalCredential}
            backHref={agentsPath(orgId)}
            returnTo={newExternalAgentPath(orgId)}
          />
        </SectionCard>
      ) : (
        <AgentsUnavailable />
      )}
    </ConsolePage>
  );
}
