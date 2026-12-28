// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects (SMA-931 spec § 7.1): the project list and "Create project".
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { EmptyState, Pager, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { CreateForm } from '../../../../../../_components/create-form';
import { PageError } from '../../../../../../_components/page-error';
import { SectionError } from '../../../../../../_components/section-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../lib/console';
import { offsetPagerHrefs, parseOffset } from '../../../../../../../lib/paging';
import { statusColumnLabel } from '../../../../../node-status';
import { NodeHeader } from '../../../../node-header';
import { NodeTabs } from '../../../../node-tabs';
import { createProjectAction } from '../actions';
import { loadProjectList, loadTeam, loadTeamAccess, type ProjectList } from '../load';

type Props = {
  params: Promise<{ org: string; team: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

function ProjectTable({ base, list }: { readonly base: string; readonly list: ProjectList }): ReactElement {
  if (list.rows.length === 0 && list.offset === 0) return <EmptyState title="No projects yet" />;
  return (
    <>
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
                {row.projectId === null ? (
                  row.name
                ) : (
                  <ZoneLink href={`${base}/projects/${row.projectId}`} className="hover:underline">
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
      <Pager label="Project pages" {...offsetPagerHrefs(`${base}/projects`, 'offset', list.offset, list.nextOffset)} />
    </>
  );
}

export default async function TeamProjectsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org, team }, query] = await Promise.all([params, searchParams]);
  const [clients, may] = await Promise.all([iamClients(), mayI()]);
  const loaded = await loadTeam({ tenancy: clients.tenancy }, { org, team });
  if (loaded.kind === 'not-found') notFound();
  if (loaded.kind === 'error') return <PageError error={loaded.error} />;
  const node = loaded.node;
  const base = `/iam/orgs/${node.orgId}/teams/${node.teamId}`;
  const iam = await discovery().getServiceState('iam', await sessionToken());
  const [access, { projects, canCreateProject }] = await Promise.all([
    loadTeamAccess({ mayI: may, iam }, node),
    loadProjectList({ tenancy: clients.tenancy, mayI: may }, node, parseOffset(query.offset)),
  ]);

  return (
    <ConsolePage
      crumbs={[{ label: 'Organizations', href: '/iam/orgs' }, { label: 'Organization', href: `/iam/orgs/${node.orgId}` }, { label: node.name, href: base }, { label: 'Projects' }]}
      header={<NodeHeader name={node.name} slug={node.slug} lifecycle={node.lifecycle} />}
      tabs={<NodeTabs level="team" base={base} access={access} current="projects" />}
    >
      <section aria-labelledby="projects-heading" className="flex flex-col gap-3">
        <h2 id="projects-heading" className="text-lg font-semibold">
          Projects
        </h2>
        {projects.ok ? <ProjectTable base={base} list={projects.value} /> : <SectionError error={projects.error} />}
        {canCreateProject ? <CreateForm testId="create-project" title="Create project" submitLabel="Create" action={createProjectAction} hidden={{ teamPrn: node.prn }} /> : null}
      </section>
    </ConsolePage>
  );
}
