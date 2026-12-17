// SPDX-License-Identifier: Apache-2.0
//
// The approval group (SMA-795). It needs a session only to fill SessionProvider, and it never
// redirects: a layout that redirected with no returnTo would send the user back to /gateway/ after
// sign-in (plan D2). The page redirects, with returnTo. No discovery(), no myScopes(), no IAM call:
// a user with no gateway role must still reach this page (spec C31, plan D2).
import type { ReactElement, ReactNode } from 'react';
import { connection } from 'next/server';
import { toSessionView } from '@paigasus/auth/server';
import { getPublicConfig } from '../../lib/config';
import { optionalSession } from '../../lib/console';
import { Providers } from '../providers';

export default async function ApprovalLayout({ children }: { children: ReactNode }): Promise<ReactElement> {
  await connection();
  const { zone, zones } = getPublicConfig();
  const session = await optionalSession();
  return (
    <Providers zone={zone} zones={zones} session={session === null ? null : toSessionView(session)}>
      <main className="mx-auto max-w-2xl p-8">{children}</main>
    </Providers>
  );
}
