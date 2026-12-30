// SPDX-License-Identifier: Apache-2.0
//
// What the agent host can serve, read from its descriptor through the discovery of the console.
//
// `reachable: false` and an absent capability are DIFFERENT states. A host that does not answer has
// `reachable: false`, and then no capability is known. A host that answers with a descriptor but with
// no `agents.operations` is an older host: the page says that the section is not configured, and it
// does not tell the user to try again. A degraded host reports no capability, as the loaders did
// before this file existed.
import 'server-only';
import { currentSession, discovery } from './console';

export const REGISTRY_CAPABILITY = 'agents.registry';
export const OPERATIONS_CAPABILITY = 'agents.operations';
export const APPROVALS_CAPABILITY = 'agents.approvals';
export const MEMORY_CAPABILITY = 'agents.memory';
export const TIMERS_CAPABILITY = 'agents.timers';
export const AUTHORING_CAPABILITY = 'agents.authoring';
export const EXTERNAL_CAPABILITY = 'agents.external';
export const EXTERNAL_CREDENTIAL_CAPABILITY = 'agents.external.credential';

export type AgentsCapabilities = {
  readonly registry: boolean;
  readonly operations: boolean;
  readonly approvals: boolean;
  /** The host serves the memory files of an inbox. The Memory tab shows only then. */
  readonly memory: boolean;
  /** The host serves the timers of an inbox. The Timers tab shows only then. */
  readonly timers: boolean;
  /** The host serves the options of a new agent. Create agent shows only then. */
  readonly authoring: boolean;
  /** The host serves the registry of external agents. The section and the pages of an external agent show only then. */
  readonly external: boolean;
  /** The host can store the credential of an external agent. A new credential can be set only then. */
  readonly externalCredential: boolean;
  /** The host answered the probe with a descriptor. */
  readonly reachable: boolean;
};

export async function agentsCapabilities(): Promise<AgentsCapabilities> {
  const session = await currentSession();
  const state = await discovery().getServiceState('agents', session.accessToken);
  if (state.state !== 'available')
    return { registry: false, operations: false, approvals: false, memory: false, timers: false, authoring: false, external: false, externalCredential: false, reachable: false };
  return {
    registry: state.capabilities.includes(REGISTRY_CAPABILITY),
    operations: state.capabilities.includes(OPERATIONS_CAPABILITY),
    approvals: state.capabilities.includes(APPROVALS_CAPABILITY),
    memory: state.capabilities.includes(MEMORY_CAPABILITY),
    timers: state.capabilities.includes(TIMERS_CAPABILITY),
    authoring: state.capabilities.includes(AUTHORING_CAPABILITY),
    external: state.capabilities.includes(EXTERNAL_CAPABILITY),
    externalCredential: state.capabilities.includes(EXTERNAL_CREDENTIAL_CAPABILITY),
    reachable: true,
  };
}
