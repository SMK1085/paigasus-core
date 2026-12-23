// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/projects/[project]/models — the Models tab of a project (SMA-1019 spec § 5.1,
// § 5.2). The head is that of the Overview tab, so a URL that pairs one organization with another
// organization's project never shows the project.
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { NodeTabs } from '../../../../../../_components/node-tabs';
import { PageError } from '../../../../../../_components/page-error';
import { SettingsHeader } from '../../../../../../_components/settings-header';
import { getPublicConfig } from '../../../../../../../lib/config';
import { GATEWAY_BASE_PATH, iamManageHref } from '../../../../../../../lib/nav';
import { nodePath } from '../../../../../../../lib/node-tabs';
import { modelsBlock } from '../../../../../models/block';
import { loadModels } from '../../../../../models/load';
import { lifecycleView, statusColumnLabel } from '../../../../../node-status';
import { loadSettingsPrelude } from '../../../../../settings-prelude';
import { loadProjectHead } from '../load';

type Props = { params: Promise<{ org: string; project: string }> };

export default async function ProjectModelsPage({ params }: Props): Promise<ReactElement> {
  const { org, project } = await params;
  if (!isUuid(org) || !isUuid(project)) notFound();
  const { clients, may, iam, gateway } = await loadSettingsPrelude();
  const head = await loadProjectHead(clients.tenancy, org, project);
  if (head.kind === 'not-found') notFound();
  if (head.kind === 'error') return <PageError error={head.error} />;

  const lifecycle = lifecycleView(head.project.lifecycle);
  const archived = lifecycle === 'archived' || lifecycle === 'archived-parent';
  const ownerNames = {
    [head.projectPrn]: head.project.name,
    ...(head.team.name !== null && { [head.teamPrn]: head.team.name }),
    ...(head.organizationName !== null && { [head.orgPrn]: head.organizationName }),
  };
  const view = await loadModels(
    { models: clients.models, mayI: may, iam, gateway, ownerNames },
    { kind: 'project', prn: head.projectPrn, orgId: head.orgId, writable: lifecycle === 'active', archived },
  );
  const teamCrumbs = head.team.id === null ? [] : [{ label: head.team.name ?? head.team.id, href: nodePath({ kind: 'team', orgId: head.orgId, teamId: head.team.id }) }];
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'project', orgId: head.orgId, teamId: head.team.id, projectId: head.projectId });
  return (
    <ConsolePage
      crumbs={[
        { label: 'Overview', href: `${GATEWAY_BASE_PATH}/overview` },
        { label: head.organizationName ?? head.orgId, href: nodePath({ kind: 'organization', orgId: head.orgId }) },
        ...teamCrumbs,
        { label: head.project.name, href: nodePath({ kind: 'project', orgId: head.orgId, projectId: head.projectId }) },
        { label: 'Models' },
      ]}
      data-testid="models-page"
    >
      <SettingsHeader name={head.project.name} status={statusColumnLabel(head.project.lifecycle)} slug={head.project.slug} manage={manage} />
      <NodeTabs node={{ kind: 'project', orgId: head.orgId, projectId: head.projectId }} current="models" />
      {await modelsBlock({ view, kind: 'project', scopePrn: head.projectPrn, archived })}
    </ConsolePage>
  );
}
