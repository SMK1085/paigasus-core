// SPDX-License-Identifier: Apache-2.0
//
// The role groups and the node names of /iam/users/[user] (SMA-1118). The organization of a scope comes
// from its PRN. A team, a project and an agent show their type and their id: a name needs one call for
// each node, and the page makes no call for each row. The id is complete, as on the Organizations page.
// IAM makes UUIDv7 ids, so the first characters are a time, and two nodes can share them.
import 'server-only';
import { parseAgentPrn, parseTenancyPrn, ROOT_PRN } from '@paigasus/console-core';
import { roleLabel } from '../../orgs/_members/roles';
import type { GrantRow } from './load';

export type RoleLine = {
  readonly id: string;
  readonly roleKey: string;
  /** "Organization", "Team <id>", "Agent <id>"; '' in the group Platform; the PRN when it cannot be read. */
  readonly node: string;
  readonly nodePrn: string;
  readonly role: string;
  readonly link: { readonly label: 'Members' | 'Organization'; readonly href: string } | null;
};
export type RoleGroup = { readonly key: string; readonly title: string; readonly lines: readonly RoleLine[] };

type Scope = { readonly orgId: string; readonly node: string; readonly rank: number; readonly link: RoleLine['link'] };

const orgTitle = (orgId: string, orgNames: ReadonlyMap<string, string>): string => orgNames.get(orgId) ?? `Organization ${orgId}`;

/** The node a PRN names below an organization, or null. `rank` is the order in a group. */
function scopeOf(prn: string): Scope | null {
  const ref = parseTenancyPrn(prn);
  if (ref !== null) {
    const orgPath = `/iam/orgs/${ref.orgId}`;
    if (ref.kind === 'organization') return { orgId: ref.orgId, node: 'Organization', rank: 0, link: { label: 'Members', href: `${orgPath}/members` } };
    if (ref.kind === 'team') return { orgId: ref.orgId, node: `Team ${ref.id}`, rank: 1, link: { label: 'Members', href: `${orgPath}/teams/${ref.id}/members` } };
    // A project PRN has no team id, so the link goes to the organization.
    return { orgId: ref.orgId, node: `Project ${ref.id}`, rank: 2, link: { label: 'Organization', href: orgPath } };
  }
  const agent = parseAgentPrn(prn);
  return agent === null ? null : { orgId: agent.orgId, node: `Agent ${agent.agentId}`, rank: 3, link: null };
}

type Entry = { readonly rank: number; readonly line: RoleLine };

const compare = (a: string, b: string): number => a.localeCompare(b, 'en');

function sortedLines(entries: readonly Entry[]): RoleLine[] {
  return [...entries].sort((a, b) => a.rank - b.rank || compare(a.line.role, b.line.role) || compare(a.line.nodePrn, b.line.nodePrn)).map((entry) => entry.line);
}

export function groupRoles(grants: readonly GrantRow[], orgNames: ReadonlyMap<string, string>): RoleGroup[] {
  const platform: Entry[] = [];
  const other: Entry[] = [];
  const organizations = new Map<string, Entry[]>();
  for (const grant of grants) {
    const base = { id: grant.id, roleKey: grant.roleKey, nodePrn: grant.scopePrn, role: roleLabel(grant.roleKey) };
    if (grant.scopePrn === ROOT_PRN) {
      platform.push({ rank: 0, line: { ...base, node: '', link: null } });
      continue;
    }
    const scope = scopeOf(grant.scopePrn);
    if (scope === null) {
      other.push({ rank: 0, line: { ...base, node: grant.scopePrn, link: null } });
      continue;
    }
    const entry = { rank: scope.rank, line: { ...base, node: scope.node, link: scope.link } };
    const entries = organizations.get(scope.orgId);
    if (entries === undefined) organizations.set(scope.orgId, [entry]);
    else entries.push(entry);
  }

  const groups: RoleGroup[] = [...organizations]
    .map(([orgId, entries]) => ({ key: orgId, title: orgTitle(orgId, orgNames), lines: sortedLines(entries) }))
    .sort((a, b) => compare(a.title, b.title) || compare(a.key, b.key));
  if (platform.length > 0) groups.unshift({ key: 'platform', title: 'Platform', lines: sortedLines(platform) });
  if (other.length > 0) groups.push({ key: 'other', title: 'Other', lines: sortedLines(other) });
  return groups;
}

/** The organization and the node of a membership. Both organization fields are null for a PRN that cannot be read. */
export function nodeCells(nodePrn: string, orgNames: ReadonlyMap<string, string>): { readonly orgId: string | null; readonly organization: string | null; readonly node: string } {
  const scope = scopeOf(nodePrn);
  if (scope === null) return { orgId: null, organization: null, node: nodePrn };
  return { orgId: scope.orgId, organization: orgTitle(scope.orgId, orgNames), node: scope.node };
}
