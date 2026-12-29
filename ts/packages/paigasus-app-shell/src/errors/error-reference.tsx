// SPDX-License-Identifier: Apache-2.0
'use client';

// The small pieces that each error view shares: the correlation id that a user gives to support,
// and the "Sign in again" link.
import type { ReactElement } from 'react';
import { useZone } from '../zone/context';
import { ZoneLink } from '../zone/zone-link';

export function CorrelationReference({ id }: { readonly id: string | null }): ReactElement | null {
  if (id === null) return null;
  return (
    <p className="text-muted-foreground mt-2 text-xs">
      Reference: <code data-testid="correlation-id">{id}</code>
    </p>
  );
}

export type SignInAgainProps = { readonly returnTo: string | null; readonly newTab?: boolean };

/**
 * A LINK, never an automatic redirect. When a service answers "unauthenticated" after the session
 * refreshed the token, the configuration is wrong or the token is revoked, and a redirect would loop.
 * The login route rejects a returnTo under the /auth/ paths of this zone. It needs a ZoneProvider.
 *
 * `newTab` opens the link in a new tab, for a page that holds a draft of the user. `rel="noopener"`
 * gives the new tab no handle to this one.
 */
export function SignInAgain({ returnTo, newTab = false }: SignInAgainProps): ReactElement {
  const { basePath } = useZone();
  const login = `${basePath}/auth/login`;
  const href = returnTo === null ? login : `${login}?returnTo=${encodeURIComponent(returnTo)}`;
  return (
    <ZoneLink href={href} className="mt-2 text-sm underline" {...(newTab ? { target: '_blank', rel: 'noopener' } : {})}>
      Sign in again
    </ZoneLink>
  );
}
