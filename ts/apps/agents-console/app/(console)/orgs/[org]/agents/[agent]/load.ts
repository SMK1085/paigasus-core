// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents/[agent]. It checks the capability `agents.registry` first.
// It calls GetAgent, and then it checks that the agent belongs to the organization of the URL. Only
// after that check does it call ListInboxes, so a wrong organization costs one call and shows no text.
// The host answers an unknown agent id with PermissionDenied, so that case is an `error`, not `not-found`.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { Agent, Inbox } from '@paigasus/sdk/agents';
import { agentClient, callAgents, type AgentsResult } from '../../../../../../lib/agents';
import { agentPrn } from '../../../../../../lib/agent-prn';
import { currentSession, discovery } from '../../../../../../lib/console';
import { PAGE_SIZE } from '../../../../../../lib/page-token';

const REGISTRY_CAPABILITY = 'agents.registry';

export type AgentDetail =
  | { readonly kind: 'ok'; readonly agent: Agent; readonly inboxes: AgentsResult<{ inboxes: Inbox[]; nextPageToken: string }> }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadAgent(input: { orgId: string; agentId: string; pageToken: string }): Promise<AgentDetail> {
  const session = await currentSession();
  const state = await discovery().getServiceState('agents', session.accessToken);
  if (state.state !== 'available' || !state.capabilities.includes(REGISTRY_CAPABILITY)) return { kind: 'unavailable' };
  const client = await agentClient();
  const prn = agentPrn(input.orgId, input.agentId);
  const found = await callAgents('GetAgent', () => client.getAgent({ agentPrn: prn }));
  if (!found.ok) return { kind: 'error', error: found.error };
  const agent = found.value.agent;
  if (agent === undefined || agent.orgPrn !== organizationPrn(input.orgId)) return { kind: 'not-found' };
  const listed = await callAgents('ListInboxes', () => client.listInboxes({ agentPrn: prn, pageSize: PAGE_SIZE, pageToken: input.pageToken }));
  if (!listed.ok) return { kind: 'ok', agent, inboxes: listed };
  return { kind: 'ok', agent, inboxes: { ok: true, value: { inboxes: listed.value.inboxes, nextPageToken: listed.value.nextPageToken } } };
}
