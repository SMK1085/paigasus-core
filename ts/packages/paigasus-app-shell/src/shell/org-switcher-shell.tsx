// SPDX-License-Identifier: Apache-2.0
//
// The authenticated shell with its organization switcher (SMA-1111). CLIENT component, for one
// reason: a layout does not receive the params of its child segments, so only a client component
// can read the `[org]` segment, through useParams(). The URL owns the selection. On a page with no
// `[org]` segment, useOrgSelection() uses the organization that the cookie remembers (SMA-975).
//
// The organization entries of the side menu take the `[org]` segment as written, so the menu keeps
// the organization of the page also when the switcher does not list it (SMA-1095). With no segment
// they take the selected organization. The shell accepts only a UUID there.
//
// orgSwitcherItems is exported for the unit test only, not from the package. It lives in a
// 'use client' module, so a SERVER component that imported it would get a client reference, not a
// function.
'use client';

import type { ReactElement, ReactNode } from 'react';
import { useParams } from 'next/navigation';
import type { NavEntry } from '../nav/primary-nav';
import { useZone } from '../zone/context';
import { AppShell, type Brand } from './app-shell';
import { OrganizationIcon } from './icons';
import type { SwitcherItem } from './switcher';
import { useOrgSelection } from './use-org-selection';

/** One organization the switcher can list. Built on the server from myScopes(). */
export type OrgSwitcherOrg = { readonly orgId: string; readonly label: string };

export type OrgSwitcherShellProps = {
  readonly brand: Brand;
  readonly nav: readonly NavEntry[];
  readonly consoles: readonly NavEntry[];
  readonly orgs: readonly OrgSwitcherOrg[];
  /** parseOrgCookie() of the request, read by the layout. */
  readonly rememberedOrg: string | null;
  readonly children: ReactNode;
};

/** Switcher items with FULL-path hrefs, as AppShell requires (SMA-510 spec § 6.2). */
export function orgSwitcherItems(orgs: readonly OrgSwitcherOrg[], basePath: string): SwitcherItem[] {
  return orgs.map((org) => ({ id: org.orgId, label: org.label, href: `${basePath}/orgs/${org.orgId}` }));
}

/**
 * AppShell plus one "Organization" switcher. The same props as AppShell, with `orgs` in place of
 * `switchers`: AppShell renders a switcher only from its `switchers` prop, so the component that
 * knows the selected organization (a client, through useOrgSelection()) must be the one that renders AppShell.
 */
export function OrgSwitcherShell({ brand, nav, consoles, orgs, rememberedOrg, children }: OrgSwitcherShellProps): ReactElement {
  const { basePath } = useZone();
  const items = orgSwitcherItems(orgs, basePath);
  const selection = useOrgSelection({ orgIds: orgs.map((org) => org.orgId), remembered: rememberedOrg, consoles });
  const segment = useParams()?.['org'];
  const orgId = typeof segment === 'string' ? segment : selection.currentId;
  return (
    <AppShell
      brand={brand}
      nav={nav}
      consoles={selection.consoles}
      orgId={orgId}
      switchers={items.length === 0 ? [] : [{ label: 'Organization', initials: true, icon: <OrganizationIcon />, items, currentId: selection.currentId }]}
    >
      {children}
    </AppShell>
  );
}
