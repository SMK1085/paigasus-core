// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/inboxes/[inbox]. It checks the capabilities first: a host that does
// not answer, or that has no `agents.operations`, gets no call. Then it reads the inbox and checks that
// the answer names the org and the inbox of the URL. Only after that check does it read its tab, and
// only that tab: one tab costs one list call.
//
// It returns views (lib/operator-view.ts), never a proto message, so a private field cannot reach a
// component by mistake. An IAM outage on the host is an `error` of the section, never an empty list.
import 'server-only';
import { approvalFailureOf, organizationPrn, parseAgentPrn } from '@paigasus/console-core';
import { InboxEventStatus, TimerListFilter } from '@paigasus/sdk/agents';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { agentClient, approvalClient, callAgents, operatorClient } from '../../../../../../lib/agents';
import { agentsCapabilities } from '../../../../../../lib/capabilities';
import { loadOperatedInbox } from '../../../../../../lib/operated-inbox';
import { PAGE_SIZE } from '../../../../../../lib/page-token';
import { RUN_TEXT_LIST_MAX } from '../../../../../../lib/text';
import { LABEL_TIMEOUT_MS, principalLabels } from '../../../../../../lib/principals';
import {
  accessOf,
  toEventSummary,
  toMemoryListView,
  toPendingView,
  toRunView,
  toTimerListView,
  type AccessView,
  type EventSummaryView,
  type MemoryListView,
  type PendingApprovalView,
  type RunView,
  type TimerListView,
} from '../../../../../../lib/operator-view';
import type { EventFilter, InboxTab, TimerFilter } from '../../../../../_components/inbox-tabs';

export function tabOf(raw: string | null): InboxTab {
  return raw === 'runs' || raw === 'approvals' || raw === 'timers' || raw === 'memory' ? raw : 'events';
}

export function filterOf(raw: string | null): EventFilter {
  return raw === 'pending' || raw === 'done' ? raw : 'dead';
}

export function timerFilterOf(raw: string | null): TimerFilter {
  return raw === 'failed' ? raw : 'live';
}

const STATUS: Readonly<Record<EventFilter, InboxEventStatus>> = {
  dead: InboxEventStatus.DEAD,
  pending: InboxEventStatus.PENDING,
  done: InboxEventStatus.DONE,
};

/** One list of a tab. `bad-token`: the host refused the page token. `not-configured`: the host has no approvals. */
export type Section<T> =
  | { readonly kind: 'ok'; readonly value: T; readonly nextPageToken: string }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'not-configured' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export type TabContent =
  | { readonly tab: 'events'; readonly filter: EventFilter; readonly section: Section<EventSummaryView[]> }
  | { readonly tab: 'runs'; readonly section: Section<RunView[]> }
  | { readonly tab: 'approvals'; readonly section: Section<PendingApprovalView[]> }
  | { readonly tab: 'timers'; readonly filter: TimerFilter; readonly section: Section<TimerListView> }
  | { readonly tab: 'memory'; readonly section: Section<MemoryListView> };

export type InboxHeader = {
  readonly agentName: string;
  readonly agentId: string | null;
  readonly agentArchived: boolean;
  /** The caller can open the page of the agent: the host has the registry, and GetAgent answers. */
  readonly agentLink: boolean;
  readonly principalPrn: string;
  readonly access: AccessView;
  /** The host says that the caller can decide an approval of the inbox (lib/operated-inbox.ts). */
  readonly canApprove: boolean;
  readonly deadEvents: string;
  readonly openApprovals: string;
};

export type InboxPage =
  | {
      readonly kind: 'ok';
      readonly header: InboxHeader;
      readonly labels: ReadonlyMap<string, string>;
      readonly content: TabContent;
      readonly registry: boolean;
      readonly memory: boolean;
      readonly timers: boolean;
    }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'no-operations' }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

/**
 * Can the caller open the agent page? The page of the agent needs ReadAgents, and an owner of an inbox may
 * have none. One GetAgent call answers it, as the agent page makes the same call. Any failure (a refusal,
 * an IAM outage, a timeout) gives `false`: the name shows as plain text, and the page does not fail.
 */
async function canOpenAgent(agentPrnValue: string): Promise<boolean> {
  const client = await agentClient();
  // The deadline is short, as the one of the labels: a host that does not answer must not hold the page.
  // callAgents turns a ConnectError (also the deadline) into data and throws every other error again.
  const result = await callAgents('GetAgent', () => client.getAgent({ agentPrn: agentPrnValue }, { timeoutMs: LABEL_TIMEOUT_MS }));
  return result.ok;
}

