// SPDX-License-Identifier: Apache-2.0
//
// /iam/policies (SMA-1119). The custom and the system Cedar policies, read-only. One bounded read of
// ListPolicies fills both cards. The page asks discovery, not mayI(): the nav entry is the affordance,
// and IAM answers a typed URL.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { PageHeader, SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { PageError } from '../../_components/page-error';
import { LIST_ROW_CAP } from '../../../lib/bounded-read';
import { discovery, iamClients, sessionToken } from '../../../lib/console';
import { AccessDegraded } from '../_access/degraded';
import { accessGate, readPolicies } from '../_access/load';
import { splitPolicies, type PolicyRow } from './model';
import { policiesTable } from './policies-table';

export const metadata: Metadata = { title: 'Policies' };

const CRUMBS = [{ label: 'Policies' }];

type CardProps = {
  readonly title: string;
  readonly description: string;
  readonly rows: readonly PolicyRow[];
  readonly truncated: boolean;
  readonly filterLabel: string;
  readonly emptyTitle: string;
};

function PoliciesCard({ title, description, rows, truncated, filterLabel, emptyTitle }: CardProps): ReactElement {
  return (
    <SectionCard title={title} description={description}>
      <DataTable
        table={policiesTable}
        rows={rows}
        label={title}
        mode={{ kind: 'complete', truncated, pageSize: LIST_ROW_CAP, filterLabel }}
        // A cut list with no row does not show that IAM has no policy. The notice of the page is sufficient.
        {...(truncated ? {} : { empty: { title: emptyTitle } })}
      />
    </SectionCard>
  );
}

export default async function PoliciesPage(): Promise<ReactElement> {
  const token = await sessionToken();
  const gate = accessGate(await discovery().getServiceState('iam', token));
  if (gate === 'not-found') notFound();
  if (gate === 'degraded') return <AccessDegraded title="Policies" crumbs={CRUMBS} testId="policies-degraded" />;

  const clients = await iamClients();
  const data = await readPolicies({ authz: clients.authz });
  if (!data.ok) return <PageError error={data.error} />;
  const { custom, system } = splitPolicies(data.value.policies);
  const { truncated } = data.value;

  return (
    <ConsolePage crumbs={CRUMBS} className="gap-6" header={<PageHeader title="Policies" />}>
      <p className="text-muted-foreground text-sm">Tool policies control the tools of agents and models. They are separate.</p>
      {truncated ? <p className="text-muted-foreground text-sm">The list shows the first 1000 policies.</p> : null}
      <PoliciesCard
        title="Custom policies"
        description="These policies change access on the whole platform."
        rows={custom}
        truncated={truncated}
        filterLabel="Filter custom policies"
        emptyTitle="No custom policies"
      />
      <PoliciesCard
        title="System policies"
        description="Paigasus maintains these policies. You cannot change them."
        rows={system}
        truncated={truncated}
        filterLabel="Filter system policies"
        emptyTitle="No system policies"
      />
    </ConsolePage>
  );
}
