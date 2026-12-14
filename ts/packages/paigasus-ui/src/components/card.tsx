// SPDX-License-Identifier: Apache-2.0

import type { HTMLAttributes, ReactElement } from 'react';
import { cn } from '../lib/cn';

/*
 * Hand-written, not shadcn-generated — see the package README. A bordered surface with optional
 * header, content and footer parts. Plain markup with no state, so a server component may render it.
 * It takes the standard `div` props, so `aria-labelledby`, `className` and `data-testid` pass through.
 */

export type CardProps = HTMLAttributes<HTMLDivElement>;

export function Card({ className, ...rest }: CardProps): ReactElement {
  return <div data-slot="card" className={cn('border-border bg-background text-foreground rounded-pgs flex flex-col gap-4 border p-4', className)} {...rest} />;
}

export function CardHeader({ className, ...rest }: CardProps): ReactElement {
  return <div data-slot="card-header" className={cn('flex flex-wrap items-center justify-between gap-2', className)} {...rest} />;
}

export function CardTitle({ className, children, ...rest }: HTMLAttributes<HTMLHeadingElement>): ReactElement {
  return (
    <h2 data-slot="card-title" className={cn('text-lg leading-tight font-semibold', className)} {...rest}>
      {children}
    </h2>
  );
}

export function CardDescription({ className, ...rest }: HTMLAttributes<HTMLParagraphElement>): ReactElement {
  return <p data-slot="card-description" className={cn('text-muted-foreground text-sm', className)} {...rest} />;
}

export function CardContent({ className, ...rest }: CardProps): ReactElement {
  return <div data-slot="card-content" className={cn('flex flex-col gap-2', className)} {...rest} />;
}

export function CardFooter({ className, ...rest }: CardProps): ReactElement {
  return <div data-slot="card-footer" className={cn('flex items-center gap-2', className)} {...rest} />;
}
