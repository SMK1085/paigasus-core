// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team] (SMA-931 spec § 7.1): the overview. A navigation is a user action, so this page
// always asks IAM; mayI() only hides a tab or a card. It reads no query string. The breadcrumb does not name the
// organization: a user with a team role only can have no access to GetOrganization (spec § 5.2).
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageError } from '../../../../../_components/page-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../lib/console';
import { NodeHeader } from '../../../node-header';
import { NodeTabs } from '../../../node-tabs';
import { NodeStats } from '../../../node-stats';
import { loadTeam, loadTeamAccess, loadTeamOverview } from './load';

export const metadata: Metadata = { title: 'Team' };

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadTeam({ tenancy: clients.tenancy }, { org, team });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const base = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const access = await loadTeamAccess({ mayI: may, iam }, node);
  const stats = await loadTeamOverview({ tenancy: clients.tenancy, authz: clients.authz, iam }, node, access);

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: 'Organization', href: `/iam/orgs/${node.orgId}` }, { label: node.name }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="team" base={base} access={access} current="overview" />}
    >
      <NodeStats level="team" base={base} stats={stats} />
    </ConsolePage>
  );
}
