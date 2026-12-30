// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/members (SMA-931 spec § 7.3). Thin: it loads the organization and calls the shared
// Members page helper.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { PageError } from '../../../../_components/page-error';
import { iamClients, mayI } from '../../../../../lib/console';
import { MembersPage } from '../../_members/members-page';
import { NodeHeader } from '../../node-header';
import { NodeTabs } from '../../node-tabs';
import { loadOrganization, loadOrganizationAccess } from '../load';

export const metadata: Metadata = { title: 'Members · Organization' };

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function OrganizationMembersPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadOrganization({ tenancy: clients.tenancy }, { org });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const access = await loadOrganizationAccess({ mayI: may }, node);
  const path = `/iam/orgs/${node.orgId}/members`;
  return (
    <MembersPage
      node={{ level: 'organization', prn: node.prn, name: node.name, path }}
      searchParams={query}
      breadcrumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: node.name, href: `/iam/orgs/${node.orgId}` }, { label: 'Members' }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="organization" base={`/iam/orgs/${node.orgId}`} access={access} current="members" />}
    />
  );
}
