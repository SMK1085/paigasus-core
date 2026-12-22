// SPDX-License-Identifier: Apache-2.0
//
// The invite group (SMA-974 spec § 9.3): the accept page. The person may have no membership yet, so this
// layout has no shell, no org switcher and no org context, asks IAM nothing, and never redirects. The page
// itself asks for the session. A SessionProvider only when there is a session: it gets toSessionView() output,
// never a token (ADR-0017).
//
// `await connection()` opts the group out of prerendering, as in the two other groups: the runtime config does
// not exist during `next build`, and the page must never sit in a cache.
import type { ReactElement, ReactNode } from 'react';
import { connection } from 'next/server';
import { toSessionView } from '@paigasus/auth/server';
import { getPublicConfig } from '../../lib/config';
import { optionalSession } from '../../lib/console';
import { Providers } from '../providers';

export default async function InviteLayout({ children }: { children: ReactNode }): Promise<ReactElement> {
  await connection();
  const session = await optionalSession();
  const { zone, zones } = getPublicConfig();
  return (
    <Providers zone={zone} zones={zones} session={session === null ? null : toSessionView(session)}>
      {children}
    </Providers>
  );
}
