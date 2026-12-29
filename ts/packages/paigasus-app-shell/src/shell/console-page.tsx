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
  /** The page header, between the trail and the tabs. */
  readonly header?: ReactNode;
  /** The tabs of the page, between the header and the content. */
  readonly tabs?: ReactNode;
  readonly children: ReactNode;
};

/**
 * The frame of a console page that has a trail: the trail, then an optional header and tabs, then
 * the content. It owns the page padding and the space between these parts, so every console has the
 * same compact top (SMA-975).
 */
export function ConsolePage({ crumbs, className, 'data-testid': testId, header, tabs, children }: ConsolePageProps): ReactElement {
  return (
    <div className="flex flex-col gap-3 px-6 pt-3 pb-6" data-testid={testId}>
      <Breadcrumbs items={crumbs} />
      {header}
      {tabs}
      <div className={cn('flex flex-col gap-8', className)}>{children}</div>
    </div>
  );
}
