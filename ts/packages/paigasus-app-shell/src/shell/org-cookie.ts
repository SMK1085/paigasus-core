// SPDX-License-Identifier: Apache-2.0
//
// The cookie that remembers the last organization the user opened (SMA-975). Every console shares
// one origin, so they share it. No 'use client' here: a server layout CALLS parseOrgCookie.
//
// It is a preference, written by client code, and NEVER an input to an authorization decision. A
// reader must check the value against the organizations of the user.
export const ORG_COOKIE = '__Host-pgs_org';

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const ONE_YEAR_SECONDS = 31_536_000;

/** The organization id in lower case, or null for a missing or malformed cookie. */
export function parseOrgCookie(value: string | undefined): string | null {
  const id = value?.toLowerCase();
  return id !== undefined && UUID.test(id) ? id : null;
}

/** The string to assign to `document.cookie`. */
export function serializeOrgCookie(orgId: string): string {
  return `${ORG_COOKIE}=${orgId}; Path=/; Secure; SameSite=Lax; Max-Age=${String(ONE_YEAR_SECONDS)}`;
}
