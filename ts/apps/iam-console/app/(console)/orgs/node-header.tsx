// SPDX-License-Identifier: Apache-2.0
//
// The header of every node page (SMA-931 plan D10): the name, the status badge and the slug.
import type { ReactElement } from 'react';
import { PageHeader } from '@paigasus/ui';
import { BADGE_LABEL, lifecycleView, type NodeLifecycle } from '../node-status';
import { StatusBadge } from '../status-badge';

export function NodeHeader({ name, slug, lifecycle }: { readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle }): ReactElement {
  // StatusBadge renders nothing for an active node. PageHeader must get no badge then, or it keeps an empty box.
  const badge = BADGE_LABEL[lifecycleView(lifecycle)] === null ? {} : { badge: <StatusBadge lifecycle={lifecycle} /> };
  return <PageHeader title={name} meta={slug} {...badge} />;
}
