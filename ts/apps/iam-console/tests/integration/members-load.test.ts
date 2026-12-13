// SPDX-License-Identifier: Apache-2.0
//
// The members loader (SMA-931 spec § 7.3): steps 1-3 as `loadMemberRows`, the whole page as
// `loadMembersPage`. The fake IAM scripts the lists and BatchGetUsers; `callsSince` asserts what the
// loader sent.
import { Code } from '@connectrpc/connect';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { PrincipalKind } from '@paigasus/sdk/iam/types';
import { ROOT_PRN, organizationPrn } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { BATCH_GET_MAX, loadMemberRows, loadMembersPage, type MembersNode, type MembersPageDeps } from '../../app/(console)/orgs/_members/load';
import { PAGE_SIZE } from '../../lib/paging';
import { IDS, callsSince, clientsFor, scriptedMayI } from './support';

const ORG = organizationPrn(IDS.orgA);
const NODE: MembersNode = { level: 'organization', prn: ORG, name: 'Acme', path: `/iam/orgs/${IDS.orgA}` };
const CEDAR: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: ['iam.authz.cedar'] }, capabilities: ['iam.authz.cedar'] };
const NO_CEDAR: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: [] }, capabilities: [] };

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const userPrn = (n: number): string => `prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-${String(n).padStart(12, '0')}`;
const saPrn = (n: number): string => `prn:pgs:iam:::principal/0190a1e5-0000-7000-9000-${String(n).padStart(12, '0')}`;

type Membership = { readonly id: string; readonly principalPrn: string };
type Grant = { readonly id: string; readonly principalPrn: string; readonly roleKey: string };

const membership = (prn: string): Membership => ({ id: `m-${prn.slice(-6)}`, principalPrn: prn });
const grant = (prn: string, roleKey = 'org_member'): Grant => ({ id: `g-${prn.slice(-6)}-${roleKey}`, principalPrn: prn, roleKey });

/** A paged list handler: slices `rows` by the request's limit and offset, as IAM does. */
function slice<T>(rows: readonly T[], request: { limit?: number; offset?: bigint }): T[] {
  const offset = Number(request.offset ?? 0n);
  return rows.slice(offset, offset + (request.limit ?? 200));
}

type World = {
  readonly users?: readonly Membership[];
  readonly sas?: readonly Membership[];
  readonly userGrants?: readonly Grant[];
  readonly saGrants?: readonly Grant[];
  readonly names?: Readonly<Record<string, string>>;
};

function world(w: World): FakeIamHandlers {
  return {
    'tenancy.listMemberships': (req) => ({ memberships: slice(req.principalKind === PrincipalKind.USER ? (w.users ?? []) : (w.sas ?? []), req) }),
    'authz.listRoleGrants': (req) => ({ grants: slice(req.principalKind === PrincipalKind.USER ? (w.userGrants ?? []) : (w.saGrants ?? []), req) }),
    'users.batchGetUsers': (req) => ({
      users: req.principalPrns.filter((prn) => w.names?.[prn] !== undefined).map((prn) => ({ prn, email: `${w.names?.[prn] ?? ''}@acme.test`, displayName: w.names?.[prn] ?? '', status: 'active' })),
    }),
  };
}

function deps(iamState: ServiceState = CEDAR, allowed: Parameters<typeof scriptedMayI>[0] = {}): MembersPageDeps {
  const clients = clientsFor(iam);
  return { tenancy: clients.tenancy, authz: clients.authz, users: clients.users, iam: iamState, mayI: scriptedMayI(allowed), callerPrn: null };
}

const QUERY = { q: '', role: { kind: 'all' } as const, offset: 0 };

/** A handler body that makes the fake answer with an IAM error. */
function fail(code: Code): never {
  throw denial({ code });
}

function failed(): never {
  throw new Error('expected an ok result');
}

