// SPDX-License-Identifier: Apache-2.0
//
// The trails of the pages of one organization. Each crumb has an href: Breadcrumbs never links the
// last one.
import 'server-only';
import type { Crumb } from '@paigasus/app-shell';
import { switcherOrgs } from '@paigasus/console-core';
import { AGENTS_BASE_PATH, agentsPath, inboxesPath, orgPath } from './nav';

export const homeCrumb: Crumb = { label: 'Home', href: `${AGENTS_BASE_PATH}/overview` };

/**
 * The name of the organization from myScopes(), and the UUID as the fallback: the role `agent_admin`
 * may not have the IAM permission for GetOrganization, and an archived organization is not in the scopes.
 */
export function orgNameOf(scopes: Parameters<typeof switcherOrgs>[0], orgId: string): string {
  return switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;
}

export function orgCrumbs(orgId: string, orgName: string): Crumb[] {
  return [homeCrumb, { label: orgName, href: orgPath(orgId) }];
}

export function agentsCrumbs(orgId: string, orgName: string): Crumb[] {
  return [...orgCrumbs(orgId, orgName), { label: 'Agents', href: agentsPath(orgId) }];
}

export function inboxesCrumbs(orgId: string, orgName: string): Crumb[] {
  return [...orgCrumbs(orgId, orgName), { label: 'Inboxes', href: inboxesPath(orgId) }];
}

/** The crumb of one inbox. U+2068 and U+2069 isolate the agent name, so its direction cannot change the principal. */
export function inboxLabel(agentName: string, principal: string): string {
  return `\u2068${agentName}\u2069 (${principal})`;
}
