// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/projects/[project] — the project settings, the Overview tab of the project
// (SMA-636 spec § 4.1, § 4.2, D5: a flat route with no team segment). The header names the project,
// its slug, its team and its status. The breadcrumbs are Home › <org> › <team> › <project>
// (SMA-1019): the team part links to the team page, and is absent when the project has no team id.
// A failed GetTeam or GetOrganization shows the UUID instead of the name. A URL that pairs one
// organization with another organization's project answers 403 or 404 and never shows the project
// (§ 4.1).
//
// Rename and archive of the project stay in the IAM zone (D10).
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, TabNav } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { gatewayView } from '../../../../../_components/gateway-state';
import { GatewayStateLine } from '../../../../../_components/gateway-state-line';
import { NodeHeader } from '../../../../../_components/node-header';
import { PageError } from '../../../../../_components/page-error';
import { getPublicConfig } from '../../../../../../lib/config';
import { myScopes } from '../../../../../../lib/console';
import { iamManageHref, HOME_CRUMB } from '../../../../../../lib/nav';
import { nodePath, nodeTabs } from '../../../../../../lib/node-tabs';
import { parseOffset } from '../../../../../../lib/paging';
import { usageState } from '../../../../../../lib/usage';
import { mayReadNodeUsage } from '../../../../../../lib/usage-tab';
import { statusColumnLabel } from '../../../../node-status';
import { loadSettingsPrelude } from '../../../../settings-prelude';
import { serviceAccountsBlock } from '../../../../service-accounts/block';
import { parseAccountParam, parseKeyParam } from '../../../../service-accounts/service-account-id';
import { loadProjectSettings } from './load';

export const metadata: Metadata = { title: 'Project' };

type Props = {
  params: Promise<{ org: string; project: string }>;
  searchParams: Promise<Record<string, string | string[] | undefined>>;
};

export default async function ProjectSettingsPage({ params, searchParams }: Props): Promise<ReactElement> {
  const [{ org, project }, query] = await Promise.all([params, searchParams]);
  if (!isUuid(org) || !isUuid(project)) notFound();
  const { clients, may, iam, gateway, callerPrn } = await loadSettingsPrelude();
  const data = await loadProjectSettings(
    { tenancy: clients.tenancy, serviceAccounts: clients.serviceAccounts, authz: clients.authz, toolPolicies: clients.toolPolicies, users: clients.users, callerPrn, mayI: may, iam, now: Date.now },
    { org, project, saOffset: parseOffset(query['saOffset']), keyOffset: parseOffset(query['keyOffset']), sa: parseAccountParam(query['sa']), tools: parseKeyParam(query['tools']) },
  );
  if (data.kind === 'not-found') notFound();
  if (data.kind === 'error') return <PageError error={data.error} />;

  const orgPath = nodePath({ kind: 'organization', orgId: data.orgId });
  const path = nodePath({ kind: 'project', orgId: data.orgId, projectId: data.projectId });
  const teamCrumbs = data.team.id === null ? [] : [{ label: data.team.name ?? data.team.id, href: nodePath({ kind: 'team', orgId: data.orgId, teamId: data.team.id }) }];
  const node = { kind: 'project', orgId: data.orgId, projectId: data.projectId } as const;
  const usageTab = usageState(gateway) !== 'absent' && mayReadNodeUsage(await myScopes(), node, data.team.id);
  const manage = iamManageHref(getPublicConfig().zones, { kind: 'project', orgId: data.orgId, teamId: data.team.id, projectId: data.projectId });
  return (
    <ConsolePage
      crumbs={[HOME_CRUMB, { label: data.organizationName ?? data.orgId, href: orgPath }, ...teamCrumbs, { label: data.project.name }]}
      header={
        <NodeHeader
          name={data.project.name}
          status={statusColumnLabel(data.project.lifecycle)}
          slug={data.project.slug}
          extra={
            <>
              <p data-testid="project-team" className="text-sm">
                {`Team: ${data.team.name ?? data.team.id ?? 'unknown'}`}
              </p>
              <GatewayStateLine view={gatewayView(gateway)} />
            </>
          }
          manage={manage}
        />
      }
      tabs={<TabNav label="Sections" items={nodeTabs(node, { usage: usageTab })} current="overview" />}
      data-testid="project-settings"
    >
      {await serviceAccountsBlock({ view: data.section, ownerKind: 'project', ownerPrn: data.projectPrn, path })}
    </ConsolePage>
  );
}
