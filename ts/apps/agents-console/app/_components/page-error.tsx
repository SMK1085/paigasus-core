// SPDX-License-Identifier: Apache-2.0
//
// A PAGE read failed. SERVER component: the adapter of this app for PageErrorView.
//
//   forbidden  -> forbidden(): Next renders (console)/forbidden.tsx with HTTP 403
//   not-found  -> notFound()
//   disabled   -> empty tone, "This feature is not enabled"
//   relogin    -> error tone + "Sign in again" (a link, never a redirect)
//   the rest   -> error tone + the correlation id
//
// forbidden() and notFound() are called FIRST, before any await, so they throw before the page has
// rendered anything. Do not add a loading.tsx under (console): its Suspense boundary would let
// Next commit a 200 before the throw, and the 403 status would be lost.
import type { ReactElement } from 'react';
import { forbidden, notFound } from 'next/navigation';
import { PageErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { errorTail } from './error-tail';
import { PRESENTATION_COPY } from './error-copy';

export async function PageError({ error }: { error: PaigasusError }): Promise<ReactElement> {
  if (error.presentation === 'forbidden') forbidden();
  if (error.presentation === 'not-found') notFound();
  const copy = PRESENTATION_COPY[error.presentation];
  const disabled = error.presentation === 'disabled';
  return <PageErrorView presentation={error.presentation} title={copy.title} body={copy.body} tone={disabled ? 'empty' : 'error'} tail={disabled ? undefined : await errorTail(error)} />;
}
