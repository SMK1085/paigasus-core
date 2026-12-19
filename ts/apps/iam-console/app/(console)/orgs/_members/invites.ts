// SPDX-License-Identifier: Apache-2.0
//
// The invite rows of the Members page (SMA-930 spec § 9.2). Client-safe: no `server-only`, and no import of a
// value, so a client component can import it. IAM computes `state` and `failure`. The console does not read
// `expiresAt` to decide a state: it only prints the date.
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

// The wire numbers of `InvitationState` and `InvitationFailure` in iam.proto. `@paigasus/sdk/iam/types` does
// not export these two enums, and an app cannot import @paigasus/proto.
const STATE_PENDING = 1;
const STATE_EXPIRED = 2;
const FAILURES: Readonly<Record<number, InviteFailure>> = {
  1: 'email_not_verified',
  2: 'email_verification_unknown',
  3: 'node_archived',
  4: 'inviter_not_permitted',
  5: 'internal',
  6: 'user_exists',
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
  return new Date(Number(timestamp.seconds) * 1000 + Math.floor(timestamp.nanos / 1_000_000)).toISOString();
}

/**
 * A state that is neither pending nor expired is shown as failed. An unknown failure number, or none, is
 * `internal`: the row never reads as pending when IAM said something this console does not know.
 */
export function toInviteRow(invitation: InvitationLike): InviteRow {
  const base = { id: invitation.id, email: invitation.email, roleKey: invitation.roleKey, expiresAt: isoOf(invitation.expiresAt) };
  if (invitation.state === STATE_PENDING) return { ...base, status: 'pending', failure: null };
  if (invitation.state === STATE_EXPIRED) return { ...base, status: 'expired', failure: null };
  return { ...base, status: 'failed', failure: FAILURES[invitation.failure] ?? 'internal' };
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

const ADD_INSTEAD = "Add the person with 'Add a member'.";

const FAILURE_HINT: Readonly<Record<InviteFailure, string>> = {
  email_not_verified: `Someone logged in with this email, but the identity provider did not verify it. Make sure that it is the right person before you add them. ${ADD_INSTEAD}`,
  email_verification_unknown: `The identity provider does not say if the email is verified. An operator can change this in the IAM settings. ${ADD_INSTEAD}`,
  node_archived: ADD_INSTEAD,
  inviter_not_permitted: ADD_INSTEAD,
  internal: ADD_INSTEAD,
  user_exists: ADD_INSTEAD,
};

export function inviteStatusText(row: InviteRow): string {
  if (row.status === 'pending') return `Expires ${DATE.format(new Date(row.expiresAt))}`;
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
