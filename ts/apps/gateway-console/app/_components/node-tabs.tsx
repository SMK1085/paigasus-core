// SPDX-License-Identifier: Apache-2.0
//
// The tabs of a node page (SMA-1019 spec § 5.1). They are links, so the back button and a shared
// link work. The current tab has aria-current="page". Links do not prefetch (SMA-636 § 4.1).
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { nodeTabs, type NodeRef, type NodeTabId } from '../../lib/node-tabs';

export function NodeTabs({ node, current }: { readonly node: NodeRef; readonly current: NodeTabId }): ReactElement {
  return (
    <nav aria-label="Sections" className="border-input flex gap-4 border-b text-sm">
      {nodeTabs(node).map((tab) => (
        <ZoneLink
          key={tab.id}
          prefetch={false}
          href={tab.href}
          aria-current={tab.id === current ? 'page' : undefined}
          className={tab.id === current ? 'border-foreground border-b-2 pb-2 font-medium' : 'text-muted-foreground pb-2 hover:underline'}
        >
          {tab.label}
        </ZoneLink>
      ))}
    </nav>
  );
}
