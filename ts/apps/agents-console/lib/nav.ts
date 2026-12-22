// SPDX-License-Identifier: Apache-2.0
//
// The entries of the primary nav and of the console switcher. The `state` of every entry comes from
// navStateOf() of @paigasus/app-shell: no entry decides its own visibility.
//
// An href is a FULL path, as the ingress sees it.
import 'server-only';
import { navStateOf, type NavEntry, type ZoneMap } from '@paigasus/app-shell';
import type { ServiceState } from '@paigasus/discovery/types';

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
export const approvalsPath = (orgId: string): string => `${orgPath(orgId)}/approvals`;
export const agentPath = (orgId: string, agentId: string): string => `${orgPath(orgId)}/agents/${agentId}`;
export const newAgentPath = (orgId: string): string => `${orgPath(orgId)}/agents/new`;

const overviewEntry = (label: string, agents: ServiceState): NavEntry => ({ zone: 'agents', href: `${AGENTS_BASE_PATH}/overview`, label, state: navStateOf(agents) });

/** The primary nav lists the pages of this console only. */
export function buildNavEntries(input: { agents: ServiceState }): NavEntry[] {
  return [overviewEntry('Overview', input.agents)];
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
  entries.push({ ...overviewEntry('Agents', input.agents), orgsPath: `${AGENTS_BASE_PATH}/orgs` });
  return entries;
}
