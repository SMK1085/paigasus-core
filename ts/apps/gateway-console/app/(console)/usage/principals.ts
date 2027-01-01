// SPDX-License-Identifier: Apache-2.0
//
// The names of the people in the table "By user" of the Spend page (SMA-1150) and in the list of the
// Logs page (SMA-1162). The gateway stores no
// name of a person, so IAM gives the email. One BatchGetUsers call with the authority of the caller.
// A label is a nicety and the PRN is a complete answer, so the call has a short deadline and a failure
// keeps the PRN.
import 'server-only';
import { callIam, type IamClients } from '@paigasus/console-core';
import type { BreakdownRowView } from './view';

export const LABEL_TIMEOUT_MS = 2000;

/**
 * The e-mail address of each of `prns`, from one call. An empty list makes no call. A failure gives an
 * empty map, and a person with no address is not in it. One call holds at most 200 PRNs, and the
 * gateway gives at most 50 rows.
 */
export async function emailsOf(users: Pick<IamClients['users'], 'batchGetUsers'>, orgPrn: string, prns: readonly string[]): Promise<ReadonlyMap<string, string>> {
  const principalPrns = [...new Set(prns)];
  if (principalPrns.length === 0) return new Map();
  const got = await callIam(() => users.batchGetUsers({ scopePrn: orgPrn, principalPrns }, { timeoutMs: LABEL_TIMEOUT_MS }));
  if (!got.ok) return new Map();
  return new Map(got.value.users.filter((user) => user.email !== '').map((user) => [user.prn, user.email]));
}

/**
 * `rows` of the breakdown by principal. A row with an id and no name has no mark: a service account has
 * a name in the answer. No such row: no call.
 */
export async function namePrincipals(users: Pick<IamClients['users'], 'batchGetUsers'>, orgPrn: string, rows: readonly BreakdownRowView[]): Promise<readonly BreakdownRowView[]> {
  const unnamed = (row: BreakdownRowView): boolean => !row.other && row.id !== '' && row.mark === null;
  const emails = await emailsOf(
    users,
    orgPrn,
    rows.filter(unnamed).map((row) => row.id),
  );
  if (emails.size === 0) return rows;
  return rows.map((row) => {
    const email = unnamed(row) ? emails.get(row.id) : undefined;
    return email === undefined ? row : { ...row, name: email };
  });
}
