// SPDX-License-Identifier: Apache-2.0
//
// The organization loaders (spec § 5.2, SMA-931 spec § 7.1). A non-UUID segment is not-found with no IAM
// call. A denied GetOrganization is an error (the 403 view). An invalid-input answer to GetOrganization
// (IAM's prn-mismatch for a URL-built PRN) is not-found. A denied list is a SECTION error.
import { Code } from '@connectrpc/connect';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { loadOrganization, loadOrganizationAccess, loadOrganizationGeneral, loadOrganizationOverview, loadTeamList, type OrganizationNode } from '../../app/(console)/orgs/[org]/load';
import { PAGE_SIZE } from '../../lib/paging';
import { organizationPrn, teamPrn } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { IDS, callsSince, clientsFor, scriptedMayI } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const ORG_A = organizationPrn(IDS.orgA);

type StatusPair = { readonly status?: NodeStatus; readonly effectiveStatus?: NodeStatus };
const ACTIVE: StatusPair = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

function teams(count: number, status: StatusPair = ACTIVE) {
  return Array.from({ length: count }, (_, index) => ({
    prn: teamPrn(IDS.orgA, `0190a1b2-0000-7000-8000-${String(index).padStart(12, '0')}`),
    orgPrn: ORG_A,
    slug: `t-${String(index)}`,
    name: `Team ${String(index)}`,
    ...status,
  }));
}

function world(teamCount: number, organizationStatus: StatusPair = ACTIVE, teamStatus: StatusPair = ACTIVE): FakeIamHandlers {
  return {
    'tenancy.getOrganization': (req: { prn: string }) => ({ organization: { prn: req.prn, slug: 'acme', name: 'Acme', ...organizationStatus } }),
    'tenancy.listTeams': () => ({ teams: teams(teamCount, teamStatus) }),
    // `filter` is a oneof: its type includes `{ case: undefined }`, so narrow instead of annotating.
    'tenancy.listMemberships': (req) => ({ memberships: [{ id: IDS.membership, principalPrn: IDS.principalPrn, nodePrn: req.filter.case === 'nodePrn' ? req.filter.value : '' }] }),
  };
}

const NO_CEDAR: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: [] }, capabilities: [] };
const NODE: OrganizationNode = { orgId: IDS.orgA, prn: ORG_A, name: 'Acme', slug: 'acme', lifecycle: { own: 'active', effective: 'active' } };

const deps = () => ({ tenancy: clientsFor(iam).tenancy });
const overviewDeps = (allowed: Parameters<typeof scriptedMayI>[0] = {}) => {
  const clients = clientsFor(iam);
  return { tenancy: clients.tenancy, authz: clients.authz, iam: NO_CEDAR, mayI: scriptedMayI(allowed) };
};

describe('loadOrganization', () => {
  it('answers not-found for a segment that is not a UUID, and calls IAM not at all', async () => {
    iam.setHandlers(world(1));
    const start = iam.calls.length;

    expect(await loadOrganization(deps(), { org: 'acme' })).toEqual({ kind: 'not-found' });
    expect(iam.calls.length).toBe(start);
  });

  it('returns the organization node for an upper-case UUID', async () => {
    iam.setHandlers(world(2));

    const result = await loadOrganization(deps(), { org: IDS.orgA.toUpperCase() });

    expect(result).toEqual({ kind: 'ok', node: { orgId: IDS.orgA, prn: ORG_A, name: 'Acme', slug: 'acme', lifecycle: { own: 'active', effective: 'active' } } });
  });

  it('turns a denied GetOrganization into an error and asks for nothing else', async () => {
    iam.setHandlers({
      ...world(1),
      'tenancy.getOrganization': () => {
        throw denial({ correlationId: 'corr-org-page' });
      },
    });
    const calls = callsSince(iam);

    const result = await loadOrganization(deps(), { org: IDS.orgA });

    if (result.kind !== 'error') throw new Error(`expected an error, got ${result.kind}`);
    expect(result.error.presentation).toBe('forbidden');
    expect(result.error.correlationId).toBe('corr-org-page');
    expect(calls('tenancy.listTeams')).toHaveLength(0);
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
  });

  it('answers not-found when IAM refuses the URL-built PRN as invalid input (prn-mismatch)', async () => {
    // Real IAM answers a PRN whose canonical form differs from the stored node with PrnMismatch,
    // which is InvalidArgument (the `get_organization` handler in adapters/grpc/tenancy.rs).
    iam.setHandlers({
      ...world(1),
      'tenancy.getOrganization': () => {
        throw denial({ code: Code.InvalidArgument, reason: 'prn-mismatch', correlationId: 'corr-org-mismatch' });
      },
    });
    const calls = callsSince(iam);

    expect(await loadOrganization(deps(), { org: IDS.orgA })).toEqual({ kind: 'not-found' });
    expect(calls('tenancy.getOrganization')).toHaveLength(1);
  });

  it('maps the organization status to a lifecycle, and UNSPECIFIED to unknown', async () => {
    iam.setHandlers(world(1, { status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED }));
    const archived = await loadOrganization(deps(), { org: IDS.orgA });
    if (archived.kind !== 'ok') throw new Error('expected ok');
    expect(archived.node.lifecycle).toEqual({ own: 'archived', effective: 'archived' });

    iam.setHandlers(world(1, {}));
    const unknown = await loadOrganization(deps(), { org: IDS.orgA });
    if (unknown.kind !== 'ok') throw new Error('expected ok');
    expect(unknown.node.lifecycle).toEqual({ own: 'unknown', effective: 'unknown' });
  });
});

