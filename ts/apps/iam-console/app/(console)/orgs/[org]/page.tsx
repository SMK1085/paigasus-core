// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org] (SMA-931 spec § 7.1): the overview. A navigation is a user action, so this page always
// asks IAM; mayI() only hides a row. It reads no query string, so an old `offset` or `moffset` does nothing.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { Breadcrumbs } from '@paigasus/app-shell';
import { PageError } from '../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../lib/console';
import { NodeHeader } from '../node-header';
import { OverviewRows } from '../overview-rows';
import { loadOrganization, loadOrganizationOverview } from './load';

type Props = { params: Promise<{ org: string }> };

export default async function OrganizationPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadOrganization({ tenancy: clients.tenancy }, { org });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const data = await loadOrganizationOverview({ tenancy: clients.tenancy, authz: clients.authz, iam, mayI: may }, node);

  return (
    <div className="flex flex-col gap-8 p-6">
      <Breadcrumbs items={[{ label: 'Organizations', href: '/iam/orgs' }, { label: node.name }]} />
      <NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />
      <OverviewRows label="Organization settings" base={`/iam/orgs/${node.orgId}`} data={data} childList={{ title: 'Teams', description: 'Teams in this organization' }} />
    </div>
  );
}
