// SPDX-License-Identifier: Apache-2.0
//
// The four cards of /iam/users/[user] (SMA-1118, design section 5). SERVER components. Each card takes
// the result of its own read, so a failed read shows its error in that card only.
import type { ReactElement, ReactNode } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { DateTime, EmptyState, SectionCard, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { SectionError } from '../../../_components/section-error';
import { LIST_ROW_CAP } from '../../../../lib/bounded-read';
import type { UserRow } from '../../../../lib/users';
import { MEMBERS_COPY, userStatusLabel } from '../../orgs/_members/roles';
import { groupRoles, nodeCells } from './model';
import type { UserPageData } from './load';

const NOT_AVAILABLE = 'Not available';
const NAMES_NOT_AVAILABLE = 'Organization names are not available.';
const NO_NAMES: ReadonlyMap<string, string> = new Map();

/** `userStatusLabel` gives null for an active user; this page always shows the status. */
export const statusText = (status: string): string => userStatusLabel(status) ?? 'Active';

const Muted = ({ children }: { readonly children: ReactNode }): ReactElement => <p className="text-muted-foreground text-sm">{children}</p>;

function Fact({ term, children }: { readonly term: string; readonly children: ReactNode }): ReactElement {
  return (
    <>
      <dt className="text-muted-foreground">{term}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </>
  );
}

export function ProfileSection({ user, identities }: { readonly user: UserRow; readonly identities: UserPageData['identities'] }): ReactElement {
  return (
    <SectionCard title="Profile">
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-2 text-sm">
        <Fact term="Name">
          <bdi>{user.displayName === '' ? '—' : user.displayName}</bdi>
        </Fact>
        <Fact term="Email">{user.email === '' ? '—' : user.email}</Fact>
        <Fact term="Status">{statusText(user.status)}</Fact>
        <Fact term="Principal">
          <code className="text-xs break-all">{user.prn}</code>
        </Fact>
        <Fact term="Created">{identities.ok && identities.value !== null ? <DateTime value={identities.value.createdAt} /> : NOT_AVAILABLE}</Fact>
      </dl>
    </SectionCard>
  );
}

function identitiesBody(identities: UserPageData['identities']): ReactElement {
  if (!identities.ok) return <SectionError error={identities.error} />;
  if (identities.value === null) return <Muted>{NOT_AVAILABLE}</Muted>;
  const rows = identities.value.identities;
  if (rows.length === 0) return <EmptyState headingLevel={3} title="No external identity. This person cannot sign in." />;
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Issuer</TableHead>
          <TableHead>Subject</TableHead>
          <TableHead>Linked</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((identity) => (
          <TableRow key={identity.id}>
            {/* The issuer and the subject come from an identity provider: isolate their text direction. */}
            <TableCell className="break-all">
              <bdi dir="ltr">{identity.issuer}</bdi>
            </TableCell>
            <TableCell className="break-all">
              <bdi dir="ltr">{identity.subject}</bdi>
            </TableCell>
            <TableCell>
              <DateTime value={identity.linkedAt} />
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

export function IdentitiesSection({ identities }: { readonly identities: UserPageData['identities'] }): ReactElement {
  return <SectionCard title="External identities">{identitiesBody(identities)}</SectionCard>;
}

function rolesBody(grants: UserPageData['grants'], orgNames: UserPageData['orgNames']): ReactElement {
  if (!grants.ok) return <SectionError error={grants.error} />;
  // With no role there is also no link to the role page, which is a 404 without the capability.
  if (grants.value === null) return <Muted>{MEMBERS_COPY.rolesUnavailable}</Muted>;
  const groups = groupRoles(grants.value, orgNames.ok ? orgNames.value : NO_NAMES);
  return (
    <div className="flex flex-col gap-4">
      {groups.length === 0 ? <EmptyState headingLevel={3} title="No roles" /> : null}
      {groups.map((group) => (
        <div key={group.key} className="flex flex-col gap-1">
          <h3 className="text-sm font-semibold break-words">
            <bdi>{group.title}</bdi>
          </h3>
          <ul className="flex flex-col gap-1 text-sm">
            {group.lines.map((line) => (
              <li key={line.id} className="flex flex-wrap items-center justify-between gap-2">
                <span className="min-w-0 break-words">
                  {line.node === '' ? null : (
                    <>
                      <span title={line.nodePrn}>{line.node}</span>
                      {': '}
                    </>
                  )}
                  {/* The role page of platform_admin grants and revokes the role (design section 5). */}
                  {line.roleKey === 'platform_admin' ? (
                    <ZoneLink href="/iam/roles/platform_admin" prefetch={false} className="underline">
                      {line.role}
                    </ZoneLink>
                  ) : (
                    line.role
                  )}
                </span>
                {line.link === null ? null : (
                  <ZoneLink href={line.link.href} prefetch={false} className="underline">
                    {line.link.label}
                  </ZoneLink>
                )}
              </li>
            ))}
          </ul>
        </div>
      ))}
      {!orgNames.ok && groups.length > 0 ? <Muted>{NAMES_NOT_AVAILABLE}</Muted> : null}
      <Muted>Custom policies can also permit or forbid access.</Muted>
    </div>
  );
}

export function RolesSection({ grants, orgNames }: { readonly grants: UserPageData['grants']; readonly orgNames: UserPageData['orgNames'] }): ReactElement {
  return <SectionCard title="Roles">{rolesBody(grants, orgNames)}</SectionCard>;
}

function membershipsBody(memberships: UserPageData['memberships'], orgNames: UserPageData['orgNames']): ReactElement {
  if (!memberships.ok) return <SectionError error={memberships.error} />;
  const { rows, truncated } = memberships.value;
  if (rows.length === 0) return <EmptyState headingLevel={3} title="No memberships" />;
  const names = orgNames.ok ? orgNames.value : NO_NAMES;
  return (
    <div className="flex flex-col gap-3">
      {truncated ? <Muted>{`The list shows the first ${String(LIST_ROW_CAP)} memberships.`}</Muted> : null}
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Organization</TableHead>
            <TableHead>Node</TableHead>
            <TableHead>Since</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {rows.map((membership) => {
            const cells = nodeCells(membership.nodePrn, names);
            return (
              <TableRow key={membership.id}>
                <TableCell>
                  <bdi>{cells.organization}</bdi>
                </TableCell>
                <TableCell>
                  <span title={membership.nodePrn}>{cells.node}</span>
                </TableCell>
                <TableCell>
                  <DateTime value={membership.since} />
                </TableCell>
              </TableRow>
            );
          })}
        </TableBody>
      </Table>
      {orgNames.ok ? null : <Muted>{NAMES_NOT_AVAILABLE}</Muted>}
    </div>
  );
}

export function MembershipsSection({ memberships, orgNames }: { readonly memberships: UserPageData['memberships']; readonly orgNames: UserPageData['orgNames'] }): ReactElement {
  return <SectionCard title="Memberships">{membershipsBody(memberships, orgNames)}</SectionCard>;
}
