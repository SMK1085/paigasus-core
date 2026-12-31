// SPDX-License-Identifier: Apache-2.0
//
// The entries of the primary nav and of the console switcher. The `state` of every entry comes from
// navStateOf() of @paigasus/app-shell: no entry decides its own visibility.
//
// An href is a FULL path, as the ingress sees it.
import 'server-only';
import { navStateOf, type NavEntry, type ZoneMap } from '@paigasus/app-shell';
import type { CapabilityKey, ServiceState } from '@paigasus/discovery/types';

/**
 * The prefix of this zone. The image IS the agents zone (`basePath: '/agents'` in next.config.ts), so
 * the prefix is compiled in. @paigasus/next-config/runtime fails closed at the first request if the
 * zone map of the deployment disagrees. Only the prefix of ANOTHER zone needs the zone map.
 */
export const AGENTS_BASE_PATH = '/agents';

/** The full paths of the pages of this zone, as the ingress sees them. The ids are lower-case UUIDs. */
export const orgPath = (orgId: string): string => `${AGENTS_BASE_PATH}/orgs/${orgId}`;
export const inboxPath = (orgId: string, inboxId: string): string => `${orgPath(orgId)}/inboxes/${inboxId}`;
export const eventPath = (orgId: string, inboxId: string, eventId: string): string => `${inboxPath(orgId, inboxId)}/events/${eventId}`;
export const agentsPath = (orgId: string): string => `${orgPath(orgId)}/agents`;
export const inboxesPath = (orgId: string): string => `${orgPath(orgId)}/inboxes`;
export const approvalsPath = (orgId: string): string => `${orgPath(orgId)}/approvals`;
export const newAgentPath = (orgId: string): string => `${orgPath(orgId)}/agents/new`;
/** The pages of an external agent (SMA-1041). `external` is not a UUID, so it hides no hosted agent. */
export const newExternalAgentPath = (orgId: string): string => `${agentsPath(orgId)}/external/new`;
export const externalAgentPath = (orgId: string, agentId: string): string => `${agentsPath(orgId)}/external/${agentId}`;
export const editExternalAgentPath = (orgId: string, agentId: string): string => `${externalAgentPath(orgId, agentId)}/edit`;
export const callExternalAgentPath = (orgId: string, agentId: string): string => `${externalAgentPath(orgId, agentId)}/call`;

/** The Members page of an organization in the IAM console. `ZoneLink` shows nothing when that console is not deployed. */
export const iamMembersPath = (orgId: string): string => `/iam/orgs/${orgId}/members`;

const startEntry = (label: string, agents: ServiceState): NavEntry => ({ zone: 'agents', href: `${AGENTS_BASE_PATH}/overview`, label, state: navStateOf(agents) });

/**
 * The capability keys of the host that the menu reads. They are literals here: lib/capabilities.ts
 * loads the console runtime, and the public page imports this file. tests/unit/nav.test.ts compares
 * them with the constants of that file.
 */
const REGISTRY = 'agents.registry';
const OPERATIONS = 'agents.operations';
const APPROVALS = 'agents.approvals';

/** A page of the selected organization. AppShell completes `href` with the organization and `orgSuffix`. */
const orgEntry = (label: string, orgSuffix: string, agents: ServiceState, need?: CapabilityKey): NavEntry => ({
  zone: 'agents',
  href: `${AGENTS_BASE_PATH}/orgs`,
  orgSuffix,
  label,
  group: 'Organization',
  state: navStateOf(agents, need),
});

/** The primary nav lists the pages of this console only: the start page, then those of one organization. */
export function buildNavEntries(input: { agents: ServiceState }): NavEntry[] {
  return [
    startEntry('Home', input.agents),
    orgEntry('Overview', '', input.agents),
    orgEntry('Agents', '/agents', input.agents, REGISTRY),
    orgEntry('Inboxes', '/inboxes', input.agents, OPERATIONS),
    orgEntry('Approvals', '/approvals', input.agents, APPROVALS),
  ];
}

/**
 * The console switcher lists every console, this one included, in the order IAM, AI Gateway, Agents.
 * A console whose zone is not in the map has no entry.
 */
export function buildConsoleEntries(input: { iam: ServiceState; gateway: ServiceState; agents: ServiceState; zones: ZoneMap }): NavEntry[] {
  const entries: NavEntry[] = [];
  const iamBase = input.zones['iam'];
  if (iamBase !== undefined) {
    entries.push({ zone: 'iam', href: `${iamBase}/orgs`, label: 'IAM', state: navStateOf(input.iam), orgsPath: `${iamBase}/orgs` });
  }
  const gatewayBase = input.zones['gateway'];
  if (gatewayBase !== undefined) {
    entries.push({ zone: 'gateway', href: `${gatewayBase}/overview`, label: 'AI Gateway', state: navStateOf(input.gateway), orgsPath: `${gatewayBase}/orgs` });
  }
  entries.push({ ...startEntry('Agents', input.agents), orgsPath: `${AGENTS_BASE_PATH}/orgs` });
  return entries;
}