describe('loadOrganizationOverview', () => {
  it('overview_hides_members_without_ListMemberships_and_makes_no_membership_call', async () => {
    iam.setHandlers(world(2));
    const calls = callsSince(iam);

    const data = await loadOrganizationOverview(overviewDeps({ ListMemberships: false }), NODE);

    expect(data.members).toEqual({ shown: false, count: null });
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
    expect(calls('authz.listRoleGrants')).toHaveLength(0);
  });

  it('overview_counts_members_from_rows_without_batch_get', async () => {
    iam.setHandlers(world(2));
    const calls = callsSince(iam);

    const data = await loadOrganizationOverview(overviewDeps({ ListMemberships: true }), NODE);

    expect(data.members).toEqual({ shown: true, count: '1 member' });
    expect(calls('users.batchGetUsers')).toHaveLength(0);
  });

  it('shows no member count when the memberships read fails', async () => {
    iam.setHandlers({
      ...world(2),
      'tenancy.listMemberships': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });

    const data = await loadOrganizationOverview(overviewDeps({ ListMemberships: true }), NODE);

    expect(data.members).toEqual({ shown: true, count: null });
  });

  it('overview_says_50_plus_teams_for_a_full_page', async () => {
    iam.setHandlers(world(PAGE_SIZE));
    const calls = callsSince(iam);

    const data = await loadOrganizationOverview(overviewDeps({ ListTeams: true }), NODE);

    expect(data.children).toEqual({ shown: true, count: '50+ teams' });
    expect(calls('tenancy.listTeams')[0]?.request).toMatchObject({ orgPrn: ORG_A, limit: PAGE_SIZE, offset: 0n });
  });

  it('counts a short page of teams, and shows no count when the read fails', async () => {
    iam.setHandlers(world(1));
    expect((await loadOrganizationOverview(overviewDeps({ ListTeams: true }), NODE)).children).toEqual({ shown: true, count: '1 team' });
    iam.setHandlers(world(3));
    expect((await loadOrganizationOverview(overviewDeps({ ListTeams: true }), NODE)).children).toEqual({ shown: true, count: '3 teams' });
    iam.setHandlers({
      ...world(3),
      'tenancy.listTeams': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });
    expect((await loadOrganizationOverview(overviewDeps({ ListTeams: true }), NODE)).children).toEqual({ shown: true, count: null });
  });

  it('hides the Teams row, and reads no team list, when the caller can neither list nor create teams', async () => {
    iam.setHandlers(world(2));
    const calls = callsSince(iam);
    const d = overviewDeps({ ListTeams: false, CreateTeam: false });

    const data = await loadOrganizationOverview(d, NODE);

    expect(data.children).toEqual({ shown: false, count: null });
    expect(d.mayI.asked).toEqual(
      expect.arrayContaining([
        ['ListTeams', ORG_A],
        ['CreateTeam', ORG_A],
      ]),
    );
    expect(calls('tenancy.listTeams')).toHaveLength(0);
  });

  it('shows the Teams row when only CreateTeam is allowed', async () => {
    iam.setHandlers(world(2));
    expect((await loadOrganizationOverview(overviewDeps({ CreateTeam: true }), NODE)).children.shown).toBe(true);
  });

  it('shows the Teams row when only ListTeams is allowed', async () => {
    iam.setHandlers(world(2));
    expect((await loadOrganizationOverview(overviewDeps({ ListTeams: true }), NODE)).children).toEqual({ shown: true, count: '2 teams' });
  });

  it('overview_hides_general_when_no_lifecycle_action_is_allowed', async () => {
    iam.setHandlers(world(1));
    expect((await loadOrganizationOverview(overviewDeps({}), NODE)).general).toBe(false);
    for (const action of ['RenameOrganization', 'ArchiveOrganization', 'RestoreOrganization'] as const) {
      const d = overviewDeps({ [action]: true });
      expect((await loadOrganizationOverview(d, NODE)).general).toBe(true);
      expect(d.mayI.asked).toEqual(expect.arrayContaining([[action, ORG_A]]));
    }
  });
});

