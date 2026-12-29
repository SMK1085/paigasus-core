// SPDX-License-Identifier: Apache-2.0
//
// The 404 view for notFound() in a page under (console). It renders INSIDE the (console) layout, so
// the shell stays, and the status stays 404.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { NotFoundView } from '@paigasus/app-shell';

export const metadata: Metadata = { title: 'Page not found' };

export default function ConsoleNotFound(): ReactElement {
  return <NotFoundView back={{ href: '/agents/overview', label: 'Back to the overview' }} />;
}
