// SPDX-License-Identifier: Apache-2.0
//
// The content of the logs page and of the record page of a team and of a project (SMA-1163). The node is
// the scope, and the gateway decides who can read it. A node has no own view. SERVER module. A page
// AWAITS each function (see error-tail.tsx).
import 'server-only';
import type { ReactElement, ReactNode } from 'react';
import { notFound } from 'next/navigation';
import { currentSession, discovery, iamClients } from '../../../lib/console';
import { logsPath } from '../../../lib/node-tabs';
import { usageCallOptions, usageClient, usageState } from '../../../lib/usage';
import { PageError } from '../../_components/page-error';
import { UsageUnavailable } from '../usage/frame';
import type { UsageScope } from '../usage/lists';
import type { RawQuery } from '../usage/query';
import { LogsFrame } from './frame';
import { loadLogs, type LogsLoadDeps } from './load';
import { recordContent } from './record-body';
import { loadRecord } from './record-load';

type NodeScope = Exclude<UsageScope, { kind: 'organization' }>;

export type NodeLogs =
  /** The page shows this element in place of itself: the 403 or the 404 view. */
  | { readonly kind: 'page-error'; readonly view: ReactElement }
  /** `usage`: whether the node has the tab. */
  | { readonly kind: 'content'; readonly usage: boolean; readonly content: ReactNode };

async function loadDeps(now: Date): Promise<LogsLoadDeps> {
  const [session, clients] = await Promise.all([currentSession(), iamClients()]);
  const state = usageState(await discovery().getServiceState('gateway', session.accessToken));
  const [client, options] = await Promise.all([state === 'absent' ? null : usageClient(), usageCallOptions()]);
  return { state, client, options, now, users: clients.users };
}

export async function nodeLogs(scope: NodeScope, searchParams: Promise<RawQuery>): Promise<NodeLogs> {
  const now = new Date();
  const [deps, raw] = await Promise.all([loadDeps(now), searchParams]);
  const load = await loadLogs(deps, scope, raw);
  if (load.kind === 'page-error') return { kind: 'page-error', view: <PageError error={load.error} /> };
  const usage = deps.state !== 'absent';
  const content = load.kind === 'unavailable' ? <UsageUnavailable /> : await LogsFrame({ load, path: logsPath(scope), node: true, now });
  return { kind: 'content', usage, content };
}

/** `id` is a UUID: the page checks it first. */
export async function nodeRecord(scope: NodeScope, id: string): Promise<NodeLogs> {
  const deps = await loadDeps(new Date());
  const load = await loadRecord(deps, scope, id);
  if (load.kind === 'page-error') return { kind: 'page-error', view: <PageError error={load.error} /> };
  if (load.kind === 'not-found') notFound();
  return { kind: 'content', usage: deps.state !== 'absent', content: await recordContent(load) };
}
