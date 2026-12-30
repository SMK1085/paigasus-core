// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org] (SMA-931 spec § 7.1): the overview. A navigation is a user action, so this page always
// asks IAM; mayI() only hides a tab or a card. It reads no query string, so an old `offset` or `moffset` does nothing.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageError } from '../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../lib/console';
import { NodeHeader } from '../node-header';
import { NodeTabs } from '../node-tabs';
import { NodeStats } from '../node-stats';
import { loadOrganization, loadOrganizationAccess, loadOrganizationOverview } from './load';

export const metadata: Metadata = { title: 'Organization' };

type Props = { params: Promise<{ org: string }> };

export default async function OrganizationPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadOrganization({ tenancy: clients.tenancy }, { org });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const access = await loadOrganizationAccess({ mayI: may }, node);
  const stats = await loadOrganizationOverview({ tenancy: clients.tenancy, authz: clients.authz, iam }, node, access);
  const base = `/iam/orgs/${node.orgId}`;

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: node.name }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="organization" base={base} access={access} current="overview" />}
    >
      <NodeStats level="organization" base={base} stats={stats} />
    </ConsolePage>
  );
}
