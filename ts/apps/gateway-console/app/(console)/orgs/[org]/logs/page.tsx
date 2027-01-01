// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/logs — the single requests of an organization (SMA-1162). As on the Usage page,
// GetOrganization comes first, the gateway selects the view and the page asks no mayI(). A denial is the
// 403 view, and no usage call runs.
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
import { LOGS_COPY } from '../../../logs/copy';
import { LogsFrame } from '../../../logs/frame';
import { loadLogs } from '../../../logs/load';
import { UsageUnavailable } from '../../../usage/frame';
import type { RawQuery } from '../../../usage/query';
import { loadOrganizationHead } from '../load';

export const metadata: Metadata = { title: 'Logs' };

type Props = { params: Promise<{ org: string }>; searchParams: Promise<RawQuery> };

export default async function OrganizationLogsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const [session, clients] = await Promise.all([currentSession(), iamClients()]);
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const state = usageState(await discovery().getServiceState('gateway', session.accessToken));
  const [client, options, raw] = await Promise.all([state === 'absent' ? null : usageClient(), usageCallOptions(), searchParams]);
  const now = new Date();
  const load = await loadLogs({ state, client, options, now, users: clients.users }, { kind: 'organization', orgId: head.orgId }, raw);
  if (load.kind === 'page-error') return <PageError error={load.error} />;

  const path = `${GATEWAY_BASE_PATH}/orgs/${head.orgId}/logs`;
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organization.name, href: nodePath({ kind: 'organization', orgId: head.orgId }) }, { label: 'Logs' }]}
      header={<PageHeader title="Logs" meta={<p>{LOGS_COPY.subtitle}</p>} />}
      className="gap-4"
      data-testid="logs-page"
    >
      {load.kind === 'unavailable' ? <UsageUnavailable /> : await LogsFrame({ load, path, node: false, now })}
    </ConsolePage>
  );
}
