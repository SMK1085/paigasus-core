// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents/new. A host with no `agents.authoring` gets no call. A host
// that answers Unimplemented, for example after a rollback, is the same case.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { agentClient, callAgents } from '../../../../../../lib/agents';
import { agentsCapabilities } from '../../../../../../lib/capabilities';

export type NewAgentData =
  | { readonly kind: 'ok'; readonly models: string[]; readonly tools: string[]; readonly egressAllowDomains: string[]; readonly gatewayOrgTaken: boolean }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadNewAgent(orgId: string): Promise<NewAgentData> {
  const caps = await agentsCapabilities();
  if (!caps.reachable || !caps.authoring) return { kind: 'unavailable' };
  const client = await agentClient();
  const result = await callAgents('GetAgentOptions', () => client.getAgentOptions({ orgPrn: organizationPrn(orgId) }));
  if (!result.ok) {
    const { error } = result;
    if (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented') return { kind: 'unavailable' };
    return { kind: 'error', error };
  }
  const { models, tools, egressAllowDomains, gatewayOrgTaken } = result.value;
  return { kind: 'ok', models, tools, egressAllowDomains, gatewayOrgTaken };
}
