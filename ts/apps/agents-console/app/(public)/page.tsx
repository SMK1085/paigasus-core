// SPDX-License-Identifier: Apache-2.0
//
// `/agents/`: the landing page. It checks only that the session cookie EXISTS and never resolves the
// session, so it needs no identity provider. A stale cookie reaches requireSession() in the (console)
// layout, which sends the browser to login.
//
// redirect('/overview') is relative to the basePath: Next adds /agents one time.
import type { ReactElement } from 'react';
import { cookies } from 'next/headers';
import { redirect } from 'next/navigation';
import { connection } from 'next/server';
import { PublicShell } from '@paigasus/app-shell';
import { SESSION_COOKIE } from '@paigasus/auth/server';
import { AGENTS_BASE_PATH } from '../../lib/nav';

export default async function PublicHome(): Promise<ReactElement> {
  await connection();
  if ((await cookies()).has(SESSION_COOKIE)) redirect('/overview');
  return (
    <PublicShell brand={{ label: 'Agents', href: AGENTS_BASE_PATH }}>
      <section className="p-8" data-testid="public-home">
        <h1 className="mb-2 text-2xl font-semibold">Agents</h1>
        <p className="text-muted-foreground text-sm">See the always-on agents of your organizations.</p>
        {/* A plain <a>, never ZoneLink: the proxy redirects to the login route, and that route rejects
            a request that is not a document navigation. */}
        <a href={`${AGENTS_BASE_PATH}/overview`} className="mt-4 inline-block text-sm underline">
          Sign in to see your agents
        </a>
      </section>
    </PublicShell>
  );
}
