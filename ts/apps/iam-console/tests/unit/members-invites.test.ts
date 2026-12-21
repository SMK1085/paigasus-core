// SPDX-License-Identifier: Apache-2.0
//
// The invite model (SMA-930 spec § 9.2): the row from an `Invitation`, the filter, the status text and the hint.
import { InvitationState } from '@paigasus/sdk/iam/types';
import { describe, expect, it } from 'vitest';
import { filterInvites, inviteStatusText, linkButtonText, linkText, toInviteRow, type InviteRow } from '../../app/(console)/orgs/_members/invites';

// 2027-01-02T00:00:00Z
const EXPIRES = { seconds: 1798848000n, nanos: 0 };

function invitation(over: Partial<{ id: string; email: string; roleKey: string; state: number; hasLink: boolean; linkCreatedAt: { seconds: bigint; nanos: number } | undefined }> = {}) {
  return { id: 'i1', email: 'new@example.com', roleKey: 'org_member', expiresAt: EXPIRES, state: InvitationState.PENDING, hasLink: false, linkCreatedAt: undefined, ...over };
}

const row = (over: Partial<InviteRow> = {}): InviteRow => ({
  id: 'i1',
  email: 'new@example.com',
  roleKey: 'org_member',
  expiresAt: '2027-01-02T00:00:00.000Z',
  status: 'pending',
  linkCreatedAt: null,
  ...over,
});

describe('toInviteRow', () => {
  it('maps_a_pending_invite_without_a_link', () => {
    expect(toInviteRow(invitation())).toEqual(row());
  });

  it('maps_the_link_time_of_a_pending_invite', () => {
    // 2026-12-30T12:00:00Z
    const made = { seconds: 1798632000n, nanos: 0 };
    expect(toInviteRow(invitation({ hasLink: true, linkCreatedAt: made }))).toMatchObject({ status: 'pending', linkCreatedAt: '2026-12-30T12:00:00.000Z' });
  });

  it('reads_no_link_time_when_the_invite_has_no_link', () => {
    expect(toInviteRow(invitation({ hasLink: false, linkCreatedAt: { seconds: 1798632000n, nanos: 0 } }))).toMatchObject({ linkCreatedAt: null });
  });

  it('maps_every_state_other_than_pending_to_expired', () => {
    expect(toInviteRow(invitation({ state: InvitationState.EXPIRED }))).toMatchObject({ status: 'expired' });
    // FAILED came from an older IAM. An unknown number comes from a newer one. Neither reads as pending.
    expect(toInviteRow(invitation({ state: InvitationState.FAILED }))).toMatchObject({ status: 'expired' });
    expect(toInviteRow(invitation({ state: 42 }))).toMatchObject({ status: 'expired' });
  });

  it('does_not_compute_the_state_from_expires_at', () => {
    const past = { seconds: 1n, nanos: 0 };
    expect(toInviteRow({ ...invitation(), expiresAt: past })).toMatchObject({ status: 'pending' });
  });
});

describe('inviteStatusText', () => {
  it('pending_says_when_it_expires', () => {
    expect(inviteStatusText(row())).toBe('Expires 2 Jan 2027');
  });

  it('a_pending_row_with_no_usable_date_says_pending_and_does_not_throw', () => {
    expect(inviteStatusText(row({ expiresAt: '' }))).toBe('Pending');
    expect(inviteStatusText(row({ expiresAt: 'not a date' }))).toBe('Pending');
    expect(toInviteRow({ ...invitation(), expiresAt: undefined })).toMatchObject({ status: 'pending', expiresAt: '' });
  });

  it('expired_says_expired', () => {
    expect(inviteStatusText(row({ status: 'expired' }))).toBe('Expired');
  });
});

describe('linkText and linkButtonText', () => {
  const NOW = new Date('2027-01-01T00:01:00.000Z');

  it('prints_the_link_column_for_each_state', () => {
    expect(linkText(row(), NOW)).toBe('No link yet');
    expect(linkText(row({ linkCreatedAt: '2027-01-01T00:00:30.000Z' }), NOW)).toBe('Made today');
    expect(linkText(row({ linkCreatedAt: '2026-12-30T23:00:00.000Z' }), NOW)).toBe('Made 2 days ago');
    expect(linkText(row({ status: 'expired', linkCreatedAt: '2026-12-30T23:00:00.000Z' }), NOW)).toBe('—');
    expect(linkText(row({ status: 'expired' }), NOW)).toBe('—');
  });

  it('counts_link_age_in_whole_UTC_days', () => {
    // Made at 23:59 yesterday, now 00:01: two minutes old, one calendar day ago.
    expect(linkText(row({ linkCreatedAt: '2026-12-31T23:59:00.000Z' }), NOW)).toBe('Made 1 day ago');
    expect(linkText(row({ linkCreatedAt: '2026-12-31T00:00:00.000Z' }), NOW)).toBe('Made 1 day ago');
    expect(linkText(row({ linkCreatedAt: '2026-12-30T23:59:59.000Z' }), NOW)).toBe('Made 2 days ago');
  });

  it('says_today_for_a_link_time_in_the_future', () => {
    expect(linkText(row({ linkCreatedAt: '2027-01-03T10:00:00.000Z' }), NOW)).toBe('Made today');
  });

  it('names_the_button_by_the_link_state', () => {
    expect(linkButtonText(row())).toBe('Make link');
    expect(linkButtonText(row({ linkCreatedAt: '2027-01-01T00:00:30.000Z' }))).toBe('Make new link');
    // An expired invite has no live link: the button makes a new one.
    expect(linkButtonText(row({ status: 'expired' }))).toBe('Make new link');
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
