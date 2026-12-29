// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { useZone } from '../zone/context';
import { resolveZone } from '../zone/resolve';
import { ZoneLink } from '../zone/zone-link';

export type TabNavItem = {
  readonly id: string;
  readonly label: string;
  /** The full path, as the ingress sees it. It can hold a query. */
  readonly href: string;
  readonly 'data-testid'?: string;
};

export type TabNavProps = {
  /** The accessible name of the nav. */
  readonly label: string;
  readonly items: readonly TabNavItem[];
  /** The `id` of the current item. */
  readonly current: string;
  readonly 'data-testid'?: string;
};

/**
 * The tabs of a page. They are links, so the back button and a shared link work. The current tab has
 * aria-current="page". Links do not prefetch (SMA-636 § 4.1).
 *
 * An item whose href matches no configured zone is left out. Like the other list components, it checks
 * resolveZone itself instead of relying on ZoneLink's null. With no item left it renders nothing.
 */
export function TabNav({ label, items, current, 'data-testid': testId }: TabNavProps): ReactElement | null {
  const { zones } = useZone();
  const linked = items.filter((item) => resolveZone(item.href, zones) !== null);
  if (linked.length === 0) return null;
  return (
    <nav aria-label={label} className="border-input flex flex-wrap gap-4 border-b text-sm" data-testid={testId}>
      {linked.map((item) => (
        <ZoneLink
          key={item.id}
          prefetch={false}
          href={item.href}
          data-testid={item['data-testid']}
          aria-current={item.id === current ? 'page' : undefined}
          className={item.id === current ? 'border-foreground border-b-2 pb-2 font-medium' : 'text-muted-foreground pb-2 hover:underline'}
        >
          {item.label}
        </ZoneLink>
      ))}
    </nav>
  );
}
