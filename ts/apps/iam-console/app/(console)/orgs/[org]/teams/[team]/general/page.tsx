// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/general (SMA-931 spec § 7.1): the Settings tab, with rename, archive and restore.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageError } from '../../../../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../lib/console';
import { ManageSection } from '../../../../../manage-section';
import { NodeHeader } from '../../../../node-header';
import { NodeTabs } from '../../../../node-tabs';
import { archiveTeamAction, renameTeamAction, restoreTeamAction } from '../actions';
import { loadTeam, loadTeamAccess, loadTeamGeneral } from '../load';

export const metadata: Metadata = { title: 'General · Team' };

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamGeneralPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadTeam({ tenancy: clients.tenancy }, { org, team });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const base = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const [access, can] = await Promise.all([loadTeamAccess({ mayI: may, iam }, node), loadTeamGeneral({ mayI: may }, node)]);

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: 'Organization', href: `/iam/orgs/${node.orgId}` }, { label: node.name, href: base }, { label: 'Settings' }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="team" base={base} access={access} current="settings" />}
    >
      <h2 className="text-lg font-semibold">Settings</h2>
      <ManageSection
        node="team"
        prn={node.prn}
        name={node.name}
        slug={node.slug}
        lifecycle={node.lifecycle}
        can={{ rename: can.canRename, archive: can.canArchive, restore: can.canRestore }}
        actions={{ rename: renameTeamAction, archive: archiveTeamAction, restore: restoreTeamAction }}
      />
    </ConsolePage>
  );
}
