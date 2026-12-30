// SPDX-License-Identifier: Apache-2.0
//
// Who has a role that exists only at Root (SMA-1117): one page of grants at Root and one
// BatchGetUsers for the names. No call for each holder.
import 'server-only';
import { callIam, ROOT_PRN, type IamClients, type IamResult } from '@paigasus/console-core';
import { PAGE_SIZE } from '../../../../lib/paging';
import { personName } from '../../../../lib/person-name';

/** name and email are null for a principal that is not a user. */
export type Holder = { readonly grantId: string; readonly principalPrn: string; readonly name: string | null; readonly email: string | null };

/** `cut` is true when the page of grants was full, so IAM can have more holders. */
export type RoleHolders = { readonly holders: readonly Holder[]; readonly cut: boolean };

export async function loadRoleHolders(
  deps: { readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>; readonly users: Pick<IamClients['users'], 'batchGetUsers'> },
  roleKey: string,
): Promise<IamResult<RoleHolders>> {
  const grants = await callIam(() => deps.authz.listRoleGrants({ principalPrn: '', scopePrn: ROOT_PRN, roleKey, limit: PAGE_SIZE, offset: 0n }));
  if (!grants.ok) return grants;
  const rows = grants.value.grants;
  if (rows.length === 0) return { ok: true, value: { holders: [], cut: false } };

  const principalPrns = [...new Set(rows.map((grant) => grant.principalPrn))];
  const users = await callIam(() => deps.users.batchGetUsers({ scopePrn: '', principalPrns }));
  if (!users.ok) return users;
  const byPrn = new Map(users.value.users.map((user) => [user.prn, user]));

  const holders = rows.map((grant): Holder => {
    const user = byPrn.get(grant.principalPrn);
    return {
      grantId: grant.id,
      principalPrn: grant.principalPrn,
      name: user === undefined ? null : personName(user, grant.principalPrn),
      email: user === undefined ? null : user.email,
    };
  });
  return { ok: true, value: { holders, cut: rows.length >= PAGE_SIZE } };
}
