// SPDX-License-Identifier: Apache-2.0
//
// SearchUsers through the fake IAM (SMA-928): the query and cursor go out with no scope, an empty
// next_cursor is the last page, and a denial is a page error.
import { disposeTransports } from '@paigasus/sdk/iam';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { loadUsersPage } from '../../app/(console)/users/load';
import { PAGE_SIZE } from '../../lib/paging';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';
import { callsSince, clientsFor } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const user = { prn: 'prn:pgs:iam:::user/0190a1e5-0000-7000-8000-0000000000f1', email: 'ada@example.com', displayName: 'Ada', status: 'active' };

describe('loadUsersPage', () => {
  it('passes the query and the cursor and no scope', async () => {
    iam.setHandlers({ 'users.searchUsers': () => ({ users: [user], nextCursor: 'cursor-2' }) });
    const calls = callsSince(iam);

    const data = await loadUsersPage({ users: clientsFor(iam).users }, { text: 'ada', cursor: 'cursor-1' });

    expect(data).toEqual({ ok: true, value: { users: [user], nextCursor: 'cursor-2' } });
    const request = calls('users.searchUsers')[0]?.request;
    expect(request).toMatchObject({ query: 'ada', scopePrn: '', cursor: 'cursor-1', limit: PAGE_SIZE });
  });

  it('maps an empty next_cursor to null', async () => {
    iam.setHandlers({ 'users.searchUsers': () => ({ users: [user], nextCursor: '' }) });

    const data = await loadUsersPage({ users: clientsFor(iam).users }, { text: '', cursor: '' });

    if (!data.ok) throw new Error('expected users');
    expect(data.value.nextCursor).toBeNull();
  });

  it('returns the IAM error for a denial', async () => {
    iam.setHandlers({
      'users.searchUsers': () => {
        throw denial({ correlationId: 'corr-users-403' });
      },
    });

    const data = await loadUsersPage({ users: clientsFor(iam).users }, { text: '', cursor: '' });

    if (data.ok) throw new Error('expected a denial');
    expect(data.error.presentation).toBe('forbidden');
    expect(data.error.correlationId).toBe('corr-users-403');
  });
});
