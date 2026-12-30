// SPDX-License-Identifier: Apache-2.0
//
// The ONE rule for the name that the console shows for a person (SMA-1118). IAM stores a display name
// without a trim, so it can be empty or only spaces. IAM trims an email and refuses an empty one, so
// the id shows only for a message with no email. Client-safe: no `server-only`, the user picker is a
// client component.

export function personName(user: { readonly displayName: string; readonly email: string }, id: string): string {
  return user.displayName.trim() || user.email.trim() || id;
}
