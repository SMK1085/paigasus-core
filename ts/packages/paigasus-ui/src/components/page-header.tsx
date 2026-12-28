// SPDX-License-Identifier: Apache-2.0

import type { ReactElement, ReactNode } from 'react';
import { cn } from '../lib/cn';

/*
 * Hand-written, not shadcn-generated — see the package README. The head of a page: the one `h1`,
 * with an optional badge, meta line and actions. Plain markup with no state, so a server component
 * may render it.
 */

export type PageHeaderProps = {
  readonly title: string;
  /** Next to the title, for example a status Badge. */
  readonly badge?: ReactNode;
  /** One line of muted text below the title. */
  readonly meta?: ReactNode;
  /** At the right; wraps below the title on a narrow screen. */
  readonly actions?: ReactNode;
  readonly className?: string;
  readonly 'data-testid'?: string;
};

/** True for a node that React does not draw, so a `condition && <x />` slot leaves no wrapper. */
function isAbsent(node: ReactNode): boolean {
  return node === undefined || node === null || typeof node === 'boolean';
}

export function PageHeader({ title, badge, meta, actions, className, 'data-testid': testId }: PageHeaderProps): ReactElement {
  return (
    <header data-slot="page-header" data-testid={testId} className={cn('flex flex-wrap items-start justify-between gap-4', className)}>
      <div className="flex min-w-0 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <h1 className="text-2xl leading-tight font-semibold">{title}</h1>
          {isAbsent(badge) ? null : <div data-slot="page-header-badge">{badge}</div>}
        </div>
        {isAbsent(meta) ? null : (
          <div data-slot="page-header-meta" className="text-muted-foreground text-sm">
            {meta}
          </div>
        )}
      </div>
      {isAbsent(actions) ? null : (
        <div data-slot="page-header-actions" className="flex flex-wrap items-center gap-2">
          {actions}
        </div>
      )}
    </header>
  );
}
