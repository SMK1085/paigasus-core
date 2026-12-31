// SPDX-License-Identifier: Apache-2.0
//
// The card "Who has this role" (SMA-1117). SERVER component. IAM gives a complete answer only for a
// role that exists only at Root. For each other role the Members pages hold the answer. No Members page
// shows a grant at one agent (SMA-1073): the page of the agent in the agents console shows it.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import type { IamResult } from '@paigasus/console-core';
import { EmptyState, SectionCard, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { SectionError } from '../../../_components/section-error';
import type { RoleHolders } from './load';

export type HoldersView = { readonly kind: 'unknown-scope' } | { readonly kind: 'members'; readonly atAgents: boolean } | { readonly kind: 'root'; readonly data: IamResult<RoleHolders> };

function RootHolders({ data }: { readonly data: IamResult<RoleHolders> }): ReactElement {
  if (!data.ok) return <SectionError error={data.error} />;
  const { holders, cut } = data.value;
  if (holders.length === 0) return <EmptyState headingLevel={3} title="Nobody has this role" />;
  return (
    <div className="flex flex-col gap-3">
      {cut ? <p className="text-muted-foreground text-sm">The list shows the first 50 holders.</p> : null}
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Email</TableHead>
            <TableHead>Principal</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {holders.map((holder) => (
            <TableRow key={holder.grantId}>
              <TableCell>{holder.name === null ? 'Service account' : <span dir="auto">{holder.name}</span>}</TableCell>
              <TableCell>{holder.email ?? '—'}</TableCell>
              <TableCell>
                <code className="text-xs">{holder.principalPrn}</code>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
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
          {view.atAgents ? (
            <>
              <p>Open the Members page of an organization and filter by this role.</p>
              <p>The Members page does not show a role at one agent. The page of an external agent in the Agents console shows it. The page of a user shows the roles of that person at each agent.</p>
            </>
          ) : (
            <p>Open the Members page of an organization, a team or a project and filter by this role.</p>
          )}
          <ZoneLink href="/iam/orgs" className="hover:underline">
            Organizations
          </ZoneLink>
        </div>
      ) : null}
    </SectionCard>
  );
}
