// SPDX-License-Identifier: Apache-2.0
//
// The trails of the pages of one organization. Each crumb has an href: Breadcrumbs never links the
// last one.
import 'server-only';
import type { Crumb } from '@paigasus/app-shell';
import { switcherOrgs } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { AGENTS_BASE_PATH, agentsPath, inboxesPath, orgPath } from './nav';

export const homeCrumb: Crumb = { label: 'Home', href: `${AGENTS_BASE_PATH}/overview` };

/**
 * The name of the organization from myScopes(), and the UUID as the fallback: the role `agent_admin`
 * may not have the IAM permission for GetOrganization, and an archived organization is not in the scopes.
 */
export function orgNameOf(scopes: Parameters<typeof switcherOrgs>[0], orgId: string): string {
  return switcherOrgs(scopes).find((entry) => entry.orgId.toLowerCase() === orgId)?.label ?? orgId;
}

/** True only when IAM says that the organization is archived. A failed read gives false: IAM decides at each write. */
export function orgArchived(scopes: Parameters<typeof switcherOrgs>[0], orgId: string): boolean {
  if (!scopes.ok) return false;
  const entry = scopes.value.entries.find((candidate) => candidate.kind === 'organization' && candidate.orgId.toLowerCase() === orgId);
  return entry?.lifecycle?.status === NodeStatus.ARCHIVED;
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

/** The bidi controls: embeddings and overrides (U+202A to U+202E), and isolates (U+2066 to U+2069). */
const BIDI_CONTROLS = /[\u202A-\u202E\u2066-\u2069]/g;

/**
 * An agent name for a crumb or a title. It loses its bidi controls: an admin can type one, and it must not change the text
 * around the name. `Breadcrumbs` isolates each label and the `h1` is its own block (SMA-1109). In a cell or a dialog use `<Untrusted>`.
 */
export function agentLabel(name: string): string {
  return name.replace(BIDI_CONTROLS, '');
}

/**
 * The crumb of one inbox. U+2068 and U+2069 isolate the agent name, so its direction cannot change the
 * principal. A control in the name could end the isolate early, so the name loses its bidi controls.
 */
export function inboxLabel(agentName: string, principal: string): string {
  return `\u2068${agentLabel(agentName)}\u2069 (${principal})`;
}
