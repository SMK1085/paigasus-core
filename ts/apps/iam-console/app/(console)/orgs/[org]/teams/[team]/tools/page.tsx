// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/tools (SMA-917). Thin: it loads the team, then the grant, and calls the
// shared Tools page helper. mayI() only hides controls; IAM decides every read and write.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { PageError } from '../../../../../../_components/page-error';
import { currentPrincipal, discovery, iamClients, mayI, sessionToken } from '../../../../../../../lib/console';
import { NodeHeader } from '../../../../node-header';
import { ToolsPage } from '../../../../_tools/tools-page';
import { NodeTabs } from '../../../../node-tabs';
import { loadTeam, loadTeamAccess, loadTeamTools } from '../load';

export const metadata: Metadata = { title: 'Tools · Team' };

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamToolsPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  const [clients, may, principal] = await Promise.all([iamClients(), mayI(), currentPrincipal()]);
  const loaded = await loadTeam({ tenancy: clients.tenancy }, { org, team });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const [access, view] = await Promise.all([
    loadTeamAccess({ mayI: may, iam }, node),
    loadTeamTools({ toolPolicies: clients.toolPolicies, users: clients.users, callerPrn: principal.ok ? principal.value.prn : null, mayI: may, iam }, node),
  ]);
  const base = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  return (
    <ToolsPage
      view={view}
      noun="team"
      name={node.name}
      breadcrumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: 'Organization', href: `/iam/orgs/${node.orgId}` }, { label: node.name, href: base }, { label: 'Tools' }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="team" base={base} access={access} current="tools" />}
    />
  );
}
