// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement, ReactNode } from 'react';
import { cn } from '../lib/cn';
import { Link } from '../nav/link';
import { Card } from './card';

/*
 * Hand-written, not shadcn-generated — see the package README. One number with its label, and a
 * grid for a row of them. With an `href` the whole card is one link, so the link holds the card
 * padding. The label is not a heading. `'use client'` because `Link` reads a context.
 */

export type StatCardProps = {
  readonly label: string;
  /** For example "12" or "50+". null means that there is no number to show. */
  readonly value: string | null;
  /** With an href the whole card is one link. */
  readonly href?: string;
  /** For example "No access", "Not available", "in the inboxes that you operate". */
  readonly note?: string;
  readonly 'data-testid'?: string;
};

const BODY_CLASS = 'flex flex-1 flex-col gap-1 p-4';

export function StatCard({ label, value, href, note, 'data-testid': testId }: StatCardProps): ReactElement {
  // The spaces keep "label value note" apart in the link name. A flex column does not draw them.
  const body = (
    <>
      <span className="text-muted-foreground text-sm">{label}</span>{' '}
      <span className="text-2xl leading-tight font-semibold">
        {value ?? (
          <>
            <span aria-hidden="true">–</span>
            <span className="sr-only">No value</span>
          </>
        )}
      </span>
      {note === undefined ? null : (
        <>
          {' '}
          <span className="text-muted-foreground text-sm">{note}</span>
        </>
      )}
    </>
  );
  return (
    <Card data-testid={testId} className="p-0">
      {href === undefined ? (
        <div className={BODY_CLASS}>{body}</div>
      ) : (
        <Link href={href} prefetch={false} className={cn(BODY_CLASS, 'rounded-pgs hover:bg-muted/50 focus-visible:ring-ring focus-visible:ring-1 focus-visible:outline-hidden')}>
          {body}
        </Link>
      )}
    </Card>
  );
}

export function StatGrid({ children, className }: { readonly children: ReactNode; readonly className?: string }): ReactElement {
  return <div className={cn('grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4', className)}>{children}</div>;
}
