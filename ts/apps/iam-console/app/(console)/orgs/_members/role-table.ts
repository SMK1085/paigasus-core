// SPDX-License-Identifier: Apache-2.0
//
// The roles that can be granted on each node level (SMA-1001). IAM has no RPC that lists roles, so
// the console holds the table. tests/unit/role-table.test.ts holds it to `system_roles()` of IAM.
// Client-safe: no `server-only`, so a client component can import it.
import { LEVEL_ROLE_KEYS, roleLabel, type NodeLevel } from './roles';

/** Each list is in the order of `orderRoles`. */
export const GRANTABLE_ROLES: Readonly<Record<NodeLevel, readonly string[]>> = {
  organization: ['org_admin', 'org_member', 'agent_admin', 'agent_event_writer', 'agent_host', 'agent_user', 'external_agent_registrar', 'gateway_user', 'mcp_user'],
  team: ['team_admin', 'team_member', 'gateway_user', 'mcp_user'],
  project: ['project_admin', 'project_member', 'gateway_user', 'mcp_user'],
};

/** Admin of the level, member of the level, then the others by label. Removes repeats. */
export function orderRoles(roleKeys: readonly string[], level: NodeLevel): string[] {
  const { admin, member } = LEVEL_ROLE_KEYS[level];
  const held = new Set(roleKeys);
  const first = [admin, member].filter((key) => held.has(key));
  const others = [...held].filter((key) => key !== admin && key !== member).sort((a, b) => roleLabel(a).localeCompare(roleLabel(b), 'en'));
  return [...first, ...others];
}
