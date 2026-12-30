// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects/[project]/general (SMA-931 spec § 7.1): the Settings tab, with
// rename, archive and restore.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageError } from '../../../../../../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../../../lib/console';
import { ManageSection } from '../../../../../../../manage-section';
import { NodeHeader } from '../../../../../../node-header';
import { NodeTabs } from '../../../../../../node-tabs';
import { archiveProjectAction, renameProjectAction, restoreProjectAction } from '../actions';
import { loadProject, loadProjectAccess, loadProjectGeneral } from '../load';

export const metadata: Metadata = { title: 'General · Project' };

type Props = { params: Promise<{ org: string; team: string; project: string }> };

export default async function ProjectGeneralPage({ params }: Props): Promise<ReactElement> {
  const { org, team, project } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadProject({ tenancy: clients.tenancy }, { org, team, project });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const [access, can] = await Promise.all([loadProjectAccess({ mayI: may, iam }, node), loadProjectGeneral({ mayI: may }, node)]);
  const teamPath = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const base = `${teamPath}/projects/${node.projectId}`;

  return (
    <ConsolePage
      crumbs={[
        { label: 'Organizations', href: '/iam/orgs' },
        { label: 'Organization', href: `/iam/orgs/${node.orgId}` },
        { label: 'Team', href: teamPath },
        { label: node.name, href: base },
        { label: 'Settings' },
      ]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="project" base={base} access={access} current="settings" />}
    >
      <h2 className="text-lg font-semibold">Settings</h2>
      <ManageSection
        node="project"
        prn={node.prn}
        name={node.name}
        slug={node.slug}
        lifecycle={node.lifecycle}
        can={{ rename: can.canRename, archive: can.canArchive, restore: can.canRestore }}
        actions={{ rename: renameProjectAction, archive: archiveProjectAction, restore: restoreProjectAction }}
      />
    </ConsolePage>
  );
}
