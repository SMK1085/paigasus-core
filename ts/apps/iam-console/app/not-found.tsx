// SPDX-License-Identifier: Apache-2.0
//
// The 404 view for a URL that no route has (SMA-1111). No ZoneProvider is above it, and Next can
// prerender it, so it reads no configuration and no request header. The status is 404. SERVER
// component, because it exports `metadata`.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { RootNotFoundView } from '@paigasus/app-shell';

// `absolute`: a title template does not apply to the level that declares it.
export const metadata: Metadata = { title: { absolute: 'Page not found · Paigasus IAM' } };

export default function RootNotFound(): ReactElement {
  return <RootNotFoundView homeHref="/iam/" />;
}
