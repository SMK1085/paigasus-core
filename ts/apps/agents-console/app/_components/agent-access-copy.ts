// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the access card (SMA-1073). CLIENT-SAFE. No text repeats a message of a service.
import type { AccessDone, AccessResult } from '../(console)/orgs/[org]/agents/external/access/access-state';
import { PRESENTATION_COPY } from './error-copy';
import { isolated } from './untrusted';

export type AccessChange = 'grant' | 'revoke';

export const ACCESS_COPY = {
  title: 'Who can call this agent',
  give: 'Give access',
  remove: 'Remove',
  empty: 'Nobody has the role Agent user for this agent.',
  emptyAtAgent: 'Nobody has the role Agent user at this agent. The roles at the organization are not known.',
  filter: 'Filter by name or PRN',
  disabled: 'Role administration is not enabled in IAM, so the console cannot show who can call this agent.',
  unavailable: 'IAM is not available now, so the console cannot show who can call this agent. Try again in a moment.',
  denied: 'You do not have permission to see who can call this agent.',
  archivedAgent: 'This agent is archived, so nobody can call it. You can remove access, but you cannot give it.',
  disabledAgent: 'This agent is disabled, so nobody can call it now. The access applies again when the agent is enabled.',
  readOnly: 'This organization is archived. You cannot change the access.',
  truncated: 'The list is not complete. It shows at most 1,000 people and 1,000 service accounts with a role at this agent.',
  organizationUnknown: 'The console could not read all roles at the organization. More people and service accounts can have access.',
  scopes:
    'The role Agent user (agent_user) at this agent gives access to this agent only. The same role at the organization gives access to each agent of the organization. You change that role in the IAM console, on the Members page of the organization.',
  others: 'The list does not show platform administrators, who can also call this agent. A custom policy can permit or refuse more calls.',
  members: 'Members of the organization',
} as const;

const DELAY = 'The change takes effect after at most about 30 seconds.';

/** The two dialogs. */
export const ACCESS_CHANGE_COPY: Readonly<Record<AccessChange, { readonly title: string; readonly body: string; readonly confirm: string }>> = {
  grant: { title: 'Give access to this agent?', body: `The person or the service account gets the role Agent user at this agent only, and can then call it. ${DELAY}`, confirm: 'Give access' },
  revoke: { title: 'Remove the access to this agent?', body: `The role Agent user at this agent goes away. ${DELAY} A call that runs now does not stop.`, confirm: 'Remove access' },
};

/** In the dialog of a removal, about the role at the organization. */
export const REVOKE_WARNING = {
  has: 'This principal also has the role Agent user at the organization. So it can still call this agent after the removal.',
  unknown: 'The console could not read all roles at the organization. This principal can still have access through a role there.',
} as const;

export const ACCESS_FORM_COPY = {
  legend: 'Who gets access',
  person: 'A person of this organization',
  personField: 'Person',
  personPlaceholder: 'Search by name or email',
  personHint: 'The search finds only people of this organization. Add another person to the organization first.',
  personMissing: 'Select a person from the search results.',
  listed: 'A service account of this organization',
  listedField: 'Service account',
  other: 'Another service account (PRN)',
  otherField: 'PRN of the service account',
  otherHint: 'Make sure that the PRN is correct. IAM gives access to each principal with this PRN, also to a person and to a principal of another organization.',
  otherMissing: 'Enter the PRN of a service account.',
  accountsLoading: 'Loading the service accounts…',
  accountsForbidden: 'You cannot see the service accounts of this organization. Enter a PRN.',
  accountsUnavailable: 'The list of service accounts is not available. Enter a PRN.',
  accountsCut: 'The list does not show all service accounts. For another one, enter its PRN.',
  searchShort: 'Type at least 2 characters.',
  searching: 'Searching…',
  searchEmpty: 'No person of this organization matches.',
  searchForbidden: 'You cannot search the people of this organization.',
  searchFailed: 'The search failed. Try again.',
} as const;

const FAILURE_COPY = {
  'grants-disabled':
    'Nothing is changed. Access to one agent is turned off in IAM. An operator can turn it on with the IAM setting authz.agent_grants_enabled. The role Agent user at the organization works without that setting, but it gives access to each agent.',
  archived: 'Nothing is changed. This agent is archived, so you cannot give access to it.',
  forbidden: 'Nothing is changed. You need the permission to change roles at this agent. Ask an administrator of the organization.',
  'principal-not-found': 'Nothing is changed. IAM does not know this person or service account.',
  'not-checked': 'Nothing is changed. The console could not check the current state. Try again.',
  changed: 'Nothing is changed. The access changed after this page loaded. Close this dialog to see the current state.',
  unknown: 'The change may be complete. Close this dialog to see who has access.',
} as const;

/** The text of a refusal. `null` for a success and for a lost session, which has its own link. */
export function accessRefusalText(result: AccessResult): string | null {
  if (result.kind === 'done' || result.kind === 'relogin') return null;
  if (result.kind === 'invalid') return PRESENTATION_COPY['invalid-input'].title;
  if (result.failure === 'other') return `${PRESENTATION_COPY[result.presentation].title}. ${PRESENTATION_COPY[result.presentation].body}`;
  return FAILURE_COPY[result.failure];
}

/** The message of the page after an answer that says that the page is old, else null. */
export function accessStaleText(result: AccessResult): string | null {
  if (result.kind !== 'failure') return null;
  if (result.failure === 'archived') return 'This agent is archived. No access is given.';
  if (result.failure === 'changed') return 'The access changed after this page loaded. This page now shows its current state.';
  return null;
}

/** The toast after a success. */
export function accessDoneText(result: AccessDone, name: string): string {
  if (result.effect === 'granted') return `${isolated(name)} has access to this agent.`;
  if (result.effect === 'already') return `${isolated(name)} already had access to this agent. Nothing is changed.`;
  return `The role of ${isolated(name)} at this agent is removed.`;
}

/** The message that stays after a removal that does not end the access, or that may not end it. */
export function accessDoneMessage(result: AccessDone, name: string): string | null {
  if (result.effect !== 'removed' || result.atOrganization === false) return null;
  if (result.atOrganization === null) return `The role of ${isolated(name)} at this agent is removed. The console could not check the role at the organization, which also gives access.`;
  return `${isolated(name)} can still call this agent, because of the role Agent user at the organization. To end the access, remove that role in the IAM console, on the Members page of the organization.`;
}
