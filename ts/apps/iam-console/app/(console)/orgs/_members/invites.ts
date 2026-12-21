// SPDX-License-Identifier: Apache-2.0
//
// The invite rows of the Members page (SMA-930 spec § 9.2, SMA-974 spec § 9.2). Client-safe: no `server-only`.
// Its one runtime import is `@paigasus/sdk/iam/types`, the guard-free entry that holds the proto enum objects,
// so a client component can import this file. IAM computes `state`. The console does not read `expiresAt`
// to decide a state: it only prints the date.
import { InvitationState } from '@paigasus/sdk/iam/types';
import type { RoleFilter } from './model';

export type InviteRow = {
  readonly id: string;
  readonly email: string;
  readonly roleKey: string;
  /** ISO 8601, UTC. */
  readonly expiresAt: string;
  readonly status: 'pending' | 'expired';
  /** ISO 8601, UTC. `null`: the invite has no link. */
  readonly linkCreatedAt: string | null;
};

/** The part of IAM's `Invitation` that the row reads. Structural, so the app needs no @paigasus/proto. */
export type InvitationLike = {
  readonly id: string;
  readonly email: string;
  readonly roleKey: string;
  readonly expiresAt?: { readonly seconds: bigint; readonly nanos: number } | undefined;
  readonly state: number;
  readonly hasLink: boolean;
  readonly linkCreatedAt?: { readonly seconds: bigint; readonly nanos: number } | undefined;
};

function isoOf(timestamp: InvitationLike['expiresAt']): string {
  if (timestamp === undefined) return '';
  const date = new Date(Number(timestamp.seconds) * 1000 + Math.floor(timestamp.nanos / 1_000_000));
  // `toISOString` throws a RangeError on an invalid date. An empty text means "no usable date".
  return Number.isNaN(date.getTime()) ? '' : date.toISOString();
}

/**
 * Any state other than pending is shown as expired. An older IAM can still send FAILED, and a newer one can
 * send a number that this enum does not know: neither reads as pending.
 */
export function toInviteRow(invitation: InvitationLike): InviteRow {
  const pending = (invitation.state as InvitationState) === InvitationState.PENDING;
  return {
    id: invitation.id,
    email: invitation.email,
    roleKey: invitation.roleKey,
    expiresAt: isoOf(invitation.expiresAt),
    status: pending ? 'pending' : 'expired',
    linkCreatedAt: pending && invitation.hasLink ? isoOf(invitation.linkCreatedAt) || null : null,
  };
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

/** A date as the admin reads it, for example "2 Jan 2027". An empty or unusable value gives null. */
export function inviteDateText(iso: string): string | null {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? null : DATE.format(date);
}

export function inviteStatusText(row: InviteRow): string {
  if (row.status === 'expired') return 'Expired';
  // A pending row with no usable date must not throw: `format` raises a RangeError on an invalid date.
  const expires = inviteDateText(row.expiresAt);
  return expires === null ? 'Pending' : `Expires ${expires}`;
}

const DAY_MS = 86_400_000;

/** The "Link" column: the age of the link in whole UTC calendar days. An expired invite has no link to show. */
export function linkText(row: InviteRow, now: Date): string {
  if (row.status === 'expired') return '—';
  if (row.linkCreatedAt === null) return 'No link yet';
  const made = new Date(row.linkCreatedAt);
  if (Number.isNaN(made.getTime())) return 'No link yet';
  const days = Math.max(0, Math.floor(now.getTime() / DAY_MS) - Math.floor(made.getTime() / DAY_MS));
  if (days === 0) return 'Made today';
  return days === 1 ? 'Made 1 day ago' : `Made ${days} days ago`;
}

export function linkButtonText(row: InviteRow): 'Make link' | 'Make new link' {
  // IAM makes an expired invite pending again with a new link, and the old link is dead already.
  return row.status === 'pending' && row.linkCreatedAt === null ? 'Make link' : 'Make new link';
}

export const INVITES_COPY = {
  unavailable: 'Invites are not available.',
  truncated: 'This list shows the first 1000 invites.',
  gone: 'This invite no longer exists. It was cancelled, or the person has logged in.',
} as const;
