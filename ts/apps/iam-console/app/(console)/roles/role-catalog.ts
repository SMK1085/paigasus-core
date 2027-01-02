// SPDX-License-Identifier: Apache-2.0
//
// The scope kinds of each system role (SMA-1117). No IAM call gives them, so the console holds a
// table. tests/unit/role-table.test.ts holds it to `system_roles()` of IAM, in the same order.
// Client-safe: no `server-only`.

export type ScopeKind = 'root' | 'organization' | 'team' | 'project' | 'agent';

export const ROLE_SCOPES: Readonly<Record<string, readonly ScopeKind[]>> = {
  platform_admin: ['root'],
  org_admin: ['organization'],
  org_member: ['organization'],
  team_admin: ['team'],
  team_member: ['team'],
  project_admin: ['project'],
  project_member: ['project'],
  gateway_user: ['organization', 'team', 'project'],
  tool_policy_reader: ['root'],
  agent_event_writer: ['organization'],
  agent_admin: ['organization'],
  agent_host: ['organization'],
  mcp_user: ['organization', 'team', 'project'],
  model_credential_resealer: ['root'],
  external_agent_registrar: ['organization'],
  agent_gateway: ['root'],
  agent_user: ['organization', 'agent'],
  agent_credential_resealer: ['root'],
  usage_export_resealer: ['root'],
};

const WORDS: Readonly<Record<ScopeKind, string>> = { root: 'Platform', organization: 'Organization', team: 'Team', project: 'Project', agent: 'Agent' };

export function isKnownRole(roleKey: string): boolean {
  return Object.hasOwn(ROLE_SCOPES, roleKey);
}

function scopesOf(roleKey: string): readonly ScopeKind[] {
  return isKnownRole(roleKey) ? (ROLE_SCOPES[roleKey] ?? []) : [];
}

/** "Platform", "Organization, team, project"; "Unknown" for a role that the table does not have. */
export function scopeText(roleKey: string): string {
  const scopes = scopesOf(roleKey);
  if (scopes.length === 0) return 'Unknown';
  return scopes.map((kind, index) => (index === 0 ? WORDS[kind] : WORDS[kind].toLowerCase())).join(', ');
}

/** True for a role that can be granted at one agent. */
export function isGrantedAtAgents(roleKey: string): boolean {
  return scopesOf(roleKey).includes('agent');
}

export function isRootOnly(roleKey: string): boolean {
  const scopes = scopesOf(roleKey);
  return scopes.length === 1 && scopes[0] === 'root';
}
