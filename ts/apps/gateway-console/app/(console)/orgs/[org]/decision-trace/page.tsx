// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/decision-trace (SMA-802 spec § 5.9). The same head as the playground: a value
// that is not a UUID is not-found, and a GetOrganization denial or absence gives the org page's
// not-found or 403 view. There is NO mayI check (D23): the gateway decides who may export. Discovery
// decides only whether the form exists. The page shows no limit number before an export.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { PageHeader } from '@paigasus/ui';
import { DecisionTraceForm } from '../../../../_components/decision-trace-form';
import { gatewayView } from '../../../../_components/gateway-state';
import { PageError } from '../../../../_components/page-error';
import { GATEWAY_BASE_PATH, HOME_CRUMB } from '../../../../../lib/nav';
import { NOT_AVAILABLE_MESSAGE } from '../../../../../lib/decision-trace-route';
import { loadSettingsPrelude } from '../../../settings-prelude';
import { loadOrganizationHead } from '../load';

export const metadata: Metadata = { title: 'Decision trace' };

type Props = { params: Promise<{ org: string }> };

export default async function DecisionTracePage({ params }: Props): Promise<ReactElement> {
  const { org } = await params;
  if (!isUuid(org)) notFound();
  const { clients, gateway } = await loadSettingsPrelude();
  const head = await loadOrganizationHead(clients.tenancy, org);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: head.organization.name, href: `${GATEWAY_BASE_PATH}/orgs/${head.orgId}` }, { label: 'Decision trace' }]}
      header={<PageHeader title="Decision trace" />}
      className="gap-6"
      data-testid="decision-trace-page"
    >
      {gatewayView(gateway).decisionTrace ? (
        <DecisionTraceForm orgId={head.orgId} />
      ) : (
        <p role="status" data-testid="decision-trace-unavailable">
          {NOT_AVAILABLE_MESSAGE}
        </p>
      )}
    </ConsolePage>
  );
}
