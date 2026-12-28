// SPDX-License-Identifier: Apache-2.0

import { useId, type HTMLAttributes, type ReactElement, type ReactNode } from 'react';
import { cn } from '../lib/cn';
import { isAbsent } from '../lib/is-absent';
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from './card';

/*
 * Hand-written, not shadcn-generated — see the package README. A card that is one named section of
 * a page: an `h2` title, optional description, actions and footer. It has no state, and `useId` is
 * allowed in a server component.
 */

export type SectionCardProps = Omit<HTMLAttributes<HTMLElement>, 'title'> & {
  readonly title: string;
  /** Phrasing content only (text, links, inline elements): it renders in a `p`. No `div`, `p` or list. */
  readonly description?: ReactNode;
  /** Buttons, links or dialog triggers, at the right of the header. */
  readonly actions?: ReactNode;
  /** For a pager. */
  readonly footer?: ReactNode;
};

export function SectionCard({ title, description, actions, footer, children, className, ...rest }: SectionCardProps): ReactElement {
  const titleId = useId();
  return (
    <Card {...rest} className={cn('min-w-0', className)} role="region" aria-labelledby={titleId}>
      <CardHeader>
        <div className="flex min-w-0 flex-1 basis-60 flex-col gap-1 break-words">
          <CardTitle id={titleId}>{title}</CardTitle>
          {isAbsent(description) ? null : <CardDescription>{description}</CardDescription>}
        </div>
        {isAbsent(actions) ? null : (
          <div data-slot="section-card-actions" className="ml-auto flex max-w-full shrink-0 flex-wrap items-center gap-2">
            {actions}
          </div>
        )}
      </CardHeader>
      <CardContent className="min-w-0">{children}</CardContent>
      {isAbsent(footer) ? null : <CardFooter>{footer}</CardFooter>}
    </Card>
  );
}
