// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/general (SMA-931 spec § 7.1): the Settings tab, with rename, archive and restore.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageError } from '../../../../_components/page-error';
import { iamClients, mayI } from '../../../../../lib/console';
import { ManageSection } from '../../../manage-section';
import { NodeHeader } from '../../node-header';
import { NodeTabs } from '../../node-tabs';
import { archiveOrganizationAction, renameOrganizationAction, restoreOrganizationAction } from '../actions';
import { loadOrganization, loadOrganizationAccess, loadOrganizationGeneral } from '../load';

export const metadata: Metadata = { title: 'General · Organization' };

type Props = { params: Promise<{ org: string }> };

export default async function OrganizationGeneralPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadOrganization({ tenancy: clients.tenancy }, { org });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const [access, can] = await Promise.all([loadOrganizationAccess({ mayI: may }, node), loadOrganizationGeneral({ mayI: may }, node)]);

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: node.name, href: `/iam/orgs/${node.orgId}` }, { label: 'Settings' }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="organization" base={`/iam/orgs/${node.orgId}`} access={access} current="settings" />}
    >
      <h2 className="text-lg font-semibold">Settings</h2>
      <ManageSection
        node="organization"
        prn={node.prn}
        name={node.name}
        slug={node.slug}
        lifecycle={node.lifecycle}
        can={{ rename: can.canRename, archive: can.canArchive, restore: can.canRestore }}
        actions={{ rename: renameOrganizationAction, archive: archiveOrganizationAction, restore: restoreOrganizationAction }}
      />
    </ConsolePage>
  );
}
