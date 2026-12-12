// SPDX-License-Identifier: Apache-2.0
//
// The console's one shape for a user row and the one mapper from IAM's `UserSummary` (SMA-928).
// The parameter is structural, so the app needs no @paigasus/proto dependency. The Users page and the user picker both import it, so the two never read the proto differently.
import 'server-only';

export type UserRow = { readonly prn: string; readonly email: string; readonly displayName: string; readonly status: string };

export function toUserRow(summary: UserRow): UserRow {
  return { prn: summary.prn, email: summary.email, displayName: summary.displayName, status: summary.status };
}
