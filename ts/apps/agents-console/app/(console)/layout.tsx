// SPDX-License-Identifier: Apache-2.0
//
// Every page that needs a session. The layout resolves the session FIRST: requireSession() redirects
// to login when there is none. Then it reads the state of three services and the scopes of the user.
//
// This layout does NOT guard a Server Action: an action is its own request, and Next does not render
// the layout for it.
//
// SessionProvider receives only the output of toSessionView(), never a token (ADR-0017).
//
// Do not add a loading.tsx in this group. Its Suspense boundary lets Next send status 200 before a
// page calls forbidden(), and the 403 status is lost.
import type { ReactElement, ReactNode } from 'react';
import { cookies } from 'next/headers';
import { connection } from 'next/server';
import { ORG_COOKIE, parseOrgCookie } from '@paigasus/app-shell';
import { toSessionView } from '@paigasus/auth/server';
import { switcherOrgs } from '@paigasus/console-core';
import { getPublicConfig } from '../../lib/config';
import { currentSession, discovery, myScopes } from '../../lib/console';
import { AGENTS_BASE_PATH, buildConsoleEntries, buildNavEntries } from '../../lib/nav';
import { OrgSwitcherShell } from '../_components/org-switcher';
import { Providers } from '../providers';

export default async function ConsoleLayout({ children }: { children: ReactNode }): Promise<ReactElement> {
  // No prerender: the runtime configuration does not exist during `next build`.
  await connection();
  const session = await currentSession();
  const { zone, zones } = getPublicConfig();
  const probe = discovery();
  const [iam, gateway, agents, scopes] = await Promise.all([
    probe.getServiceState('iam', session.accessToken),
    // A map with no `gateway` entry gives the state `absent`, with no call.
    probe.getServiceState('gateway', session.accessToken),
    probe.getServiceState('agents', session.accessToken),
    myScopes(),
  ]);
  return (
    <Providers zone={zone} zones={zones} session={toSessionView(session)}>
      <OrgSwitcherShell
        brand={{ label: 'Agents', href: `${AGENTS_BASE_PATH}/overview` }}
        nav={buildNavEntries({ agents })}
        consoles={buildConsoleEntries({ iam, gateway, agents, zones })}
        orgs={switcherOrgs(scopes)}
        rememberedOrg={parseOrgCookie((await cookies()).get(ORG_COOKIE)?.value)}
      >
        {children}
      </OrgSwitcherShell>
    </Providers>
  );
}
