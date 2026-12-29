// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents: the capabilities, then ListAgents and the question for
// Create agent together. It reads no inbox.
import 'server-only';
import { agentsCapabilities } from '../../../../../lib/capabilities';
import { loadAgents, loadCanCreate, type AgentList } from '../load';

export async function loadAgentList(input: { orgId: string; includeArchived: boolean; pageToken: string }): Promise<{ agents: AgentList; canCreate: boolean }> {
  const caps = await agentsCapabilities();
  const [agents, canCreate] = await Promise.all([loadAgents(input, caps), loadCanCreate(input.orgId, caps)]);
  return { agents, canCreate };
}
