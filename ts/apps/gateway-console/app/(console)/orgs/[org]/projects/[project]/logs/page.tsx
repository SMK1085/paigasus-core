// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/projects/[project]/logs — the single requests of a project (SMA-1163). The head is that of the tabs, so a URL that
// pairs one organization with another organization's project never shows the project. The tab "Usage" is
// the current one. The page asks no mayI(): the gateway gives 403 to a caller with no right.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, TabNav } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { NodeHeader } from '../../../../../../_components/node-header';
import { PageError } from '../../../../../../_components/page-error';
import { getPublicConfig } from '../../../../../../../lib/config';
import { iamClients } from '../../../../../../../lib/console';
import { iamManageHref, HOME_CRUMB } from '../../../../../../../lib/nav';
import { nodePath, nodeTabs } from '../../../../../../../lib/node-tabs';
import { statusColumnLabel } from '../../../../../node-status';
import { LOGS_COPY } from '../../../../../logs/copy';
import { nodeLogs } from '../../../../../logs/node-content';
import type { RawQuery } from '../../../../../usage/query';
import { loadProjectHead } from '../load';

export const metadata: Metadata = { title: 'Logs · Project' };

type Props = { params: Promise<{ org: string; project: string }>; searchParams: Promise<RawQuery> };

export default async function ProjectLogsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const { org, project } = await params;
  if (!isUuid(org) || !isUuid(project)) notFound();
  const clients = await iamClients();
  const head = await loadProjectHead(clients.tenancy, org, project);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const node = { kind: 'project', orgId: head.orgId, projectId: head.projectId } as const;
  const view = await nodeLogs(node, searchParams);
  if (view.kind === 'page-error') return view.view;
  const teamCrumbs = head.team.id === null ? [] : [{ label: head.team.name ?? head.team.id, href: nodePath({ kind: 'team', orgId: head.orgId, teamId: head.team.id }) }];
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'project', orgId: head.orgId, teamId: head.team.id, projectId: head.projectId });
  return (
    <ConsolePage
      crumbs={[
        HOME_CRUMB,
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        ...teamCrumbs,
        { label: head.project.name, href: nodePath(node) },
        { label: 'Usage', href: `${nodePath(node)}/usage` },
        { label: LOGS_COPY.logs },
      ]}
      header={
        <NodeHeader
          name={head.project.name}
          status={statusColumnLabel(head.project.lifecycle)}
          slug={head.project.slug}
          extra={
            <p data-testid="project-team" className="text-sm">
              {`Team: ${head.team.name ?? head.team.id ?? 'unknown'}`}
            </p>
          }
          manage={manage}
        />
      }
      tabs={<TabNav label="Sections" items={nodeTabs(node, { usage: view.usage })} current="usage" />}
      className="gap-4"
      data-testid="logs-page"
    >
      {view.content}
    </ConsolePage>
  );
}
