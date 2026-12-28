// SPDX-License-Identifier: Apache-2.0
//
// The organizations of the user, each one as a link to its organization
// page. The rows come from switcherOrgs(), the same rows that the organization switcher shows.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { EmptyState } from '@paigasus/ui';
import { AGENTS_BASE_PATH } from '../../lib/nav';
import type { OrgSwitcherOrg } from './org-switcher';

export function YourOrganizations({ orgs }: { readonly orgs: readonly OrgSwitcherOrg[] }): ReactElement {
  if (orgs.length === 0) return <EmptyState title="No organization to show." headingLevel={3} />;
  return (
    <ul className="flex flex-col gap-1 text-sm" data-testid="your-organizations">
      {orgs.map((org) => (
        <li key={org.orgId}>
          {/* No prefetch: a prefetch of each row calls the agent host once for each organization. */}
          <ZoneLink prefetch={false} href={`${AGENTS_BASE_PATH}/orgs/${org.orgId}`} className="hover:underline">
            {org.label}
          </ZoneLink>
        </li>
      ))}
    </ul>
  );
}
