// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/models — the Models tab of an organization (SMA-1019 spec § 5.1, § 5.2).
// GetOrganization first: a denial is the 403 view through PageError, and nothing else runs.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { NodeTabs } from '../../../../_components/node-tabs';
import { PageError } from '../../../../_components/page-error';
import { SettingsHeader } from '../../../../_components/settings-header';
import { getPublicConfig } from '../../../../../lib/config';
import { GATEWAY_BASE_PATH, iamManageHref } from '../../../../../lib/nav';
import { nodePath } from '../../../../../lib/node-tabs';
import { modelsBlock } from '../../../models/block';
import { loadModels } from '../../../models/load';
import { lifecycleView, statusColumnLabel } from '../../../node-status';
import { loadSettingsPrelude } from '../../../settings-prelude';
import { loadOrganizationHead } from '../load';

type Props = { params: Promise<{ org: string }> };

export default async function OrganizationModelsPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const lifecycle = lifecycleView(head.organization.lifecycle);
  const archived = lifecycle === 'archived' || lifecycle === 'archived-parent';
  const view = await loadModels(
    { models: clients.models, mayI: may, iam, gateway, ownerNames: { [head.orgPrn]: head.organization.name } },
    { kind: 'organization', prn: head.orgPrn, orgId: head.orgId, writable: lifecycle === 'active', archived },
  );
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'organization', orgId: head.orgId });
  return (
    <ConsolePage
      crumbs={[{ label: 'Overview', href: `${GATEWAY_BASE_PATH}/overview` }, { label: head.organization.name, href: nodePath({ kind: 'organization', orgId: head.orgId }) }, { label: 'Models' }]}
      data-testid="models-page"
    >
      <SettingsHeader name={head.organization.name} status={statusColumnLabel(head.organization.lifecycle)} slug={head.organization.slug} manage={manage} />
      <NodeTabs node={{ kind: 'organization', orgId: head.orgId }} current="models" />
      {await modelsBlock({ view, kind: 'organization', scopePrn: head.orgPrn, archived })}
    </ConsolePage>
  );
}
