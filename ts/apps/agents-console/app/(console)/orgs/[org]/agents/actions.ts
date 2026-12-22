// SPDX-License-Identifier: Apache-2.0
'use server';

// The Server Actions of the agent setup (SMA-1001).
//
// The order in each action is that of the inbox actions: agentClientsForAction() (or
// iamClientsForAction()) first, which never redirects. A missing session is a `relogin` result. Then the
// command checks the input and calls the service. The service decides on access. There is NO
// revalidatePath and no navigation: the page shows the result in place. The client goes to a new agent,
// or refreshes the page after a bind, itself.
import { parsePrincipalPrn } from '@paigasus/console-core';
import { agentClientsForAction } from '../../../../../lib/agents';
import { currentPrincipal, iamClientsForAction } from '../../../../../lib/console';
import { bindInbox, listServiceAccounts } from './bind-commands';
import { createAgent } from './create-command';
import type { BindInboxInput, BindInboxResult, CreateAgentInput, CreateAgentResult, ServiceAccountChoices } from './setup-state';

export async function createAgentAction(input: CreateAgentInput): Promise<CreateAgentResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return createAgent({ agent: access.agent }, input);
}

export async function bindInboxAction(input: BindInboxInput): Promise<BindInboxResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return bindInbox({ agent: access.agent, currentPrincipal }, input);
}

/** Step 1 of the dialog calls this for a typed PRN. It calls no service, and the bind checks again. */
export async function checkPrincipalPrnAction(prn: string): Promise<boolean> {
  const access = await iamClientsForAction();
  // With no session, the second step says relogin.
  return !access.ok || (typeof prn === 'string' && parsePrincipalPrn(prn.trim()) !== null);
}

/** The dialog calls this when it opens, so a view of the agent page costs no IAM call for the list. */
export async function listBindableServiceAccountsAction(orgId: string): Promise<ServiceAccountChoices> {
  const access = await iamClientsForAction();
  // iamClientsForAction() fails only with no session.
  if (!access.ok) return { kind: 'relogin' };
  return listServiceAccounts({ serviceAccounts: access.value.serviceAccounts }, orgId);
}
