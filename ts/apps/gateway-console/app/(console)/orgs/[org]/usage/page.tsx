// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/usage — the requests and tokens of an organization (SMA-1149). GetOrganization
// comes first: a denial is the 403 view through PageError, and no usage call runs. The gateway then
// selects the view of the caller, so this page asks no mayI().
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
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
import type { RawQuery } from '../../../usage/query';
import { UsageBody } from '../../../usage/usage-body';
import { loadOrganizationHead } from '../load';

export const metadata: Metadata = { title: 'Usage' };

type Props = { params: Promise<{ org: string }>; searchParams: Promise<RawQuery> };

export default async function OrganizationUsagePage({ params, searchParams }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const [session, clients] = await Promise.all([currentSession(), iamClients()]);
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const state = usageState(await discovery().getServiceState('gateway', session.accessToken));
  const [client, options, raw] = await Promise.all([state === 'absent' ? null : usageClient(), usageCallOptions(), searchParams]);
  const scope = { kind: 'organization', orgId: head.orgId } as const;
  const load = await loadUsage({ state, client, options, now: new Date() }, scope, raw);
  if (load.kind === 'page-error') return <PageError error={load.error} />;

  const path = `${GATEWAY_BASE_PATH}/orgs/${head.orgId}/usage`;
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organization.name, href: nodePath({ kind: 'organization', orgId: head.orgId }) }, { label: 'Usage' }]}
      header={<PageHeader title="Usage" meta={<p>{USAGE_COPY.subtitle}</p>} />}
      className="gap-4"
      data-testid="usage-page"
    >
      {load.kind === 'unavailable' ? (
        <UsageUnavailable />
      ) : (
        await UsageFrame({ load, path, page: 'usage', children: (report, range) => <UsageBody report={report} range={range} links={reportLinks(report, scope, load.query, range)} /> })
      )}
    </ConsolePage>
  );
}