describe('loadMemberRows', () => {
  it('reads_both_kinds_of_memberships_and_grants_with_the_node_scope', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))], sas: [membership(saPrn(1))], userGrants: [grant(userPrn(1))], saGrants: [grant(saPrn(1), 'agent_host')] }));
    const calls = callsSince(iam);

    const result = await loadMemberRows(deps(), ORG);

    expect(result.ok).toBe(true);
    const memberships = calls('tenancy.listMemberships').map((c) => c.request);
    expect(memberships).toHaveLength(2);
    expect(memberships.map((r) => (r as { principalKind: number }).principalKind).sort()).toEqual([PrincipalKind.USER, PrincipalKind.SERVICE_ACCOUNT].sort());
    for (const request of memberships) expect(request).toMatchObject({ filter: { case: 'nodePrn', value: ORG } });
    const grants = calls('authz.listRoleGrants').map((c) => c.request);
    expect(grants).toHaveLength(2);
    expect(grants.map((r) => (r as { principalKind: number }).principalKind).sort()).toEqual([PrincipalKind.USER, PrincipalKind.SERVICE_ACCOUNT].sort());
    for (const request of grants) expect(request).toMatchObject({ scopePrn: ORG });
    if (!result.ok) return failed();
    expect(result.value).toMatchObject({ truncated: false, rolesKnown: true, grantApi: true });
    expect(result.value.rows.map((r) => r.kind).sort()).toEqual(['service-account', 'user']);
  });

  it('with_no_cedar_capability_it_makes_no_grant_call', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))] }));
    const calls = callsSince(iam);

    const result = await loadMemberRows(deps(NO_CEDAR), ORG);

    expect(calls('authz.listRoleGrants')).toHaveLength(0);
    if (!result.ok) return failed();
    expect(result.value).toMatchObject({ rolesKnown: false, grantApi: false });
    expect(result.value.rows).toHaveLength(1);
  });

  it('a_failed_grant_read_gives_rows_with_no_roles_and_a_notice', async () => {
    iam.setHandlers({ ...world({ users: [membership(userPrn(1))] }), 'authz.listRoleGrants': () => fail(Code.Unavailable) });

    const result = await loadMemberRows(deps(), ORG);

    if (!result.ok) return failed();
    expect(result.value).toMatchObject({ rolesKnown: false, grantApi: true });
    expect(result.value.rows[0]?.grants).toEqual([]);

    const page = await loadMembersPage(deps(), NODE, QUERY);
    if (!page.ok) return failed();
    expect(page.value.notices.rolesUnavailable).toBe(true);
  });

  it('with_no_cedar_capability_the_page_says_roles_are_unavailable', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))] }));

    const page = await loadMembersPage(deps(NO_CEDAR), NODE, QUERY);

    if (!page.ok) return failed();
    expect(page.value.notices.rolesUnavailable).toBe(true);
  });

  it('a_truncated_grant_list_sets_truncated', async () => {
    const userGrants = Array.from({ length: 1001 }, (_, n) => grant(userPrn(n)));
    iam.setHandlers(world({ users: [membership(userPrn(1))], userGrants }));

    const result = await loadMemberRows(deps(), ORG);

    if (!result.ok) return failed();
    expect(result.value.truncated).toBe(true);
    // A grant list cut at the cap is partial: a row can show "No role" only because its grant fell past the cap.
    expect(result.value.rolesKnown).toBe(false);
    expect(result.value.rows[0]?.grants).toEqual([]);

    const page = await loadMembersPage(deps(), NODE, QUERY);
    if (!page.ok) return failed();
    expect(page.value.notices).toMatchObject({ truncated: true, rolesUnavailable: true });
    expect(page.value.add.withRole).toBe(false);
    expect(page.value.rows[0]?.actions.changeRole).toBe(false);
  });

  it('a_complete_grant_list_keeps_the_roles_known', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))], userGrants: [grant(userPrn(1))] }));

    const result = await loadMemberRows(deps(), ORG);

    if (!result.ok) return failed();
    expect(result.value).toMatchObject({ truncated: false, rolesKnown: true });
    expect(result.value.rows[0]?.grants).toHaveLength(1);
  });

  it('a_failed_membership_read_is_the_result_error', async () => {
    iam.setHandlers({ ...world({}), 'tenancy.listMemberships': () => fail(Code.PermissionDenied) });

    const result = await loadMemberRows(deps(), ORG);

    expect(result.ok).toBe(false);
    if (result.ok) return failed();
    expect(result.error.presentation).toBe('forbidden');
  });

  it('sets_truncated_after_five_full_pages_and_a_probe_hit', async () => {
    const users = Array.from({ length: 1001 }, (_, n) => membership(userPrn(n)));
    iam.setHandlers(world({ users }));
    const calls = callsSince(iam);

    const result = await loadMemberRows(deps(NO_CEDAR), ORG);

    if (!result.ok) return failed();
    expect(result.value.truncated).toBe(true);
    expect(result.value.rows).toHaveLength(1000);
    const userCalls = calls('tenancy.listMemberships').filter((c) => (c.request as { principalKind: PrincipalKind }).principalKind === PrincipalKind.USER);
    expect(userCalls).toHaveLength(6);
    expect(userCalls[5]?.request).toMatchObject({ limit: 1, offset: 1000n });
  });
});

