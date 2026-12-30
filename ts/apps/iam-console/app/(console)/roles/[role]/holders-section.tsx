// SPDX-License-Identifier: Apache-2.0
//
// The card "Who has this role" (SMA-1117). SERVER component. IAM gives a complete answer only for a
// role that exists only at Root. For each other role the Members pages hold the answer.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import type { IamResult } from '@paigasus/console-core';
import { SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { SectionError } from '../../../_components/section-error';
import { holdersTable, type HolderTableRow } from './holders-table';
import type { RoleHolders } from './load';

export type HoldersView = { readonly kind: 'unknown-scope' } | { readonly kind: 'members' } | { readonly kind: 'root'; readonly data: IamResult<RoleHolders> };

function RootHolders({ data }: { readonly data: IamResult<RoleHolders> }): ReactElement {
  if (!data.ok) return <SectionError error={data.error} />;
  const { holders, cut } = data.value;
  // It names each field: each field of a row goes to the browser.
  const rows = holders.map((holder): HolderTableRow => ({ grantId: holder.grantId, principalPrn: holder.principalPrn, name: holder.name, email: holder.email }));
  return (
    <div className="flex flex-col gap-3">
      {cut ? <p className="text-muted-foreground text-sm">The list shows the first 50 holders.</p> : null}
      <DataTable table={holdersTable} rows={rows} label="Who has this role" mode={{ kind: 'complete', truncated: cut, filterLabel: 'Filter holders' }} empty={{ title: 'Nobody has this role' }} />
    </div>
  );
}

export function HoldersSection({ view }: { readonly view: HoldersView }): ReactElement {
  return (
    <SectionCard title="Who has this role">
      {view.kind === 'root' ? <RootHolders data={view.data} /> : null}
      {view.kind === 'unknown-scope' ? <p className="text-sm">The console does not know where this role can be granted.</p> : null}
      {view.kind === 'members' ? (
        <div className="flex flex-col items-start gap-2 text-sm">
          <p>Open the Members page of an organization, a team or a project and filter by this role.</p>
          <ZoneLink href="/iam/orgs" className="hover:underline">
            Organizations
          </ZoneLink>
        </div>
      ) : null}
    </SectionCard>
  );
}
