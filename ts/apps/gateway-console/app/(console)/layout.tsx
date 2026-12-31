// SPDX-License-Identifier: Apache-2.0
//
// Every page that needs a session (spec § 5.4). It resolves the session FIRST — requireSession()
// redirects to login when there is none — then builds the shell from FOUR request-scoped reads.
// This zone has no audit entry, so it asks no mayI() (unlike iam-console's six reads).
//
// This layout does NOT guard Server Actions: an action is its own request, and each one gets its
// token through iamClients(), which calls requireSession() itself (spec § 3.3, § 5.3).
//
// SessionProvider receives toSessionView() output only — never a token (ADR-0017). This is the
// first real Flight handoff of getPublicConfig().zones to ZoneProvider (SMA-510 spec § 10.4).
//
// The organization switcher lists the organizations from myScopes() (spec § 5.4). myScopes() is a
// React cache(), so in a Next request the /overview page and this layout share ONE call. OrgSwitcherShell
// is a client component: it gets plain data only, and reads the [org] segment with useParams().
import type { ReactElement, ReactNode } from 'react';
import { cookies } from 'next/headers';
import { connection } from 'next/server';
import { ORG_COOKIE, OrgSwitcherShell, parseOrgCookie } from '@paigasus/app-shell';
import { toSessionView } from '@paigasus/auth/server';
import { buildConsoleEntries, buildNavEntries, GATEWAY_BASE_PATH } from '../../lib/nav';
import { getPublicConfig } from '../../lib/config';
import { currentSession, discovery, myScopes } from '../../lib/console';
import { switcherOrgs } from '@paigasus/console-core';
import { usageGrpcUrl } from '../../lib/usage';
import { Providers } from '../providers';

export default async function ConsoleLayout({ children }: { children: ReactNode }): Promise<ReactElement> {
  // No prerender, as in app/(public)/layout.tsx: the runtime config does not exist during `next build`.
  await connection();
  const session = await currentSession();
  const { zone, zones } = getPublicConfig();
  const probe = discovery();
  // A service map with no `agents` entry gives the state `absent`, with no call and no log line.
  const [iam, gateway, agents, scopes] = await Promise.all([
    probe.getServiceState('iam', session.accessToken),
    probe.getServiceState('gateway', session.accessToken),
    probe.getServiceState('agents', session.accessToken),
    myScopes(),
  ]);
  const nav = buildNavEntries({ iam, gateway, usageConfigured: usageGrpcUrl() !== null });
  const consoles = buildConsoleEntries({ iam, gateway, agents, zones });
  return (
    <Providers zone={zone} zones={zones} session={toSessionView(session)}>
      <OrgSwitcherShell
        brand={{ label: 'AI Gateway', href: `${GATEWAY_BASE_PATH}/overview` }}
        nav={nav}
        consoles={consoles}
        orgs={switcherOrgs(scopes)}
        rememberedOrg={parseOrgCookie((await cookies()).get(ORG_COOKIE)?.value)}
      >
        {children}
      </OrgSwitcherShell>
    </Providers>
  );
}
