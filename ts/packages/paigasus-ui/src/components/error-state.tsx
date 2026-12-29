// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { Button } from './button';

/*
 * Hand-written, not shadcn-generated — see dialog.tsx and the package README for why. Plain
 * composition, no radix primitive needed. `retry` is imperative (re-run the failed request),
 * so it renders as a `Button` wired to `onClick` rather than a `Link` — a retry is not
 * navigation, and treating it as one would give it the wrong semantics for assistive tech.
 */

export interface ErrorStateProps {
  title: string;
  description?: string;
  retry?: () => void;
  /** The level of the title heading. Use 1 when the view is the whole page, 3 inside a card. */
  headingLevel?: 1 | 2 | 3;
}

export function ErrorState({ title, description, retry, headingLevel = 2 }: ErrorStateProps): ReactElement {
  const Heading = `h${headingLevel}` as const;
  return (
    <div className="border-destructive/40 flex flex-col items-center gap-2 border p-8 text-center rounded-pgs">
      <Heading className="text-destructive text-sm font-medium">{title}</Heading>
      {description === undefined ? null : <p className="text-muted-foreground text-sm">{description}</p>}
      {retry === undefined ? null : (
        <Button variant="primary" onClick={retry} className="mt-2 self-center">
          Try again
        </Button>
      )}
    </div>
  );
}
