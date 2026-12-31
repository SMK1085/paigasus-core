// SPDX-License-Identifier: Apache-2.0
//
// The content of the tab "Usage" of a team and of a project (SMA-1150): the usage cards, charts and
// tables, then the spend ones, from one report. The page shows the name of the node as its h1, so the
// head of the spend part is a line of text. There is no table by user (D9): a call of a signed-in person
// has no team and no project. SERVER module. A page AWAITS it (see error-tail.tsx).
import 'server-only';
import type { ReactElement, ReactNode } from 'react';
import type { ServiceState } from '@paigasus/discovery/types';
import { currentSession, discovery } from '../../../lib/console';
import { usageCallOptions, usageClient, usageState } from '../../../lib/usage';
import { PageError } from '../../_components/page-error';
import { USAGE_COPY } from './copy';
import { callsLine, UsageFrame, UsageUnavailable } from './frame';
import { loadUsage, type UsageScope } from './load';
import type { RawQuery } from './query';
import { SpendBody } from './spend-body';
import { UsageBody } from './usage-body';

export type NodeUsage =
  /** The page shows this element in place of itself: the 403 or the 404 view. */
  | { readonly kind: 'page-error'; readonly view: ReactElement }
  /** `usage`: whether the node has the tab. */
  | { readonly kind: 'content'; readonly usage: boolean; readonly content: ReactNode };

export async function nodeUsage(scope: Exclude<UsageScope, { kind: 'organization' }>, path: string, searchParams: Promise<RawQuery>): Promise<NodeUsage> {
  const session = await currentSession();
  const gateway: ServiceState = await discovery().getServiceState('gateway', session.accessToken);
  const state = usageState(gateway);
  const [client, options, raw] = await Promise.all([state === 'absent' ? null : usageClient(), usageCallOptions(), searchParams]);
  const load = await loadUsage({ state, client, options, now: new Date() }, scope, raw);
  if (load.kind === 'page-error') return { kind: 'page-error', view: <PageError error={load.error} /> };
  const usage = state !== 'absent';
  if (load.kind === 'unavailable') return { kind: 'content', usage, content: <UsageUnavailable /> };
  const { calls } = load.query;
  const content = await UsageFrame({
    load,
    path,
    page: 'node',
    children: (report, range) => (
      <>
        <UsageBody report={report} range={range} titlePrefix="Usage" />
        <p className="text-sm">{USAGE_COPY.spendSubtitle}</p>
        {/* The line above the cards names what the usage numbers include. The spend has its own rule. */}
        {calls === 'user' || report.visibility === 'own' ? null : <p className="text-muted-foreground text-sm">{callsLine({ page: 'spend', calls, excludedSystem: 0, systemHref: path })}</p>}
        <SpendBody report={report} range={range} titlePrefix="Spend" />
      </>
    ),
  });
  return { kind: 'content', usage, content };
}
