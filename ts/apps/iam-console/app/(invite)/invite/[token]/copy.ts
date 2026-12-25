// SPDX-License-Identifier: Apache-2.0
//
// The words of the accept page (SMA-974 spec § 9.3). CLIENT-SAFE: no `server-only` and no runtime import, so the
// Accept form (a client component) can use it. The failure texts are the spec table, word for word.
import type { NodeLevel } from '../../../(console)/orgs/_members/roles';

export type InviteFailureReason =
  | 'invitation-invalid'
  | 'invitation-expired'
  | 'invitation-email-not-verified'
  | 'invitation-node-archived'
  | 'invitation-inviter-not-permitted'
  | 'invitation-org-membership-required'
  | 'invitation-email-mismatch';

export const INVITE_FAILURE_REASONS: readonly InviteFailureReason[] = [
  'invitation-invalid',
  'invitation-expired',
  'invitation-email-not-verified',
  'invitation-node-archived',
  'invitation-inviter-not-permitted',
  'invitation-org-membership-required',
  'invitation-email-mismatch',
];

export const INVITE_COPY = {
  unavailable: 'Invites are not available.',
  /** An error that is not about the invite, after Accept. A retry can fix it. */
  generic: 'Something went wrong. Try again.',
  logOut: 'Log out',
  accept: 'Accept',
} as const;

/** The text of a refusal. `orgName` is the organization of the invite; null when the page does not know it. */
export function failureText(reason: InviteFailureReason, names: { readonly orgName: string | null }): string {
  switch (reason) {
    case 'invitation-invalid':
      return 'This link does not work. It was used, cancelled or replaced, or it is wrong. Ask the person who invited you for a new link.';
    case 'invitation-expired':
      return 'This invite expired. Ask the person who invited you for a new link.';
    case 'invitation-email-not-verified':
      return 'Your identity provider says that your email is not verified. Verify your email, log in again, and open this link again.';
    case 'invitation-node-archived':
      return 'This organization, team or project is archived. Ask the person who invited you.';
    case 'invitation-inviter-not-permitted':
      return 'The person who invited you can no longer give this access. Ask an admin for a new invite.';
    case 'invitation-org-membership-required':
      return names.orgName === null
        ? 'You are not in the organization yet, and the person who invited you cannot add you to it. Ask an admin of the organization to invite you to the organization first.'
        : `You are not in the organization ${names.orgName} yet, and the person who invited you cannot add you to it. Ask an admin of ${names.orgName} to invite you to the organization first.`;
    case 'invitation-email-mismatch':
      // After Accept only: the page showed a match, and IAM compared another email (spec § 8.4 step 2).
      return 'This invite is for another email. Log out and log in with the invited email.';
  }
}

const ROLE_TEXT: Readonly<Record<string, string>> = {
  org_admin: 'Admin',
  org_member: 'Member',
  team_admin: 'Team admin',
  team_member: 'Team member',
  project_admin: 'Project admin',
  project_member: 'Project member',
};

/** The role as the invited person reads it (plan D5: IAM sends the key only). Another key is shown as it is. */
export function roleText(roleKey: string): string {
  return Object.hasOwn(ROLE_TEXT, roleKey) ? (ROLE_TEXT[roleKey] ?? roleKey) : roleKey;
}

/** "Sven invited you to the team Platform in the organization Acme as Team member." */
export function inviteSentence(input: {
  readonly level: NodeLevel;
  readonly nodeName: string;
  readonly orgName: string | null;
  readonly roleKey: string;
  readonly inviterName: string | null;
}): string {
  const lead = input.inviterName === null ? 'You are invited to' : `${input.inviterName} invited you to`;
  const role = `as ${roleText(input.roleKey)}.`;
  if (input.level === 'organization') return `${lead} the organization ${input.nodeName} ${role}`;
  const org = input.orgName === null ? '' : ` in the organization ${input.orgName}`;
  return `${lead} the ${input.level} ${input.nodeName}${org} ${role}`;
}

/** "The invite is for anna@example.com. It expires on 4 Jan 2027." `date` null: no usable date. */
export function expirySentence(email: string, date: string | null): string {
  return date === null ? `The invite is for ${email}.` : `The invite is for ${email}. It expires on ${date}.`;
}

/** The view when the invite is for another email than the session's (spec § 9.3 table, first row). */
export function mismatchText(email: string, signedInAs: string | null): string {
  const who = signedInAs === null ? 'You are logged in with another email.' : `You are logged in as ${signedInAs}.`;
  return `This invite is for ${email}. ${who} Log out and log in with the invited email.`;
}
