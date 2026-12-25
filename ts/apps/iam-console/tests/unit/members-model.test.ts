// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import {
  adminCount,
  displayName,
  filterMembers,
  memberCountLabel,
  mergeMembers,
  parseMembersQuery,
  parseRoleFilter,
  roleChoices,
  rowAffordances,
  sortMembers,
  withUsers,
  type MemberRow,
  type MergeInput,
  type RowContext,
} from '../../app/(console)/orgs/_members/model';

const NONE: MergeInput['memberships'] = { user: [], 'service-account': [] };
const NO_GRANTS: NonNullable<MergeInput['grants']> = { user: [], 'service-account': [] };
const U1 = 'prn:paigasus:iam::user/u1';
const U2 = 'prn:paigasus:iam::user/u2';
const SA = 'prn:paigasus:iam::service-account/s1';

function row(over: Partial<MemberRow> & { principalPrn: string }): MemberRow {
  return { kind: 'user', membershipId: 'm', grants: [], user: { kind: 'unavailable' }, ...over };
}
function found(prn: string, name: string, email = `${name}@x.test`, status = 'active'): MemberRow['user'] {
  return { kind: 'found', user: { prn, email, displayName: name, status } };
}
const ctx: RowContext = {
  level: 'team',
  rolesKnown: true,
  grantApi: true,
  canGrant: true,
  canRevoke: true,
  canDetach: true,
  isPlatformAdmin: false,
  callerPrn: null,
  adminCount: 2,
};

describe('mergeMembers', () => {
  it('a_grant_only_principal_is_a_row_with_no_membership', () => {
    const rows = mergeMembers({ memberships: NONE, grants: { ...NO_GRANTS, user: [{ id: 'g1', principalPrn: U1, roleKey: 'org_admin' }] } });
    expect(rows).toHaveLength(1);
    expect(rows[0]?.membershipId).toBeNull();
    expect(rows[0]?.grants).toEqual([{ id: 'g1', roleKey: 'org_admin' }]);
  });

  it('a_principal_with_a_membership_and_two_grants_is_one_row', () => {
    const rows = mergeMembers({
      memberships: { ...NONE, user: [{ id: 'm1', principalPrn: U1 }] },
      grants: {
        ...NO_GRANTS,
        user: [
          { id: 'g1', principalPrn: U1, roleKey: 'org_admin' },
          { id: 'g2', principalPrn: U1, roleKey: 'gateway_user' },
        ],
      },
    });
    expect(rows).toHaveLength(1);
    expect(rows[0]?.membershipId).toBe('m1');
    expect(rows[0]?.grants).toHaveLength(2);
  });

  it('the_kind_comes_from_the_list_that_returned_the_principal', () => {
    const rows = mergeMembers({
      memberships: { user: [{ id: 'm1', principalPrn: U1 }], 'service-account': [{ id: 'm2', principalPrn: SA }] },
      grants: null,
    });
    expect(rows.find((r) => r.principalPrn === U1)).toMatchObject({ kind: 'user', user: { kind: 'unavailable' } });
    expect(rows.find((r) => r.principalPrn === SA)).toMatchObject({ kind: 'service-account', user: null });
  });

  it('a_prn_in_both_kind_lists_is_one_user_row', () => {
    const rows = mergeMembers({
      memberships: { user: [{ id: 'm1', principalPrn: U1 }], 'service-account': [{ id: 'm2', principalPrn: U1 }] },
      grants: {
        user: [{ id: 'g1', principalPrn: U1, roleKey: 'org_admin' }],
        'service-account': [
          { id: 'g1', principalPrn: U1, roleKey: 'org_admin' },
          { id: 'g2', principalPrn: U1, roleKey: 'agent_host' },
        ],
      },
    });
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ kind: 'user', membershipId: 'm1' });
    expect(rows[0]?.grants.map((g) => g.id)).toEqual(['g1', 'g2']);
  });

  it('a_prn_in_the_sa_membership_list_and_the_user_grant_list_is_a_user_row', () => {
    const rows = mergeMembers({ memberships: { user: [], 'service-account': [{ id: 'm2', principalPrn: U1 }] }, grants: { ...NO_GRANTS, user: [{ id: 'g', principalPrn: U1, roleKey: 'a' }] } });
    expect(rows[0]?.kind).toBe('user');
  });

  it('with_no_grant_data_rows_have_no_grants', () => {
    const rows = mergeMembers({ memberships: { ...NONE, user: [{ id: 'm1', principalPrn: U1 }] }, grants: null });
    expect(rows[0]?.grants).toEqual([]);
  });
});

