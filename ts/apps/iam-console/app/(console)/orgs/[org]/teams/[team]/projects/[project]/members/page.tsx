// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects/[project]/members (SMA-931 spec § 7.3). Thin: it loads the project
// and calls the shared Members page helper.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { PageError } from '../../../../../../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../../../lib/console';
import { MembersPage } from '../../../../../../_members/members-page';
import { NodeHeader } from '../../../../../../node-header';
import { NodeTabs } from '../../../../../../node-tabs';
import { loadProject, loadProjectAccess } from '../load';

export const metadata: Metadata = { title: 'Members · Project' };

type Props = {
  params: Promise<{ org: string; team: string; project: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function ProjectMembersPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org, team, project }, query] = await Promise.all([params, searchParams]);
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadProject({ tenancy: clients.tenancy }, { org, team, project });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const access = await loadProjectAccess({ mayI: may, iam }, node);
  const teamPath = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const base = `${teamPath}/projects/${node.projectId}`;
  return (
    <MembersPage
      node={{ level: 'project', prn: node.prn, name: node.name, path: `${base}/members` }}
      searchParams={query}
      iam={iam}
      breadcrumbs={[
        { label: 'Organizations', href: '/iam/orgs' },
        { label: 'Organization', href: `/iam/orgs/${node.orgId}` },
        { label: 'Team', href: teamPath },
        { label: node.name, href: base },
        { label: 'Members' },
      ]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="project" base={base} access={access} current="members" />}
    />
  );
}
