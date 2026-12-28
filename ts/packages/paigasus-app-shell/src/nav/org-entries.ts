// SPDX-License-Identifier: Apache-2.0
//
// The entries of the selected organization (SMA-1094). A plain helper with no 'use client', as
// ./rows: PrimaryNav and AppShell both call it before navRows().
import { ZoneLinkError } from '../zone/errors';
import type { NavEntry } from './rows';

export const SELECT_ORG_NOTE = 'Select an organization.';

export type OrgNav = {
  readonly entries: readonly NavEntry[];
  /** The `group` of each removed organization entry, once each, in first-seen order. */
  readonly noteGroups: readonly (string | undefined)[];
};

/** The id goes into a path, so only the UUID form counts as an organization. */
const ORG_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * Completes the href of each entry that has an `orgSuffix`, or removes that entry when there is no
 * organization. Other entries pass through unchanged.
 */
export function withOrganization(entries: readonly NavEntry[], orgId: string | null | undefined): OrgNav {
  const id = typeof orgId === 'string' && ORG_ID.test(orgId) ? orgId : null;
  const kept: NavEntry[] = [];
  const noteGroups = new Set<string | undefined>();
  for (const entry of entries) {
    const { orgSuffix } = entry;
    if (orgSuffix === undefined) {
      kept.push(entry);
      continue;
    }
    if (orgSuffix !== '' && !orgSuffix.startsWith('/')) {
      throw new ZoneLinkError(`withOrganization: an entry declared for zone "${entry.zone}" has an orgSuffix that does not start with "/". (The href is withheld.)`);
    }
    if (id === null) noteGroups.add(entry.group);
    else kept.push({ ...entry, href: `${entry.href}/${id}${orgSuffix}` });
  }
  return { entries: kept, noteGroups: [...noteGroups] };
}
