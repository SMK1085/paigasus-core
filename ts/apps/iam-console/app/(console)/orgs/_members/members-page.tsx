// SPDX-License-Identifier: Apache-2.0
//
// The shared Members page of a node route (SMA-931 spec § 7.3, coordinator ruling R6). A SERVER component
// helper, level-independent: the organization, team and project Members pages each load their own node and
// call it. It parses the query (a refused value is a PageError), builds the loader deps, and renders the
// breadcrumbs, the caller's header and tabs, and the view.
import type { ReactElement } from 'react';
import { ConsolePage } from '@paigasus/app-shell';
import type { ServiceState } from '@paigasus/discovery/types';
import { PageError } from '../../../_components/page-error';
import { currentPrincipal, discovery, iamClients, mayI, sessionToken } from '../../../../lib/console';
import { loadMembersPage, type MembersNode } from './load';
import { MembersView } from './members-view';
import { parseMembersQuery } from './model';

export type MembersPageProps = {
  readonly node: MembersNode;
  readonly searchParams: Readonly<Record<string, string | string[] | undefined>>;
  readonly breadcrumbs: readonly { readonly label: string; readonly href?: string }[];
  readonly header: ReactElement;
  readonly tabs: ReactElement;
  /** The IAM state, when the page read it for its tabs. Without it, this helper reads it. */
  readonly iam?: ServiceState;
};

export async function MembersPage({ node, searchParams, breadcrumbs, header, tabs, iam: known }: MembersPageProps): Promise<ReactElement> {
  const parsed = parseMembersQuery(searchParams);
  if (!parsed.ok) return <PageError error={parsed.error} />;
  const [clients, may, principal, token] = await Promise.all([iamClients(), mayI(), currentPrincipal(), sessionToken()]);
  const iam = known ?? (await discovery().getServiceState('iam', token));
  const result = await loadMembersPage(
    { tenancy: clients.tenancy, authz: clients.authz, users: clients.users, invitations: clients.invitations, iam, mayI: may, callerPrn: principal.ok ? principal.value.prn : null },
    node,
    parsed.query,
  );
  if (!result.ok) return <PageError error={result.error} />;
  return (
    <ConsolePage crumbs={breadcrumbs} header={header} tabs={tabs}>
      <MembersView view={result.value} />
    </ConsolePage>
  );
}