describe('loadMembersPage', () => {
  it('merges_a_grant_only_user_and_names_it_from_batch_get', async () => {
    const a = userPrn(1);
    const b = userPrn(2);
    iam.setHandlers(world({ users: [membership(a)], userGrants: [grant(a), grant(b, 'org_admin')], names: { [a]: 'Ann', [b]: 'Bob' } }));
    const calls = callsSince(iam);

    const result = await loadMembersPage(deps(), NODE, QUERY);

    if (!result.ok) return failed();
    expect(result.value.total).toBe(2);
    expect(result.value.rows.map((r) => r.principalPrn)).toEqual([a, b]);
    expect(result.value.rows[1]).toMatchObject({ membershipId: null, user: { kind: 'found', user: { displayName: 'Bob' } } });
    expect(calls('users.batchGetUsers')[0]?.request).toMatchObject({ scopePrn: ORG, principalPrns: [a, b] });
    expect(result.value.notices).toEqual({ truncated: false, rolesUnavailable: false, namesUnavailable: false });
  });

  it('sends_batch_get_in_chunks_of_200', async () => {
    const users = Array.from({ length: 450 }, (_, n) => membership(userPrn(n)));
    iam.setHandlers(world({ users }));
    const calls = callsSince(iam);

    const result = await loadMembersPage(deps(NO_CEDAR), NODE, QUERY);

    expect(result.ok).toBe(true);
    expect(BATCH_GET_MAX).toBe(200);
    const sizes = calls('users.batchGetUsers')
      .map((c) => (c.request as { principalPrns: string[] }).principalPrns.length)
      .sort((x, y) => y - x);
    expect(sizes).toEqual([200, 200, 50]);
  });

  it('does_not_send_service_account_prns_to_batch_get', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))], sas: [membership(saPrn(1))] }));
    const calls = callsSince(iam);

    await loadMembersPage(deps(NO_CEDAR), NODE, QUERY);

    const sent = calls('users.batchGetUsers').flatMap((c) => (c.request as { principalPrns: string[] }).principalPrns);
    expect(sent).toEqual([userPrn(1)]);
  });

  it('marks_a_user_with_no_summary_as_unknown', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))], names: {} }));

    const result = await loadMembersPage(deps(NO_CEDAR), NODE, QUERY);

    if (!result.ok) return failed();
    expect(result.value.rows[0]?.user).toEqual({ kind: 'unknown' });
    expect(result.value.notices.namesUnavailable).toBe(false);
  });

  it('a_failed_batch_get_gives_prn_rows_and_a_notice', async () => {
    iam.setHandlers({ ...world({ users: [membership(userPrn(1))] }), 'users.batchGetUsers': () => fail(Code.Unavailable) });

    const result = await loadMembersPage(deps(NO_CEDAR), NODE, QUERY);

    if (!result.ok) return failed();
    expect(result.value.rows[0]?.user).toEqual({ kind: 'unavailable' });
    expect(result.value.notices.namesUnavailable).toBe(true);
  });

  it('a_failed_membership_read_is_the_page_error', async () => {
    iam.setHandlers({ ...world({}), 'tenancy.listMemberships': () => fail(Code.PermissionDenied) });

    const result = await loadMembersPage(deps(), NODE, QUERY);

    expect(result.ok).toBe(false);
  });

  it('filters_sorts_and_pages_50_rows', async () => {
    const users = Array.from({ length: 120 }, (_, n) => membership(userPrn(n)));
    // The names run against the PRN order, so only the sort puts row 50 first.
    const names = Object.fromEntries(users.map((m, n) => [m.principalPrn, `User ${String(119 - n).padStart(3, '0')}`]));
    iam.setHandlers(world({ users, names }));

    const result = await loadMembersPage(deps(NO_CEDAR), NODE, { ...QUERY, offset: 50 });

    if (!result.ok) return failed();
    expect(result.value.rows).toHaveLength(PAGE_SIZE);
    expect(result.value.rows[0]?.principalPrn).toBe(userPrn(69));
    expect(result.value.rows[1]?.principalPrn).toBe(userPrn(68));
    expect(result.value).toMatchObject({ offset: 50, nextOffset: 100, total: 120 });
    const last = await loadMembersPage(deps(NO_CEDAR), NODE, { ...QUERY, offset: 100 });
    if (!last.ok) return failed();
    expect(last.value.rows).toHaveLength(20);
    expect(last.value.nextOffset).toBeNull();

    // The filter keeps names 010 to 019 only.
    const filtered = await loadMembersPage(deps(NO_CEDAR), NODE, { ...QUERY, q: 'user 01' });
    if (!filtered.ok) return failed();
    expect(filtered.value.rows).toHaveLength(10);
    expect(filtered.value.total).toBe(120);
    expect(filtered.value.nextOffset).toBeNull();
  });

  it('asks_mayI_and_sets_the_add_and_search_flags', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1))], userGrants: [grant(userPrn(1))] }));
    const base = deps(CEDAR, { AttachMembership: true, GrantRole: true, SearchUsers: true });

    const result = await loadMembersPage(base, NODE, QUERY);

    if (!result.ok) return failed();
    expect(result.value.add).toEqual({ allowed: true, withRole: true });
    expect(result.value.canSearchAll).toBe(true);
    const asked = (base.mayI as ReturnType<typeof scriptedMayI>).asked;
    expect(asked).toEqual(
      expect.arrayContaining([
        ['AttachMembership', ORG],
        ['DetachMembership', ORG],
        ['GrantRole', ORG],
        ['RevokeRole', ORG],
        ['SearchUsers', ROOT_PRN],
      ]),
    );

    const noRoles = await loadMembersPage(deps(NO_CEDAR, { AttachMembership: true, GrantRole: true }), NODE, QUERY);
    if (!noRoles.ok) return failed();
    expect(noRoles.value.add).toEqual({ allowed: true, withRole: false });
  });
});

