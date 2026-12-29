// SPDX-License-Identifier: Apache-2.0
//
// The authenticated shell with its organization switcher. CLIENT component, for one
// reason: a layout does not receive the params of its child segments, so only a client component
// can read the `[org]` segment, through useParams(). The URL owns the selection. On a page with no
// `[org]` segment, useOrgSelection() uses the organization that the cookie remembers (SMA-975).
//
// orgSwitcherItems is exported for the unit test only. It lives in a 'use client' module, so a
// SERVER component that imported it would get a client reference, not a function.
'use client';

import { useParams } from 'next/navigation';
import type { ReactElement, ReactNode } from 'react';
import { AppShell, OrganizationIcon, useOrgSelection, useZone, type Brand, type NavEntry, type SwitcherItem } from '@paigasus/app-shell';

/** One organization the switcher can list. Built on the server from myScopes(). */
export type OrgSwitcherOrg = { readonly orgId: string; readonly label: string };

/** Switcher items with FULL-path hrefs, as @paigasus/app-shell requires. */
export function orgSwitcherItems(orgs: readonly OrgSwitcherOrg[], basePath: string): SwitcherItem[] {
  return orgs.map((org) => ({ id: org.orgId, label: org.label, href: `${basePath}/orgs/${org.orgId}` }));
}

/**
 * AppShell plus one "Organization" switcher. The same props as AppShell, with `orgs` in place of
 * `switchers`: AppShell renders a switcher only from its `switchers` prop, so the component that
 * knows the selected organization (a client, through useOrgSelection()) must be the one that renders AppShell.
 */
export function OrgSwitcherShell({
  brand,
  nav,
  consoles,
  orgs,
  rememberedOrg,
  children,
}: {
  brand: Brand;
  nav: readonly NavEntry[];
  consoles: readonly NavEntry[];
  orgs: readonly OrgSwitcherOrg[];
  /** parseOrgCookie() of the request, read by the layout. */
  rememberedOrg: string | null;
  children: ReactNode;
}): ReactElement {
  const { basePath } = useZone();
  const items = orgSwitcherItems(orgs, basePath);
  const selection = useOrgSelection({ orgIds: orgs.map((org) => org.orgId), remembered: rememberedOrg, consoles });
  // The side menu takes the `[org]` segment as written: it can name an organization that the switcher
  // does not list. AppShell refuses a value that is not a UUID.
  const segment = useParams()?.['org'];
  const orgId = typeof segment === 'string' ? segment : selection.currentId;
  return (
    <AppShell
      brand={brand}
      nav={nav}
      orgId={orgId}
      consoles={selection.consoles}
      switchers={items.length === 0 ? [] : [{ label: 'Organization', initials: true, icon: <OrganizationIcon />, items, currentId: selection.currentId }]}
    >
      {children}
    </AppShell>
  );
}
