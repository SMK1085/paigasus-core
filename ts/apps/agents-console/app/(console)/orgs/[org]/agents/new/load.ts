// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents/new. A host that is not reachable, or with no
// `agents.registry` or no `agents.authoring`, gets no call. A host that answers Unimplemented, for
// example after a rollback, is the same case.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { agentClient, callAgents } from '../../../../../../lib/agents';
import { agentsCapabilities } from '../../../../../../lib/capabilities';

/**
 * The tools that the page does not offer (docs/ops/RUNBOOK-agent-host.md, m0015 step 4; SMA-963): the
 * console has no Timers tab yet. The change that adds the Timers tab removes this constant.
 */
export const HIDDEN_TOOLS: ReadonlySet<string> = new Set(['schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer']);

export type NewAgentData =
  | { readonly kind: 'ok'; readonly models: string[]; readonly tools: string[]; readonly egressAllowDomains: string[]; readonly gatewayOrgTaken: boolean }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadNewAgent(orgId: string): Promise<NewAgentData> {
  const caps = await agentsCapabilities();
  if (!caps.reachable || !caps.registry || !caps.authoring) return { kind: 'unavailable' };
  const client = await agentClient();
  const result = await callAgents('GetAgentOptions', () => client.getAgentOptions({ orgPrn: organizationPrn(orgId) }));
  if (!result.ok) {
    const { error } = result;
    if (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented') return { kind: 'unavailable' };
    return { kind: 'error', error };
  }
  const { models, tools, egressAllowDomains, gatewayOrgTaken } = result.value;
  return { kind: 'ok', models, tools: tools.filter((tool) => !HIDDEN_TOOLS.has(tool)), egressAllowDomains, gatewayOrgTaken };
}
