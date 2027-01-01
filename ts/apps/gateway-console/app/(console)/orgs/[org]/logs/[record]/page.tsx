// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/logs/[record] — one request (SMA-1163). The head is that of the list. The gateway
// decides who can read the record, and the page asks no mayI(). The URL holds the scope and the record
// id only.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { PageHeader } from '@paigasus/ui';
import { PageError } from '../../../../../_components/page-error';
import { currentSession, discovery, iamClients } from '../../../../../../lib/console';
import { HOME_CRUMB } from '../../../../../../lib/nav';
import { logsPath, nodePath } from '../../../../../../lib/node-tabs';
import { usageCallOptions, usageClient, usageState } from '../../../../../../lib/usage';
import { LOGS_COPY } from '../../../../logs/copy';
import { recordContent } from '../../../../logs/record-body';
import { loadRecord } from '../../../../logs/record-load';
import { loadOrganizationHead } from '../../load';

export const metadata: Metadata = { title: 'Request' };

type Props = { params: Promise<{ org: string; record: string }> };

export default async function OrganizationRecordPage({ params }: Props): Promise<ReactElement> {
  const { org, record } = await params;
  if (!isUuid(org) || !isUuid(record)) notFound();
  const [session, clients] = await Promise.all([currentSession(), iamClients()]);
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const state = usageState(await discovery().getServiceState('gateway', session.accessToken));
  const [client, options] = await Promise.all([state === 'absent' ? null : usageClient(), usageCallOptions()]);
  const scope = { kind: 'organization', orgId: head.orgId } as const;
  const load = await loadRecord({ state, client, options, now: new Date(), users: clients.users }, scope, record);
  if (load.kind === 'page-error') return <PageError error={load.error} />;
  if (load.kind === 'not-found') notFound();

  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organization.name, href: nodePath(scope) }, { label: LOGS_COPY.logs, href: logsPath(scope) }, { label: LOGS_COPY.record }]}
      header={<PageHeader title={LOGS_COPY.record} />}
      className="gap-4"
      data-testid="record-page"
    >
      {await recordContent(load)}
    </ConsolePage>
  );
}
