// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/external/[agent]: one external agent (SMA-1041). The host answers an unknown
// id, and the id of a hosted agent, with PermissionDenied: that is the 403 page. The page has no Bind
// inbox. The controls show only when the host says that the caller can manage external agents. The link
// Call shows for each caller of an enabled AG-UI agent: the gateway decides if the person may call it.
// The access card (SMA-1073) shows who may call it. IAM decides who sees that list and who changes it.
// The framework card (SMA-1054) shows only for a host that has framework values.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid, requestCorrelationId } from '@paigasus/console-core';
import { Link, PageHeader, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { AgentAccessSection } from '../../../../../../_components/agent-access-section';
import { AgentsUnavailable } from '../../../../../../_components/agents-unavailable';
import { ExternalAgentActions } from '../../../../../../_components/external-agent-actions';
import { ExternalAgentCredential } from '../../../../../../_components/external-agent-credential';
import { ExternalAgentFrameworkControl } from '../../../../../../_components/external-agent-framework';
import { ExternalAgentDetails } from '../../../../../../_components/external-agent-details';
import { PageError } from '../../../../../../_components/page-error';
import { currentSession, discovery, iamClientsForToken, mayI, myScopes } from '../../../../../../../lib/console';
import { agentLabel, agentsCrumbs, orgArchived, orgNameOf } from '../../../../../../../lib/crumbs';
import { callExternalAgentPath, editExternalAgentPath, externalAgentPath, iamMembersPath } from '../../../../../../../lib/nav';
import { principalLabels } from '../../../../../../../lib/principals';
import { listBindableServiceAccountsAction } from '../../actions';
import { grantAgentAccessAction, revokeAgentAccessAction, searchPeopleAction } from '../access/actions';
import { readAccess } from '../access/read-access';
import { archiveExternalAgentAction, clearExternalAgentCredentialAction, setExternalAgentCredentialAction, setExternalAgentEnabledAction, setExternalAgentFrameworkAction } from '../actions';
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

  const { agent, canManage, canSetCredential } = data;
  const edit =
    canManage && !agent.archived ? (
      <Link prefetch={false} href={editExternalAgentPath(orgId, agentId)} className={`${SECONDARY_BUTTON_CLASS} inline-block`}>
        Edit
      </Link>
    ) : undefined;
  const call =
    agent.enabled && !agent.archived && agent.protocol === 'AG-UI' ? (
      <Link prefetch={false} href={callExternalAgentPath(orgId, agentId)} className={`${PRIMARY_BUTTON_CLASS} inline-block`}>
        Call
      </Link>
    ) : undefined;
  const links =
    call === undefined ? (
      edit
    ) : (
      <>
        {edit}
        {call}
      </>
    );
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
  // `canManage` says that the host gave the address. The check of the address is for the type.
  const credential =
    canManage && agent.address !== null ? (
      <ExternalAgentCredential
        key={agent.prn}
        setAction={setExternalAgentCredentialAction}
        clearAction={clearExternalAgentCredentialAction}
        agentPrn={agent.prn}
        label={agent.label}
        url={agent.address.url}
        version={agent.version}
        credentialSet={agent.credentialSet}
        canSet={canSetCredential}
        archived={agent.archived}
        returnTo={externalAgentPath(orgId, agentId)}
      />
    ) : undefined;
  const frameworkControl =
    canManage && agent.frameworkDetail !== null ? (
      <ExternalAgentFrameworkControl
        key={agent.prn}
        setAction={setExternalAgentFrameworkAction}
        agentPrn={agent.prn}
        label={agent.label}
        version={agent.version}
        declared={agent.frameworkDetail.declared}
        archived={agent.archived}
        returnTo={externalAgentPath(orgId, agentId)}
      />
    ) : undefined;
  const session = await currentSession();
  const [iamState, ask] = await Promise.all([discovery().getServiceState('iam', session.accessToken), mayI()]);
  const iam = iamClientsForToken(session.accessToken, await requestCorrelationId());
  const access = await AgentAccessSection({
    view: await readAccess(
      { iam: iamState, authz: iam.authz, serviceAccounts: iam.serviceAccounts, mayI: ask, personLabels: (prns) => principalLabels(prns, orgId) },
      { orgId, agentId, orgArchived: orgArchived(scopes, orgId) },
    ),
    actions: { grant: grantAgentAccessAction, revoke: revokeAgentAccessAction, searchPeople: searchPeopleAction, listServiceAccounts: listBindableServiceAccountsAction },
    orgId,
    agentPrn: agent.prn,
    label: agent.label,
    enabled: agent.enabled,
    archived: agent.archived,
    membersHref: iamMembersPath(orgId),
    returnTo: externalAgentPath(orgId, agentId),
  });
  return (
    <ConsolePage
      crumbs={[...crumbs, { label: agentLabel(agent.label) }]}
      className="gap-6"
      data-testid="external-agent"
      header={<PageHeader title={agentLabel(agent.label)} className="wrap-anywhere" actions={links} />}
    >
      <ExternalAgentDetails agent={agent} actions={actions} credential={credential} access={access} frameworkControl={frameworkControl} />
    </ConsolePage>
  );
}
