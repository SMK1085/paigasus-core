// SPDX-License-Identifier: Apache-2.0
'use client';

import { useParams } from 'next/navigation';
import { useEffect, useState } from 'react';
import type { NavEntry } from '../nav/rows';
import { useZone } from '../zone/context';
import { serializeOrgCookie } from './org-cookie';

export type OrgSelectionInput = {
  /** The organizations the switcher lists, as lower-case ids. Only one of these can be selected. */
  readonly orgIds: readonly string[];
  /** parseOrgCookie() of the request, read by the server layout. */
  readonly remembered: string | null;
  readonly consoles: readonly NavEntry[];
};

export type OrgSelection = { readonly currentId: string | null; readonly consoles: readonly NavEntry[] };

/**
 * The selected organization and the console entries that keep it (SMA-975).
 *
 * The `[org]` segment of the URL wins. A page with no such segment uses the last organization the
 * user opened. An organization that is not in `orgIds` is never selected and never remembered.
 * The other consoles' entries open the page of the selected organization; this console's own entry
 * keeps its start page.
 */
export function useOrgSelection({ orgIds, remembered, consoles }: OrgSelectionInput): OrgSelection {
  const { zone } = useZone();
  const segment = useParams()?.['org'];
  const urlOrg = typeof segment === 'string' ? segment.toLowerCase() : null;
  const opened = urlOrg !== null && orgIds.includes(urlOrg) ? urlOrg : null;

  // State, not only the cookie: a layout does not render again on the server for a client
  // navigation, so `remembered` can be older than the last organization the user opened.
  const [last, setLast] = useState(remembered);
  if (opened !== null && opened !== last) setLast(opened);

  useEffect(() => {
    if (opened !== null) document.cookie = serializeOrgCookie(opened);
  }, [opened]);

  const fallback = last !== null && orgIds.includes(last) ? last : null;
  const currentId = urlOrg === null ? fallback : opened;
  if (currentId === null) return { currentId, consoles };
  return {
    currentId,
    consoles: consoles.map((entry) => (entry.orgsPath === undefined || entry.zone === zone ? entry : { ...entry, href: `${entry.orgsPath}/${currentId}` })),
  };
}
