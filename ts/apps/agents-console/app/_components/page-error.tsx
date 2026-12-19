// SPDX-License-Identifier: Apache-2.0
//
// A PAGE read failed. SERVER component.
//
//   forbidden  -> forbidden(): Next renders (console)/forbidden.tsx with HTTP 403
//   not-found  -> notFound()
//   disabled   -> EmptyState "This feature is not enabled"
//   relogin    -> ErrorState + "Sign in again" (a link, never a redirect)
//   the rest   -> ErrorState + the correlation id
//
// forbidden() and notFound() are called FIRST, before any await, so they throw before the page has
// rendered anything. Do not add a loading.tsx under (console): its Suspense boundary would let
// Next commit a 200 before the throw, and the 403 status would be lost.
import type { ReactElement } from 'react';
import { forbidden, notFound } from 'next/navigation';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { EmptyState, ErrorState } from '@paigasus/ui';
import { errorTail } from './error-tail';
import { PRESENTATION_COPY } from './error-copy';

export async function PageError({ error }: { error: PaigasusError }): Promise<ReactElement> {
  if (error.presentation === 'forbidden') forbidden();
  if (error.presentation === 'not-found') notFound();
  const copy = PRESENTATION_COPY[error.presentation];
  if (error.presentation === 'disabled') {
    return (
      <section className="p-8" data-testid="page-error" data-presentation={error.presentation}>
        <EmptyState title={copy.title} description={copy.body} />
      </section>
    );
  }
  return (
    <section className="p-8" data-testid="page-error" data-presentation={error.presentation}>
      <ErrorState title={copy.title} description={copy.body} />
      {await errorTail(error)}
    </section>
  );
}
