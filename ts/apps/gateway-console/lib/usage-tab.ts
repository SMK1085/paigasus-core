// SPDX-License-Identifier: Apache-2.0
//
// Who gets the tab "Usage" of a team and of a project (SMA-1159). The design gives the tab to the
// administrators of a team or a project (sections 7 and 10): ReadOwnUsage is on an organization
// only, and an own call has no team and no project, so a member has no view there. The console
// reads the caller's own role grants, which myScopes() already lists for the shell. It asks no
// mayI(), because IAM writes an audit record for each question that it denies. The gateway still
// decides each read. A policy that gives ReadUsage with no role grant gives no tab, but the direct
// URL works.
import 'server-only';
import { organizationPrn, projectPrn, teamPrn, type IamResult, type MyScopes, type OwnGrant } from '@paigasus/console-core';
import type { TabbedNode } from './node-tabs';

/** Whether `grant` gives ReadUsage at the node. `parentTeamId` is the team of a project. */
function givesReadUsage(grant: OwnGrant, node: TabbedNode, parentTeamId: string | null): boolean {
  const at = (prn: string): boolean => grant.scopePrn.toLowerCase() === prn.toLowerCase();
  const teamId = node.kind === 'team' ? node.teamId : parentTeamId;
  switch (grant.roleKey) {
    case 'platform_admin':
      return true;
    case 'org_admin':
      return at(organizationPrn(node.orgId));
    case 'team_admin':
      return teamId !== null && at(teamPrn(node.orgId, teamId));
    case 'project_admin':
      return node.kind === 'project' && at(projectPrn(node.orgId, node.projectId));
    default:
      return false;
  }
}

/** True also when the console does not know all the grants: the gateway then decides on the tab. */
export function mayReadNodeUsage(scopes: IamResult<MyScopes>, node: TabbedNode, parentTeamId: string | null): boolean {
  // A list that was not read, or that was cut, can miss the administrator grant.
  if (!scopes.ok || !scopes.value.grantsComplete) return true;
  return scopes.value.grants.some((grant) => givesReadUsage(grant, node, parentTeamId));
}
