// SPDX-License-Identifier: Apache-2.0
//
// The invite model (SMA-930 spec § 9.2): the row from an `Invitation`, the filter, the status text and the hint.
import { InvitationFailure, InvitationState } from '@paigasus/sdk/iam/types';
import { describe, expect, it } from 'vitest';
import { filterInvites, inviteHint, inviteStatusText, toInviteRow, type InviteFailure, type InviteRow } from '../../app/(console)/orgs/_members/invites';

const STATE = { pending: InvitationState.PENDING, expired: InvitationState.EXPIRED, failed: InvitationState.FAILED } as const;
const FAILURE = {
  email_not_verified: InvitationFailure.EMAIL_NOT_VERIFIED,
  email_verification_unknown: InvitationFailure.EMAIL_VERIFICATION_UNKNOWN,
  node_archived: InvitationFailure.NODE_ARCHIVED,
  inviter_not_permitted: InvitationFailure.INVITER_NOT_PERMITTED,
  internal: InvitationFailure.INTERNAL,
  user_exists: InvitationFailure.USER_EXISTS,
} as const;
// 2027-01-02T00:00:00Z
const EXPIRES = { seconds: 1798848000n, nanos: 0 };

function invitation(over: Partial<{ id: string; email: string; roleKey: string; state: number; failure: number }> = {}) {
  return { id: 'i1', email: 'new@example.com', roleKey: 'org_member', expiresAt: EXPIRES, state: STATE.pending, failure: InvitationFailure.UNSPECIFIED, ...over };
}

const row = (over: Partial<InviteRow> = {}): InviteRow => ({
  id: 'i1',
  email: 'new@example.com',
  roleKey: 'org_member',
  expiresAt: '2027-01-02T00:00:00.000Z',
  status: 'pending',
  failure: null,
  ...over,
});
const ADD = "Add the person with 'Add a member'. Then remove this invite.";

describe('toInviteRow', () => {
  it('maps_a_pending_invite', () => {
    expect(toInviteRow(invitation())).toEqual(row());
  });

  it('maps_an_expired_invite', () => {
    expect(toInviteRow(invitation({ state: STATE.expired }))).toMatchObject({ status: 'expired', failure: null });
  });

  it.each(Object.entries(FAILURE))('maps_the_failure_%s', (name, number) => {
    expect(toInviteRow(invitation({ state: STATE.failed, failure: number }))).toMatchObject({ status: 'failed', failure: name });
  });

  it('gives_internal_for_an_unknown_failure_number', () => {
    expect(toInviteRow(invitation({ state: STATE.failed, failure: 99 }))).toMatchObject({ status: 'failed', failure: 'internal' });
    expect(toInviteRow(invitation({ state: STATE.failed, failure: InvitationFailure.UNSPECIFIED }))).toMatchObject({ status: 'failed', failure: 'internal' });
  });

  it('shows_an_unknown_state_as_a_failed_internal_row_and_never_as_pending', () => {
    expect(toInviteRow(invitation({ state: 42 }))).toMatchObject({ status: 'failed', failure: 'internal' });
  });

  it('ignores_a_failure_on_a_row_that_is_not_failed', () => {
    expect(toInviteRow(invitation({ failure: FAILURE.node_archived }))).toMatchObject({ status: 'pending', failure: null });
  });

  it('does_not_compute_the_state_from_expires_at', () => {
    const past = { seconds: 1n, nanos: 0 };
    expect(toInviteRow({ ...invitation(), expiresAt: past })).toMatchObject({ status: 'pending' });
  });
});

describe('inviteStatusText and inviteHint', () => {
  it('pending_says_when_it_expires_and_has_no_hint', () => {
    expect(inviteStatusText(row())).toBe('Expires 2 Jan 2027');
    expect(inviteHint(row())).toBeNull();
  });

  it('a_pending_row_with_no_usable_date_says_pending_and_does_not_throw', () => {
    expect(inviteStatusText(row({ expiresAt: '' }))).toBe('Pending');
    expect(inviteStatusText(row({ expiresAt: 'not a date' }))).toBe('Pending');
    expect(toInviteRow({ ...invitation(), expiresAt: undefined })).toMatchObject({ status: 'pending', expiresAt: '' });
  });

  it('expired_has_no_hint', () => {
    expect(inviteStatusText(row({ status: 'expired' }))).toBe('Expired');
    expect(inviteHint(row({ status: 'expired' }))).toBeNull();
  });

  const failed = (failure: InviteFailure): InviteRow => row({ status: 'failed', failure });

  it.each([
    [
      'email_not_verified',
      'Not applied: email not verified',
      `Someone logged in with this email, but the identity provider did not verify it. Make sure that it is the right person before you add them. ${ADD}`,
    ],
    ['email_verification_unknown', 'Not applied: email verification unknown', `The identity provider does not say if the email is verified. An operator can change this in the IAM settings. ${ADD}`],
    [
      'node_archived',
      'Not applied: archived',
      "The organization, team or project, or one above it, was archived when the person logged in. Restore it first, then add the person with 'Add a member'.",
    ],
    ['inviter_not_permitted', 'Not applied: the inviter lost the permission', ADD],
    ['internal', 'Not applied: internal error', ADD],
    ['user_exists', 'Not applied: a user has this email', ADD],
  ] as const)('%s_has_its_text_and_hint', (failure, text, hint) => {
    expect(inviteStatusText(failed(failure))).toBe(text);
    expect(inviteHint(failed(failure))).toBe(hint);
  });
});

describe('filterInvites', () => {
  const rows = [row({ id: 'a', email: 'Ann@Example.com', roleKey: 'org_admin' }), row({ id: 'b', email: 'bob@example.com', roleKey: 'org_member' })];

  it('matches_the_email_without_letter_case', () => {
    expect(filterInvites(rows, 'ANN@', { kind: 'all' }).map((r) => r.id)).toEqual(['a']);
    expect(filterInvites(rows, '  bob ', { kind: 'all' }).map((r) => r.id)).toEqual(['b']);
    expect(filterInvites(rows, '', { kind: 'all' })).toHaveLength(2);
  });

  it('matches_the_role_key', () => {
    expect(filterInvites(rows, '', { kind: 'role', roleKey: 'org_admin' }).map((r) => r.id)).toEqual(['a']);
  });

  it('gives_no_row_for_the_no_role_filter', () => {
    expect(filterInvites(rows, '', { kind: 'none' })).toEqual([]);
  });
});
