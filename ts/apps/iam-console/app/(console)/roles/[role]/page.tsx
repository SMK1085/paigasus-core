// SPDX-License-Identifier: Apache-2.0
//
// /iam/roles/[role] (SMA-1117). The description, the scope kinds, the actions and, for a role that
// exists only at Root, the holders. A failed ListPolicies replaces the page. A failed holders read
// does not. A known role whose template is not in a cut ListPolicies read has no description and no
// action list, but it is not a 404.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { PageHeader, SectionCard } from '@paigasus/ui';
import { PageError } from '../../../_components/page-error';
import { discovery, iamClients, sessionToken } from '../../../../lib/console';
import { AccessDegraded } from '../../_access/degraded';
import { accessGate, readPolicies } from '../../_access/load';
import { roleLabel } from '../../orgs/_members/roles';
import { toRoles, type RoleView } from '../model';
import { isKnownRole, isGrantedAtAgents, isRootOnly, scopeText } from '../role-catalog';
import { HoldersSection, type HoldersView } from './holders-section';
import { loadRoleHolders } from './load';

export const metadata: Metadata = { title: 'Role' };

type Props = { params: Promise<{ role: string }> };

/** The form of a role key. Another segment is a 404 with no IAM call. */
const ROLE_KEY = /^[a-z][a-z0-9_]{0,63}$/;

/** For a known role whose template is not in a cut policy list (readPolicies stops at 1000 rows). */
function CutActionsCard(): ReactElement {
  return (
    <SectionCard title="Actions">
      <p className="text-muted-foreground text-sm">IAM has more than 1000 policies. The console cannot show the actions of this role.</p>
    </SectionCard>
  );
}

function ActionsCard({ role }: { readonly role: RoleView }): ReactElement {
  const { actions } = role;
  return (
    <SectionCard title={actions?.kind === 'list' ? `Actions (${String(actions.actions.length)})` : 'Actions'}>
      <div className="flex flex-col gap-3 text-sm">
        {actions === null ? (
          <>
            <p>The console cannot read the action list.</p>
            {/* A long policy line scrolls sideways. A keyboard user needs the focus to scroll it. */}
            {/* eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex */}
            <pre tabIndex={0} role="region" aria-label="Policy text" dir="ltr" className="overflow-x-auto rounded border p-3 text-xs">
              {role.source}
            </pre>
          </>
        ) : null}
        {actions?.kind === 'all' ? <p>All actions</p> : null}
        {actions?.kind === 'list' ? (
          <ul className="grid grid-cols-[repeat(auto-fill,minmax(14rem,1fr))] gap-x-4 gap-y-1">
            {actions.actions.map((action) => (
              <li key={action} className="break-words">
                <code className="text-xs">{action}</code>
              </li>
            ))}
          </ul>
        ) : null}
        <p className="text-muted-foreground">
          A custom policy can permit or forbid more. See{' '}
          <ZoneLink href="/iam/policies" prefetch={false} className="underline">
            Policies
          </ZoneLink>
          .
        </p>
      </div>
    </SectionCard>
  );
}

export default async function RolePage({ params }: Props): Promise<ReactElement> {
  const [{ role: key }, token] = await Promise.all([params, sessionToken()]);
  if (!ROLE_KEY.test(key)) notFound();
  const gate = accessGate(await discovery().getServiceState('iam', token));
  if (gate === 'not-found') notFound();
  const crumbs = [{ label: 'Roles', href: '/iam/roles' }, { label: roleLabel(key) }];
  if (gate === 'degraded') return <AccessDegraded title={roleLabel(key)} crumbs={crumbs} testId="role-degraded" />;

  const clients = await iamClients();
  const data = await readPolicies({ authz: clients.authz });
  if (!data.ok) return <PageError error={data.error} />;
  const role = toRoles(data.value.policies).find((candidate) => candidate.key === key);
  // A missing template shows that the role does not exist only when the read is complete.
  if (role === undefined && !(data.value.truncated && isKnownRole(key))) notFound();

  let holders: HoldersView;
  if (!isKnownRole(key)) holders = { kind: 'unknown-scope' };
  else if (!isRootOnly(key)) holders = { kind: 'members', atAgents: isGrantedAtAgents(key) };
  else holders = { kind: 'root', data: await loadRoleHolders({ authz: clients.authz, users: clients.users }, key) };

  return (
    <ConsolePage crumbs={crumbs} className="gap-6" header={<PageHeader title={roleLabel(key)} badge={<code className="text-muted-foreground text-sm">{key}</code>} />}>
      <SectionCard title="Details">
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
          {role === undefined ? null : (
            <>
              <dt className="text-muted-foreground">Description</dt>
              <dd>{role.description}</dd>
            </>
          )}
          <dt className="text-muted-foreground">Can be granted on</dt>
          <dd>{scopeText(key)}</dd>
        </dl>
      </SectionCard>
      {role === undefined ? <CutActionsCard /> : <ActionsCard role={role} />}
      <HoldersSection view={holders} />
    </ConsolePage>
  );
}
