// SPDX-License-Identifier: Apache-2.0
//
// The invite rows of the Members page (SMA-930 spec § 9.2). Client-safe: no `server-only`. Its one runtime
// import is `@paigasus/sdk/iam/types`, the guard-free entry that holds the proto enum objects, so a client
// component can import this file. IAM computes `state` and `failure`. The console does not read `expiresAt`
// to decide a state: it only prints the date.
import { InvitationFailure, InvitationState } from '@paigasus/sdk/iam/types';
import type { RoleFilter } from './model';

export type InviteFailure = 'email_not_verified' | 'email_verification_unknown' | 'node_archived' | 'inviter_not_permitted' | 'internal' | 'user_exists';

export type InviteRow = {
  readonly id: string;
  readonly email: string;
  readonly roleKey: string;
  /** ISO 8601, UTC. */
  readonly expiresAt: string;
  readonly status: 'pending' | 'expired' | 'failed';
  readonly failure: InviteFailure | null;
};

// Exhaustive by type: a new `InvitationFailure` value fails the typecheck here. A number that the enum does
// not know at run time (a newer IAM) still gives `internal` in `toInviteRow`.
const FAILURES: Readonly<Record<Exclude<InvitationFailure, InvitationFailure.UNSPECIFIED>, InviteFailure>> = {
  [InvitationFailure.EMAIL_NOT_VERIFIED]: 'email_not_verified',
  [InvitationFailure.EMAIL_VERIFICATION_UNKNOWN]: 'email_verification_unknown',
  [InvitationFailure.NODE_ARCHIVED]: 'node_archived',
  [InvitationFailure.INVITER_NOT_PERMITTED]: 'inviter_not_permitted',
  [InvitationFailure.INTERNAL]: 'internal',
  [InvitationFailure.USER_EXISTS]: 'user_exists',
};

/** The part of IAM's `Invitation` that the row reads. Structural, so the app needs no @paigasus/proto. */
export type InvitationLike = {
  readonly id: string;
  readonly email: string;
  readonly roleKey: string;
  readonly expiresAt?: { readonly seconds: bigint; readonly nanos: number } | undefined;
  readonly state: number;
  readonly failure: number;
};

function isoOf(timestamp: InvitationLike['expiresAt']): string {
  if (timestamp === undefined) return '';
  const date = new Date(Number(timestamp.seconds) * 1000 + Math.floor(timestamp.nanos / 1_000_000));
  // `toISOString` throws a RangeError on an invalid date. An empty text means "no usable date".
  return Number.isNaN(date.getTime()) ? '' : date.toISOString();
}

/**
 * A state that is neither pending nor expired is shown as failed. An unknown failure number, or none, is
 * `internal`: the row never reads as pending when IAM said something this console does not know.
 */
export function toInviteRow(invitation: InvitationLike): InviteRow {
  const base = { id: invitation.id, email: invitation.email, roleKey: invitation.roleKey, expiresAt: isoOf(invitation.expiresAt) };
  // The wire can carry a number that this enum does not know: read it as the enum and fall through.
  const state = invitation.state as InvitationState;
  if (state === InvitationState.PENDING) return { ...base, status: 'pending', failure: null };
  if (state === InvitationState.EXPIRED) return { ...base, status: 'expired', failure: null };
  return { ...base, status: 'failed', failure: Object.hasOwn(FAILURES, invitation.failure) ? FAILURES[invitation.failure as keyof typeof FAILURES] : 'internal' };
}

/** The search box matches the email, the role filter matches the role key. "No role" matches no invite. */
export function filterInvites(rows: readonly InviteRow[], q: string, role: RoleFilter): InviteRow[] {
  const needle = q.trim().toLowerCase();
  return rows.filter((row) => {
    if (role.kind === 'none') return false;
    if (role.kind === 'role' && row.roleKey !== role.roleKey) return false;
    return needle === '' || row.email.toLowerCase().includes(needle);
  });
}

const DATE = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC' });

const FAILURE_TEXT: Readonly<Record<InviteFailure, string>> = {
  email_not_verified: 'Not applied: email not verified',
  email_verification_unknown: 'Not applied: email verification unknown',
  node_archived: 'Not applied: archived',
  inviter_not_permitted: 'Not applied: the inviter lost the permission',
  internal: 'Not applied: internal error',
  user_exists: 'Not applied: a user has this email',
};

const ADD_INSTEAD = "Add the person with 'Add a member'. Then remove this invite.";

const FAILURE_HINT: Readonly<Record<InviteFailure, string>> = {
  email_not_verified: `Someone logged in with this email, but the identity provider did not verify it. Make sure that it is the right person before you add them. ${ADD_INSTEAD}`,
  email_verification_unknown: `The identity provider does not say if the email is verified. An operator can change this in the IAM settings. ${ADD_INSTEAD}`,
  // IAM refuses a new member on an archived node, so the restore comes first.
  node_archived: "The organization, team or project, or one above it, was archived when the person logged in. Restore it first, then add the person with 'Add a member'.",
  inviter_not_permitted: ADD_INSTEAD,
  internal: ADD_INSTEAD,
  user_exists: ADD_INSTEAD,
};

export function inviteStatusText(row: InviteRow): string {
  if (row.status === 'pending') {
    // A pending row with no usable date must not throw: `format` raises a RangeError on an invalid date.
    const expires = new Date(row.expiresAt);
    return Number.isNaN(expires.getTime()) ? 'Pending' : `Expires ${DATE.format(expires)}`;
  }
  if (row.status === 'expired') return 'Expired';
  return FAILURE_TEXT[row.failure ?? 'internal'];
}

/** What the admin does next, for a row that failed. `null` for a row that did not. */
export function inviteHint(row: InviteRow): string | null {
  return row.status === 'failed' ? FAILURE_HINT[row.failure ?? 'internal'] : null;
}

export const INVITES_COPY = {
  unavailable: 'Invites are not available.',
  truncated: 'This list shows the first 1000 invites.',
  gone: 'This invite no longer exists. It was cancelled, or the person has logged in.',
} as const;
