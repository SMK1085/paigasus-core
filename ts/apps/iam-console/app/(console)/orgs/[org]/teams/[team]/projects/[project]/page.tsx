// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects/[project] (SMA-931 spec § 7.1): the overview. A navigation is a user
// action, so this page always asks IAM; mayI() only hides a row. It reads no query string.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { PageError } from '../../../../../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../../lib/console';
import { NodeHeader } from '../../../../../node-header';
import { OverviewRows } from '../../../../../overview-rows';
import { loadProject, loadProjectOverview } from './load';

type Props = { params: Promise<{ org: string; team: string; project: string }> };

export default async function ProjectPage({ params }: Props): Promise<ReactElement> {
  const { org, team, project } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadProject({ tenancy: clients.tenancy }, { org, team, project });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const data = await loadProjectOverview({ tenancy: clients.tenancy, authz: clients.authz, iam, mayI: may }, node);
  const teamPath = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;

  return (
    <div className="flex flex-col gap-8 p-6">
      <Breadcrumbs items={[{ label: 'Organizations', href: '/iam/orgs' }, { label: 'Organization', href: `/iam/orgs/${node.orgId}` }, { label: 'Team', href: teamPath }, { label: node.name }]} />
      <NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />
      <OverviewRows label="Project settings" base={`${teamPath}/projects/${node.projectId}`} data={data} childList={null} />
    </div>
  );
}
