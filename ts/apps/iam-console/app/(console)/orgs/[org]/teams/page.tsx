// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams (SMA-931 spec § 7.1): the team list and "Create team".
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { CreateDialog } from '../../../../_components/create-dialog';
import { PageError } from '../../../../_components/page-error';
import { SectionError } from '../../../../_components/section-error';
import { iamClients, mayI } from '../../../../../lib/console';
import { offsetPagerHrefs, parseOffset } from '../../../../../lib/paging';
import { statusColumnLabel } from '../../../node-status';
import { NodeHeader } from '../../node-header';
import { NodeTabs } from '../../node-tabs';
import { createTeamAction } from '../actions';
import { loadOrganization, loadOrganizationAccess, loadTeamList, type TeamList } from '../load';
import { teamsTable, type TeamTableRow } from './teams-table';

export const metadata: Metadata = { title: 'Teams · Organization' };

type Props = {
  params: Promise<{ org: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

function TeamTable({ orgId, list }: { readonly orgId: string; readonly list: TeamList }): ReactElement {
  // Each field of a row goes to the browser, so the row is built field by field.
  const rows = list.rows.map((row): TeamTableRow => ({
    prn: row.prn,
    href: row.teamId === null ? null : `/iam/orgs/${orgId}/teams/${row.teamId}`,
    name: row.name,
    slug: row.slug,
    status: statusColumnLabel(row.lifecycle),
  }));
  const pager = { label: 'Team pages', ...offsetPagerHrefs(`/iam/orgs/${orgId}/teams`, 'offset', list.offset, list.nextOffset) };
  return <DataTable table={teamsTable} rows={rows} label="Teams" mode={{ kind: 'server', pager }} empty={{ title: 'No teams yet' }} />;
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
      >
        {teams.ok ? <TeamTable orgId={node.orgId} list={teams.value} /> : <SectionError headingLevel={3} error={teams.error} />}
      </SectionCard>
    </ConsolePage>
  );
}
