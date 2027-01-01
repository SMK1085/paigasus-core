// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/teams/[team]/usage — the tab "Usage" of a team (SMA-1150). The head is that of
// the other tabs, so a URL that pairs one organization with another organization's team never shows the
// team. The page asks no mayI(): the gateway gives 403 to a caller with no right.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, TabNav } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { NodeHeader } from '../../../../../../_components/node-header';
import { PageError } from '../../../../../../_components/page-error';
import { getPublicConfig } from '../../../../../../../lib/config';
import { iamClients } from '../../../../../../../lib/console';
import { iamManageHref, HOME_CRUMB } from '../../../../../../../lib/nav';
import { nodePath, nodeTabs } from '../../../../../../../lib/node-tabs';
import { statusColumnLabel } from '../../../../../node-status';
import { nodeUsage } from '../../../../../usage/node-content';
import type { RawQuery } from '../../../../../usage/query';
import { loadTeamHead } from '../load';

export const metadata: Metadata = { title: 'Usage · Team' };

type Props = { params: Promise<{ org: string; team: string }>; searchParams: Promise<RawQuery> };

export default async function TeamUsagePage({ params, searchParams }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  if (!isUuid(org) || !isUuid(team)) notFound();
  const clients = await iamClients();
  const head = await loadTeamHead(clients.tenancy, org, team);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const node = { kind: 'team', orgId: head.orgId, teamId: head.teamId } as const;
  const view = await nodeUsage(node, `${nodePath(node)}/usage`, searchParams);
  if (view.kind === 'page-error') return view.view;
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'team', orgId: head.orgId, teamId: head.teamId });
  return (
    <ConsolePage
      crumbs={[
        HOME_CRUMB,
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        { label: head.team.name, href: nodePath(node) },
        { label: 'Usage' },
      ]}
      header={<NodeHeader name={head.team.name} status={statusColumnLabel(head.team.lifecycle)} slug={head.team.slug} manage={manage} logs={view.logs} />}
      tabs={<TabNav label="Sections" items={nodeTabs(node, { usage: view.usage })} current="usage" />}
      className="gap-4"
      data-testid="usage-page"
    >
      {view.content}
    </ConsolePage>
  );
}
