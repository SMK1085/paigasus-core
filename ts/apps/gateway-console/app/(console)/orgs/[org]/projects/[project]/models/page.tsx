// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/projects/[project]/models — the Models tab of a project (SMA-1019 spec § 5.1,
// § 5.2). The head is that of the Overview tab, so a URL that pairs one organization with another
// organization's project never shows the project.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, TabNav } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { NodeHeader } from '../../../../../../_components/node-header';
import { PageError } from '../../../../../../_components/page-error';
import { getPublicConfig } from '../../../../../../../lib/config';
import { myScopes } from '../../../../../../../lib/console';
import { iamManageHref, HOME_CRUMB } from '../../../../../../../lib/nav';
import { nodePath, nodeTabs } from '../../../../../../../lib/node-tabs';
import { usageState } from '../../../../../../../lib/usage';
import { mayReadNodeUsage } from '../../../../../../../lib/usage-tab';
import { modelsBlock } from '../../../../../models/block';
import { loadModels } from '../../../../../models/load';
import { isArchivedView, lifecycleView, statusColumnLabel } from '../../../../../node-status';
import { loadSettingsPrelude } from '../../../../../settings-prelude';
import { loadProjectHead } from '../load';

export const metadata: Metadata = { title: 'Models · Project' };

type Props = { params: Promise<{ org: string; project: string }> };

export default async function ProjectModelsPage({ params }: Props): Promise<ReactElement> {
  const { org, project } = await params;
  if (!isUuid(org) || !isUuid(project)) notFound();
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const head = await loadProjectHead(clients.tenancy, org, project);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const lifecycle = lifecycleView(head.project.lifecycle);
  const archived = isArchivedView(lifecycle);
  const ownerNames = {
    [head.projectPrn]: head.project.name,
    ...(head.team.name !== null && { [head.teamPrn]: head.team.name }),
    ...(head.organizationName !== null && { [head.orgPrn]: head.organizationName }),
  };
  const view = await loadModels({ models: clients.models, mayI: may, iam, gateway, ownerNames }, { kind: 'project', prn: head.projectPrn, writable: lifecycle === 'active', archived });
  const teamCrumbs = head.team.id === null ? [] : [{ label: head.team.name ?? head.team.id, href: nodePath({ kind: 'team', orgId: head.orgId, teamId: head.team.id }) }];
  const node = { kind: 'project', orgId: head.orgId, projectId: head.projectId } as const;
  const usageTab = usageState(gateway) !== 'absent' && mayReadNodeUsage(await myScopes(), node, head.team.id);
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'project', orgId: head.orgId, teamId: head.team.id, projectId: head.projectId });
  return (
    <ConsolePage
      crumbs={[
        HOME_CRUMB,
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        ...teamCrumbs,
        { label: head.project.name, href: nodePath({ kind: 'project', orgId: head.orgId, projectId: head.projectId }) },
        { label: 'Models' },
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
      tabs={<TabNav label="Sections" items={nodeTabs(node, { usage: usageTab })} current="models" />}
      data-testid="models-page"
    >
      {await modelsBlock({ view, kind: 'project', scopePrn: head.projectPrn, archived })}
    </ConsolePage>
  );
}
