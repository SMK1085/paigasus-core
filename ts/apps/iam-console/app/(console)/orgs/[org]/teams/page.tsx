// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams (SMA-931 spec § 7.1): the team list and "Create team".
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { EmptyState, SectionCard, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { CreateDialog } from '../../../../_components/create-dialog';
import { PageError } from '../../../../_components/page-error';
import { pagerFooter } from '../../../../_components/pager-footer';
import { SectionError } from '../../../../_components/section-error';
import { iamClients, mayI } from '../../../../../lib/console';
import { offsetPagerHrefs, parseOffset } from '../../../../../lib/paging';
import { statusColumnLabel } from '../../../node-status';
import { NodeHeader } from '../../node-header';
import { NodeTabs } from '../../node-tabs';
import { createTeamAction } from '../actions';
import { loadOrganization, loadOrganizationAccess, loadTeamList, type TeamList } from '../load';

export const metadata: Metadata = { title: 'Teams · Organization' };

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

function TeamTable({ orgId, list }: { readonly orgId: string; readonly list: TeamList }): ReactElement {
  if (list.rows.length === 0 && list.offset === 0) return <EmptyState headingLevel={3} title="No teams yet" />;
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Name</TableHead>
          <TableHead>Slug</TableHead>
          <TableHead>Status</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {list.rows.map((row) => (
          <TableRow key={row.prn}>
            <TableCell>
              {row.teamId === null ? (
                row.name
              ) : (
                <ZoneLink href={`/iam/orgs/${orgId}/teams/${row.teamId}`} className="hover:underline">
                  {row.name}
                </ZoneLink>
              )}
            </TableCell>
            <TableCell>{row.slug}</TableCell>
            <TableCell>{statusColumnLabel(row.lifecycle)}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

export default async function OrganizationTeamsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org }, query] = await Promise.all([params, searchParams]);
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadOrganization({ tenancy: clients.tenancy }, { org });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const [access, { teams, canCreateTeam }] = await Promise.all([loadOrganizationAccess({ mayI: may }, node), loadTeamList({ tenancy: clients.tenancy, mayI: may }, node, parseOffset(query.offset))]);

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: node.name, href: `/iam/orgs/${node.orgId}` }, { label: 'Teams' }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="organization" base={`/iam/orgs/${node.orgId}`} access={access} current="teams" />}
    >
      <SectionCard
        title="Teams"
        actions={
          canCreateTeam ? (
            <CreateDialog label="Create team" testId="create-team" formTitle="Create team" createdMessage="Team created." action={createTeamAction} hidden={{ orgPrn: node.prn }} />
          ) : undefined
        }
        footer={teams.ok ? pagerFooter({ label: 'Team pages', ...offsetPagerHrefs(`/iam/orgs/${node.orgId}/teams`, 'offset', teams.value.offset, teams.value.nextOffset) }) : undefined}
      >
        {teams.ok ? <TeamTable orgId={node.orgId} list={teams.value} /> : <SectionError headingLevel={3} error={teams.error} />}
      </SectionCard>
    </ConsolePage>
  );
}
