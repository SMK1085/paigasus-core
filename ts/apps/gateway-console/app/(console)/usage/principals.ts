// SPDX-License-Identifier: Apache-2.0
//
// The names of the people in the table "By user" of the Spend page (SMA-1150). The gateway stores no
// name of a person, so IAM gives the email. One BatchGetUsers call with the authority of the caller.
// A label is a nicety and the PRN is a complete answer, so the call has a short deadline and a failure
// keeps the PRN.
import 'server-only';
import { callIam, type IamClients } from '@paigasus/console-core';
import type { BreakdownRowView } from './view';

export const LABEL_TIMEOUT_MS = 2000;

/**
 * `rows` of the breakdown by principal. A row with an id and no name has no mark: a service account has
 * a name in the answer. No such row: no call. The gateway cuts a breakdown at 50 rows, so one call
 * holds them all (BatchGetUsers takes at most 200 PRNs).
 */
export async function namePrincipals(users: Pick<IamClients['users'], 'batchGetUsers'>, orgPrn: string, rows: readonly BreakdownRowView[]): Promise<readonly BreakdownRowView[]> {
  const unnamed = (row: BreakdownRowView): boolean => !row.other && row.id !== '' && row.mark === null;
  const principalPrns = [...new Set(rows.filter(unnamed).map((row) => row.id))];
  if (principalPrns.length === 0) return rows;
  const got = await callIam(() => users.batchGetUsers({ scopePrn: orgPrn, principalPrns }, { timeoutMs: LABEL_TIMEOUT_MS }));
  if (!got.ok) return rows;
  const emails = new Map(got.value.users.filter((user) => user.email !== '').map((user) => [user.prn, user.email]));
  return rows.map((row) => {
    const email = unnamed(row) ? emails.get(row.id) : undefined;
    return email === undefined ? row : { ...row, name: email };
  });
}
