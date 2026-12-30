// SPDX-License-Identifier: Apache-2.0
//
// /iam/orgs/[org]/teams/[team]/projects (SMA-931 spec § 7.1): the project list and "Create project".
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { CreateDialog } from '../../../../../../_components/create-dialog';
import { PageError } from '../../../../../../_components/page-error';
import { SectionError } from '../../../../../../_components/section-error';
import { discovery, iamClients, mayI, sessionToken } from '../../../../../../../lib/console';
import { offsetPagerHrefs, parseOffset } from '../../../../../../../lib/paging';
import { statusColumnLabel } from '../../../../../node-status';
import { NodeHeader } from '../../../../node-header';
import { NodeTabs } from '../../../../node-tabs';
import { createProjectAction } from '../actions';
import { loadProjectList, loadTeam, loadTeamAccess, type ProjectList } from '../load';
import { projectsTable, type ProjectTableRow } from './projects-table';

export const metadata: Metadata = { title: 'Projects · Team' };

type Props = {
  params: Promise<{ org: string; team: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

function ProjectTable({ base, list }: { readonly base: string; readonly list: ProjectList }): ReactElement {
  // Each field of a row goes to the browser, so the row is built field by field.
  const rows = list.rows.map((row): ProjectTableRow => ({
    prn: row.prn,
    href: row.projectId === null ? null : `${base}/projects/${row.projectId}`,
    name: row.name,
    slug: row.slug,
    status: statusColumnLabel(row.lifecycle),
  }));
  const pager = { label: 'Project pages', ...offsetPagerHrefs(`${base}/projects`, 'offset', list.offset, list.nextOffset) };
  return <DataTable table={projectsTable} rows={rows} label="Projects" mode={{ kind: 'server', pager }} empty={{ title: 'No projects yet' }} />;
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
      >
        {projects.ok ? <ProjectTable base={base} list={projects.value} /> : <SectionError headingLevel={3} error={projects.error} />}
      </SectionCard>
    </ConsolePage>
  );
}
