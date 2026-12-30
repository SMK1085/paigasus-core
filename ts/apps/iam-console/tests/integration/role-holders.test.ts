// SPDX-License-Identifier: Apache-2.0
//
// The holders of a Root role through the fake IAM (SMA-1117): two calls for any number of holders.
import { ROOT_PRN } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/iam';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { loadRoleHolders } from '../../app/(console)/roles/[role]/load';
import { callsSince, clientsFor } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const USER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f1';
const ACCOUNT = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f2';

const grant = (id: string, principalPrn: string) => ({ id, principalPrn, roleKey: 'platform_admin', scopePrn: ROOT_PRN });
const user = (displayName: string) => ({ prn: USER, email: 'ada@example.com', displayName, status: 'active' });

describe('loadRoleHolders', () => {
  it('makes two calls for any number of holders and marks a principal that is no user', async () => {
    iam.setHandlers({
      'authz.listRoleGrants': () => ({ grants: [grant('g0', USER), grant('g1', ACCOUNT)] }),
      'users.batchGetUsers': () => ({ users: [user('Ada')] }),
    });
    const calls = callsSince(iam);
    expect(await loadRoleHolders(clientsFor(iam), 'platform_admin')).toEqual({
      ok: true,
      value: {
        cut: false,
        holders: [
          { grantId: 'g0', principalPrn: USER, name: 'Ada', email: 'ada@example.com' },
          { grantId: 'g1', principalPrn: ACCOUNT, name: null, email: null },
        ],
      },
    });
    expect(calls('authz.listRoleGrants').map((c) => c.request)).toMatchObject([{ principalPrn: '', scopePrn: ROOT_PRN, roleKey: 'platform_admin', limit: 50 }]);
    expect(calls('users.batchGetUsers').map((c) => c.request)).toMatchObject([{ scopePrn: '', principalPrns: [USER, ACCOUNT] }]);
  });

  it('shows the email as the name of a user with an empty display name', async () => {
    iam.setHandlers({
      'authz.listRoleGrants': () => ({ grants: [grant('g0', USER)] }),
      'users.batchGetUsers': () => ({ users: [user(' \t\u00a0 ')] }),
    });
    const result = await loadRoleHolders(clientsFor(iam), 'platform_admin');
    if (!result.ok) throw new Error('expected holders');
    expect(result.value.holders.map((holder) => holder.name)).toEqual(['ada@example.com']);
  });

  it('makes no BatchGetUsers call when nobody has the role', async () => {
    iam.setHandlers({ 'authz.listRoleGrants': () => ({ grants: [] }) });
    const calls = callsSince(iam);
    expect(await loadRoleHolders(clientsFor(iam), 'platform_admin')).toEqual({ ok: true, value: { holders: [], cut: false } });
    expect(calls('users.batchGetUsers')).toHaveLength(0);
  });

  it('sets cut for a full page of 50 grants', async () => {
    iam.setHandlers({
      'authz.listRoleGrants': () => ({ grants: Array.from({ length: 50 }, (_, i) => grant(`g${String(i)}`, ACCOUNT)) }),
      'users.batchGetUsers': () => ({ users: [] }),
    });
    const result = await loadRoleHolders(clientsFor(iam), 'platform_admin');
    if (!result.ok) throw new Error('expected holders');
    expect(result.value.cut).toBe(true);
    expect(result.value.holders).toHaveLength(50);
  });

  it.each(['authz.listRoleGrants', 'users.batchGetUsers'] as const)('returns the denial of %s', async (method) => {
    iam.setHandlers({
      'authz.listRoleGrants': () => ({ grants: [grant('g0', USER)] }),
      'users.batchGetUsers': () => ({ users: [] }),
      [method]: () => {
        throw denial();
      },
    });
    const result = await loadRoleHolders(clientsFor(iam), 'platform_admin');
    if (result.ok) throw new Error('expected a denial');
    expect(result.error.presentation).toBe('forbidden');
  });
});
