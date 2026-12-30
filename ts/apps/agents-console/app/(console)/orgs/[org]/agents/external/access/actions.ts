// SPDX-License-Identifier: Apache-2.0
'use server';

// The Server Actions of the access card of an external agent (SMA-1073). The order in each action is that
// of the other actions of this zone: the clients first, which never redirect, then the command. There is no
// revalidatePath and no navigation: the client refreshes the page itself.
import { agentClientsForAction } from '../../../../../../../lib/agents';
import { iamClientsForAction } from '../../../../../../../lib/console';
import type { AccessResult, GrantAccessInput, PeopleAnswer, RevokeAccessInput } from './access-state';
import { grantAccess, revokeAccess, searchPeople } from './commands';

export async function grantAgentAccessAction(input: GrantAccessInput): Promise<AccessResult> {
  const [iam, host] = await Promise.all([iamClientsForAction(), agentClientsForAction()]);
  // Both fail only with no session.
  if (!iam.ok || host.kind === 'relogin') return { kind: 'relogin' };
  return grantAccess({ authz: iam.value.authz, external: host.external }, input);
}

export async function revokeAgentAccessAction(input: RevokeAccessInput): Promise<AccessResult> {
  const iam = await iamClientsForAction();
  if (!iam.ok) return { kind: 'relogin' };
  return revokeAccess({ authz: iam.value.authz }, input);
}

export async function searchPeopleAction(input: { readonly orgId: string; readonly text: string }): Promise<PeopleAnswer> {
  const iam = await iamClientsForAction();
  if (!iam.ok) return { kind: 'relogin' };
  return searchPeople({ users: iam.value.users }, input);
}
