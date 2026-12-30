// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/keys — the API keys of an organization (SMA-1095): its service accounts and
// their keys. GetOrganization first (in the loader): a denial is the 403 view through PageError,
// and nothing else runs. A section failure never fails the page. This page never redirects: the
// organization page sends an old `?sa=` link here.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { PageHeader } from '@paigasus/ui';
import { PageError } from '../../../../_components/page-error';
import { HOME_CRUMB } from '../../../../../lib/nav';
import { nodePath } from '../../../../../lib/node-tabs';
import { parseOffset } from '../../../../../lib/paging';
import { serviceAccountsBlock } from '../../../service-accounts/block';
import { parseAccountParam, parseKeyParam } from '../../../service-accounts/service-account-id';
import { loadSettingsPrelude } from '../../../settings-prelude';
import { loadOrganizationKeys } from './load';

export const metadata: Metadata = { title: 'API keys' };

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function OrganizationKeysPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org)) notFound();
  const { clients, may, iam, callerPrn } = await loadSettingsPrelude();
  const data = await loadOrganizationKeys(
    { tenancy: clients.tenancy, serviceAccounts: clients.serviceAccounts, authz: clients.authz, toolPolicies: clients.toolPolicies, users: clients.users, callerPrn, mayI: may, iam, now: Date.now },
    { org, saOffset: parseOffset(query['saOffset']), keyOffset: parseOffset(query['keyOffset']), sa: parseAccountParam(query['sa']), tools: parseKeyParam(query['tools']) },
  );
  if (data.kind === 'not-found') notFound();
  if (data.kind === 'error') return <PageError error={data.error} />;

  const orgPath = nodePath({ kind: 'organization', orgId: data.orgId });
  return (
    <ConsolePage crumbs={[HOME_CRUMB, { label: data.organization.name, href: orgPath }, { label: 'API keys' }]} header={<PageHeader title="API keys" />} data-testid="keys-page">
      {await serviceAccountsBlock({ view: data.section, ownerKind: 'organization', ownerPrn: data.orgPrn, path: `${orgPath}/keys` })}
    </ConsolePage>
  );
}
