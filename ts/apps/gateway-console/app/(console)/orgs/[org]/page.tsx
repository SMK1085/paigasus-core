// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org] — the organization settings (SMA-636 spec § 4.1, § 4.2). It replaces the
// SMA-512 scope route, which changed only the URL and the breadcrumbs.
//
// GetOrganization first (in the loader): a denial is the 403 view through PageError, and nothing
// else runs; this route is still why forbidden.tsx is reachable in this zone. Then the stat cards,
// the people section and the Projects list. A section failure never fails the page.
//
// The service accounts are on the API keys page (SMA-1095). An old link with `?sa=` goes there,
// before this page asks IAM anything.
//
// Rename and archive of the organization stay in the IAM zone (D10): the page links there when the
// zone map has an IAM zone (§ 4.4).
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound, redirect } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { gatewayView } from '../../../_components/gateway-state';
import { GatewayStateLine } from '../../../_components/gateway-state-line';
import { NodeHeader } from '../../../_components/node-header';
import { PageError } from '../../../_components/page-error';
import { getPublicConfig } from '../../../../lib/config';
import { iamManageHref, HOME_CRUMB } from '../../../../lib/nav';
import { statusColumnLabel } from '../../node-status';
import { peopleModelAccessBlock } from '../../people-model-access/block';
import { loadSettingsPrelude } from '../../settings-prelude';
import { keysRedirectPath } from './keys/load';
import { loadOrganizationSettings } from './load';
import { projectsBlock } from './projects-block';
import { statsBlock } from './stats-block';

export const metadata: Metadata = { title: 'Organization' };

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function OrganizationSettingsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  if (query['sa'] !== undefined) redirect(keysRedirectPath(org, query));
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const data = await loadOrganizationSettings({ tenancy: clients.tenancy, authz: clients.authz, models: clients.models, serviceAccounts: clients.serviceAccounts, mayI: may, iam }, { org });
  if (data.kind === 'not-found') notFound();
  if (data.kind === 'error') return <PageError error={data.error} />;

  const manage = iamManageHref(getPublicConfig().zones, { kind: 'organization', orgId: data.orgId });
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: data.organization.name }]}
      header={
        <NodeHeader
          name={data.organization.name}
          status={statusColumnLabel(data.organization.lifecycle)}
          slug={data.organization.slug}
          extra={<GatewayStateLine view={gatewayView(gateway)} />}
          manage={manage}
        />
      }
      data-testid="org-settings"
    >
      {statsBlock({ orgId: data.orgId, stats: data.stats, projects: data.projects })}
      {await peopleModelAccessBlock({ view: data.people })}
      {await projectsBlock({ orgId: data.orgId, projects: data.projects })}
    </ConsolePage>
  );
}
