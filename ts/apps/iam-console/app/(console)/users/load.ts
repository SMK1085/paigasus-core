// SPDX-License-Identifier: Apache-2.0
//
// /iam/users (SMA-928). SearchUsers is Root-only, so the page sends no scope. IAM answers a
// non-Root caller with a denial, which the page shows as an error.
import 'server-only';
import { callIam, type IamClients, type IamResult } from '@paigasus/console-core';
import { PAGE_SIZE } from '../../../lib/paging';
import { toUserRow, type UserRow } from '../../../lib/users';

export type { UserRow };
export type UserPage = { readonly users: readonly UserRow[]; readonly nextCursor: string | null };

export async function loadUsersPage(deps: { readonly users: Pick<IamClients['users'], 'searchUsers'> }, params: { readonly text: string; readonly cursor: string }): Promise<IamResult<UserPage>> {
  const result = await callIam(() => deps.users.searchUsers({ query: params.text, cursor: params.cursor, limit: PAGE_SIZE }));
  if (!result.ok) return result;
  return { ok: true, value: { users: result.value.users.map(toUserRow), nextCursor: result.value.nextCursor === '' ? null : result.value.nextCursor } };
}
