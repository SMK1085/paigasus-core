// SPDX-License-Identifier: Apache-2.0
//
// The error boundary for errors in the ROUTE-GROUP LAYOUTS ((console)/layout.tsx, (public)/layout.tsx),
// which their own segment's error.tsx does not catch (spec § 6.1). It renders outside every
// provider, so RootErrorView uses a plain <a>, not ZoneLink.
'use client';

import type { ReactElement } from 'react';
import { RootErrorView } from '@paigasus/app-shell';
import { PRESENTATION_COPY } from './_components/error-copy';

export default function RootError({ error, reset }: { error: Error & { digest?: string }; reset: () => void }): ReactElement {
  return <RootErrorView title={PRESENTATION_COPY.generic.title} body={PRESENTATION_COPY.generic.body} digest={error.digest} retry={reset} homeHref="/gateway/" />;
}
