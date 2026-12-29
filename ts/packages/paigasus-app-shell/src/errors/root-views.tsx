// SPDX-License-Identifier: Apache-2.0
'use client';

// The views that have no ZoneProvider above them: the root error boundary and app/not-found.tsx.
// They use a plain <a> and no hook of the zone, because such a hook throws there.
import type { ReactElement } from 'react';
import { EmptyState, ErrorState } from '@paigasus/ui';
import type { ConsoleErrorViewProps } from './error-views';

function StartPageLink({ href }: { readonly href: string }): ReactElement {
  return (
    <a href={href} className="mt-4 inline-block text-sm underline">
      Go to the start page
    </a>
  );
}

export type RootErrorViewProps = ConsoleErrorViewProps & { readonly homeHref: string };

export function RootErrorView({ title, body, digest, retry, homeHref }: RootErrorViewProps): ReactElement {
  return (
    <main className="p-8" data-testid="root-error">
      <ErrorState headingLevel={1} title={title} description={body} retry={retry} />
      {digest === undefined ? null : (
        <p className="text-muted-foreground mt-2 text-xs">
          Reference: <code>{digest}</code>
        </p>
      )}
      <StartPageLink href={homeHref} />
    </main>
  );
}

export function RootNotFoundView({ homeHref }: { readonly homeHref: string }): ReactElement {
  return (
    <main className="p-8" data-testid="root-not-found">
      <EmptyState headingLevel={1} title="Page not found" description="The page does not exist, or you cannot see it." />
      <StartPageLink href={homeHref} />
    </main>
  );
}