describe('withUsers', () => {
  it('withUsers_marks_found_unknown_and_unavailable_rows', () => {
    const rows = [row({ principalPrn: U1 }), row({ principalPrn: U2 }), row({ principalPrn: 'prn:paigasus:iam::user/u3' }), row({ principalPrn: SA, kind: 'service-account', user: null })];
    const user = { prn: U1, email: 'a@x.test', displayName: 'Ann', status: 'active' };
    const out = withUsers(rows, new Map([[U1, user]]), new Set([U1, U2]));
    expect(out[0]?.user).toEqual({ kind: 'found', user });
    expect(out[1]?.user).toEqual({ kind: 'unknown' });
    expect(out[2]?.user).toEqual({ kind: 'unavailable' });
    expect(out[3]?.user).toBeNull();
  });
});

describe('sort and filter', () => {
  it('sorts_users_before_service_accounts_then_by_lower_case_name_then_prn', () => {
    const rows = [
      row({ principalPrn: SA, kind: 'service-account', user: null }),
      row({ principalPrn: 'prn:z', user: found('prn:z', 'zoe') }),
      row({ principalPrn: 'prn:e', user: found('prn:e', 'Émile') }),
      row({ principalPrn: 'prn:b2', user: found('prn:b2', 'Bob') }),
      row({ principalPrn: 'prn:b1', user: found('prn:b1', 'bob') }),
    ];
    // "émile" (0xC3 ...) sorts after "zoe" (0x7A) in UTF-8 byte order.
    expect(sortMembers(rows).map((r) => r.principalPrn)).toEqual(['prn:b1', 'prn:b2', 'prn:z', 'prn:e', SA]);
  });

  it('a_row_with_no_summary_sorts_and_searches_by_its_prn', () => {
    const rows = [row({ principalPrn: 'prn:b' }), row({ principalPrn: 'prn:a' })];
    expect(displayName(rows[0]!)).toBe('prn:b');
    expect(sortMembers(rows).map((r) => r.principalPrn)).toEqual(['prn:a', 'prn:b']);
    expect(filterMembers(rows, 'PRN:A', { kind: 'all' })).toHaveLength(1);
  });

  it('search_matches_name_or_email_without_case', () => {
    const rows = [row({ principalPrn: U1, user: found(U1, 'Ann Lee', 'al@corp.test') }), row({ principalPrn: U2, user: found(U2, 'Bob', 'bob@x.test') })];
    expect(filterMembers(rows, '  ANN ', { kind: 'all' }).map((r) => r.principalPrn)).toEqual([U1]);
    expect(filterMembers(rows, 'CORP', { kind: 'all' }).map((r) => r.principalPrn)).toEqual([U1]);
    expect(filterMembers(rows, 'zzz', { kind: 'all' })).toEqual([]);
  });

  it('the_none_filter_keeps_rows_with_no_grant', () => {
    const rows = [row({ principalPrn: U1 }), row({ principalPrn: U2, grants: [{ id: 'g', roleKey: 'org_admin' }] })];
    expect(filterMembers(rows, '', { kind: 'none' }).map((r) => r.principalPrn)).toEqual([U1]);
  });

  it('a_role_filter_keeps_rows_with_that_key', () => {
    const rows = [row({ principalPrn: U1 }), row({ principalPrn: U2, grants: [{ id: 'g', roleKey: 'org_admin' }] })];
    expect(filterMembers(rows, '', { kind: 'role', roleKey: 'org_admin' }).map((r) => r.principalPrn)).toEqual([U2]);
    expect(
      roleChoices([
        ...rows,
        row({
          principalPrn: 'x',
          grants: [
            { id: 'h', roleKey: 'agent_host' },
            { id: 'i', roleKey: 'org_admin' },
          ],
        }),
      ]),
    ).toEqual(['agent_host', 'org_admin']);
  });
});

describe('parseRoleFilter', () => {
  it('reads absent, empty, all, none and a role key', () => {
    expect(parseRoleFilter(undefined)).toEqual({ ok: true, filter: { kind: 'all' } });
    expect(parseRoleFilter('')).toEqual({ ok: true, filter: { kind: 'all' } });
    expect(parseRoleFilter('all')).toEqual({ ok: true, filter: { kind: 'all' } });
    expect(parseRoleFilter('none')).toEqual({ ok: true, filter: { kind: 'none' } });
    expect(parseRoleFilter(['org_admin', 'x'])).toEqual({ ok: true, filter: { kind: 'role', roleKey: 'org_admin' } });
  });

  it('parseRoleFilter_refuses_a_value_outside_the_pattern', () => {
    for (const bad of ['Org', '1abc', 'a-b', 'a b', 'a'.repeat(65)]) {
      const result = parseRoleFilter(bad);
      expect(result.ok).toBe(false);
      if (!result.ok) {
        expect(result.error.presentation).toBe('invalid-input');
        expect(result.error.message).toBe('The role filter is not valid.');
      }
    }
  });
});

