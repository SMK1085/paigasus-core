// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/teams/[team]/models — the Models tab of a team (SMA-1019 spec § 5.1, § 5.2).
// The head is that of the Overview tab, so a URL that pairs one organization with another
// organization's team never shows the team.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid, organizationPrn } from '@paigasus/console-core';
import { NodeTabs } from '../../../../../../_components/node-tabs';
import { PageError } from '../../../../../../_components/page-error';
import { SettingsHeader } from '../../../../../../_components/settings-header';
import { getPublicConfig } from '../../../../../../../lib/config';
import { GATEWAY_BASE_PATH, iamManageHref } from '../../../../../../../lib/nav';
import { nodePath } from '../../../../../../../lib/node-tabs';
import { modelsBlock } from '../../../../../models/block';
import { loadModels } from '../../../../../models/load';
import { lifecycleView, statusColumnLabel } from '../../../../../node-status';
import { loadSettingsPrelude } from '../../../../../settings-prelude';
import { loadTeamHead } from '../load';

type Props = { params: Promise<{ org: string; team: string }> };

export default async function TeamModelsPage({ params }: Props): Promise<ReactElement> {
  const { org, team } = await params;
  if (!isUuid(org) || !isUuid(team)) notFound();
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const head = await loadTeamHead(clients.tenancy, org, team);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const lifecycle = lifecycleView(head.team.lifecycle);
  const archived = lifecycle === 'archived' || lifecycle === 'archived-parent';
  const ownerNames = { [head.teamPrn]: head.team.name, ...(head.organizationName !== null && { [organizationPrn(head.orgId)]: head.organizationName }) };
  const view = await loadModels({ models: clients.models, mayI: may, iam, gateway, ownerNames }, { kind: 'team', prn: head.teamPrn, orgId: head.orgId, writable: lifecycle === 'active', archived });
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'team', orgId: head.orgId, teamId: head.teamId });
  return (
    <ConsolePage
      crumbs={[
        { label: 'Overview', href: `${GATEWAY_BASE_PATH}/overview` },
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        { label: head.team.name, href: nodePath({ kind: 'team', orgId: head.orgId, teamId: head.teamId }) },
        { label: 'Models' },
      ]}
      data-testid="models-page"
    >
      <SettingsHeader name={head.team.name} status={statusColumnLabel(head.team.lifecycle)} slug={head.team.slug} manage={manage} />
      <NodeTabs node={{ kind: 'team', orgId: head.orgId, teamId: head.teamId }} current="models" />
      {await modelsBlock({ view, kind: 'team', scopePrn: head.teamPrn, archived })}
    </ConsolePage>
  );
}
