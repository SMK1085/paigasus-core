// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]. The page has two sections, and each has its own capability and its
// own error:
//   - "Needs attention": ListOperatedInboxes, with `agents.operations`.
//   - "Agents": ListAgents, with `agents.registry`.
// A host with only `agents.registry` (the released host 0.5.0) gets no call to OperatorService, and the
// page has no attention section. The host answers PermissionDenied with the reason `forbidden` for a
// user with no ReadAgents, and `invalid-cursor` for a page token that it refuses.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { Agent } from '@paigasus/sdk/agents';
import { agentClient, callAgents, operatorClient } from '../../../../lib/agents';
import { agentsCapabilities, type AgentsCapabilities } from '../../../../lib/capabilities';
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

export async function loadAttention(input: { orgId: string; pageToken: string }, caps: AgentsCapabilities): Promise<AttentionList> {
  if (!caps.reachable || !caps.operations) return { kind: 'absent' };
  const client = await operatorClient();
  const result = await callAgents('ListOperatedInboxes', () =>
    client.listOperatedInboxes({ orgPrn: organizationPrn(input.orgId), needsAttention: true, pageSize: PAGE_SIZE, pageToken: input.pageToken }),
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

export type OrgData = { readonly caps: AgentsCapabilities; readonly agents: AgentList; readonly attention: AttentionList };

export async function loadOrg(input: { orgId: string; includeArchived: boolean; pageToken: string; inboxPageToken: string }): Promise<OrgData> {
  const caps = await agentsCapabilities();
  const [agents, attention] = await Promise.all([loadAgents(input, caps), loadAttention({ orgId: input.orgId, pageToken: input.inboxPageToken }, caps)]);
  return { caps, agents, attention };
}
