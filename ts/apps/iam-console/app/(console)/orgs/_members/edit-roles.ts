// SPDX-License-Identifier: Apache-2.0
//
// The Edit roles command (SMA-1001 spec Part 2). The form sends the roles that the dialog showed as held
// (`base`) and the selected roles. The command saves only the difference, so a role that another admin
// changed while the dialog was open stays as that admin left it. It takes no mayI: IAM decides. It grants
// before it revokes and revokes the admin role last, so a caller who removes their own admin role keeps
// the right until the end.
import 'server-only';
import { z } from 'zod';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, invalidFormInput, prnField, resultUnknown, type ActionResult, type IamClients } from '@paigasus/console-core';
import { checkLastAdmin, readGrants, resolveTarget, rolesChangedError } from './commands';
import { GRANTABLE_ROLES } from './role-table';
import { CONSOLE_PARTIAL_KEY, LEVEL_ROLE_KEYS } from './roles';

const roleList = z.array(z.string().max(64)).max(64);

export const editRolesForm = z.object({ principalPrn: prnField, nodePrn: prnField, base: roleList, selected: roleList });
export type EditRolesInput = {
  readonly principalPrn: string;
  readonly nodePrn: string;
  readonly base: readonly string[];
  readonly selected: readonly string[];
};

/**
 * Marks the error of a write that stopped a save. `changed` says that an earlier write succeeded. Without
 * it, a lost answer is marked too: IAM can have done that write. The reason and the code stay, so the
 * form shows the same text. A definite refusal of the first write gets no mark.
 */
function markStopped(error: PaigasusError, changed: boolean): PaigasusError {
  const mark = changed ? 'yes' : resultUnknown(error) ? 'unknown' : null;
  return mark === null ? error : { ...error, metadata: { ...error.metadata, [CONSOLE_PARTIAL_KEY]: mark } };
}

/** The entries of `from` that are not in `without`, each one time. */
function difference(from: readonly string[], without: readonly string[]): string[] {
  const excluded = new Set(without);
  return [...new Set(from)].filter((key) => !excluded.has(key));
}

export async function editRoles(deps: { readonly authz: Pick<IamClients['authz'], 'grantRole' | 'listRoleGrants' | 'revokeRole'> }, input: EditRolesInput): Promise<ActionResult> {
  const target = resolveTarget(input.nodePrn, input.principalPrn);
  if (target === null) return { ok: false, error: invalidFormInput() };
  const add = difference(input.selected, input.base);
  const remove = difference(input.base, input.selected);
  // Only a change is checked. A held role that the table does not know is in neither list, so it blocks nothing.
  const offered = GRANTABLE_ROLES[target.level];
  if (![...add, ...remove].every((key) => offered.includes(key))) return { ok: false, error: invalidFormInput() };

  const read = await readGrants(deps.authz, target);
  if (!read.ok) return { ok: false, error: read.error };
  const adminKey = LEVEL_ROLE_KEYS[target.level].admin;
  if (remove.includes(adminKey)) {
    const refused = await checkLastAdmin(deps.authz, target, adminKey);
    if (refused !== null) return { ok: false, error: refused };
  }

  const held = new Set(read.value.map((grant) => grant.roleKey));
  // A save with no change says "these are the roles". That is false when they changed in the meantime, for
  // example by a save whose answer the user did not get. Only the roles of the table count: the dialog
  // cannot change another role, so a conflict for one would never end.
  if (add.length === 0 && remove.length === 0 && offered.some((key) => held.has(key) !== input.selected.includes(key))) {
    return { ok: false, error: rolesChangedError() };
  }
  const revokes = read.value.filter((grant) => remove.includes(grant.roleKey));
  // The sort is stable: it only moves the admin grant to the end.
  revokes.sort((a, b) => Number(a.roleKey === adminKey) - Number(b.roleKey === adminKey));

  let changed = false;
  const stop = (error: PaigasusError): ActionResult => ({ ok: false, error: markStopped(error, changed) });
  for (const roleKey of add.filter((key) => !held.has(key))) {
    const granted = await callIam(() => deps.authz.grantRole({ principalPrn: target.principalPrn, roleKey, scopePrn: target.nodePrn }));
    if (!granted.ok) return stop(granted.error);
    changed = true;
  }
  for (const grant of revokes) {
    const revoked = await callIam(() => deps.authz.revokeRole({ id: grant.id }));
    if (revoked.ok) changed = true;
    // `not-found` is a race with another admin. The role is gone, so it counts as success. This save
    // did not remove it, so it is not a change.
    else if (revoked.error.presentation !== 'not-found') return stop(revoked.error);
  }
  return { ok: true };
}
