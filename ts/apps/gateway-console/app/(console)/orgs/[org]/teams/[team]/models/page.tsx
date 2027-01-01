// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/teams/[team]/models — the Models tab of a team (SMA-1019 spec § 5.1, § 5.2).
// The head is that of the Overview tab, so a URL that pairs one organization with another
// organization's team never shows the team.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, TabNav } from '@paigasus/app-shell';
import { isUuid, organizationPrn } from '@paigasus/console-core';
import { NodeHeader } from '../../../../../../_components/node-header';
import { PageError } from '../../../../../../_components/page-error';
import { getPublicConfig } from '../../../../../../../lib/config';
import { myScopes } from '../../../../../../../lib/console';
import { iamManageHref, HOME_CRUMB } from '../../../../../../../lib/nav';
import { nodePath, nodeTabs } from '../../../../../../../lib/node-tabs';
import { usageState } from '../../../../../../../lib/usage';
import { mayReadNodeUsage } from '../../../../../../../lib/usage-tab';
import { modelsBlock } from '../../../../../models/block';
import { loadModels } from '../../../../../models/load';
import { isArchivedView, lifecycleView, statusColumnLabel } from '../../../../../node-status';
import { loadSettingsPrelude } from '../../../../../settings-prelude';
import { loadTeamHead } from '../load';

export const metadata: Metadata = { title: 'Models · Team' };

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamModelsPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  if (!isUuid(org) || !isUuid(team)) notFound();
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const head = await loadTeamHead(clients.tenancy, org, team);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const lifecycle = lifecycleView(head.team.lifecycle);
  const archived = isArchivedView(lifecycle);
  const ownerNames = { [head.teamPrn]: head.team.name, ...(head.organizationName !== null && { [organizationPrn(head.orgId)]: head.organizationName }) };
  const view = await loadModels({ models: clients.models, mayI: may, iam, gateway, ownerNames }, { kind: 'team', prn: head.teamPrn, writable: lifecycle === 'active', archived });
  const node = { kind: 'team', orgId: head.orgId, teamId: head.teamId } as const;
  const usageTab = usageState(gateway) !== 'absent' && mayReadNodeUsage(await myScopes(), node, null);
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'team', orgId: head.orgId, teamId: head.teamId });
  return (
    <ConsolePage
      crumbs={[
        HOME_CRUMB,
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        { label: head.team.name, href: nodePath({ kind: 'team', orgId: head.orgId, teamId: head.teamId }) },
        { label: 'Models' },
      ]}
      header={<NodeHeader name={head.team.name} status={statusColumnLabel(head.team.lifecycle)} slug={head.team.slug} manage={manage} />}
      tabs={<TabNav label="Sections" items={nodeTabs(node, { usage: usageTab })} current="models" />}
      data-testid="models-page"
    >
      {await modelsBlock({ view, kind: 'team', scopePrn: head.teamPrn, archived })}
    </ConsolePage>
  );
}