describe('admins and affordances', () => {
  const admin = (prn: string, kind: 'user' | 'service-account' = 'user'): MemberRow =>
    row({ principalPrn: prn, kind, user: kind === 'user' ? { kind: 'unavailable' } : null, grants: [{ id: `g-${prn}`, roleKey: 'team_admin' }] });

  it('admin_count_counts_distinct_principals_of_both_kinds', () => {
    const rows = [
      admin(U1),
      admin(SA, 'service-account'),
      row({
        principalPrn: U2,
        grants: [
          { id: 'a', roleKey: 'team_admin' },
          { id: 'b', roleKey: 'team_admin' },
        ],
      }),
      row({ principalPrn: 'x', grants: [{ id: 'c', roleKey: 'team_member' }] }),
    ];
    expect(adminCount(rows, 'team')).toBe(3);
    expect(adminCount(rows, 'organization')).toBe(0);
  });

  it('the_only_admin_cannot_be_removed_and_keeps_the_admin_role', () => {
    const a = rowAffordances(admin(U1), { ...ctx, adminCount: 1 });
    expect(a.removeBlocked).toBe(true);
    expect(a.adminLocked).toBe(true);
    const b = rowAffordances(admin(U1), { ...ctx, adminCount: 2 });
    expect(b.removeBlocked).toBe(false);
    expect(b.adminLocked).toBe(false);
    expect(rowAffordances(row({ principalPrn: U2 }), { ...ctx, adminCount: 1 }).removeBlocked).toBe(false);
  });

  it('remove_on_an_agent_host_row_is_only_for_a_platform_admin', () => {
    const host = row({ principalPrn: SA, kind: 'service-account', user: null, grants: [{ id: 'g', roleKey: 'agent_host' }] });
    expect(rowAffordances(host, ctx).remove).toBe(false);
    expect(rowAffordances(host, { ...ctx, isPlatformAdmin: true }).remove).toBe(true);
  });

  it('the_agent_host_role_is_locked_unless_the_caller_is_a_platform_admin', () => {
    const r = row({ principalPrn: U1 });
    expect(rowAffordances(r, ctx).hostRoleLocked).toBe(true);
    expect(rowAffordances(r, { ...ctx, isPlatformAdmin: true }).hostRoleLocked).toBe(false);
  });

  it('remove needs the permissions the row requires', () => {
    const r = row({ principalPrn: U1, grants: [{ id: 'g', roleKey: 'team_member' }] });
    expect(rowAffordances(r, { ...ctx, canRevoke: false }).remove).toBe(false);
    expect(rowAffordances(r, { ...ctx, canDetach: false }).remove).toBe(false);
    expect(rowAffordances(row({ principalPrn: U1, membershipId: null, grants: [{ id: 'g', roleKey: 'team_member' }] }), { ...ctx, canDetach: false }).remove).toBe(true);
    expect(rowAffordances(row({ principalPrn: U1 }), { ...ctx, canRevoke: false }).remove).toBe(true);
    expect(rowAffordances(r, { ...ctx, canGrant: false }).editRoles).toBe(false);
    expect(rowAffordances(r, { ...ctx, canRevoke: false }).editRoles).toBe(false);
    expect(rowAffordances(r, ctx).editRoles).toBe(true);
  });

  it('with_the_grant_api_disabled_remove_stays_and_edit_roles_goes', () => {
    const r = row({ principalPrn: U1 });
    const off = rowAffordances(r, { ...ctx, grantApi: false, rolesKnown: false });
    expect(off.remove).toBe(true);
    expect(off.editRoles).toBe(false);
    const unknown = rowAffordances(r, { ...ctx, grantApi: true, rolesKnown: false });
    expect(unknown.remove).toBe(false);
    expect(unknown.editRoles).toBe(false);
  });

  it('own_row_is_marked', () => {
    const r = row({ principalPrn: U1 });
    expect(rowAffordances(r, { ...ctx, callerPrn: U1 }).ownRow).toBe(true);
    expect(rowAffordances(r, { ...ctx, callerPrn: U2 }).ownRow).toBe(false);
    expect(rowAffordances(r, { ...ctx, callerPrn: null }).ownRow).toBe(false);
  });
});

describe('memberCountLabel', () => {
  it('memberCountLabel_says_1000_plus_when_truncated', () => {
    expect(memberCountLabel(1, false)).toBe('1 member');
    expect(memberCountLabel(3, false)).toBe('3 members');
    expect(memberCountLabel(0, false)).toBe('0 members');
    expect(memberCountLabel(1000, true)).toBe('1000+ members');
    expect(memberCountLabel(1734, true)).toBe('1734+ members');
  });
});

describe('parseMembersQuery', () => {
  it('reads q, role and offset, and defaults an empty query', () => {
    expect(parseMembersQuery({})).toEqual({ ok: true, query: { q: '', role: { kind: 'all' }, offset: 0 } });
    expect(parseMembersQuery({ q: ' ann ', role: 'none', offset: '50' })).toEqual({ ok: true, query: { q: 'ann', role: { kind: 'none' }, offset: 50 } });
  });

  it('refuses a role filter that is not a role key, and a search text that is too long', () => {
    expect(parseMembersQuery({ role: 'Bad Role!' }).ok).toBe(false);
    expect(parseMembersQuery({ q: 'x'.repeat(201) }).ok).toBe(false);
  });
});
