// SPDX-License-Identifier: Apache-2.0
//
// The stat cards of the organization page (SMA-1095). A card links to the page that lists what it
// counts. The Teams and Projects cards have no link: the list is on this page. A null stat is a
// capability that the deployment does not have, so it has no card. A plain function, like the other
// blocks of this page.
import type { ReactElement } from 'react';
import { StatCard, StatGrid } from '@paigasus/ui';
import { nodePath } from '../../../../lib/node-tabs';
import type { ProjectsView } from './load';
import { tenancyStats, type OrganizationStats, type Stat } from './stats';

function card(testId: string, label: string, stat: Stat, href?: string): ReactElement {
  return <StatCard data-testid={testId} label={label} value={stat.value} {...(stat.note === null ? {} : { note: stat.note })} {...(href === undefined ? {} : { href })} />;
}

export function statsBlock({ orgId, stats, projects }: { readonly orgId: string; readonly stats: OrganizationStats; readonly projects: ProjectsView }): ReactElement {
  const path = nodePath({ kind: 'organization', orgId });
  const tenancy = tenancyStats(projects);
  return (
    <StatGrid>
      {stats.models === null ? null : card('stat-models', 'Models', stats.models, `${path}/models`)}
      {stats.vendorKeys === null ? null : card('stat-vendor-keys', 'Vendor keys', stats.vendorKeys, `${path}/models`)}
      {card('stat-service-accounts', 'Service accounts', stats.serviceAccounts, `${path}/keys`)}
      {card('stat-teams', 'Teams', tenancy.teams)}
      {card('stat-projects', 'Projects', tenancy.projects)}
    </StatGrid>
  );
}
