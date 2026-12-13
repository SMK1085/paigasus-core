// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/general (SMA-931 spec § 7.1): rename, archive and restore.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { PageError } from '../../../../_components/page-error';
import { iamClients, mayI } from '../../../../../lib/console';
import { ManageSection } from '../../../manage-section';
import { NodeHeader } from '../../node-header';
import { archiveOrganizationAction, renameOrganizationAction, restoreOrganizationAction } from '../actions';
import { loadOrganization, loadOrganizationGeneral } from '../load';

type Props = { params: Promise<{ org: string }> };

export default async function OrganizationGeneralPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadOrganization({ tenancy: clients.tenancy }, { org });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const can = await loadOrganizationGeneral({ mayI: may }, node);

  return (
    <div className="flex flex-col gap-8 p-6">
      <Breadcrumbs items={[{ label: 'Organizations', href: '/iam/orgs' }, { label: node.name, href: `/iam/orgs/${node.orgId}` }, { label: 'General' }]} />
      <NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />
      <h2 className="text-lg font-semibold">General</h2>
      <ManageSection
        node="organization"
        prn={node.prn}
        name={node.name}
        slug={node.slug}
        lifecycle={node.lifecycle}
        can={{ rename: can.canRename, archive: can.canArchive, restore: can.canRestore }}
        actions={{ rename: renameOrganizationAction, archive: archiveOrganizationAction, restore: restoreOrganizationAction }}
      />
    </div>
  );
}