async function section<R, V>(call: Promise<{ ok: true; value: R } | { ok: false; error: PaigasusError }>, view: (value: R) => { value: V; nextPageToken: string }): Promise<Section<V>> {
  const result = await call;
  if (result.ok) return { kind: 'ok', ...view(result.value) };
  // The reason is the only sign of a bad token: another InvalidArgument answer is an error.
  if (result.error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
  return { kind: 'error', error: result.error };
}

export async function loadInbox(input: { orgId: string; inboxId: string; tab: InboxTab; filter: EventFilter; timerFilter: TimerFilter; pageToken: string }): Promise<InboxPage> {
  const caps = await agentsCapabilities();
  if (!caps.reachable) return { kind: 'unavailable' };
  if (!caps.operations) return { kind: 'no-operations' };
  const found = await loadOperatedInbox(input.orgId, input.inboxId);
  if (found.kind !== 'ok') return found;
  const { inbox, prn } = found;
  // A host without `agents.memory` has no Memory tab: `?tab=memory` shows Events, as an unknown tab does.
  // This comes before any list call, so the host gets no memory call.
  // The same holds for `?tab=timers` on a host without `agents.timers`.
  const tab: InboxTab = (input.tab === 'memory' && !caps.memory) || (input.tab === 'timers' && !caps.timers) ? 'events' : input.tab;
  const client = await operatorClient();
  // The principal of the inbox is known now, so its label loads while the tab loads.
  const principalLabel = principalLabels([inbox.principalPrn], input.orgId);
  // A throw in the tab must not leave this promise unhandled. The `await` below still sees its own error.
  principalLabel.catch(() => undefined);
  // The link to the agent page: asked only when the host has the registry. It runs while the tab loads.
  const agentId = parseAgentPrn(inbox.agentPrn)?.agentId.toLowerCase() ?? null;
  const agentLink = caps.registry && agentId !== null ? canOpenAgent(inbox.agentPrn) : Promise.resolve(false);
  // A throw in the tab must not leave this promise unhandled. The `await` below still sees its own error.
  agentLink.catch(() => undefined);

  let content: TabContent;
  if (tab === 'events') {
    const filter = input.filter;
    content = {
      tab: 'events',
      filter,
      section: await section(
        callAgents('ListInboxEvents', () => client.listInboxEvents({ inboxPrn: prn, status: STATUS[filter], pageSize: PAGE_SIZE, pageToken: input.pageToken })),
        (value) => ({ value: value.events.map(toEventSummary), nextPageToken: value.nextPageToken }),
      ),
    };
  } else if (tab === 'runs') {
    content = {
      tab: 'runs',
      section: await section(
        callAgents('ListRuns', () => client.listRuns({ scope: { case: 'inboxPrn', value: prn }, pageSize: PAGE_SIZE, pageToken: input.pageToken })),
        // A run of another inbox is a host defect. The page drops it.
        (value) => ({ value: value.runs.filter((run) => run.inboxPrn === prn).map((run) => toRunView(run, { maxText: RUN_TEXT_LIST_MAX })), nextPageToken: value.nextPageToken }),
      ),
    };
  } else if (tab === 'timers') {
    const filter = input.timerFilter;
    content = {
      tab: 'timers',
      filter,
      section: await section(
        callAgents('ListTimers', () =>
          client.listTimers({ inboxPrn: prn, filter: filter === 'failed' ? TimerListFilter.FAILED : TimerListFilter.LIVE, pageSize: PAGE_SIZE, pageToken: input.pageToken }),
        ),
        (value) => ({ value: toTimerListView(value), nextPageToken: value.nextPageToken }),
      ),
    };
  } else if (tab === 'memory') {
    content = {
      tab: 'memory',
      section: await section(
        callAgents('ListMemoryFiles', () => client.listMemoryFiles({ inboxPrn: prn })),
        (value) => ({ value: toMemoryListView(value), nextPageToken: '' }),
      ),
    };
  } else if (!caps.approvals) {
    content = { tab: 'approvals', section: { kind: 'not-configured' } };
  } else {
    const approvals = await approvalClient();
    const orgPrn = organizationPrn(input.orgId);
    const result = await callAgents('ListPendingApprovals', () => approvals.listPendingApprovals({ orgPrn, inboxPrn: prn, pageSize: PAGE_SIZE, pageToken: input.pageToken }));
    let value: Section<PendingApprovalView[]>;
    if (result.ok) {
      const items = result.value.approvals.filter((pending) => pending.inboxPrn === prn).flatMap((pending) => toPendingView(input.orgId, pending) ?? []);
      value = { kind: 'ok', value: items, nextPageToken: result.value.nextPageToken };
    } else if (result.error.rawReason === 'invalid-cursor') value = { kind: 'bad-token' };
    else if (approvalFailureOf(result.error) === 'not-configured') value = { kind: 'not-configured' };
    else value = { kind: 'error', error: result.error };
    content = { tab: 'approvals', section: value };
  }

  // A replayer is known only with the events. It gets a second call, and only for the principals that the first call did not cover.
  const labels = new Map(await principalLabel);
  if (content.tab === 'events' && content.section.kind === 'ok') {
    const missing = content.section.value.map((event) => event.replayedBy).filter((prn) => prn !== '' && !labels.has(prn));
    if (missing.length > 0) for (const [prn, label] of await principalLabels(missing, input.orgId)) labels.set(prn, label);
  }
  return {
    kind: 'ok',
    registry: caps.registry,
    memory: caps.memory,
    timers: caps.timers,
    labels,
    content,
    header: {
      agentName: inbox.agentName,
      agentId,
      agentArchived: inbox.agentArchived,
      agentLink: await agentLink,
      principalPrn: inbox.principalPrn,
      access: accessOf(inbox.access),
      canApprove: found.callerCanApprove,
      deadEvents: String(inbox.deadEvents),
      openApprovals: String(inbox.openApprovals),
    },
  };
}
