// SPDX-License-Identifier: Apache-2.0
//
// The rows of the roles pages (SMA-1117). Client-safe: it imports only the TYPE of _access/load.ts,
// which is `server-only`.
import type { PolicyDoc } from '../_access/load';
import { roleLabel } from '../orgs/_members/roles';
import { ROLE_SCOPES, scopeText } from './role-catalog';
import { parseRoleTemplate, type RoleActions } from './role-template';
import type { RoleTableRow } from './roles-table';

export type RoleView = {
  readonly key: string;
  readonly label: string;
  readonly scope: string;
  readonly description: string;
  readonly source: string;
  readonly actions: RoleActions | null;
};

const CATALOG_ORDER: readonly string[] = Object.keys(ROLE_SCOPES);

/** An unknown role comes after each known role. */
function rank(key: string): number {
  const index = CATALOG_ORDER.indexOf(key);
  return index === -1 ? CATALOG_ORDER.length : index;
}

/** The system templates. The order of ROLE_SCOPES first, then unknown roles by key. */
export function toRoles(policies: readonly PolicyDoc[]): RoleView[] {
  return policies
    .filter((policy) => policy.system && policy.kind === 'template')
    .map((policy): RoleView => ({
      key: policy.id,
      label: roleLabel(policy.id),
      scope: scopeText(policy.id),
      description: policy.description,
      source: policy.source,
      actions: parseRoleTemplate(policy.source),
    }))
    .sort((a, b) => rank(a.key) - rank(b.key) || a.key.localeCompare(b.key, 'en'));
}

export function actionsText(actions: RoleActions | null): string {
  if (actions === null) return 'Unknown';
  return actions.kind === 'all' ? 'All' : String(actions.actions.length);
}

/** "All" is the highest number. An unreadable list is null. */
function actionsRank(actions: RoleActions | null): number | null {
  if (actions === null) return null;
  return actions.kind === 'all' ? Number.MAX_SAFE_INTEGER : actions.actions.length;
}

/** The row of the roles table. It names each field, so the policy text does not go to the browser. */
export function toRoleTableRow(role: RoleView): RoleTableRow {
  return {
    key: role.key,
    label: role.label,
    scope: role.scope,
    description: role.description,
    actionsText: actionsText(role.actions),
    actionsRank: actionsRank(role.actions),
  };
}
