// SPDX-License-Identifier: Apache-2.0
//
// The loader of /iam/users/[user] (SMA-1118) through the fake IAM: the exact calls (no call for each
// row), the 404 for an id that is no user, and one result for each card.
import { denial, startFakeIam, type FakeIam, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/iam';
import type { ServiceState } from '@paigasus/discovery/types';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { loadUserPage } from '../../app/(console)/users/[user]/load';
import { callsSince, clientsFor, IDS } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const USER_ID = '0190a1e5-0000-7000-8000-0000000000f1';
const PRN = `prn:pgs:iam:::principal/${USER_ID}`;
const summary = { prn: PRN, email: 'ada@example.com', displayName: 'Ada Lovelace', status: 'active' };
const at = { seconds: 1_788_000_000n, nanos: 0 };
const METHODS = ['users.batchGetUsers', 'users.findUserByEmail', 'authz.listRoleGrants', 'tenancy.listMemberships', 'tenancy.listOrganizations'] as const;

const iamWith = (capabilities: string[]): ServiceState => ({ state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities }, capabilities });
const deps = (state: ServiceState = iamWith(['iam.authz.cedar'])) => ({ ...clientsFor(iam), iam: state });

function script(overrides: FakeIamHandlers = {}): void {
  iam.setHandlers({
    'users.batchGetUsers': () => ({ users: [summary] }),
    'users.findUserByEmail': () => ({
      user: { ...summary, audit: { createdAt: at }, externalIdentities: [{ id: 'i1', issuer: 'https://idp.example.com', subject: 'ada', audit: { createdAt: at } }] },
    }),
    'authz.listRoleGrants': () => ({ grants: [{ id: 'g1', principalPrn: PRN, roleKey: 'org_admin', scopePrn: `prn:pgs:iam:::organization/${IDS.orgA}` }] }),
    'tenancy.listMemberships': () => ({ memberships: [{ id: 'm1', principalPrn: PRN, nodePrn: `prn:pgs:iam:::organization/${IDS.orgA}`, audit: { createdAt: at } }] }),
    'tenancy.listOrganizations': () => ({ organizations: [{ prn: `prn:pgs:iam:::organization/${IDS.orgA}`, name: 'Acme' }] }),
    ...overrides,
  });
}

describe('loadUserPage', () => {
  it('makes exactly five calls and joins the answers', async () => {
    script();
    const calls = callsSince(iam);
    const result = await loadUserPage(deps(), USER_ID);
    if (!result.ok || result.value === null) throw new Error('expected a user');
    const iso = new Date(Number(at.seconds) * 1000).toISOString();
    expect(result.value.user.displayName).toBe('Ada Lovelace');
    expect(result.value.identities).toEqual({ ok: true, value: { createdAt: iso, identities: [{ id: 'i1', issuer: 'https://idp.example.com', subject: 'ada', linkedAt: iso }] } });
    expect(result.value.grants).toEqual({ ok: true, value: [{ id: 'g1', roleKey: 'org_admin', scopePrn: `prn:pgs:iam:::organization/${IDS.orgA}` }] });
    expect(result.value.memberships).toEqual({ ok: true, value: { rows: [{ id: 'm1', nodePrn: `prn:pgs:iam:::organization/${IDS.orgA}`, since: iso }], truncated: false } });
    expect(result.value.orgNames).toEqual({ ok: true, value: new Map([[IDS.orgA, 'Acme']]) });
    expect(METHODS.map((method) => calls(method).length)).toEqual([1, 1, 1, 1, 1]);
    expect(calls('users.batchGetUsers')[0]?.request).toMatchObject({ scopePrn: '', principalPrns: [PRN] });
    expect(calls('users.findUserByEmail')[0]?.request).toMatchObject({ email: 'ada@example.com' });
    expect(calls('authz.listRoleGrants')[0]?.request).toMatchObject({ principalPrn: PRN, scopePrn: '', roleKey: '' });
    expect(calls('tenancy.listMemberships')[0]?.request).toMatchObject({ filter: { case: 'principalPrn', value: PRN }, limit: 200 });
  });

  it('does not ask for the roles of an IAM without iam.authz.cedar', async () => {
    script();
    const calls = callsSince(iam);
    const result = await loadUserPage(deps(iamWith([])), USER_ID);
    if (!result.ok || result.value === null) throw new Error('expected a user');
    expect(result.value.grants).toEqual({ ok: true, value: null });
    expect(METHODS.map((method) => calls(method).length)).toEqual([1, 1, 0, 1, 1]);
  });

  it('gives null and stops when no user has the id', async () => {
    script({ 'users.batchGetUsers': () => ({ users: [] }) });
    const calls = callsSince(iam);
    expect(await loadUserPage(deps(), USER_ID)).toEqual({ ok: true, value: null });
    expect(METHODS.map((method) => calls(method).length)).toEqual([1, 0, 0, 0, 0]);
  });

  it('does not show the identities of another person', async () => {
    script({ 'users.findUserByEmail': () => ({ user: { ...summary, prn: IDS.principalPrn, externalIdentities: [] } }) });
    const result = await loadUserPage(deps(), USER_ID);
    if (!result.ok || result.value === null) throw new Error('expected a user');
    expect(result.value.identities).toEqual({ ok: true, value: null });
  });

  it('does not search by an empty email', async () => {
    script({ 'users.batchGetUsers': () => ({ users: [{ ...summary, email: '' }] }) });
    const calls = callsSince(iam);
    const result = await loadUserPage(deps(), USER_ID);
    if (!result.ok || result.value === null) throw new Error('expected a user');
    expect(result.value.identities).toEqual({ ok: true, value: null });
    expect(calls('users.findUserByEmail')).toHaveLength(0);
  });

  it.each([
    ['users.findUserByEmail', 'identities'],
    ['authz.listRoleGrants', 'grants'],
    ['tenancy.listMemberships', 'memberships'],
    ['tenancy.listOrganizations', 'orgNames'],
  ] as const)('keeps the page when %s fails', async (method, section) => {
    script({
      [method]: () => {
        throw denial();
      },
    });
    const result = await loadUserPage(deps(), USER_ID);
    if (!result.ok || result.value === null) throw new Error('expected a user');
    const value = result.value;
    expect((['identities', 'grants', 'memberships', 'orgNames'] as const).filter((key) => !value[key].ok)).toEqual([section]);
  });

  it('returns the denial of BatchGetUsers as the error of the page', async () => {
    script({
      'users.batchGetUsers': () => {
        throw denial();
      },
    });
    const calls = callsSince(iam);
    const result = await loadUserPage(deps(), USER_ID);
    if (result.ok) throw new Error('expected a denial');
    expect(result.error.presentation).toBe('forbidden');
    expect(METHODS.map((method) => calls(method).length)).toEqual([1, 0, 0, 0, 0]);
  });
});
