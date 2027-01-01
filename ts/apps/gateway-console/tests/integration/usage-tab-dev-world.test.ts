// SPDX-License-Identifier: Apache-2.0
//
// The dev stack (ts/tooling/dev-stack.ts) shows the tab "Usage" of a team and of a project
// (SMA-1159). The tab needs an administrator grant, so the dev world must give one to its user.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { cedarCapabilityOf, createIamClients, loadMyScopes, parseTenancyPrn } from '@paigasus/console-core';
import { DEV_IAM_DESCRIPTOR, devWorld, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/iam';
import { mayReadNodeUsage } from '../../lib/usage-tab';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam({ handlers: devWorld() });
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

describe('the dev world', () => {
  it('gives its user the tab "Usage" of each team and project it is a member of', async () => {
    const { authn, tenancy, authz } = createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-dev' });
    const me = await authn.whoAmI({});
    const scopes = await loadMyScopes({
      tenancy,
      authz,
      principal: { prn: me.principalPrn, memberships: me.memberships },
      cedarCapability: cedarCapabilityOf({ state: 'available', capabilities: DEV_IAM_DESCRIPTOR.capabilities } as never),
    });
    // The control: the console knows the grants, so the answer comes from them.
    expect(scopes.grantsListed).toBe(true);
    const team = me.memberships.map((row) => parseTenancyPrn(row.nodePrn)).find((ref) => ref?.kind === 'team');
    if (team?.kind !== 'team') throw new Error('the dev user is a member of no team');
    expect(mayReadNodeUsage({ ok: true, value: scopes }, { kind: 'team', orgId: team.orgId, teamId: team.id }, null)).toBe(true);
    expect(mayReadNodeUsage({ ok: true, value: scopes }, { kind: 'project', orgId: team.orgId, projectId: '0190a1c3-0000-7000-8000-00000000000f' }, team.id)).toBe(true);
  });
});
