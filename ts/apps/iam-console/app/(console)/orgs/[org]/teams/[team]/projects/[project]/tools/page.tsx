// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects/[project]/tools (SMA-917). Thin: it loads the project, then the
// grant, and calls the shared Tools page helper. mayI() only hides controls; IAM decides every read and write.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { PageError } from '../../../../../../../../_components/page-error';
import { currentPrincipal, discovery, iamClients, mayI, sessionToken } from '../../../../../../../../../lib/console';
import { NodeHeader } from '../../../../../../node-header';
import { ToolsPage } from '../../../../../../_tools/tools-page';
import { NodeTabs } from '../../../../../../node-tabs';
import { loadProject, loadProjectAccess, loadProjectTools } from '../load';

export const metadata: Metadata = { title: 'Tools · Project' };

type Props = { params: Promise<{ org: string; team: string; project: string }> };

export default async function ProjectToolsPage({ params }: Props): Promise<ReactElement> {
  const { org, team, project } = await params;
  const [clients, may, principal] = await Promise.all([iamClients(), mayI(), currentPrincipal()]);
  const loaded = await loadProject({ tenancy: clients.tenancy }, { org, team, project });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const [access, view] = await Promise.all([
    loadProjectAccess({ mayI: may, iam }, node),
    loadProjectTools({ toolPolicies: clients.toolPolicies, users: clients.users, callerPrn: principal.ok ? principal.value.prn : null, mayI: may, iam }, node),
  ]);
  const teamPath = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const base = `${teamPath}/projects/${node.projectId}`;
  return (
    <ToolsPage
      view={view}
      noun="project"
      name={node.name}
      breadcrumbs={[
        { label: 'Organizations', href: '/iam/orgs' },
        { label: 'Organization', href: `/iam/orgs/${node.orgId}` },
        { label: 'Team', href: teamPath },
        { label: node.name, href: base },
        { label: 'Tools' },
      ]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="project" base={base} access={access} current="tools" />}
    />
  );
}
