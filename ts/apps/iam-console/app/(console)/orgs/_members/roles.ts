// SPDX-License-Identifier: Apache-2.0
//
// The role table and the copy of the Members page (SMA-931). Client-safe: no `server-only`, and it imports
// only types, so a client component can import it. The pure row functions live in `model.ts`.
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { MemberRow } from './model';
import { personName } from '../../../../lib/person-name';

export type NodeLevel = 'organization' | 'team' | 'project';
export type LevelRole = 'admin' | 'member';

export const LEVEL_ROLE_KEYS: Readonly<Record<NodeLevel, Readonly<Record<LevelRole, string>>>> = {
  organization: { admin: 'org_admin', member: 'org_member' },
  team: { admin: 'team_admin', member: 'team_member' },
  project: { admin: 'project_admin', member: 'project_member' },
};

export const AGENT_HOST_ROLE = 'agent_host';

const ROLE_LABELS: Readonly<Record<string, string>> = {
  platform_admin: 'Platform admin',
  org_admin: 'Org admin',
  org_member: 'Org member',
  team_admin: 'Team admin',
  team_member: 'Team member',
  project_admin: 'Project admin',
  project_member: 'Project member',
  gateway_user: 'Gateway user',
  agent_admin: 'Agent admin',
  agent_host: 'Agent host',
  agent_gateway: 'Agent gateway',
  agent_user: 'Agent user',
  external_agent_registrar: 'External agent registrar',
  mcp_user: 'MCP user',
  model_credential_resealer: 'Model credential resealer',
  agent_credential_resealer: 'Agent credential resealer',
  usage_export_resealer: 'Usage export resealer',
  tool_policy_reader: 'Tool policy reader',
  agent_event_writer: 'Agent event writer',
};

/** The label of a role key. A key outside the table is shown as it is. */
export function roleLabel(roleKey: string): string {
  return Object.hasOwn(ROLE_LABELS, roleKey) ? (ROLE_LABELS[roleKey] ?? roleKey) : roleKey;
}

/** `null` for an active user, so the row shows no badge. */
export function userStatusLabel(status: string): string | null {
  if (status === 'active') return null;
  return status === 'disabled' ? 'Disabled' : status;
}

/** The metadata key that marks an error the console made itself (plan D6). */
export const CONSOLE_RULE_KEY = 'consoleRule';
export type ConsoleRule = 'last-admin' | 'role-not-given' | 'member-exists-role-not-given' | 'too-many-grants' | 'caller-unknown' | 'invite-gone' | 'roles-changed';
const CONSOLE_RULES: readonly string[] = ['last-admin', 'role-not-given', 'member-exists-role-not-given', 'too-many-grants', 'caller-unknown', 'invite-gone', 'roles-changed'];

export function consoleRuleOf(error: PaigasusError): ConsoleRule | null {
  const value = error.metadata[CONSOLE_RULE_KEY];
  return typeof value === 'string' && CONSOLE_RULES.includes(value) ? (value as ConsoleRule) : null;
}

/** The copy a form shows for an error the console made itself, or undefined for any other error. */
export function consoleRuleMessage(error: PaigasusError): string | undefined {
  const rule = consoleRuleOf(error);
  if (rule === 'last-admin') return error.message;
  if (rule === 'role-not-given') return MEMBERS_COPY.roleNotGiven;
  if (rule === 'member-exists-role-not-given') return MEMBERS_COPY.alreadyMemberRoleNotGiven;
  if (rule === 'too-many-grants') return MEMBERS_COPY.tooManyGrants;
  if (rule === 'caller-unknown') return MEMBERS_COPY.callerUnknown;
  if (rule === 'invite-gone') return error.message;
  if (rule === 'roles-changed') return MEMBERS_COPY.rolesChanged;
  return undefined;
}

/** The metadata key that marks an error that stopped a save after which the roles can be different (SMA-1001). */
export const CONSOLE_PARTIAL_KEY = 'consolePartial';

/** A write of this save succeeded before the error. */
export function rolesPartlyChanged(error: PaigasusError): boolean {
  return error.metadata[CONSOLE_PARTIAL_KEY] === 'yes';
}

/** No write is confirmed, but the answer to one write was lost, so IAM can have done it. */
export function rolesMayHaveChanged(error: PaigasusError): boolean {
  return error.metadata[CONSOLE_PARTIAL_KEY] === 'unknown';
}

/** The name of a row: the name of the user (lib/person-name.ts), else the principal PRN. */
export function displayName(row: MemberRow): string {
  return row.user !== null && row.user.kind === 'found' ? personName(row.user.user, row.principalPrn) : row.principalPrn;
}

export const MEMBERS_COPY = {
  noRole: 'No role',
  serviceAccount: 'Service account',
  unknownUser: 'Unknown user',
  noMembers: 'No members',
  noMatch: 'No member matches',
  truncated: 'This list shows the first 1000 members.',
  rolesUnavailable: 'Roles are not available',
  namesUnavailable: 'Names are not available. The list shows principal PRNs.',
  roleNotGiven: 'The member was added, but the role was not given.',
  alreadyMemberRoleNotGiven: 'The principal is already a member, but the role was not given.',
  tooManyGrants: 'The principal holds too many roles to read. Nothing was changed.',
  callerUnknown: 'Your identity could not be confirmed. Nothing was changed. Try again.',
  lastAdmin: (level: NodeLevel): string => `This is the only admin of this ${level}. Make another member admin first.`,
  ownRow: (level: NodeLevel): string => `You will lose your access to this ${level}.`,
  ownAdminRemoved: (level: NodeLevel): string => `You will lose your admin rights on this ${level}.`,
  platformAdminOnly: 'Only a platform admin can change this role.',
  unknownRole: 'This list cannot change this role.',
  noAccess: (level: NodeLevel): string => `The member keeps the membership but has no access from this ${level}.`,
  rowDisappears: 'This row disappears from the list.',
  partlyChanged: 'Some roles were changed.',
  mayHaveChanged: 'Some roles may have changed.',
  rolesChanged: 'The roles changed in the meantime. Nothing was saved.',
  saveFailedFor: (name: string, reason: string): string => `The save of the roles of ${name} failed. ${reason}`,
  dismiss: 'Dismiss',
  dismissFailureFor: (name: string): string => `Dismiss the error of ${name}`,
  closeDialog: 'The roles are not available. Close this dialog.',
  moreRoles: (labels: readonly string[]): string => `+${String(labels.length)} more ${labels.length === 1 ? 'role' : 'roles'}: ${labels.join(', ')}`,
  removeConfirm: (name: string, nodeName: string, level: NodeLevel): string =>
    `Remove ${name} from ${nodeName}? This removes the membership and the roles at this ${level}. Roles on teams or projects below stay.`,
} as const;
