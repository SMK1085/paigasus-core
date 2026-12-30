// SPDX-License-Identifier: Apache-2.0
//
// /iam/roles (SMA-1117). Each system role, where it can be granted and how many actions it has. The
// page asks discovery, not mayI(): the nav entry is the affordance, and IAM answers a typed URL.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { EmptyState, PageHeader, SectionCard } from '@paigasus/ui';
import { PageError } from '../../_components/page-error';
import { discovery, iamClients, sessionToken } from '../../../lib/console';
import { AccessDegraded } from '../_access/degraded';
import { accessGate, readPolicies } from '../_access/load';
import { toRoles } from './model';
import { RolesTable } from './roles-table';

export const metadata: Metadata = { title: 'Roles' };

const CRUMBS = [{ label: 'Roles' }];

export default async function RolesPage(): Promise<ReactElement> {
  const token = await sessionToken();
  const gate = accessGate(await discovery().getServiceState('iam', token));
  if (gate === 'not-found') notFound();
  if (gate === 'degraded') return <AccessDegraded title="Roles" crumbs={CRUMBS} testId="roles-degraded" />;

  const clients = await iamClients();
  const data = await readPolicies({ authz: clients.authz });
  if (!data.ok) return <PageError error={data.error} />;
  const roles = toRoles(data.value.policies);

  return (
    <ConsolePage crumbs={CRUMBS} className="gap-6" header={<PageHeader title="Roles" />}>
      <SectionCard title="System roles" description="Paigasus defines these roles. You cannot change them.">
        <div className="flex flex-col gap-3">
          {data.value.truncated ? <p className="text-muted-foreground text-sm">IAM has more than 1000 policies. A role can be missing here.</p> : null}
          {/* A cut list with no role does not show that IAM has no role. The notice above is sufficient. */}
          {roles.length > 0 ? <RolesTable roles={roles} /> : data.value.truncated ? null : <EmptyState headingLevel={3} title="No roles" />}
        </div>
      </SectionCard>
    </ConsolePage>
  );
}
