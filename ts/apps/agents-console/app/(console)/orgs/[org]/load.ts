// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]. It checks the capability `agents.registry` first: with no
// registry there is no call to the agent host. The host answers PermissionDenied with the reason
// `forbidden` for a user with no ReadAgents, and `invalid-cursor` for a page token that it refuses.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { Agent } from '@paigasus/sdk/agents';
import { agentClient, callAgents } from '../../../../lib/agents';
import { currentSession, discovery } from '../../../../lib/console';
import { PAGE_SIZE } from '../../../../lib/page-token';

const REGISTRY_CAPABILITY = 'agents.registry';

export type AgentList =
  | { readonly kind: 'ok'; readonly agents: Agent[]; readonly nextPageToken: string }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadAgents(input: { orgId: string; includeArchived: boolean; pageToken: string }): Promise<AgentList> {
  const session = await currentSession();
  const state = await discovery().getServiceState('agents', session.accessToken);
  if (state.state !== 'available' || !state.capabilities.includes(REGISTRY_CAPABILITY)) return { kind: 'unavailable' };
  const client = await agentClient();
  const result = await callAgents('ListAgents', () =>
    client.listAgents({ orgPrn: organizationPrn(input.orgId), includeArchived: input.includeArchived, pageSize: PAGE_SIZE, pageToken: input.pageToken }),
  );
  if (result.ok) return { kind: 'ok', agents: result.value.agents, nextPageToken: result.value.nextPageToken };
  // The reason is the only sign of a bad token: other InvalidArgument answers, such as a bad page size, are errors.
  if (result.error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
  return { kind: 'error', error: result.error };
}
