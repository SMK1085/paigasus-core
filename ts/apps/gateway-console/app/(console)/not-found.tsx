// SPDX-License-Identifier: Apache-2.0
//
// The 404 view of a page under (console) (SMA-1111). Next renders it, with HTTP 404, when a page
// calls notFound(). It renders INSIDE the (console) layout, so the shell stays.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { NotFoundView } from '@paigasus/app-shell';

export const metadata: Metadata = { title: 'Page not found' };

export default function ConsoleNotFound(): ReactElement {
  return <NotFoundView back={{ href: '/gateway/overview', label: 'Back to the gateway overview' }} />;
}