describe('loadOrganizationAccess', () => {
  it('gives settings for each lifecycle action alone', async () => {
    for (const action of ['RenameOrganization', 'ArchiveOrganization', 'RestoreOrganization'] as const) {
      expect((await loadOrganizationAccess({ mayI: scriptedMayI({ [action]: true }) }, NODE)).settings).toBe(true);
    }
  });

  it('shows the Teams tab for CreateTeam or ListTeams, and lists only for ListTeams', async () => {
    expect((await loadOrganizationAccess({ mayI: scriptedMayI({ CreateTeam: true }) }, NODE)).childList).toEqual({ tab: true, list: false });
    expect((await loadOrganizationAccess({ mayI: scriptedMayI({ ListTeams: true }) }, NODE)).childList).toEqual({ tab: true, list: true });
  });

  it('asks the six questions at the organization, and reads no list', async () => {
    iam.setHandlers(world(1));
    const calls = callsSince(iam);
    const d = scriptedMayI({});

    expect(await loadOrganizationAccess({ mayI: d }, NODE)).toEqual({ settings: false, members: false, childList: { tab: false, list: false }, tools: false });

    expect(d.asked).toHaveLength(6);
    expect(d.asked).toEqual(
      expect.arrayContaining([
        ['RenameOrganization', ORG_A],
        ['ArchiveOrganization', ORG_A],
        ['RestoreOrganization', ORG_A],
        ['ListMemberships', ORG_A],
        ['ListTeams', ORG_A],
        ['CreateTeam', ORG_A],
      ]),
    );
    expect(calls('tenancy.listTeams')).toHaveLength(0);
    expect(calls('tenancy.listProjects')).toHaveLength(0);
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
  });
});

describe('loadOrganizationGeneral', () => {
  it('asks the three lifecycle questions about the organization, and follows the answers', async () => {
    const d = scriptedMayI({ RenameOrganization: true, ArchiveOrganization: false, RestoreOrganization: true });

    expect(await loadOrganizationGeneral({ mayI: d }, NODE)).toEqual({ canRename: true, canArchive: false, canRestore: true });
    expect(d.asked).toEqual(
      expect.arrayContaining([
        ['RenameOrganization', ORG_A],
        ['ArchiveOrganization', ORG_A],
        ['RestoreOrganization', ORG_A],
      ]),
    );
  });
});

describe('loadTeamList', () => {
  it('team_list_pages_with_offset', async () => {
    iam.setHandlers(world(PAGE_SIZE));
    const calls = callsSince(iam);

    const { teams: list, canCreateTeam } = await loadTeamList({ tenancy: clientsFor(iam).tenancy, mayI: scriptedMayI({ CreateTeam: true }) }, NODE, 100);

    if (!list.ok) throw new Error('expected a team list');
    expect(list.value.offset).toBe(100);
    expect(list.value.nextOffset).toBe(150);
    expect(list.value.rows[0]).toMatchObject({ slug: 't-0', name: 'Team 0', teamId: list.value.rows[0]?.prn.slice(-36), lifecycle: { own: 'active', effective: 'active' } });
    expect(canCreateTeam).toBe(true);
    expect(calls('tenancy.listTeams')[0]?.request).toMatchObject({ orgPrn: ORG_A, limit: PAGE_SIZE, offset: 100n });
  });

  it('maps the team statuses to lifecycles, and UNSPECIFIED to unknown', async () => {
    iam.setHandlers(world(1, ACTIVE, { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED }));
    const archived = await loadTeamList({ tenancy: clientsFor(iam).tenancy, mayI: scriptedMayI({}) }, NODE, 0);
    if (!archived.teams.ok) throw new Error('expected a team list');
    expect(archived.teams.value.rows.map((row) => row.lifecycle)).toEqual([{ own: 'active', effective: 'archived' }]);

    iam.setHandlers(world(1, ACTIVE, {}));
    const unknown = await loadTeamList({ tenancy: clientsFor(iam).tenancy, mayI: scriptedMayI({}) }, NODE, 0);
    if (!unknown.teams.ok) throw new Error('expected a team list');
    expect(unknown.teams.value.rows.map((row) => row.lifecycle)).toEqual([{ own: 'unknown', effective: 'unknown' }]);
  });

  it('offers no next page for a short page, and keeps the page when the list is denied', async () => {
    iam.setHandlers(world(2));
    const ok = await loadTeamList({ tenancy: clientsFor(iam).tenancy, mayI: scriptedMayI({}) }, NODE, 0);
    if (!ok.teams.ok) throw new Error('expected a team list');
    expect(ok.teams.value.nextOffset).toBeNull();
    expect(ok.canCreateTeam).toBe(false);

    iam.setHandlers({
      ...world(1),
      'tenancy.listTeams': () => {
        throw denial({ code: Code.PermissionDenied, correlationId: 'corr-teams' });
      },
    });
    const denied = await loadTeamList({ tenancy: clientsFor(iam).tenancy, mayI: scriptedMayI({}) }, NODE, 0);
    if (denied.teams.ok) throw new Error('expected a teams error');
    expect(denied.teams.error.correlationId).toBe('corr-teams');
  });
});
