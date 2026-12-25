// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/teams/[team] — the Overview tab of a team (SMA-1019 spec § 5.1): the name,
// slug and status of the team, the "Manage in IAM" link and its projects. The breadcrumbs are
// Overview › <org> › <team>. A failed GetOrganization shows the UUID instead of the name. A denial
// of GetTeam is the 403 view. A failed ListProjects is the Projects section's own error.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { NodeTabs } from '../../../../../_components/node-tabs';
import { PageError } from '../../../../../_components/page-error';
import { SectionError } from '../../../../../_components/section-error';
import { SettingsHeader } from '../../../../../_components/settings-header';
import { getPublicConfig } from '../../../../../../lib/config';
import { iamClients } from '../../../../../../lib/console';
import { GATEWAY_BASE_PATH, iamManageHref } from '../../../../../../lib/nav';
import { nodePath } from '../../../../../../lib/node-tabs';
import { statusColumnLabel } from '../../../../node-status';
import { ProjectList } from '../../projects-block';
import { loadTeamHead, loadTeamProjects } from './load';

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  if (!isUuid(org) || !isUuid(team)) notFound();
  const clients = await iamClients();
  const head = await loadTeamHead(clients.tenancy, org, team);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;
  const projects = await loadTeamProjects(clients.tenancy, head.teamPrn);

  const manage = iamManageHref(getPublicConfig().zones, { kind: 'team', orgId: head.orgId, teamId: head.teamId });
  return (
    <ConsolePage
      crumbs={[
        { label: 'Overview', href: `${GATEWAY_BASE_PATH}/overview` },
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        { label: head.team.name },
      ]}
      data-testid="team-page"
    >
      <SettingsHeader name={head.team.name} status={statusColumnLabel(head.team.lifecycle)} slug={head.team.slug} manage={manage} />
      <NodeTabs node={{ kind: 'team', orgId: head.orgId, teamId: head.teamId }} current="overview" />
      <section aria-labelledby="projects-heading" data-testid="projects" className="flex flex-col gap-3">
        <h2 id="projects-heading" className="text-lg font-semibold">
          Projects
        </h2>
        {projects.kind === 'error' ? await SectionError({ error: projects.error }) : <ProjectList orgId={head.orgId} projects={projects.projects} moreProjects={projects.moreProjects} />}
      </section>
    </ConsolePage>
  );
}
