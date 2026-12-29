// SPDX-License-Identifier: Apache-2.0
//
// The 404 view for a page under (console) that calls notFound() (SMA-1111). It renders INSIDE the
// (console) layout, so the shell stays. SERVER component, because it exports `metadata`.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { NotFoundView } from '@paigasus/app-shell';

export const metadata: Metadata = { title: 'Page not found' };

export default function ConsoleNotFound(): ReactElement {
  return <NotFoundView back={{ href: '/iam/orgs', label: 'Back to your organizations' }} />;
}
