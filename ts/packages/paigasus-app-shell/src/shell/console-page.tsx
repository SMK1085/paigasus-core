// SPDX-License-Identifier: Apache-2.0
'use client';

import { cn } from '@paigasus/ui';
import type { ReactElement, ReactNode } from 'react';
import { Breadcrumbs, type Crumb } from './breadcrumbs';

export type ConsolePageProps = {
  readonly crumbs: readonly Crumb[];
  /** Replaces the default gap-8 between the sections, for example "gap-6". */
  readonly className?: string;
  readonly 'data-testid'?: string;
  readonly children: ReactNode;
};

/**
 * The frame of a console page that has a trail: the trail, then the content. It owns the page
 * padding and the space around the trail, so every console has the same compact top (SMA-975).
 */
export function ConsolePage({ crumbs, className, 'data-testid': testId, children }: ConsolePageProps): ReactElement {
  return (
    <div className="flex flex-col gap-3 px-6 pt-3 pb-6" data-testid={testId}>
      <Breadcrumbs items={crumbs} />
      <div className={cn('flex flex-col gap-8', className)}>{children}</div>
    </div>
  );
}
