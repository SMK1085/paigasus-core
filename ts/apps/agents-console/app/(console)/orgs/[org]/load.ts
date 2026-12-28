// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]. The page has two sections, and each has its own capability and its
// own error:
//   - "Needs attention": ListOperatedInboxes, with `agents.operations`.
//   - "Agents": ListAgents, with `agents.registry`.
// A host with only `agents.registry` (the released host 0.6.0) gets no call to OperatorService, and the
// page has no attention section. The host answers PermissionDenied with the reason `forbidden` for a
// user with no ReadAgents, and `invalid-cursor` for a page token that it refuses.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { Agent } from '@paigasus/sdk/agents';
import { agentClient, callAgents, operatorClient } from '../../../../lib/agents';
import { agentsCapabilities, type AgentsCapabilities } from '../../../../lib/capabilities';
import { mayI } from '../../../../lib/console';
import { PAGE_SIZE } from '../../../../lib/page-token';
import { principalLabels } from '../../../../lib/principals';
import { toAttentionRow, type AttentionRow } from '../../../../lib/operator-view';

export type AgentList =
  | { readonly kind: 'ok'; readonly agents: Agent[]; readonly nextPageToken: string }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

/** `absent`: the host has no `agents.operations`, so the page has no attention section. */
export type AttentionList =
  | { readonly kind: 'ok'; readonly rows: AttentionRow[]; readonly labels: ReadonlyMap<string, string>; readonly nextPageToken: string }
  | { readonly kind: 'absent' }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadAgents(input: { orgId: string; includeArchived: boolean; pageToken: string }, caps: AgentsCapabilities): Promise<AgentList> {
  if (!caps.reachable || !caps.registry) return { kind: 'unavailable' };
  const client = await agentClient();
  const result = await callAgents('ListAgents', () =>
    client.listAgents({ orgPrn: organizationPrn(input.orgId), includeArchived: input.includeArchived, pageSize: PAGE_SIZE, pageToken: input.pageToken }),
  );
  if (result.ok) return { kind: 'ok', agents: result.value.agents, nextPageToken: result.value.nextPageToken };
  // The reason is the only sign of a bad token: other InvalidArgument answers, such as a bad page size, are errors.
  if (result.error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
  return { kind: 'error', error: result.error };
}

/** The two filters of the inbox section: the inboxes that need attention, or all inboxes of the caller. */
export type InboxFilter = 'attention' | 'all';

/** The filter that the query names, or `null` for an absent or unknown value. */
export function inboxFilterOf(raw: string | readonly string[] | undefined): InboxFilter | null {
  const value = typeof raw === 'string' ? raw : null;
  return value === 'attention' || value === 'all' ? value : null;
}

export async function loadAttention(input: { orgId: string; pageToken: string; filter: InboxFilter }, caps: AgentsCapabilities): Promise<AttentionList> {
  if (!caps.reachable || !caps.operations) return { kind: 'absent' };
  const client = await operatorClient();
  const result = await callAgents('ListOperatedInboxes', () =>
    client.listOperatedInboxes({ orgPrn: organizationPrn(input.orgId), needsAttention: input.filter === 'attention', pageSize: PAGE_SIZE, pageToken: input.pageToken }),
  );
  if (!result.ok) {
    if (result.error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
    return { kind: 'error', error: result.error };
  }
  const rows = result.value.inboxes.flatMap((inbox) => toAttentionRow(input.orgId, inbox) ?? []);
  const labels = await principalLabels(
    rows.map((row) => row.principalPrn),
    input.orgId,
  );
  return { kind: 'ok', rows, labels, nextPageToken: result.value.nextPageToken };
}

/**
 * The page offers Create agent. Cosmetic only: mayI() fails open, and the create page and the host
 * decide. A host that is not reachable, or with no `agents.registry` or no `agents.authoring`, gets no
 * link, because the create page would say "not available". Such a host costs no question to IAM.
 */
export async function loadCanCreate(orgId: string, caps: AgentsCapabilities): Promise<boolean> {
  if (!caps.reachable || !caps.registry || !caps.authoring) return false;
  const may = await mayI();
  return may('ManageAgents', organizationPrn(orgId));
}

export type OrgData = {
  readonly caps: AgentsCapabilities;
  readonly agents: AgentList;
  readonly attention: AttentionList;
  readonly filter: InboxFilter;
  readonly canCreate: boolean;
};

/**
 * `filter` is the filter that the query names, or `null`. A caller with no ReadAgents (ListAgents answers
 * `forbidden`) may own a healthy inbox. The default filter for that caller is `all`, so the caller finds
 * each own inbox. The default filter for every other caller is `attention`. With no filter in the query,
 * the inbox list waits for the answer of ListAgents. With a filter, both calls run together.
 */
export async function loadOrg(input: { orgId: string; includeArchived: boolean; pageToken: string; inboxPageToken: string; filter: InboxFilter | null }): Promise<OrgData> {
  const caps = await agentsCapabilities();
  if (input.filter !== null) {
    const filter = input.filter;
    const [agents, attention, canCreate] = await Promise.all([
      loadAgents(input, caps),
      loadAttention({ orgId: input.orgId, pageToken: input.inboxPageToken, filter }, caps),
      loadCanCreate(input.orgId, caps),
    ]);
    return { caps, agents, attention, filter, canCreate };
  }
  const [agents, canCreate] = await Promise.all([loadAgents(input, caps), loadCanCreate(input.orgId, caps)]);
  const filter: InboxFilter = agents.kind === 'error' && agents.error.presentation === 'forbidden' ? 'all' : 'attention';
  const attention = await loadAttention({ orgId: input.orgId, pageToken: input.inboxPageToken, filter }, caps);
  return { caps, agents, attention, filter, canCreate };
}
