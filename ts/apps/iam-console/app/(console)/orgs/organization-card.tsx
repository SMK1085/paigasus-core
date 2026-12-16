// SPDX-License-Identifier: Apache-2.0
//
// One card of "Your organizations" (SMA-941): the organization, and the teams and projects of it
// that the user has access to.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import type { ScopeEntry } from '@paigasus/console-core';
import { Card, CardContent, CardHeader, CardTitle } from '@paigasus/ui';
import { lifecycleOf } from '../node-status';
import { StatusBadge } from '../status-badge';

const KIND_LABEL: Readonly<Record<ScopeEntry['kind'], string>> = { organization: 'Organization', team: 'Team', project: 'Project' };

/** A denied row does not link: the link would only lead to a 403. */
function scopeHref(entry: ScopeEntry): string | null {
  if (entry.denied) return null;
  if (entry.kind === 'organization') return `/iam/orgs/${entry.orgId}`;
  if (entry.kind === 'team') return `/iam/orgs/${entry.orgId}/teams/${entry.teamId}`;
  return entry.teamId === null ? null : `/iam/orgs/${entry.orgId}/teams/${entry.teamId}/projects/${entry.projectId}`;
}

function scopeLabel(entry: ScopeEntry): string {
  if (entry.label !== null) return entry.label;
  return entry.denied ? 'No access to details' : 'Details not available';
}

export function groupByOrganization(entries: readonly ScopeEntry[]): { orgId: string; title: string; entries: ScopeEntry[] }[] {
  const groups = new Map<string, ScopeEntry[]>();
  for (const entry of entries) {
    const list = groups.get(entry.orgId) ?? [];
    list.push(entry);
    groups.set(entry.orgId, list);
  }
  return [...groups.entries()].map(([orgId, list]) => {
    const organization = list.find((entry) => entry.kind === 'organization' && entry.label !== null);
    return { orgId, title: organization?.label ?? `Organization ${orgId}`, entries: list };
  });
}

export type OrganizationGroup = ReturnType<typeof groupByOrganization>[number];

/** An archived node stays listed: the link is the way to its Restore control. The badge shows the state. */
function ScopeStatusBadge({ entry }: { readonly entry: ScopeEntry | undefined }): ReactElement | null {
  const lifecycle = entry?.lifecycle ?? null;
  return lifecycle === null ? null : <StatusBadge lifecycle={lifecycleOf(lifecycle)} />;
}

export function OrganizationCard({ group }: { readonly group: OrganizationGroup }): ReactElement {
  const organization = group.entries.find((entry) => entry.kind === 'organization');
  const organizationHref = organization === undefined ? null : scopeHref(organization);
  const children = group.entries.filter((entry) => entry.kind !== 'organization');
  return (
    <Card>
      <CardHeader className="flex-col items-start gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <CardTitle className="text-base">
            {organizationHref === null ? (
              group.title
            ) : (
              <ZoneLink href={organizationHref} className="hover:underline">
                {group.title}
              </ZoneLink>
            )}
          </CardTitle>
          <ScopeStatusBadge entry={organization} />
        </div>
        {organization?.denied === true ? <code className="text-muted-foreground text-xs">{organization.prn}</code> : null}
      </CardHeader>
      <CardContent>
        {children.length === 0 ? (
          <p className="text-muted-foreground text-sm">Organization member</p>
        ) : (
          <ul className="flex flex-col gap-1">
            {children.map((entry) => {
              const href = scopeHref(entry);
              const label = scopeLabel(entry);
              return (
                <li key={entry.prn} className="flex flex-wrap items-baseline gap-2 text-sm">
                  <span className="text-muted-foreground">{KIND_LABEL[entry.kind]}</span>
                  {href === null ? (
                    <span>{label}</span>
                  ) : (
                    <ZoneLink href={href} className="hover:underline">
                      {label}
                    </ZoneLink>
                  )}
                  <ScopeStatusBadge entry={entry} />
                  {entry.denied ? <code className="text-muted-foreground text-xs">{entry.prn}</code> : null}
                </li>
              );
            })}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
