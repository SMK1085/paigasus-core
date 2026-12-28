// SPDX-License-Identifier: Apache-2.0

import { useId, type HTMLAttributes, type ReactElement, type ReactNode } from 'react';
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from './card';

/*
 * Hand-written, not shadcn-generated — see the package README. A card that is one named section of
 * a page: an `h2` title, optional description, actions and footer. It has no state, and `useId` is
 * allowed in a server component.
 */

export type SectionCardProps = Omit<HTMLAttributes<HTMLElement>, 'title'> & {
  readonly title: string;
  readonly description?: ReactNode;
  /** Buttons, links or dialog triggers, at the right of the header. */
  readonly actions?: ReactNode;
  /** For a pager. */
  readonly footer?: ReactNode;
};

/** True for a node that React does not draw, so a `condition && <x />` slot leaves no wrapper. */
function isAbsent(node: ReactNode): boolean {
  return node === undefined || node === null || typeof node === 'boolean';
}

export function SectionCard({ title, description, actions, footer, children, ...rest }: SectionCardProps): ReactElement {
  const titleId = useId();
  return (
    <Card {...rest} role="region" aria-labelledby={titleId}>
      <CardHeader>
        <div className="flex min-w-0 flex-col gap-1">
          <CardTitle id={titleId}>{title}</CardTitle>
          {isAbsent(description) ? null : <CardDescription>{description}</CardDescription>}
        </div>
        {isAbsent(actions) ? null : (
          <div data-slot="section-card-actions" className="ml-auto flex flex-wrap items-center gap-2">
            {actions}
          </div>
        )}
      </CardHeader>
      <CardContent className="min-w-0 overflow-x-auto">{children}</CardContent>
      {isAbsent(footer) ? null : <CardFooter>{footer}</CardFooter>}
    </Card>
  );
}
