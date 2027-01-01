// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/teams/[team] — the Overview tab of a team (SMA-1019 spec § 5.1): the name,
// slug and status of the team, the "Manage in IAM" link and its projects. The breadcrumbs are
// Home › <org> › <team>. A failed GetOrganization shows the UUID instead of the name. A denial
// of GetTeam is the 403 view. A failed ListProjects is the Projects section's own error.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, TabNav } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { SectionCard } from '@paigasus/ui';
import { NodeHeader } from '../../../../../_components/node-header';
import { PageError } from '../../../../../_components/page-error';
import { SectionError } from '../../../../../_components/section-error';
import { getPublicConfig } from '../../../../../../lib/config';
import { currentSession, discovery, iamClients, myScopes } from '../../../../../../lib/console';
import { iamManageHref, HOME_CRUMB } from '../../../../../../lib/nav';
import { nodePath, nodeTabs } from '../../../../../../lib/node-tabs';
import { usageState } from '../../../../../../lib/usage';
import { mayReadNodeUsage } from '../../../../../../lib/usage-tab';
import { statusColumnLabel } from '../../../../node-status';
import { ProjectList } from '../../projects-block';
import { loadTeamHead, loadTeamProjects } from './load';

export const metadata: Metadata = { title: 'Team' };

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  if (!isUuid(org) || !isUuid(team)) notFound();
  const clients = await iamClients();
  const head = await loadTeamHead(clients.tenancy, org, team);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;
  // The layout asks for the gateway state too, so the descriptor cache answers. It gives the Usage tab.
  const session = await currentSession();
  const [projects, gateway, scopes] = await Promise.all([loadTeamProjects(clients.tenancy, head.teamPrn), discovery().getServiceState('gateway', session.accessToken), myScopes()]);
  const node = { kind: 'team', orgId: head.orgId, teamId: head.teamId } as const;
  const usageTab = usageState(gateway) !== 'absent' && mayReadNodeUsage(scopes, node, null);

  const manage = iamManageHref(getPublicConfig().zones, { kind: 'team', orgId: head.orgId, teamId: head.teamId });
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) }, { label: head.team.name }]}
      header={<NodeHeader name={head.team.name} status={statusColumnLabel(head.team.lifecycle)} slug={head.team.slug} manage={manage} />}
      tabs={<TabNav label="Sections" items={nodeTabs(node, { usage: usageTab })} current="overview" />}
      data-testid="team-page"
    >
      <SectionCard title="Projects" data-testid="projects">
        {projects.kind === 'error' ? await SectionError({ error: projects.error }) : <ProjectList orgId={head.orgId} projects={projects.projects} moreProjects={projects.moreProjects} />}
      </SectionCard>
    </ConsolePage>
  );
}
