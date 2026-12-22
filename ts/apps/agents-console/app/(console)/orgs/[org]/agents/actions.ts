// SPDX-License-Identifier: Apache-2.0
'use server';

// The Server Actions of the agent setup (SMA-1001).
//
// The order in each action is that of the inbox actions: agentClientsForAction() first, which never
// redirects. A missing session is a `relogin` result. Then the command checks the input and calls the
// host. The host decides on access. There is NO revalidatePath and no navigation: the page shows the
// result in place, and the client goes to the new agent itself.
import { agentClientsForAction } from '../../../../../lib/agents';
import { createAgent } from './create-command';
import type { CreateAgentInput, CreateAgentResult } from './setup-state';

export async function createAgentAction(input: CreateAgentInput): Promise<CreateAgentResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return createAgent({ agent: access.agent }, input);
}
