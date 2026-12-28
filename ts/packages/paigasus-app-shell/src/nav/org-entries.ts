// SPDX-License-Identifier: Apache-2.0
//
// The entries of the selected organization (SMA-1094). A plain helper with no 'use client', as
// ./rows: PrimaryNav and AppShell both call it.
import type { SessionView } from '@paigasus/auth/client';
import { ZoneLinkError } from '../zone/errors';
import type { ZoneMap } from '../zone/resolve';
import { navRows, type NavEntry, type NavRow } from './rows';

export const SELECT_ORG_NOTE = 'Select an organization.';

/** The id goes into a path, so only the UUID form counts as an organization. */
const ORG_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Stands in for the organization when none is selected, so navRows can apply its rules. Never rendered. */
const NO_ORG = '00000000-0000-0000-0000-000000000000';

export type OrgNav = { readonly entries: readonly NavEntry[]; readonly selected: boolean };

/** Completes each organization entry: with `orgId` when it is a UUID, else with NO_ORG. */
export function withOrganization(entries: readonly NavEntry[], orgId: string | null | undefined): OrgNav {
  const id = typeof orgId === 'string' && ORG_ID.test(orgId) ? orgId : null;
  const completed = entries.map((entry) => {
    const { orgSuffix } = entry;
    if (orgSuffix === undefined) return entry;
    if (orgSuffix !== '' && !orgSuffix.startsWith('/')) {
      throw new ZoneLinkError(`withOrganization: an entry declared for zone "${entry.zone}" has an orgSuffix that does not start with "/". (The href is withheld.)`);
    }
    return { ...entry, href: `${entry.href}/${id ?? NO_ORG}${orgSuffix}` };
  });
  return { entries: completed, selected: id !== null };
}

export type OrgNavRows = {
  readonly rows: readonly NavRow[];
  /** The `group` of each organization row that was dropped, once each, in first-seen order. */
  readonly noteGroups: readonly (string | undefined)[];
};

/**
 * navRows over the completed entries, so every rule checks an organization entry also with no
 * organization. With no organization, each row of an organization entry (link or degraded) is
 * dropped and its group is recorded: the note appears only where an entry would be visible.
 */
export function orgNavRows(caller: string, entries: readonly NavEntry[], orgId: string | null | undefined, zones: ZoneMap, session: SessionView, onlyZone?: string): OrgNavRows {
  const organization = withOrganization(entries, orgId);
  const all = navRows(caller, organization.entries, zones, session, onlyZone);
  if (organization.selected) return { rows: all, noteGroups: [] };
  const rows: NavRow[] = [];
  const noteGroups = new Set<string | undefined>();
  for (const row of all) {
    if (row.entry.orgSuffix === undefined) rows.push(row);
    else noteGroups.add(row.entry.group);
  }
  return { rows, noteGroups: [...noteGroups] };
}
