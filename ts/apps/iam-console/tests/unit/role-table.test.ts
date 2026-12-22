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

/** Each `Role { key, scope_kinds }` of `system_roles()`. A key is a literal or a `const`. */
function systemRoles(source: string): Role[] {
  const body = /pub fn system_roles\(\) -> Vec<Role> \{([\s\S]*?)\n\}/.exec(source)?.[1];
  if (body === undefined) throw new Error('system_roles() is not in roles.rs');
  // The split drops nothing: a block that the parser cannot read throws.
  return body
    .split(/\bRole \{/)
    .slice(1)
    .map((block) => {
      const key = /\bkey: (?:"(\w+)"|([A-Z_]+))\.to_string\(\)/.exec(block);
      const name = key?.[1] ?? new RegExp(`const ${key?.[2]}: &str = "(\\w+)";`).exec(source)?.[1];
      const kinds = /\bscope_kinds: vec!\[([^\]]*)\]/.exec(block)?.[1];
      if (name === undefined || kinds === undefined) throw new Error(`cannot read a role of system_roles(): ${block}`);
      return { key: name, scopeKinds: [...kinds.matchAll(/NodeKind::(\w+)/g)].map((match) => match[1] ?? '') };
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
