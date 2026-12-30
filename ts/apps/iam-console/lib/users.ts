// SPDX-License-Identifier: Apache-2.0
//
// The console's one shape for a user row and the one mapper from IAM's `UserSummary` (SMA-928).
// The parameter is structural, so the app needs no @paigasus/proto dependency. The Users page and the user picker both import it, so the two never read the proto differently.
import 'server-only';
import { parsePrincipalPrn } from '@paigasus/console-core';

export type UserRow = { readonly prn: string; readonly email: string; readonly displayName: string; readonly status: string };

export function toUserRow(summary: UserRow): UserRow {
  return { prn: summary.prn, email: summary.email, displayName: summary.displayName, status: summary.status };
}

/** The page of one user (SMA-1118), with the full path for ZoneLink. null when the PRN is not a principal. */
export function userHref(prn: string): string | null {
  const ref = parsePrincipalPrn(prn);
  return ref === null ? null : `/iam/users/${ref.id}`;
}
