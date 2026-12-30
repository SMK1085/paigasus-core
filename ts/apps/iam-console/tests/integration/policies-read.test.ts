// SPDX-License-Identifier: Apache-2.0
//
// ListPolicies through the fake IAM (SMA-1117): one page, each field mapped, and a denial is an error.
import { disposeTransports } from '@paigasus/sdk/iam';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { readPolicies } from '../../app/(console)/_access/load';
import { callsSince, clientsFor } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const policy = { policyId: 'org_admin', kind: 'template', source: 'permit(…);', description: 'Manage', system: true };

describe('readPolicies', () => {
  it('reads one page and maps each field', async () => {
    iam.setHandlers({ 'authz.listPolicies': () => ({ policies: [policy] }) });
    const calls = callsSince(iam);
    expect(await readPolicies({ authz: clientsFor(iam).authz })).toEqual({
      ok: true,
      value: { policies: [{ id: 'org_admin', kind: 'template', source: 'permit(…);', description: 'Manage', system: true }], truncated: false },
    });
    expect(calls('authz.listPolicies').map((call) => call.request)).toMatchObject([{ limit: 200, offset: 0n }]);
  });

  it('returns the denial of IAM', async () => {
    iam.setHandlers({
      'authz.listPolicies': () => {
        throw denial();
      },
    });
    const result = await readPolicies({ authz: clientsFor(iam).authz });
    if (result.ok) throw new Error('expected a denial');
    expect(result.error.presentation).toBe('forbidden');
  });
});
