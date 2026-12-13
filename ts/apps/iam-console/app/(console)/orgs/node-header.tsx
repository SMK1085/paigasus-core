// SPDX-License-Identifier: Apache-2.0
//
// The header of every node page (SMA-931 plan D10): the name, the status badge and the slug.
import type { ReactElement } from 'react';
import type { NodeLifecycle } from '../node-status';
import { StatusBadge } from '../status-badge';

export function NodeHeader({ name, slug, lifecycle }: { readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle }): ReactElement {
  return (
    <div>
      <div className="flex flex-wrap items-center gap-2">
        <h1 className="text-2xl font-semibold">{name}</h1>
        <StatusBadge lifecycle={lifecycle} />
      </div>
      <p className="text-muted-foreground text-sm">{slug}</p>
    </div>
  );
}
