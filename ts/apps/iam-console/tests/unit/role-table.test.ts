// SPDX-License-Identifier: Apache-2.0
//
// GRANTABLE_ROLES against the role catalog of IAM (SMA-1001). IAM has no RPC that lists roles, so
// the console holds a table. This test reads `system_roles()` as TEXT and holds the table to it.
// roles.rs is an input of the `test` task, so a change there runs this test again.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { GRANTABLE_ROLES, orderRoles } from '../../app/(console)/orgs/_members/role-table';
import { roleLabel, type NodeLevel } from '../../app/(console)/orgs/_members/roles';
import { isKnownRole, isRootOnly, ROLE_SCOPES, scopeText } from '../../app/(console)/roles/role-catalog';

// tests/unit -> tests -> iam-console -> apps -> ts -> repo root: five `../`.
const REPO_ROOT = new URL('../../../../../', import.meta.url);
const ROLES_RS = 'rs/crates/libs/paigasus-iam-core/src/authz/roles.rs';

const LEVELS = [
  ['organization', 'Organization'],
  ['team', 'Team'],
  ['project', 'Project'],
] as const satisfies readonly (readonly [NodeLevel, string])[];

interface Role {
  readonly key: string;
  readonly scopeKinds: readonly string[];
}

/** The variants of `NodeKind` in authz/model.rs. */
const NODE_KINDS: ReadonlySet<string> = new Set(['Root', 'Organization', 'Team', 'Project', 'Agent']);

const ROLE_BLOCK = /\bRole \{[^{}]*\}/g;

/** Each `Role { key, scope_kinds }` of `system_roles()`. A key is a literal or a `const`. */
function systemRoles(source: string): Role[] {
  const body = /pub fn system_roles\(\) -> Vec<Role> \{([\s\S]*?)\n\}/.exec(source)?.[1];
  if (body === undefined) throw new Error('system_roles() is not in roles.rs');
  // Only role literals are in the list. A role that another form makes would be lost with no error.
  const rest = body
    .replace(ROLE_BLOCK, '')
    .replace(/\/\/.*$/gm, '')
    .replace(/[\s,]/g, '');
  if (rest !== 'vec![]') throw new Error(`system_roles() holds text that is no Role literal: ${rest}`);
  return (body.match(ROLE_BLOCK) ?? []).map((block) => {
    const key = /\bkey: (?:"(\w+)"|([A-Z_]+))\.to_string\(\)/.exec(block);
    const name = key?.[1] ?? new RegExp(`const ${key?.[2]}: &str = "(\\w+)";`).exec(source)?.[1];
    const kinds = /\bscope_kinds: vec!\[([^\]]*)\]/.exec(block)?.[1];
    const scopeKinds = (kinds ?? '')
      .split(',')
      .map((entry) => entry.trim())
      .filter((entry) => entry !== '')
      .map((entry) => /^NodeKind::(\w+)$/.exec(entry)?.[1] ?? '');
    if (name === undefined || scopeKinds.length === 0 || scopeKinds.some((kind) => !NODE_KINDS.has(kind))) throw new Error(`cannot read a role of system_roles(): ${block}`);
    return { key: name, scopeKinds };
  });
}

const roles = systemRoles(readFileSync(fileURLToPath(new URL(ROLES_RS, REPO_ROOT)), 'utf8'));

describe('GRANTABLE_ROLES against the Rust role catalog', () => {
  it('reads all the roles', () => {
    expect(roles.length).toBeGreaterThanOrEqual(13);
  });

  it.each(LEVELS)('holds the roles that IAM can grant on a %s', (level, kind) => {
    expect([...GRANTABLE_ROLES[level]].sort()).toEqual(
      roles
        .filter((role) => role.scopeKinds.includes(kind))
        .map((role) => role.key)
        .sort(),
    );
  });

  it.each(LEVELS)('lists the roles of a %s in the order of orderRoles, with a label for each', (level) => {
    expect(orderRoles(GRANTABLE_ROLES[level], level)).toEqual(GRANTABLE_ROLES[level]);
    for (const key of GRANTABLE_ROLES[level]) expect(roleLabel(key)).not.toBe(key);
  });
});

describe('ROLE_SCOPES against the Rust role catalog', () => {
  it('holds each role with its scope kinds, in the same order', () => {
    expect(Object.entries(ROLE_SCOPES)).toEqual(roles.map((role) => [role.key, role.scopeKinds.map((kind) => kind.toLowerCase())]));
  });

  it('has a label for each role', () => {
    for (const key of Object.keys(ROLE_SCOPES)) expect(roleLabel(key)).not.toBe(key);
  });

  it('names the six roles that exist only at Root', () => {
    expect(Object.keys(ROLE_SCOPES).filter(isRootOnly).sort()).toEqual([
      'agent_credential_resealer',
      'agent_gateway',
      'model_credential_resealer',
      'platform_admin',
      'tool_policy_reader',
      'usage_export_resealer',
    ]);
  });

  it('shows a role that it does not know as Unknown', () => {
    expect(scopeText('zz_new')).toBe('Unknown');
    expect(scopeText('constructor')).toBe('Unknown');
    expect(isKnownRole('constructor')).toBe(false);
    expect(isRootOnly('constructor')).toBe(false);
    expect(scopeText('gateway_user')).toBe('Organization, team, project');
  });
});

describe('systemRoles', () => {
  const source = (entries: string): string => `pub fn system_roles() -> Vec<Role> {\n    vec![\n        ${entries}\n    ]\n}\n`;
  const role = (kinds: string): string => `Role {\n            key: "a_role".to_string(),\n            scope_kinds: vec![${kinds}],\n        },`;

  it('reads a role literal', () => {
    expect(systemRoles(source(role('NodeKind::Team, NodeKind::Project')))).toEqual([{ key: 'a_role', scopeKinds: ['Team', 'Project'] }]);
  });

  it.each([
    ['a role with no Role literal', `${role('NodeKind::Team')}\n        other_role(),`],
    ['an empty scope kind list', role('')],
    ['an unknown scope kind', role('NodeKind::Folder')],
    ['a scope kind that is not a NodeKind path', role('NodeKind::Team, EXTRA')],
  ])('throws for %s', (_label, entries) => {
    expect(() => systemRoles(source(entries))).toThrow(/system_roles/);
  });
});

describe('orderRoles', () => {
  it('puts the admin role and the member role of the level first', () => {
    expect(orderRoles(['mcp_user', 'org_member', 'agent_admin', 'org_admin'], 'organization')).toEqual(['org_admin', 'org_member', 'agent_admin', 'mcp_user']);
    expect(orderRoles(['gateway_user', 'team_member', 'team_admin'], 'team')).toEqual(['team_admin', 'team_member', 'gateway_user']);
  });

  it('keeps a role that the console does not know', () => {
    expect(orderRoles(['zz_new', 'agent_admin'], 'organization')).toEqual(['agent_admin', 'zz_new']);
  });

  it('removes repeats', () => {
    expect(orderRoles(['org_admin', 'mcp_user', 'org_admin', 'mcp_user'], 'organization')).toEqual(['org_admin', 'mcp_user']);
  });
});
