// SPDX-License-Identifier: Apache-2.0
//
// The 404 view of an unknown URL (SMA-1111). No provider is above it, and Next can prerender it, so
// it reads no configuration and no request header. The title is absolute: a title template does not
// apply to its own level.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { RootNotFoundView } from '@paigasus/app-shell';

export const metadata: Metadata = { title: { absolute: 'Page not found · Paigasus AI Gateway' } };

export default function RootNotFound(): ReactElement {
  return <RootNotFoundView homeHref="/gateway/" />;
}
