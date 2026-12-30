// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/models — the Models page of an organization (SMA-1019 spec § 5.1, § 5.2).
// GetOrganization first: a denial is the 403 view through PageError, and nothing else runs.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { PageHeader } from '@paigasus/ui';
import { manageInIam, NodeStatusBadge } from '../../../../_components/node-header';
import { PageError } from '../../../../_components/page-error';
import { getPublicConfig } from '../../../../../lib/config';
import { HOME_CRUMB, iamManageHref } from '../../../../../lib/nav';
import { nodePath } from '../../../../../lib/node-tabs';
import { modelsBlock } from '../../../models/block';
import { loadModels } from '../../../models/load';
import { isArchivedView, lifecycleView, statusColumnLabel } from '../../../node-status';
import { loadSettingsPrelude } from '../../../settings-prelude';
import { loadOrganizationHead } from '../load';

export const metadata: Metadata = { title: 'Models · Organization' };

type Props = { params: Promise<{ org: string }> };

export default async function OrganizationModelsPage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const lifecycle = lifecycleView(head.organization.lifecycle);
  const archived = isArchivedView(lifecycle);
  const view = await loadModels(
    { models: clients.models, mayI: may, iam, gateway, ownerNames: { [head.orgPrn]: head.organization.name } },
    { kind: 'organization', prn: head.orgPrn, writable: lifecycle === 'active', archived },
  );
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'organization', orgId: head.orgId });
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organization.name, href: nodePath({ kind: 'organization', orgId: head.orgId }) }, { label: 'Models' }]}
      header={<PageHeader title="Models" badge={<NodeStatusBadge status={statusColumnLabel(head.organization.lifecycle)} />} meta={<p>{head.organization.slug}</p>} actions={manageInIam(manage)} />}
      data-testid="models-page"
    >
      {await modelsBlock({ view, kind: 'organization', scopePrn: head.orgPrn, archived })}
    </ConsolePage>
  );
}
