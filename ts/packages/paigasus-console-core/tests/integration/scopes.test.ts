// SPDX-License-Identifier: Apache-2.0
//
// Tier 2 (spec § 9.3): loadMyScopes (spec § 5.1) against the fake IAM over real gRPC. Every case
// scripts the answers, and most cases count the calls. The "ListRoleGrants fails" case counts its
// call, because its result is the same when the call never happens. The cedarCapabilityOf cases at
// the bottom are pure: they cover the one check in myScopes() that selects "memberships only".
import { Code } from '@connectrpc/connect';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { organizationPrn, ROOT_PRN, projectPrn, teamPrn } from '../../src/prn-tenancy';
import { SCOPE_CAP, cedarCapabilityOf, loadMyScopes } from '../../src/scopes';
import { createIamClients } from '../../src/iam-clients';
import { denial, startFakeIam, type FakeIam, type FakeIamCall, type FakeIamHandlers, type FakeIamMethod } from '@paigasus/console-core/testing';

// A subset of ts/apps/iam-console/tests/integration/support.ts's IDS, and its callsSince(),
// duplicated here rather than imported: that file also serves app-only integration tests that are
// not moving, so it stays in the app. clientsFor() is not duplicated — createIamClients() (below)
// already gives the same two clients.
const IDS = {
  principalPrn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0',
  orgA: '0190a100-0000-7000-8000-00000000000a',
  orgB: '0190a100-0000-7000-8000-00000000000b',
  teamA1: '0190a1b2-0000-7000-8000-0000000000a1',
  teamB1: '0190a1b2-0000-7000-8000-0000000000b1',
  projectB1: '0190a1c3-0000-7000-8000-0000000000b1',
} as const;

/** The calls the fake saw from now on, by method. The fake's log is shared by every test in a file. */
function callsSince(fake: FakeIam): (method: FakeIamMethod | 'http.getServiceInfo') => FakeIamCall[] {
  const start = fake.calls.length;
  return (method) => fake.calls.slice(start).filter((call) => call.method === method);
}

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const ORG_A = organizationPrn(IDS.orgA);
const ORG_B = organizationPrn(IDS.orgB);
const TEAM_A1 = teamPrn(IDS.orgA, IDS.teamA1);
const TEAM_B1 = teamPrn(IDS.orgB, IDS.teamB1);
const PROJECT_B1 = projectPrn(IDS.orgB, IDS.projectB1);

function principal(...nodePrns: string[]) {
  return { prn: IDS.principalPrn, memberships: nodePrns.map((nodePrn) => ({ nodePrn })) };
}

function ports() {
  const { tenancy, authz } = createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-integration' });
  return { tenancy, authz };
}

const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

/** GetOrganization, GetTeam and GetProject from one name table. An unknown PRN is NotFound. */
function tenancyTable(names: Readonly<Record<string, string>>): FakeIamHandlers {
  const name = (prn: string): string => {
    const value = names[prn];
    if (value === undefined) throw denial({ code: Code.NotFound, reason: 'not-found' });
    return value;
  };
  return {
    'tenancy.getOrganization': (req: { prn: string }) => ({ organization: { prn: req.prn, slug: 'slug', name: name(req.prn), ...ACTIVE } }),
    'tenancy.getTeam': (req: { prn: string }) => ({ team: { prn: req.prn, orgPrn: ORG_A, slug: 'slug', name: name(req.prn), ...ACTIVE } }),
    'tenancy.getProject': (req: { prn: string }) => ({ project: { prn: req.prn, teamPrn: TEAM_B1, orgPrn: ORG_B, slug: 'slug', name: name(req.prn), ...ACTIVE } }),
  };
}

function grants(...scopePrns: string[]): FakeIamHandlers {
  return {
    'authz.listRoleGrants': () => ({
      grants: scopePrns.map((scopePrn, index) => ({ id: `grant-${String(index)}`, principalPrn: IDS.principalPrn, roleKey: 'viewer', scopePrn })),
    }),
  };
}

