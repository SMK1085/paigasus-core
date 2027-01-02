// SPDX-License-Identifier: Apache-2.0
'use server';

// The Server Actions of an external agent (SMA-1041). The order in each action is that of the agent
// setup: agentClientsForAction() first, which never redirects, then the command. The host decides on
// access. There is no revalidatePath and no navigation: the client goes to the next page, or refreshes
// this one, itself.
import { agentClientsForAction } from '../../../../../../lib/agents';
import { archiveExternal, clearExternalCredential, registerExternal, setExternalCredential, setExternalEnabled, setExternalFramework, updateExternal } from './commands';
import type {
  ChangeExternalResult,
  ClearExternalCredentialInput,
  RegisterExternalInput,
  RegisterExternalResult,
  SetExternalCredentialInput,
  SetExternalEnabledInput,
  SetExternalFrameworkInput,
  UpdateExternalInput,
} from './external-state';

export async function registerExternalAgentAction(input: RegisterExternalInput): Promise<RegisterExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return registerExternal({ external: access.external }, input);
}

export async function updateExternalAgentAction(input: UpdateExternalInput): Promise<ChangeExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return updateExternal({ external: access.external }, input);
}

export async function setExternalAgentEnabledAction(input: SetExternalEnabledInput): Promise<ChangeExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return setExternalEnabled({ external: access.external }, input);
}

export async function archiveExternalAgentAction(agentPrn: string): Promise<ChangeExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return archiveExternal({ external: access.external }, agentPrn);
}

export async function setExternalAgentCredentialAction(input: SetExternalCredentialInput): Promise<ChangeExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return setExternalCredential({ external: access.external }, input);
}

export async function clearExternalAgentCredentialAction(input: ClearExternalCredentialInput): Promise<ChangeExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return clearExternalCredential({ external: access.external }, input);
}

export async function setExternalAgentFrameworkAction(input: SetExternalFrameworkInput): Promise<ChangeExternalResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return setExternalFramework({ external: access.external }, input);
}
