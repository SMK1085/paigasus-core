// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects/[project]/general (SMA-931 spec § 7.1): rename, archive and restore.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { PageError } from '../../../../../../../../_components/page-error';
import { iamClients, mayI } from '../../../../../../../../../lib/console';
import { ManageSection } from '../../../../../../../manage-section';
import { NodeHeader } from '../../../../../../node-header';
import { archiveProjectAction, renameProjectAction, restoreProjectAction } from '../actions';
import { loadProject, loadProjectGeneral } from '../load';

type Props = { params: Promise<{ org: string; team: string; project: string }> };

export default async function ProjectGeneralPage({ params }: Props): Promise<ReactElement> {
  const { org, team, project } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadProject({ tenancy: clients.tenancy }, { org, team, project });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const can = await loadProjectGeneral({ mayI: may }, node);
  const teamPath = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;

  return (
    <div className="flex flex-col gap-8 p-6">
      <Breadcrumbs
        items={[
          { label: 'Organizations', href: '/iam/orgs' },
          { label: 'Organization', href: `/iam/orgs/${node.orgId}` },
          { label: 'Team', href: teamPath },
          { label: node.name, href: `${teamPath}/projects/${node.projectId}` },
          { label: 'General' },
        ]}
      />
      <NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />
      <h2 className="text-lg font-semibold">General</h2>
      <ManageSection
        node="project"
        prn={node.prn}
        name={node.name}
        slug={node.slug}
        lifecycle={node.lifecycle}
        can={{ rename: can.canRename, archive: can.canArchive, restore: can.canRestore }}
        actions={{ rename: renameProjectAction, archive: archiveProjectAction, restore: restoreProjectAction }}
      />
    </div>
  );
}
