// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects (SMA-931 spec § 7.1): the project list and "Create project".
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { EmptyState, SectionCard, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { CreateDialog } from '../../../../../../_components/create-dialog';
import { PageError } from '../../../../../../_components/page-error';
import { pagerFooter } from '../../../../../../_components/pager-footer';
import { SectionError } from '../../../../../../_components/section-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../lib/console';
import { offsetPagerHrefs, parseOffset } from '../../../../../../../lib/paging';
import { statusColumnLabel } from '../../../../../node-status';
import { NodeHeader } from '../../../../node-header';
import { NodeTabs } from '../../../../node-tabs';
import { createProjectAction } from '../actions';
import { loadProjectList, loadTeam, loadTeamAccess, type ProjectList } from '../load';

export const metadata: Metadata = { title: 'Projects · Team' };

type Props = {
  params: Promise<{ org: string; team: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

function ProjectTable({ base, list }: { readonly base: string; readonly list: ProjectList }): ReactElement {
  if (list.rows.length === 0 && list.offset === 0) return <EmptyState headingLevel={3} title="No projects yet" />;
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
      <SectionCard
        title="Projects"
        actions={
          canCreateProject ? (
            <CreateDialog label="Create project" testId="create-project" formTitle="Create project" createdMessage="Project created." action={createProjectAction} hidden={{ teamPrn: node.prn }} />
          ) : undefined
        }
        footer={projects.ok ? pagerFooter({ label: 'Project pages', ...offsetPagerHrefs(`${base}/projects`, 'offset', projects.value.offset, projects.value.nextOffset) }) : undefined}
      >
        {projects.ok ? <ProjectTable base={base} list={projects.value} /> : <SectionError headingLevel={3} error={projects.error} />}
      </SectionCard>
    </ConsolePage>
  );
}
