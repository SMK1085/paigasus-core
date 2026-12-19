// SPDX-License-Identifier: Apache-2.0
//
// Cursor paging for the lists of the agent host. A page has an opaque `page_token`, so a list has a
// Next link and a link to the first page, and no previous link and no page number.
import 'server-only';

/** The rows that a list asks for and shows. */
export const PAGE_SIZE = 50;

/** A token that the agent host issues is short. A longer value is not read: it is a bad link. */
const MAX_TOKEN_LENGTH = 512;

/** The first value of a query parameter as a page token. `''` when it is absent or too long. */
export function parsePageToken(raw: string | readonly string[] | undefined): string {
  const value = typeof raw === 'string' ? raw : raw?.[0];
  return value === undefined || value.length > MAX_TOKEN_LENGTH ? '' : value;
}

/** The link to the next page, or null when the token is empty. `keep` entries come before the token. */
export function nextHref(path: string, token: string, keep: Readonly<Record<string, string>> = {}, param = 'pageToken'): string | null {
  if (token === '') return null;
  const params = new URLSearchParams(keep);
  params.set(param, token);
  return `${path}?${params.toString()}`;
}

/** The first value of a query parameter, when it is one text. `null` for an absent value and for an array. */
export function singleParam(raw: string | readonly string[] | undefined): string | null {
  return typeof raw === 'string' ? raw : null;
}

/** `path` with the given query entries, or `path` alone when there is none. */
export function pathWith(path: string, entries: Readonly<Record<string, string>>): string {
  const query = new URLSearchParams(entries).toString();
  return query === '' ? path : `${path}?${query}`;
}
