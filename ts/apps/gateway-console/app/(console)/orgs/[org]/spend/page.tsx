// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/spend — the cost of an organization (SMA-1150). As on the Usage page,
// GetOrganization comes first, the gateway selects the view and the page asks no mayI(). The table
// "By user" adds at most one BatchGetUsers call, and the own view has no such table.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid, organizationPrn } from '@paigasus/console-core';
import { UsageBreakdownOrder } from '@paigasus/sdk/usage/types';
import { PageHeader } from '@paigasus/ui';
import { PageError } from '../../../../_components/page-error';
import { currentSession, discovery, iamClients } from '../../../../../lib/console';
import { GATEWAY_BASE_PATH, HOME_CRUMB } from '../../../../../lib/nav';
import { nodePath } from '../../../../../lib/node-tabs';
import { usageCallOptions, usageClient, usageState } from '../../../../../lib/usage';
import { reportLinks } from '../../../logs/links';
import { USAGE_COPY } from '../../../usage/copy';
import { UsageFrame, UsageUnavailable } from '../../../usage/frame';
import { loadUsage } from '../../../usage/load';
import { namePrincipals } from '../../../usage/principals';
import type { RawQuery } from '../../../usage/query';
import { SpendBody } from '../../../usage/spend-body';
import { loadOrganizationHead } from '../load';

export const metadata: Metadata = { title: 'Spend' };

type Props = { params: Promise<{ org: string }>; searchParams: Promise<RawQuery> };

export default async function OrganizationSpendPage({ params, searchParams }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const [session, clients] = await Promise.all([currentSession(), iamClients()]);
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const state = usageState(await discovery().getServiceState('gateway', session.accessToken));
  const [client, options, raw] = await Promise.all([state === 'absent' ? null : usageClient(), usageCallOptions(), searchParams]);
  const scope = { kind: 'organization', orgId: head.orgId } as const;
  let load = await loadUsage({ state, client, options, now: new Date() }, scope, raw, { principals: true, order: UsageBreakdownOrder.COST });
  if (load.kind === 'page-error') return <PageError error={load.error} />;
  if (load.kind === 'ok' && load.report.visibility === 'scope' && load.report.breakdowns.principal !== undefined) {
    const principal = await namePrincipals(clients.users, organizationPrn(head.orgId), load.report.breakdowns.principal);
    load = { ...load, report: { ...load.report, breakdowns: { ...load.report.breakdowns, principal } } };
  }

  const path = `${GATEWAY_BASE_PATH}/orgs/${head.orgId}/spend`;
  // A `const`, so that the function of the frame reads the narrowed type.
  const shown = load;
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organization.name, href: nodePath({ kind: 'organization', orgId: head.orgId }) }, { label: 'Spend' }]}
      header={<PageHeader title="Spend" meta={<p>{USAGE_COPY.spendSubtitle}</p>} />}
      className="gap-4"
      data-testid="spend-page"
    >
      {shown.kind === 'unavailable' ? (
        <UsageUnavailable />
      ) : (
        await UsageFrame({ load: shown, path, page: 'spend', children: (report, range) => <SpendBody report={report} range={range} links={reportLinks(report, scope, shown.query, range)} /> })
      )}
    </ConsolePage>
  );
}
