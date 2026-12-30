// SPDX-License-Identifier: Apache-2.0
//
// Every page that needs a session (spec § 5.4). It resolves the session FIRST — requireSession()
// redirects to login when there is none — then builds the shell from six request-scoped reads, and
// asks mayI() four questions in parallel, all at Root: ListAuditLog, ListOutboxDeadLetters,
// SearchUsers and ListPolicies. Each question is one IsAuthorized call on every console render
// (SMA-629 and SMA-1117 each added one).
//
// This layout does NOT guard Server Actions: an action is its own request, and each one gets its
// token through iamClients(), which calls requireSession() itself (spec § 3.3, § 5.3).
//
// SessionProvider receives toSessionView() output only — never a token (ADR-0017). This is the
// first real Flight handoff of getPublicConfig().zones to ZoneProvider (SMA-510 spec § 10.4).
//
// The organization switcher lists the organizations from myScopes() (spec § 5.4). myScopes() is a
// React cache(), so in a Next request the /orgs page and this layout share ONE call. OrgSwitcherShell
// is a client component: it gets plain data only, and reads the [org] segment with useParams().
import type { ReactElement, ReactNode } from 'react';
import { cookies } from 'next/headers';
import { connection } from 'next/server';
import { ORG_COOKIE, OrgSwitcherShell, parseOrgCookie } from '@paigasus/app-shell';
import { toSessionView } from '@paigasus/auth/server';
import { buildConsoleEntries, buildNavEntries, IAM_BASE_PATH } from '../../lib/nav';
import { getPublicConfig } from '../../lib/config';
import { currentSession, discovery, mayI, myScopes } from '../../lib/console';
import { ROOT_PRN, switcherOrgs } from '@paigasus/console-core';
import { Providers } from '../providers';

export default async function ConsoleLayout({ children }: { children: ReactNode }): Promise<ReactElement> {
  // No prerender, as in app/(public)/layout.tsx: the runtime config does not exist during `next build`.
  await connection();
  const session = await currentSession();
  const { zone, zones } = getPublicConfig();
  const probe = discovery();
  // A service map with no `agents` entry gives the state `absent`, with no call and no log line.
  const [iam, gateway, agents, may, scopes] = await Promise.all([
    probe.getServiceState('iam', session.accessToken),
    probe.getServiceState('gateway', session.accessToken),
    probe.getServiceState('agents', session.accessToken),
    mayI(),
    myScopes(),
  ]);
  const [auditAllowed, deadLettersAllowed, usersAllowed, accessAllowed] = await Promise.all([
    may('ListAuditLog', ROOT_PRN),
    may('ListOutboxDeadLetters', ROOT_PRN),
    may('SearchUsers', ROOT_PRN),
    may('ListPolicies', ROOT_PRN),
  ]);
  const nav = buildNavEntries({ iam, auditAllowed, deadLettersAllowed, usersAllowed, accessAllowed });
  const consoles = buildConsoleEntries({ iam, gateway, agents, zones });
  return (
    <Providers zone={zone} zones={zones} session={toSessionView(session)}>
      <OrgSwitcherShell
        brand={{ label: 'IAM', href: `${IAM_BASE_PATH}/orgs` }}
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