describe('the role filter of loadMembersPage', () => {
  it('ignores_a_role_filter_when_roles_are_not_known', async () => {
    iam.setHandlers(world({ users: [membership(userPrn(1)), membership(userPrn(2))] }));

    for (const role of [{ kind: 'role', roleKey: 'org_admin' }, { kind: 'none' }] as const) {
      const page = await loadMembersPage(deps(NO_CEDAR), NODE, { ...QUERY, role });
      if (!page.ok) return failed();
      expect(page.value.rows).toHaveLength(2);
      expect(page.value.query.role).toEqual({ kind: 'all' });
    }
  });

  it('ignores_a_role_key_that_is_not_one_of_the_choices', async () => {
    const a = userPrn(1);
    iam.setHandlers(world({ users: [membership(a), membership(userPrn(2))], userGrants: [grant(a, 'org_admin')] }));

    const page = await loadMembersPage(deps(), NODE, { ...QUERY, role: { kind: 'role', roleKey: 'org_unknown' } });

    if (!page.ok) return failed();
    expect(page.value.rows).toHaveLength(2);
    expect(page.value.query.role).toEqual({ kind: 'all' });
  });

  it('keeps_a_role_filter_that_is_one_of_the_choices', async () => {
    const a = userPrn(1);
    iam.setHandlers(world({ users: [membership(a), membership(userPrn(2))], userGrants: [grant(a, 'org_admin')] }));

    const page = await loadMembersPage(deps(), NODE, { ...QUERY, role: { kind: 'role', roleKey: 'org_admin' } });

    if (!page.ok) return failed();
    expect(page.value.rows.map((row) => row.principalPrn)).toEqual([a]);
    expect(page.value.query.role).toEqual({ kind: 'role', roleKey: 'org_admin' });
  });
});
