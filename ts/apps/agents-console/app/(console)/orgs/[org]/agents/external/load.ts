// SPDX-License-Identifier: Apache-2.0
//
// The loader of the page and of the edit page of one external agent (SMA-1041). A host that is not
// reachable, or with no `agents.external`, gets no call. The host answers an unknown id, and the id of a
// hosted agent, with PermissionDenied, so that case is an `error`, not `not-found`. An agent of another
// organization is `not-found`, and the page shows no text of it.
//
// `canManage` comes from the host, not from mayI(): the host removes the path of the address exactly for a
// caller without ManageExternalAgents. mayI() fails open, so it is the weaker source.
//
// `canSetCredential` also needs `agents.external.credential`. A removal does not need that capability.
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { externalAgentClient, callAgents } from '../../../../../../lib/agents';
import { agentPrn } from '../../../../../../lib/agent-prn';
import { agentsCapabilities } from '../../../../../../lib/capabilities';
import { toExternalView, type ExternalAgentView } from '../../../../../../lib/external-view';

export type ExternalAgentDetail =
  | { readonly kind: 'ok'; readonly agent: ExternalAgentView; readonly canManage: boolean; readonly canSetCredential: boolean }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadExternalAgent(input: { orgId: string; agentId: string }): Promise<ExternalAgentDetail> {
  const caps = await agentsCapabilities();
  if (!caps.reachable || !caps.external) return { kind: 'unavailable' };
  const client = await externalAgentClient();
  const result = await callAgents('GetExternalAgent', () => client.getExternalAgent({ agentPrn: agentPrn(input.orgId, input.agentId) }));
  if (!result.ok) {
    const { error } = result;
    if (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented') return { kind: 'unavailable' };
    return { kind: 'error', error };
  }
  const agent = result.value.agent === undefined ? null : toExternalView(input.orgId, result.value.agent);
  // The answer must be the agent of the URL. A host that names another agent gives no text on this page.
  if (agent === null || agent.id !== input.agentId) return { kind: 'not-found' };
  const canManage = agent.address !== null;
  return { kind: 'ok', agent, canManage, canSetCredential: canManage && caps.externalCredential };
}
