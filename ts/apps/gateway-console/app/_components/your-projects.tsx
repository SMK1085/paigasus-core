// SPDX-License-Identifier: Apache-2.0
//
// "Your projects" on the overview (SMA-636 D16): the TEAM and PROJECT entries of myScopes(), a
// team and a project as a link to its page. It reads the SAME myScopes() result as the organization
// switcher — a React cache() — so this list costs no IAM call. A project_admin cannot read the
// organization, so the organization page is a 403 for them; without this list they would reach a
// project page only by typing its URL. A team links to the team page (SMA-1019 spec § 5.1).
//
// Server-safe and client-safe: its runtime imports are ZoneLink and the pure nodePath. Links do not prefetch (§ 4.1).
// At most the 50 scopes myScopes() shows (SCOPE_CAP) appear here.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import type { IamResult, MyScopes, ScopeEntry } from '@paigasus/console-core';
import { EmptyState } from '@paigasus/ui';
import { nodePath } from '../../lib/node-tabs';

export type YourProjectRow = { readonly key: string; readonly kind: 'team' | 'project'; readonly label: string; readonly href: string | null };

/** A denied entry never links: the link would only lead to a 403 (mirrors iam-console's own orgs page). */
export function yourProjectRows(scopes: IamResult<MyScopes>): YourProjectRow[] {
  if (!scopes.ok) return [];
  return scopes.value.entries.flatMap((entry: ScopeEntry): YourProjectRow[] => {
    if (entry.kind === 'team') {
      const label = entry.denied ? 'No access to details' : (entry.label ?? entry.teamId);
      const href = entry.denied ? null : nodePath({ kind: 'team', orgId: entry.orgId, teamId: entry.teamId });
      return [{ key: entry.prn, kind: 'team', label, href }];
    }
    if (entry.kind === 'project') {
      const label = entry.denied ? 'No access to details' : (entry.label ?? entry.projectId);
      const href = entry.denied ? null : nodePath({ kind: 'project', orgId: entry.orgId, projectId: entry.projectId });
      return [{ key: entry.prn, kind: 'project', label, href }];
    }
    return [];
  });
}

function ListBody({ scopes, rows }: { readonly scopes: IamResult<MyScopes>; readonly rows: readonly YourProjectRow[] }): ReactElement {
  if (!scopes.ok) return <p className="text-muted-foreground text-sm">Your teams and projects could not be loaded.</p>;
  if (rows.length === 0) return <EmptyState title="No team or project scopes" />;
  return (
    <ul className="flex flex-col gap-1 text-sm">
      {rows.map((row) => {
        const text = row.kind === 'team' ? `Team: ${row.label}` : row.href === null ? `Project: ${row.label}` : row.label;
        return (
          <li key={row.key} data-kind={row.kind}>
            {row.href === null ? (
              <span>{text}</span>
            ) : (
              <ZoneLink prefetch={false} href={row.href} className="hover:underline">
                {text}
              </ZoneLink>
            )}
          </li>
        );
      })}
    </ul>
  );
}

export function YourProjects({ scopes }: { readonly scopes: IamResult<MyScopes> }): ReactElement {
  const rows = yourProjectRows(scopes);
  return (
    <section aria-labelledby="your-projects-heading" data-testid="your-projects" className="flex flex-col gap-2">
      <h2 id="your-projects-heading" className="text-lg font-semibold">
        Your projects
      </h2>
      <ListBody scopes={scopes} rows={rows} />
      {scopes.ok && scopes.value.hiddenCount > 0 ? <p className="text-muted-foreground text-xs">{`${String(scopes.value.hiddenCount)} more scopes are not shown.`}</p> : null}
    </section>
  );
}
