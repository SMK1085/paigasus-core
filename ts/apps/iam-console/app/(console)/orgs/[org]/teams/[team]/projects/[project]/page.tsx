// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects/[project] (SMA-931 spec § 7.1): the overview. A navigation is a user
// action, so this page always asks IAM; mayI() only hides a tab or a card. It reads no query string.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageError } from '../../../../../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../../lib/console';
import { NodeHeader } from '../../../../../node-header';
import { NodeTabs } from '../../../../../node-tabs';
import { NodeStats } from '../../../../../node-stats';
import { loadProject, loadProjectAccess, loadProjectOverview } from './load';

export const metadata: Metadata = { title: 'Project' };

type Props = { params: Promise<{ org: string; team: string; project: string }> };

export default async function ProjectPage({ params }: Props): Promise<ReactElement> {
  const { org, team, project } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadProject({ tenancy: clients.tenancy }, { org, team, project });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const access = await loadProjectAccess({ mayI: may, iam }, node);
  const stats = await loadProjectOverview({ tenancy: clients.tenancy, authz: clients.authz, iam }, node, access);
  const teamPath = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const base = `${teamPath}/projects/${node.projectId}`;

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: 'Organization', href: `/iam/orgs/${node.orgId}` }, { label: 'Team', href: teamPath }, { label: node.name }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="project" base={base} access={access} current="overview" />}
    >
      <NodeStats level="project" base={base} stats={stats} />
    </ConsolePage>
  );
}
