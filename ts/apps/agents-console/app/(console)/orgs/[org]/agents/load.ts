// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents: the capabilities, then together the hosted agents, the external
// agents, and the questions for the two links. It reads no inbox.
import 'server-only';
import { agentsCapabilities } from '../../../../../lib/capabilities';
import { loadAgents, loadCanCreate, loadCanRegister, loadExternalAgents, type AgentList, type ExternalAgentList } from '../load';

export type AgentsPageData = { readonly agents: AgentList; readonly canCreate: boolean; readonly external: ExternalAgentList; readonly canRegister: boolean };

/** Each list has its own page token. The host binds a token to one list. */
export async function loadAgentList(input: { orgId: string; includeArchived: boolean; pageToken: string; externalPageToken: string }): Promise<AgentsPageData> {
  const caps = await agentsCapabilities();
  const { orgId, includeArchived, pageToken, externalPageToken } = input;
  const [agents, canCreate, external, canRegister] = await Promise.all([
    loadAgents({ orgId, includeArchived, pageToken }, caps),
    loadCanCreate(orgId, caps),
    loadExternalAgents({ orgId, includeArchived, pageToken: externalPageToken }, caps),
    loadCanRegister(orgId, caps),
  ]);
  return { agents, canCreate, external, canRegister };
}
