// SPDX-License-Identifier: Apache-2.0
//
// "Your organizations" (spec § 5.1, AC 1). The login ends at /iam/, which sends a signed-in user
// here. The page never uses the login snapshot: myScopes() runs a live WhoAmI per request (SMA-632).
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { EmptyState, PageHeader, SectionCard, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { PageError } from '../../_components/page-error';
import { offsetPagerHrefs } from '../../../lib/paging';
import { pagerFooter } from '../../_components/pager-footer';
import { SectionError } from '../../_components/section-error';
import { iamClients, mayI, myScopes } from '../../../lib/console';
import { parseOffset } from '../../../lib/paging';
import { statusColumnLabel } from '../node-status';
import { createOrganizationAction } from './actions';
import { CreateOrganizationDialog } from './create-organization-dialog';
import { loadOrganizationsPage, type OrganizationList } from './load';
import { groupByOrganization, OrganizationCard } from './organization-card';

export const metadata: Metadata = { title: 'Organizations' };

type SearchParams = Promise<Record<string, string | string[] | undefined>>;

function OrganizationTable({ list }: { readonly list: OrganizationList }): ReactElement {
  if (list.rows.length === 0 && list.offset === 0) return <EmptyState headingLevel={3} title="No organizations" />;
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
              {row.orgId === null ? (
                row.name
              ) : (
                <ZoneLink href={`/iam/orgs/${row.orgId}`} className="hover:underline">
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

export default async function OrganizationsPage({ searchParams }: { searchParams: SearchParams }): Promise<ReactElement> {
  const [query, scopes, clients, may] = await Promise.all([searchParams, myScopes(), iamClients(), mayI()]);
  if (!scopes.ok) return <PageError error={scopes.error} />;
  const data = await loadOrganizationsPage({ tenancy: clients.tenancy, mayI: may }, { offset: parseOffset(query.offset) });
  const groups = groupByOrganization(scopes.value.entries);
  const create = data.canCreateOrganization ? <CreateOrganizationDialog action={createOrganizationAction} /> : undefined;

  return (
    <ConsolePage crumbs={[{ label: 'Organizations' }]} header={<PageHeader title="Your organizations" actions={data.all === null ? create : undefined} />}>
      <section aria-label="Your organizations" className="flex flex-col gap-3">
        {scopes.value.grantsListed ? null : <p className="text-muted-foreground text-sm">Only your memberships are shown. Your role grants are not listed.</p>}
        {groups.length === 0 ? (
          <EmptyState title="You have no organizations yet" description="Ask an administrator to add you to an organization. If you got an invite link, open it again." />
        ) : (
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            {groups.map((group) => (
              <OrganizationCard key={group.orgId} group={group} />
            ))}
          </div>
        )}
        {scopes.value.hiddenCount > 0 ? <p className="text-muted-foreground text-sm">{`${String(scopes.value.hiddenCount)} more scopes are not shown.`}</p> : null}
      </section>
      {data.all === null ? null : (
        <SectionCard
          title="All organizations"
          actions={create}
          footer={data.all.ok ? pagerFooter({ label: 'Organization pages', ...offsetPagerHrefs('/iam/orgs', 'offset', data.all.value.offset, data.all.value.nextOffset) }) : undefined}
        >
          {data.all.ok ? <OrganizationTable list={data.all.value} /> : <SectionError headingLevel={3} error={data.all.error} />}
        </SectionCard>
      )}
    </ConsolePage>
  );
}
