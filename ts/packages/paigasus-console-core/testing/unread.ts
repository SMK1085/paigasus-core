// SPDX-License-Identifier: Apache-2.0
//
// The words of the residue assertion of the token-leak rows (ADR-0017). The assertion lists the
// responses whose body the scan did not read. This function names each one: method, origin and
// path, a flag for the `_rsc` query, the status, the resource type and the name of the error of
// the failed body read. It never prints a query value, a header or a body, so the line cannot
// carry a token. The filter that picks the responses stays in each spec.

/** What the line needs from one scanned response. */
export type UnreadFacts = {
  readonly url: string;
  readonly method: string;
  readonly status: number;
  /** `request.resourceType()` of Playwright, for example `document` or `fetch`. */
  readonly resourceType: string;
  /** `error.name` of the failed `response.body()` call. `null` when no read was tried. */
  readonly errorName: string | null;
};

/** A name from a thrown value, kept to a short plain word. It never keeps the message. */
export function errorNameOf(error: unknown): string {
  const name = typeof error === 'object' && error !== null ? (error as { name?: unknown }).name : undefined;
  return typeof name === 'string' && /^[A-Za-z0-9_.-]{1,64}$/.test(name) ? name : 'Error';
}

export function describeUnread(response: UnreadFacts): string {
  let place = '<url not parsed>';
  let rsc = '';
  try {
    const url = new URL(response.url);
    place = `${url.origin}${url.pathname}`;
    rsc = url.searchParams.has('_rsc') ? ' [_rsc]' : '';
  } catch {
    // The text stays as it is. The url is never printed in this case.
  }
  return `${response.method} ${place}${rsc} status=${String(response.status)} type=${response.resourceType} bodyReadError=${response.errorName ?? 'none'}`;
}