describe('loadMyScopes', () => {
  it('lists the memberships only, and never calls ListRoleGrants, when IAM does not report iam.authz.cedar', async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme', [TEAM_A1]: 'Platform' }), ...grants(PROJECT_B1) });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A, TEAM_A1), cedarCapability: false });

    expect(result).toEqual({
      grantsListed: false,
      grantsComplete: false,
      hiddenCount: 0,
      grants: [],
      entries: [
        { kind: 'organization', prn: ORG_A, orgId: IDS.orgA, label: 'Acme', lifecycle: ACTIVE, denied: false },
        { kind: 'team', prn: TEAM_A1, orgId: IDS.orgA, teamId: IDS.teamA1, label: 'Platform', lifecycle: ACTIVE, denied: false },
      ],
    });
    expect(calls('authz.listRoleGrants')).toHaveLength(0);
  });

  it("adds the scopes of the principal's own role grants when IAM reports iam.authz.cedar", async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme', [PROJECT_B1]: 'Models' }), ...grants(PROJECT_B1) });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A), cedarCapability: true });

    expect(result.grantsListed).toBe(true);
    expect(result.entries).toEqual([
      { kind: 'organization', prn: ORG_A, orgId: IDS.orgA, label: 'Acme', lifecycle: ACTIVE, denied: false },
      { kind: 'project', prn: PROJECT_B1, orgId: IDS.orgB, teamId: IDS.teamB1, projectId: IDS.projectB1, label: 'Models', lifecycle: ACTIVE, denied: false },
    ]);
    const [listed] = calls('authz.listRoleGrants');
    expect(listed?.request).toMatchObject({ principalPrn: IDS.principalPrn, limit: 200, offset: 0n });
  });

  // Review, defect 1. An unnamed principal cannot be the subject of ListRoleGrants. It used to
  // arrive as `''`, so the walk ran, IAM refused it with InvalidArgument, and the page degraded to
  // "memberships only" through a failed round trip instead of skipping a call it cannot make.
  it('never lists role grants for a principal IAM did not name, and still lists its memberships', async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme' }), ...grants(PROJECT_B1) });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: { prn: null, memberships: [{ nodePrn: ORG_A }] }, cedarCapability: true });

    expect(calls('authz.listRoleGrants')).toHaveLength(0);
    expect(result.grantsListed).toBe(false);
    expect(result.entries).toEqual([{ kind: 'organization', prn: ORG_A, orgId: IDS.orgA, label: 'Acme', lifecycle: ACTIVE, denied: false }]);
  });

  it('keeps an archived node in the list and carries both statuses', async () => {
    const archived = { status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED };
    const archivedParent = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED };
    iam.setHandlers({
      'tenancy.getOrganization': (req: { prn: string }) => ({ organization: { prn: req.prn, slug: 'slug', name: 'Acme', ...archived } }),
      'tenancy.getTeam': (req: { prn: string }) => ({ team: { prn: req.prn, orgPrn: ORG_A, slug: 'slug', name: 'Platform', ...archivedParent } }),
      'tenancy.getProject': (req: { prn: string }) => ({ project: { prn: req.prn, teamPrn: TEAM_B1, orgPrn: ORG_B, slug: 'slug', name: 'Models', ...archivedParent } }),
    });

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A, TEAM_A1, PROJECT_B1), cedarCapability: false });

    expect(result.entries.map((entry) => [entry.kind, entry.lifecycle])).toEqual([
      ['organization', archived],
      ['team', archivedParent],
      ['project', archivedParent],
    ]);
  });

  it('gives a team-only scope a direct entry and never asks for its organization', async () => {
    iam.setHandlers({ ...tenancyTable({ [TEAM_A1]: 'Platform' }), ...grants(TEAM_A1) });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect(result.entries).toEqual([{ kind: 'team', prn: TEAM_A1, orgId: IDS.orgA, teamId: IDS.teamA1, label: 'Platform', lifecycle: ACTIVE, denied: false }]);
    expect(calls('tenancy.getOrganization')).toHaveLength(0);
    expect(calls('tenancy.getTeam')).toHaveLength(1);
  });

  it("takes a project-only scope's team from GetProject", async () => {
    iam.setHandlers({ ...tenancyTable({ [PROJECT_B1]: 'Models' }), ...grants(PROJECT_B1) });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect(result.entries).toEqual([{ kind: 'project', prn: PROJECT_B1, orgId: IDS.orgB, teamId: IDS.teamB1, projectId: IDS.projectB1, label: 'Models', lifecycle: ACTIVE, denied: false }]);
    expect(calls('tenancy.getProject')).toHaveLength(1);
  });

  it('deduplicates a scope that is both a membership and a grant, in any UUID case', async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme' }), ...grants(ORG_A) });
    const calls = callsSince(iam);
    const upper = `prn:pgs:iam:::organization/${IDS.orgA.toUpperCase()}`;

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A, upper), cedarCapability: true });

    expect(result.entries.map((entry) => entry.prn)).toEqual([ORG_A]);
    expect(calls('tenancy.getOrganization')).toHaveLength(1);
  });

  it('gives the role and the scope of each own grant, the root included', async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme' }), ...grants(ROOT_PRN, ORG_A) });

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect(result.grants).toEqual([
      { roleKey: 'viewer', scopePrn: ROOT_PRN },
      { roleKey: 'viewer', scopePrn: ORG_A },
    ]);
  });

  it('gives no grants when they are not listed', async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme' }), ...grants(ORG_A) });

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A), cedarCapability: false });

    expect([result.grantsListed, result.grants]).toEqual([false, []]);
  });

  it('skips a grant whose scope is not a tenancy node, such as the root', async () => {
    iam.setHandlers({ ...tenancyTable({ [ORG_A]: 'Acme' }), ...grants(ROOT_PRN, ORG_A) });

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect(result.entries.map((entry) => entry.prn)).toEqual([ORG_A]);
  });

  it('marks a denied row, keeps its PRN, and does not fail the page', async () => {
    iam.setHandlers({
      ...tenancyTable({ [TEAM_A1]: 'Platform' }),
      'tenancy.getOrganization': () => {
        throw denial({ correlationId: 'corr-scope-row' });
      },
    });

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A, TEAM_A1), cedarCapability: false });

    expect(result.entries).toEqual([
      { kind: 'organization', prn: ORG_A, orgId: IDS.orgA, label: null, lifecycle: null, denied: true },
      { kind: 'team', prn: TEAM_A1, orgId: IDS.orgA, teamId: IDS.teamA1, label: 'Platform', lifecycle: ACTIVE, denied: false },
    ]);
  });

  it('gives a row that failed for another reason no label, but does not call it denied', async () => {
    iam.setHandlers(tenancyTable({}));

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A), cedarCapability: false });

    expect(result.entries).toEqual([{ kind: 'organization', prn: ORG_A, orgId: IDS.orgA, label: null, lifecycle: null, denied: false }]);
  });

  it('shows at most SCOPE_CAP scopes, asks IAM about those only, and counts the rest', async () => {
    const teams = Array.from({ length: SCOPE_CAP + 10 }, (_, index) => teamPrn(IDS.orgA, `0190a1b2-0000-7000-8000-${String(index).padStart(12, '0')}`));
    iam.setHandlers({ 'tenancy.getTeam': (req: { prn: string }) => ({ team: { prn: req.prn, orgPrn: ORG_A, slug: 's', name: 'Team' } }) });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(...teams), cedarCapability: false });

    expect(result.entries).toHaveLength(SCOPE_CAP);
    expect(result.hiddenCount).toBe(10);
    expect(calls('tenancy.getTeam')).toHaveLength(SCOPE_CAP);
  });

  it('lists the memberships only when ListRoleGrants fails', async () => {
    iam.setHandlers({
      ...tenancyTable({ [ORG_A]: 'Acme' }),
      'authz.listRoleGrants': () => {
        throw denial({ code: Code.Unavailable });
      },
    });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(ORG_A), cedarCapability: true });

    expect([result.grantsListed, result.grantsComplete]).toEqual([false, false]);
    expect(result.entries.map((entry) => entry.prn)).toEqual([ORG_A]);
    // grantsListed is false on the no-call path too, so only the count proves that the call happened.
    expect(calls('authz.listRoleGrants')).toHaveLength(1);
  });

  it('pages ListRoleGrants until a page comes back short', async () => {
    const fullPage = Array.from({ length: 200 }, () => ROOT_PRN);
    iam.setHandlers({
      ...tenancyTable({ [ORG_A]: 'Acme' }),
      'authz.listRoleGrants': (req: { offset: bigint }) => ({
        grants: (req.offset === 0n ? fullPage : [ORG_A]).map((scopePrn, index) => ({ id: `g-${String(index)}`, principalPrn: IDS.principalPrn, roleKey: 'viewer', scopePrn })),
      }),
    });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect(calls('authz.listRoleGrants').map((call) => (call.request as { offset: bigint }).offset)).toEqual([0n, 200n]);
    expect(result.entries.map((entry) => entry.prn)).toEqual([ORG_A]);
    expect(result.grantsComplete).toBe(true);
  });

  // SMA-1159. The walk stops after 10 pages. A reader of `grants` must know that the list is cut.
  it('says that the list is not complete when the walk stops at its bound', async () => {
    iam.setHandlers({
      'authz.listRoleGrants': () => ({ grants: Array.from({ length: 200 }, (_, index) => ({ id: `g-${String(index)}`, principalPrn: IDS.principalPrn, roleKey: 'viewer', scopePrn: ROOT_PRN })) }),
    });
    const calls = callsSince(iam);

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect(calls('authz.listRoleGrants')).toHaveLength(10);
    expect([result.grantsListed, result.grantsComplete, result.grants.length]).toEqual([true, false, 2000]);
  });

  it('says that an empty list is complete when IAM answers with no grant', async () => {
    iam.setHandlers({ 'authz.listRoleGrants': () => ({ grants: [] }) });

    const result = await loadMyScopes({ ...ports(), principal: principal(), cedarCapability: true });

    expect([result.grantsListed, result.grantsComplete, result.grants]).toEqual([true, true, []]);
  });
});

describe('cedarCapabilityOf', () => {
  const CEDAR = ['iam.authz.cedar'];
  const descriptor = (capabilities: string[]) => ({ service: 'iam', version: '1', capabilities });

  it('lists the role grants only when IAM is available and reports iam.authz.cedar', () => {
    expect(cedarCapabilityOf({ state: 'available', service: 'iam', descriptor: descriptor(CEDAR), capabilities: CEDAR })).toBe(true);
  });

  const MEMBERSHIPS_ONLY: readonly (readonly [string, ServiceState])[] = [
    ['IAM is available without iam.authz.cedar', { state: 'available', service: 'iam', descriptor: descriptor(['iam.audit']), capabilities: ['iam.audit'] }],
    ['IAM is degraded, even with iam.authz.cedar in its last descriptor', { state: 'degraded', service: 'iam', reason: 'timeout', descriptor: descriptor(CEDAR), capabilities: CEDAR }],
    ['IAM is absent', { state: 'absent', service: 'iam' }],
  ];

  it.each(MEMBERSHIPS_ONLY)('selects "memberships only" when %s', (_label, state) => {
    expect(cedarCapabilityOf(state)).toBe(false);
  });
});
