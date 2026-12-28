// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org], and the two list reads that the Agents and Inboxes pages use too.
// Each read has its own capability and its own error:
//   - the attention rows: ListOperatedInboxes, with `agents.operations`.
//   - the agents: ListAgents, with `agents.registry`.
//   - the external agents of the Agents page: ListExternalAgents, with `agents.external` (SMA-1041).
// A host with only `agents.registry` (the released host 0.6.0) gets no call to OperatorService. The host
// answers PermissionDenied with the reason `forbidden` for a user with no ReadAgents, and
// `invalid-cursor` for a page token that it refuses.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { Agent } from '@paigasus/sdk/agents';
import { agentClient, callAgents, externalAgentClient, operatorClient } from '../../../../lib/agents';
import { agentsCapabilities, type AgentsCapabilities } from '../../../../lib/capabilities';
import { mayI } from '../../../../lib/console';
import { toExternalRow, type ExternalAgentRow } from '../../../../lib/external-view';
import { PAGE_SIZE } from '../../../../lib/page-token';
import { principalLabels } from '../../../../lib/principals';
import { toAttentionRow, type AttentionRow } from '../../../../lib/operator-view';

export type AgentList =
  | { readonly kind: 'ok'; readonly agents: Agent[]; readonly nextPageToken: string }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

/** `absent`: the host has no `agents.operations`, so a page has no inbox data. */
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

/** `absent`: the host has no `agents.external`, so the page has no section for external agents. */
export type ExternalAgentList =
  | { readonly kind: 'ok'; readonly agents: ExternalAgentRow[]; readonly nextPageToken: string }
  | { readonly kind: 'absent' }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadExternalAgents(input: { orgId: string; includeArchived: boolean; pageToken: string }, caps: AgentsCapabilities): Promise<ExternalAgentList> {
  if (!caps.reachable || !caps.external) return { kind: 'absent' };
  const client = await externalAgentClient();
  const result = await callAgents('ListExternalAgents', () =>
    client.listExternalAgents({ orgPrn: organizationPrn(input.orgId), includeArchived: input.includeArchived, pageSize: PAGE_SIZE, pageToken: input.pageToken }),
  );
  if (result.ok) return { kind: 'ok', agents: result.value.agents.flatMap((agent) => toExternalRow(input.orgId, agent) ?? []), nextPageToken: result.value.nextPageToken };
  const { error } = result;
  if (error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
  // For example after a rollback of the host.
  if (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented') return { kind: 'absent' };
  return { kind: 'error', error };
}

/** The page offers Register external agent. Cosmetic only, for the reason of loadCanCreate. */
export async function loadCanRegister(orgId: string, caps: AgentsCapabilities): Promise<boolean> {
  if (!caps.reachable || !caps.external) return false;
  const may = await mayI();
  return may('ManageExternalAgents', organizationPrn(orgId));
}

/** The two filters of the inbox list: the inboxes that need attention, or all inboxes of the caller. */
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
};

/** The organization page: the first page of the agents, and of the inboxes that need attention. Both calls run together. */
export async function loadOrg(orgId: string): Promise<OrgData> {
  const caps = await agentsCapabilities();
  const [agents, attention] = await Promise.all([loadAgents({ orgId, includeArchived: false, pageToken: '' }, caps), loadAttention({ orgId, pageToken: '', filter: 'attention' }, caps)]);
  return { caps, agents, attention };
}
