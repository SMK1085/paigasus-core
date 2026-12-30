// SPDX-License-Identifier: Apache-2.0
//
// /agents/overview: the state of the agent host, and the organizations of the user.
//
// currentSession(), discovery() and myScopes() are React cache() wrappers from the ONE
// createConsoleRuntime call in lib/console.ts. So this page and its layout share one session, one
// probe of the agent host and one read of the scopes in each request.
//
// The page is /agents/overview and not /agents/, because (public)/page.tsx has that path.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { ConsolePage } from '@paigasus/app-shell';
import { switcherOrgs } from '@paigasus/console-core';
import type { ServiceState } from '@paigasus/discovery/types';
import { PageHeader, SectionCard } from '@paigasus/ui';
import { SectionError } from '../../_components/section-error';
import { YourOrganizations } from '../../_components/your-organizations';
import { currentSession, discovery, myScopes } from '../../../lib/console';
import { homeCrumb } from '../../../lib/crumbs';

const STATE_COPY: Readonly<Record<ServiceState['state'], string>> = {
  available: 'The agent host is available.',
  degraded: 'The agent host is not available. Try again in a moment.',
  absent: 'The agent host is not configured.',
};

export const metadata: Metadata = { title: 'Home' };

export default async function OverviewPage(): Promise<ReactElement> {
  const session = await currentSession();
  const [agents, scopes] = await Promise.all([discovery().getServiceState('agents', session.accessToken), myScopes()]);
  return (
    <ConsolePage crumbs={[homeCrumb]} className="gap-6" header={<PageHeader title="Agents" />}>
      <SectionCard title="Agent host">
        <p className="text-muted-foreground text-sm" data-testid="agents-state" data-state={agents.state}>
          {STATE_COPY[agents.state]}
        </p>
        {agents.state === 'degraded' ? (
          <p className="text-muted-foreground mt-1 text-xs" data-testid="agents-reason">
            Reason: <code>{agents.reason}</code>
          </p>
        ) : null}
      </SectionCard>
      <SectionCard title="Your organizations">{scopes.ok ? <YourOrganizations orgs={switcherOrgs(scopes)} /> : await SectionError({ error: scopes.error })}</SectionCard>
    </ConsolePage>
  );
}
