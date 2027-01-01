// SPDX-License-Identifier: Apache-2.0
//
// The ONE function that builds PrimaryNav's entries, and the one that builds the console
// switcher's (SMA-783). Every entry's `state` comes from
// @paigasus/app-shell's navStateOf(): no entry here decides its own visibility from a capability
// list.
//
// Hrefs are FULL paths, as the ingress sees them (SMA-510 spec § 6.2).
import 'server-only';
import { navStateOf, type NavEntry, type ZoneMap } from '@paigasus/app-shell';
import type { CapabilityKey, ServiceState } from '@paigasus/discovery/types';
import { MODELS_CAPABILITY } from '../app/(console)/models/load';
import { GATEWAY_BASE_PATH } from './base-path';

export { GATEWAY_BASE_PATH };

// The capability of the usage pages and of the logs page. lib/usage.ts imports lib/console.ts, so this module does not
// import lib/usage.ts and has the name here.
const USAGE_CAPABILITY: CapabilityKey = 'gateway.usage';

/** The first crumb of each page of an organization. */
export const HOME_CRUMB = { label: 'Home', href: `${GATEWAY_BASE_PATH}/overview` } as const;

/**
 * The Primary nav: Home, then the pages of the selected organization (SMA-1095). The shell adds the
 * organization id to each entry that has an `orgSuffix`. Each entry has the state of the service
 * that its page needs. Since SMA-783 the nav lists this console's pages only; IAM is reached through
 * the console switcher (buildConsoleEntries, below).
 */
export function buildNavEntries(input: { readonly iam: ServiceState; readonly gateway: ServiceState; readonly usageConfigured: boolean }): NavEntry[] {
  const { iam, gateway, usageConfigured } = input;
  const organization = (label: string, orgSuffix: string, state: NavEntry['state']): NavEntry => ({
    zone: 'gateway',
    group: 'Organization',
    href: `${GATEWAY_BASE_PATH}/orgs`,
    orgSuffix,
    label,
    state,
  });
  return [
    { zone: 'gateway', href: HOME_CRUMB.href, label: HOME_CRUMB.label, state: navStateOf(gateway) },
    organization('Overview', '', navStateOf(iam)),
    organization('Models', '/models', navStateOf(iam, MODELS_CAPABILITY)),
    organization('API keys', '/keys', navStateOf(iam)),
    // No gRPC address: no entry at all (SMA-1149).
    ...(usageConfigured
      ? [
          organization('Usage', '/usage', navStateOf(gateway, USAGE_CAPABILITY)),
          organization('Spend', '/spend', navStateOf(gateway, USAGE_CAPABILITY)),
          organization('Logs', '/logs', navStateOf(gateway, USAGE_CAPABILITY)),
        ]
      : []),
    organization('Playground', '/playground', navStateOf(gateway)),
    organization('Decision trace', '/decision-trace', navStateOf(gateway)),
  ];
}

/**
 * The console switcher's entries (SMA-783): every console, this one included, in the same order in
 * every zone (the mirror image of iam-console/lib/nav.ts). The switcher drops a console whose zone
 * is not in the map (its rule 1), and navStateOf answers `absent` for a service that is not configured.
 */
export function buildConsoleEntries(input: { iam: ServiceState; gateway: ServiceState; agents: ServiceState; zones: ZoneMap }): NavEntry[] {
  const entries: NavEntry[] = [];
  const iamBase = input.zones['iam'];
  if (iamBase !== undefined) {
    entries.push({ zone: 'iam', href: `${iamBase}/orgs`, label: 'IAM', state: navStateOf(input.iam), orgsPath: `${iamBase}/orgs` });
  }
  entries.push({ zone: 'gateway', href: `${GATEWAY_BASE_PATH}/overview`, label: 'AI Gateway', state: navStateOf(input.gateway), orgsPath: `${GATEWAY_BASE_PATH}/orgs` });
  // A deployment with no agents zone has no `agents` key in the zone map, so it gets no entry and
  // keeps the entries it had before.
  const agentsBase = input.zones['agents'];
  if (agentsBase !== undefined) {
    entries.push({ zone: 'agents', href: `${agentsBase}/overview`, label: 'Agents', state: navStateOf(input.agents), orgsPath: `${agentsBase}/orgs` });
  }
  return entries;
}

/** What a "Manage in IAM" link points at (SMA-636 spec § 4.4). */
export type ManageTarget =
  | { readonly kind: 'organization'; readonly orgId: string }
  | { readonly kind: 'team'; readonly orgId: string; readonly teamId: string }
  | { readonly kind: 'project'; readonly orgId: string; readonly teamId: string | null; readonly projectId: string };

/**
 * The "Manage in IAM" href (SMA-636 spec § 4.4, D10): the same node in the IAM zone, from the zone
 * map's `iam` entry, in the pattern of buildNavEntries above. Null when the map has no IAM zone
 * (the single-zone e2e tier), and for a project whose team is not known, because the IAM zone's
 * project route carries the team.
 */
export function iamManageHref(zones: ZoneMap, target: ManageTarget): string | null {
  const iamBase = zones['iam'];
  if (iamBase === undefined) return null;
  if (target.kind === 'organization') return `${iamBase}/orgs/${target.orgId}`;
  if (target.kind === 'team') return `${iamBase}/orgs/${target.orgId}/teams/${target.teamId}`;
  return target.teamId === null ? null : `${iamBase}/orgs/${target.orgId}/teams/${target.teamId}/projects/${target.projectId}`;
}
