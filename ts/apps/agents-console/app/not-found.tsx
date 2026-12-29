// SPDX-License-Identifier: Apache-2.0
//
// The 404 view for an unknown URL. No provider is above it, so it uses no hook of the zone. Next can
// prerender it: it reads no configuration and no request header.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { RootNotFoundView } from '@paigasus/app-shell';

// A template does not apply to its own level, so the title is absolute.
export const metadata: Metadata = { title: { absolute: 'Page not found · Paigasus Agents' } };

export default function RootNotFound(): ReactElement {
  return <RootNotFoundView homeHref="/agents/" />;
}
