// SPDX-License-Identifier: Apache-2.0
//
// The team and project loaders and the create-project command (spec § 5.2, § 5.3, SMA-931 spec § 7.1), against the
// fake IAM. The consistency cases prove that a URL whose segments disagree with IAM's answer is a
// 404, and the non-UUID cases prove that IAM is not called for a malformed URL. The prn-mismatch
// cases script the answer real IAM gives for a wrong [org] (the `get_team` and `get_project`
// handlers in tenancy.rs); the other-organization cases script an answer real IAM never gives,
// and hold the sameNode guard.
import { Code } from '@connectrpc/connect';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { createProject, createProjectForm } from '../../app/(console)/orgs/[org]/teams/[team]/commands';
import { loadProjectList, loadTeam, loadTeamAccess, loadTeamGeneral, loadTeamOverview, loadTeamTools, type TeamNode } from '../../app/(console)/orgs/[org]/teams/[team]/load';
import { loadProject, loadProjectAccess, loadProjectGeneral, loadProjectOverview, loadProjectTools, type ProjectNode } from '../../app/(console)/orgs/[org]/teams/[team]/projects/[project]/load';
import { PAGE_SIZE } from '../../lib/paging';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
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

const CALLER_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
const ORG_A = organizationPrn(IDS.orgA);
const ORG_B = organizationPrn(IDS.orgB);
const TEAM_A1 = teamPrn(IDS.orgA, IDS.teamA1);
const PROJECT_A1 = projectPrn(IDS.orgA, IDS.projectA1);

type StatusPair = { readonly status?: NodeStatus; readonly effectiveStatus?: NodeStatus };
const ACTIVE: StatusPair = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

function world(
  overrides: {
    teamOrgPrn?: string;
    projectTeamPrn?: string;
    projectOrgPrn?: string;
    teamStatus?: StatusPair;
    projectStatus?: StatusPair;
    listedStatus?: StatusPair;
    projectCount?: number;
  } = {},
): FakeIamHandlers {
  return {
    'tenancy.getTeam': (req: { prn: string }) => ({
      team: { prn: req.prn, orgPrn: overrides.teamOrgPrn ?? ORG_A, slug: 'platform', name: 'Platform', ...(overrides.teamStatus ?? ACTIVE) },
    }),
    'tenancy.getProject': (req: { prn: string }) => ({
      project: {
        prn: req.prn,
        teamPrn: overrides.projectTeamPrn ?? TEAM_A1,
        orgPrn: overrides.projectOrgPrn ?? ORG_A,
        slug: 'models',
        name: 'Models',
        ...(overrides.projectStatus ?? ACTIVE),
      },
    }),
    'tenancy.listProjects': () => ({ projects: projects(overrides.projectCount ?? 1, overrides.listedStatus ?? ACTIVE) }),
    // `filter` is a oneof: its type includes `{ case: undefined }`, so narrow instead of annotating.
    'tenancy.listMemberships': (req) => ({ memberships: [{ id: IDS.membership, principalPrn: IDS.principalPrn, nodePrn: req.filter.case === 'nodePrn' ? req.filter.value : '' }] }),
  };
}

function projects(count: number, status: StatusPair) {
  return Array.from({ length: count }, (_, index) => ({
    prn: projectPrn(IDS.orgA, `0190a1c3-0000-7000-8000-${String(index).padStart(12, '0')}`),
    teamPrn: TEAM_A1,
    orgPrn: ORG_A,
    slug: `p-${String(index)}`,
    name: `Project ${String(index)}`,
    ...status,
  }));
}

const WITH_TOOLS: ServiceState = {
  state: 'available',
  service: 'iam',
  descriptor: { service: 'iam', version: '1.0.0', capabilities: ['iam.tool.policies'] },
  capabilities: ['iam.tool.policies'],
};
const NO_CEDAR: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: [] }, capabilities: [] };
const TEAM_NODE: TeamNode = { orgId: IDS.orgA, teamId: IDS.teamA1, prn: TEAM_A1, name: 'Platform', slug: 'platform', lifecycle: { own: 'active', effective: 'active' } };
const PROJECT_NODE: ProjectNode = { ...TEAM_NODE, projectId: IDS.projectA1, prn: PROJECT_A1, name: 'Models', slug: 'models' };

const deps = () => ({ tenancy: clientsFor(iam).tenancy });
const listDeps = (allowed: Parameters<typeof scriptedMayI>[0] = {}) => ({ tenancy: clientsFor(iam).tenancy, mayI: scriptedMayI(allowed) });
const overviewDeps = (allowed: Parameters<typeof scriptedMayI>[0] = {}, state: ServiceState = NO_CEDAR) => {
  const clients = clientsFor(iam);
  return { tenancy: clients.tenancy, authz: clients.authz, iam: state, mayI: scriptedMayI(allowed) };
};
const toolDeps = (allowed: Parameters<typeof scriptedMayI>[0] = {}) => ({
  toolPolicies: clientsFor(iam).toolPolicies,
  users: clientsFor(iam).users,
  callerPrn: CALLER_PRN,
  iam: WITH_TOOLS,
  mayI: scriptedMayI(allowed),
});
const GRANT = () => ({ restricted: false, names: [], revision: 0n, parentEffective: [] });

describe('loadTeam', () => {
  const params = { org: IDS.orgA, team: IDS.teamA1 };

  it('answers not-found for a non-UUID segment, and calls IAM not at all', async () => {
    iam.setHandlers(world());
    const start = iam.calls.length;
    expect(await loadTeam(deps(), { ...params, team: 'platform' })).toEqual({ kind: 'not-found' });
    expect(await loadTeam(deps(), { ...params, org: 'acme' })).toEqual({ kind: 'not-found' });
    expect(iam.calls.length).toBe(start);
  });

  it('answers not-found when the team belongs to another organization than the URL says', async () => {
    iam.setHandlers(world({ teamOrgPrn: ORG_B }));

    expect(await loadTeam(deps(), params)).toEqual({ kind: 'not-found' });
  });

  it('answers not-found when IAM refuses the URL-built team PRN with prn-mismatch (a wrong [org])', async () => {
    iam.setHandlers({
      ...world(),
      'tenancy.getTeam': () => {
        throw denial({ code: Code.InvalidArgument, reason: 'prn-mismatch', correlationId: 'corr-team-mismatch' });
      },
    });
    const calls = callsSince(iam);

    expect(await loadTeam(deps(), { ...params, org: IDS.orgB })).toEqual({ kind: 'not-found' });
    expect(calls('tenancy.getTeam').map((call) => call.request)).toEqual([expect.objectContaining({ prn: teamPrn(IDS.orgB, IDS.teamA1) })]);
  });

  it('returns the team node for an upper-case UUID', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);

    const loaded = await loadTeam(deps(), { org: IDS.orgA.toUpperCase(), team: IDS.teamA1.toUpperCase() });

    expect(loaded).toEqual({ kind: 'ok', node: TEAM_NODE });
    expect(calls('tenancy.getTeam')[0]?.request).toMatchObject({ prn: TEAM_A1 });
  });

  it('turns a denied GetTeam into an error', async () => {
    iam.setHandlers({
      ...world(),
      'tenancy.getTeam': () => {
        throw denial({ correlationId: 'corr-team' });
      },
    });

    const loaded = await loadTeam(deps(), params);

    if (loaded.kind !== 'error') throw new Error(`expected an error, got ${loaded.kind}`);
    expect(loaded.error.presentation).toBe('forbidden');
    expect(loaded.error.correlationId).toBe('corr-team');
  });

  it('maps the team status to a lifecycle, and UNSPECIFIED to unknown', async () => {
    iam.setHandlers(world({ teamStatus: { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED } }));
    const archived = await loadTeam(deps(), params);
    if (archived.kind !== 'ok') throw new Error(`expected ok, got ${archived.kind}`);
    expect(archived.node.lifecycle).toEqual({ own: 'active', effective: 'archived' });

    iam.setHandlers(world({ teamStatus: {} }));
    const unknown = await loadTeam(deps(), params);
    if (unknown.kind !== 'ok') throw new Error(`expected ok, got ${unknown.kind}`);
    expect(unknown.node.lifecycle).toEqual({ own: 'unknown', effective: 'unknown' });
  });
});

describe('loadTeamOverview', () => {
  it('team_overview_counts_projects_and_members', async () => {
    iam.setHandlers(world({ projectCount: 3 }));
    const calls = callsSince(iam);
    const d = overviewDeps({ ListMemberships: true, RenameTeam: true, ListProjects: true });

    const data = await loadTeamOverview(d, TEAM_NODE);

    expect(data).toEqual({ general: true, members: { shown: true, count: '1 member' }, children: { shown: true, count: '3 projects' }, tools: false });
    expect(d.mayI.asked).toEqual(
      expect.arrayContaining([
        ['RenameTeam', TEAM_A1],
        ['ArchiveTeam', TEAM_A1],
        ['RestoreTeam', TEAM_A1],
        ['ListMemberships', TEAM_A1],
      ]),
    );
    expect(calls('tenancy.listProjects')[0]?.request).toMatchObject({ teamPrn: TEAM_A1, limit: PAGE_SIZE, offset: 0n });
    expect(calls('users.batchGetUsers')).toHaveLength(0);
  });

  it('hides Members without ListMemberships and reads no memberships', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);

    const data = await loadTeamOverview(overviewDeps({ ListProjects: true }), TEAM_NODE);

    expect(data).toEqual({ general: false, members: { shown: false, count: null }, children: { shown: true, count: '1 project' }, tools: false });
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
  });

  it('hides the Projects row, and reads no project list, when the caller can neither list nor create projects', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);
    const d = overviewDeps({ ListProjects: false, CreateProject: false });

    const data = await loadTeamOverview(d, TEAM_NODE);

    expect(data.children).toEqual({ shown: false, count: null });
    expect(d.mayI.asked).toEqual(
      expect.arrayContaining([
        ['ListProjects', TEAM_A1],
        ['CreateProject', TEAM_A1],
      ]),
    );
    expect(calls('tenancy.listProjects')).toHaveLength(0);
  });

  it('shows the Projects row when only CreateProject is allowed', async () => {
    iam.setHandlers(world());
    expect((await loadTeamOverview(overviewDeps({ CreateProject: true }), TEAM_NODE)).children.shown).toBe(true);
  });

  it('shows the Projects row when only ListProjects is allowed', async () => {
    iam.setHandlers(world());
    expect((await loadTeamOverview(overviewDeps({ ListProjects: true }), TEAM_NODE)).children).toEqual({ shown: true, count: '1 project' });
  });

  it('says 50+ projects for a full page, and shows no count when the list is denied', async () => {
    iam.setHandlers(world({ projectCount: PAGE_SIZE }));
    expect((await loadTeamOverview(overviewDeps({ ListProjects: true }), TEAM_NODE)).children).toEqual({ shown: true, count: '50+ projects' });

    iam.setHandlers({
      ...world(),
      'tenancy.listProjects': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });
    expect((await loadTeamOverview(overviewDeps({ ListProjects: true }), TEAM_NODE)).children).toEqual({ shown: true, count: null });
  });

  it('shows General when any one lifecycle action is allowed', async () => {
    iam.setHandlers(world());
    for (const action of ['RenameTeam', 'ArchiveTeam', 'RestoreTeam'] as const) {
      expect((await loadTeamOverview(overviewDeps({ [action]: true }), TEAM_NODE)).general).toBe(true);
    }
  });
});

describe('the Tools tab and row', () => {
  it('team_overview_shows_tools_with_read_tool_grants_and_the_capability', async () => {
    iam.setHandlers(world());
    const d = overviewDeps({ ReadToolGrants: true }, WITH_TOOLS);

    expect((await loadTeamOverview(d, TEAM_NODE)).tools).toBe(true);
    expect(d.mayI.asked).toEqual(expect.arrayContaining([['ReadToolGrants', TEAM_A1]]));
  });

  it('team_overview_hides_tools_without_the_capability_and_asks_nothing', async () => {
    iam.setHandlers(world());
    const d = overviewDeps({ ReadToolGrants: true });

    expect((await loadTeamOverview(d, TEAM_NODE)).tools).toBe(false);
    expect(d.mayI.asked.filter(([action]) => action === 'ReadToolGrants')).toEqual([]);
  });

  it('project_overview_asks_read_tool_grants_at_the_project', async () => {
    iam.setHandlers(world());
    const d = overviewDeps({ ReadToolGrants: true }, WITH_TOOLS);

    expect((await loadProjectOverview(d, PROJECT_NODE)).tools).toBe(true);
    expect(d.mayI.asked).toEqual(expect.arrayContaining([['ReadToolGrants', PROJECT_A1]]));
    expect(d.mayI.asked.filter(([action]) => action === 'ReadToolGrants')).toEqual([['ReadToolGrants', PROJECT_A1]]);
  });

  it('team_tools_checks_manage_at_the_org', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': GRANT });
    const d = toolDeps({ ManageToolGrants: true });

    const view = await loadTeamTools(d, TEAM_NODE);

    expect(d.mayI.asked.filter(([action]) => action === 'ManageToolGrants')).toEqual([['ManageToolGrants', ORG_A]]);
    if (view.kind !== 'ok') throw new Error(`expected ok, got ${view.kind}`);
    expect(view.subject).toEqual({ kind: 'node', prn: TEAM_A1 });
    expect(view.canManage).toBe(true);
  });

  it('team_tools_shows_you_for_the_caller_and_the_name_of_another_user', async () => {
    const OTHER_ADMIN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
    const grantBy = (setBy: string) => () => ({ restricted: true, names: [], revision: 2n, parentEffective: [], setBy });
    iam.setHandlers({ 'toolPolicies.getToolGrant': grantBy(CALLER_PRN) });
    expect(await loadTeamTools(toolDeps({ ManageToolGrants: true }), TEAM_NODE)).toMatchObject({ setByLabel: 'You' });

    const calls = callsSince(iam);
    iam.setHandlers({
      'toolPolicies.getToolGrant': grantBy(OTHER_ADMIN),
      'users.batchGetUsers': (req) => ({ users: req.scopePrn !== TEAM_A1 ? [] : [{ prn: OTHER_ADMIN, email: 'ada.admin@example.test', displayName: 'Ada Admin', status: 'active' }] }),
    });
    const view = await loadTeamTools(toolDeps({ ManageToolGrants: true }), TEAM_NODE);
    expect(view).toMatchObject({ setByLabel: 'Ada Admin' });
    expect(JSON.stringify(view)).not.toContain('ada.admin@example.test');
    expect(calls('users.batchGetUsers').at(-1)?.request).toMatchObject({ scopePrn: TEAM_A1, principalPrns: [OTHER_ADMIN] });
  });

  it('project_tools_checks_manage_at_the_team', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': GRANT });
    const d = toolDeps({ ManageToolGrants: true });

    const view = await loadProjectTools(d, PROJECT_NODE);

    expect(d.mayI.asked.filter(([action]) => action === 'ManageToolGrants')).toEqual([['ManageToolGrants', TEAM_A1]]);
    if (view.kind !== 'ok') throw new Error(`expected ok, got ${view.kind}`);
    expect(view.subject).toEqual({ kind: 'node', prn: PROJECT_A1 });
  });

  it('the_loaders_send_the_node_prn_as_the_grant_subject', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': GRANT });
    const calls = callsSince(iam);

    await loadTeamTools(toolDeps(), TEAM_NODE);
    await loadProjectTools(toolDeps(), PROJECT_NODE);

    const subjects = calls('toolPolicies.getToolGrant').map((call) => (call.request as { subject: { subject: unknown } }).subject.subject);
    expect(subjects).toEqual([
      { case: 'nodePrn', value: TEAM_A1 },
      { case: 'nodePrn', value: PROJECT_A1 },
    ]);
  });

  it('a_project_in_an_archived_team_is_read_only', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': GRANT });
    const inArchivedTeam: ProjectNode = { ...PROJECT_NODE, lifecycle: { own: 'active', effective: 'archived' } };
    const d = toolDeps({ ManageToolGrants: true });

    const view = await loadProjectTools(d, inArchivedTeam);

    expect(d.mayI.asked).toEqual(expect.arrayContaining([['ManageToolGrants', TEAM_A1]]));
    if (view.kind !== 'ok') throw new Error(`expected ok, got ${view.kind}`);
    expect(view.canManage).toBe(false);
  });

  it('an_archived_team_is_read_only', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': GRANT });
    const archived: TeamNode = { ...TEAM_NODE, lifecycle: { own: 'active', effective: 'archived' } };

    const view = await loadTeamTools(toolDeps({ ManageToolGrants: true }), archived);

    if (view.kind !== 'ok') throw new Error(`expected ok, got ${view.kind}`);
    expect(view.canManage).toBe(false);
  });
});

describe('loadTeamAccess', () => {
  const accessDeps = (allowed: Parameters<typeof scriptedMayI>[0] = {}, state: ServiceState = WITH_TOOLS) => ({ iam: state, mayI: scriptedMayI(allowed) });

  it('gives settings for each lifecycle action alone', async () => {
    for (const action of ['RenameTeam', 'ArchiveTeam', 'RestoreTeam'] as const) {
      expect((await loadTeamAccess(accessDeps({ [action]: true }), TEAM_NODE)).settings).toBe(true);
    }
  });

  it('shows the child tab for CreateProject or ListProjects, and lists only for ListProjects', async () => {
    expect((await loadTeamAccess(accessDeps({ CreateProject: true }), TEAM_NODE)).childList).toEqual({ tab: true, list: false });
    expect((await loadTeamAccess(accessDeps({ ListProjects: true }), TEAM_NODE)).childList).toEqual({ tab: true, list: true });
  });

  it('asks the seven questions at the node, and reads no list', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);
    const d = accessDeps();

    expect(await loadTeamAccess(d, TEAM_NODE)).toEqual({ settings: false, members: false, childList: { tab: false, list: false }, tools: false });

    expect(d.mayI.asked).toHaveLength(7);
    expect(d.mayI.asked).toEqual(
      expect.arrayContaining([
        ['RenameTeam', TEAM_A1],
        ['ArchiveTeam', TEAM_A1],
        ['RestoreTeam', TEAM_A1],
        ['ListMemberships', TEAM_A1],
        ['ListProjects', TEAM_A1],
        ['CreateProject', TEAM_A1],
        ['ReadToolGrants', TEAM_A1],
      ]),
    );
    expect(calls('tenancy.listTeams')).toHaveLength(0);
    expect(calls('tenancy.listProjects')).toHaveLength(0);
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
  });

  it('gives the Tools tab for ReadToolGrants with the capability', async () => {
    expect((await loadTeamAccess(accessDeps({ ReadToolGrants: true }), TEAM_NODE)).tools).toBe(true);
  });

  it('gives no Tools tab without the capability, and does not ask', async () => {
    const d = accessDeps({ ReadToolGrants: true }, NO_CEDAR);

    expect((await loadTeamAccess(d, TEAM_NODE)).tools).toBe(false);
    expect(d.mayI.asked.filter(([action]) => action === 'ReadToolGrants')).toEqual([]);
  });
});

describe('loadTeamGeneral', () => {
  it('asks the three lifecycle questions about the team, and follows the answers', async () => {
    const d = scriptedMayI({ RenameTeam: true, ArchiveTeam: false, RestoreTeam: true });

    expect(await loadTeamGeneral({ mayI: d }, TEAM_NODE)).toEqual({ canRename: true, canArchive: false, canRestore: true });
    expect(d.asked).toEqual(
      expect.arrayContaining([
        ['RenameTeam', TEAM_A1],
        ['ArchiveTeam', TEAM_A1],
        ['RestoreTeam', TEAM_A1],
      ]),
    );
  });
});

describe('loadProjectList', () => {
  it('project_list_pages_with_offset', async () => {
    iam.setHandlers(world({ projectCount: PAGE_SIZE }));
    const calls = callsSince(iam);

    const { projects: list, canCreateProject } = await loadProjectList(listDeps({ CreateProject: true }), TEAM_NODE, 100);

    if (!list.ok) throw new Error('expected a project list');
    expect(list.value.offset).toBe(100);
    expect(list.value.nextOffset).toBe(150);
    expect(list.value.rows[0]).toMatchObject({ slug: 'p-0', name: 'Project 0', projectId: '0190a1c3-0000-7000-8000-000000000000', lifecycle: { own: 'active', effective: 'active' } });
    expect(canCreateProject).toBe(true);
    expect(calls('tenancy.listProjects')[0]?.request).toMatchObject({ teamPrn: TEAM_A1, limit: PAGE_SIZE, offset: 100n });
  });

  it('maps the project row statuses to lifecycles, and UNSPECIFIED to unknown', async () => {
    iam.setHandlers(world({ listedStatus: {} }));
    const data = await loadProjectList(listDeps(), TEAM_NODE, 0);
    if (!data.projects.ok) throw new Error('expected a project list');
    expect(data.projects.value.rows.map((row) => row.lifecycle)).toEqual([{ own: 'unknown', effective: 'unknown' }]);
  });

  it('offers no next page for a short page, and keeps the page when the list is denied', async () => {
    iam.setHandlers(world());
    const ok = await loadProjectList(listDeps(), TEAM_NODE, 0);
    if (!ok.projects.ok) throw new Error('expected a project list');
    expect(ok.projects.value.nextOffset).toBeNull();
    expect(ok.canCreateProject).toBe(false);

    iam.setHandlers({
      ...world(),
      'tenancy.listProjects': () => {
        throw denial({ code: Code.PermissionDenied, correlationId: 'corr-projects' });
      },
    });
    const denied = await loadProjectList(listDeps(), TEAM_NODE, 0);
    if (denied.projects.ok) throw new Error('expected a projects error');
    expect(denied.projects.error.correlationId).toBe('corr-projects');
  });
});

describe('loadProject', () => {
  const params = { org: IDS.orgA, team: IDS.teamA1, project: IDS.projectA1 };

  it('answers not-found for a non-UUID segment, and calls IAM not at all', async () => {
    iam.setHandlers(world());
    const start = iam.calls.length;
    expect(await loadProject(deps(), { ...params, project: 'models' })).toEqual({ kind: 'not-found' });
    expect(iam.calls.length).toBe(start);
  });

  it('answers not-found when the project belongs to another team or another organization', async () => {
    iam.setHandlers(world({ projectTeamPrn: teamPrn(IDS.orgA, IDS.teamB1) }));
    expect(await loadProject(deps(), params)).toEqual({ kind: 'not-found' });

    iam.setHandlers(world({ projectOrgPrn: ORG_B }));
    expect(await loadProject(deps(), params)).toEqual({ kind: 'not-found' });
  });

  it("answers not-found for IAM's prn-mismatch on the URL-built project PRN (a wrong [org]), but an error for a denial", async () => {
    iam.setHandlers({
      ...world(),
      'tenancy.getProject': () => {
        throw denial({ code: Code.InvalidArgument, reason: 'prn-mismatch', correlationId: 'corr-project-mismatch' });
      },
    });
    const calls = callsSince(iam);

    expect(await loadProject(deps(), { ...params, org: IDS.orgB })).toEqual({ kind: 'not-found' });
    expect(calls('tenancy.getProject').map((call) => call.request)).toEqual([expect.objectContaining({ prn: projectPrn(IDS.orgB, IDS.projectA1) })]);

    // Only invalid-input becomes a 404: a denied GetProject stays the 403 view.
    iam.setHandlers({
      ...world(),
      'tenancy.getProject': () => {
        throw denial({ correlationId: 'corr-project' });
      },
    });
    const denied = await loadProject(deps(), params);
    if (denied.kind !== 'error') throw new Error(`expected an error, got ${denied.kind}`);
    expect(denied.error.presentation).toBe('forbidden');
    expect(denied.error.correlationId).toBe('corr-project');
  });

  it('returns the project node', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);

    expect(await loadProject(deps(), params)).toEqual({ kind: 'ok', node: PROJECT_NODE });
    expect(calls('tenancy.getProject')[0]?.request).toMatchObject({ prn: PROJECT_A1 });
  });

  it('maps the project status to a lifecycle, and UNSPECIFIED to unknown', async () => {
    iam.setHandlers(world({ projectStatus: { status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED } }));
    const archived = await loadProject(deps(), params);
    if (archived.kind !== 'ok') throw new Error(`expected ok, got ${archived.kind}`);
    expect(archived.node.lifecycle).toEqual({ own: 'archived', effective: 'archived' });

    iam.setHandlers(world({ projectStatus: {} }));
    const unknown = await loadProject(deps(), params);
    if (unknown.kind !== 'ok') throw new Error(`expected ok, got ${unknown.kind}`);
    expect(unknown.node.lifecycle).toEqual({ own: 'unknown', effective: 'unknown' });
  });
});

describe('loadProjectOverview', () => {
  it('project_overview_has_no_children_row', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);
    const d = overviewDeps({ ListMemberships: true, ArchiveProject: true });

    const data = await loadProjectOverview(d, PROJECT_NODE);

    expect(data).toEqual({ general: true, members: { shown: true, count: '1 member' }, children: { shown: false, count: null }, tools: false });
    expect(calls('tenancy.listProjects')).toHaveLength(0);
    expect(d.mayI.asked).toEqual(
      expect.arrayContaining([
        ['RenameProject', PROJECT_A1],
        ['ArchiveProject', PROJECT_A1],
        ['RestoreProject', PROJECT_A1],
        ['ListMemberships', PROJECT_A1],
      ]),
    );
  });

  it('hides General and Members when nothing is allowed, and reads no memberships', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);

    expect(await loadProjectOverview(overviewDeps({}), PROJECT_NODE)).toEqual({ general: false, members: { shown: false, count: null }, children: { shown: false, count: null }, tools: false });
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
  });
});

describe('loadProjectAccess', () => {
  const accessDeps = (allowed: Parameters<typeof scriptedMayI>[0] = {}, state: ServiceState = WITH_TOOLS) => ({ iam: state, mayI: scriptedMayI(allowed) });

  it('gives settings for each lifecycle action alone', async () => {
    for (const action of ['RenameProject', 'ArchiveProject', 'RestoreProject'] as const) {
      expect((await loadProjectAccess(accessDeps({ [action]: true }), PROJECT_NODE)).settings).toBe(true);
    }
  });

  it('asks the five questions at the node, and reads no list', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);
    const d = accessDeps();

    expect(await loadProjectAccess(d, PROJECT_NODE)).toEqual({ settings: false, members: false, childList: { tab: false, list: false }, tools: false });

    expect(d.mayI.asked).toHaveLength(5);
    expect(d.mayI.asked).toEqual(
      expect.arrayContaining([
        ['RenameProject', PROJECT_A1],
        ['ArchiveProject', PROJECT_A1],
        ['RestoreProject', PROJECT_A1],
        ['ListMemberships', PROJECT_A1],
        ['ReadToolGrants', PROJECT_A1],
      ]),
    );
    expect(calls('tenancy.listTeams')).toHaveLength(0);
    expect(calls('tenancy.listProjects')).toHaveLength(0);
    expect(calls('tenancy.listMemberships')).toHaveLength(0);
  });

  it('gives the Tools tab for ReadToolGrants with the capability', async () => {
    expect((await loadProjectAccess(accessDeps({ ReadToolGrants: true }), PROJECT_NODE)).tools).toBe(true);
  });

  it('gives no Tools tab without the capability, and does not ask', async () => {
    const d = accessDeps({ ReadToolGrants: true }, NO_CEDAR);

    expect((await loadProjectAccess(d, PROJECT_NODE)).tools).toBe(false);
    expect(d.mayI.asked.filter(([action]) => action === 'ReadToolGrants')).toEqual([]);
  });
});

describe('loadProjectGeneral', () => {
  it('asks the three lifecycle questions about the project, and follows the answers', async () => {
    const d = scriptedMayI({ RenameProject: false, ArchiveProject: true, RestoreProject: false });

    expect(await loadProjectGeneral({ mayI: d }, PROJECT_NODE)).toEqual({ canRename: false, canArchive: true, canRestore: false });
    expect(d.asked).toEqual(
      expect.arrayContaining([
        ['RenameProject', PROJECT_A1],
        ['ArchiveProject', PROJECT_A1],
        ['RestoreProject', PROJECT_A1],
      ]),
    );
  });
});

describe('createProject', () => {
  it('creates a project under the team from the hidden field', async () => {
    iam.setHandlers({
      'tenancy.createProject': (req: { teamPrn: string; slug: string; name: string }) => ({ project: { prn: PROJECT_A1, teamPrn: req.teamPrn, orgPrn: ORG_A, slug: req.slug, name: req.name } }),
    });
    const calls = callsSince(iam);

    expect(await createProject({ tenancy: clientsFor(iam).tenancy }, { teamPrn: TEAM_A1, slug: 'models', name: 'Models' })).toEqual({ ok: true });
    expect(calls('tenancy.createProject').map((call) => call.request)).toEqual([expect.objectContaining({ teamPrn: TEAM_A1, slug: 'models', name: 'Models' })]);
  });

  it("returns IAM's 403 with the correlation id", async () => {
    iam.setHandlers({
      'tenancy.createProject': () => {
        throw denial({ correlationId: 'corr-create-project' });
      },
    });

    const result = await createProject({ tenancy: clientsFor(iam).tenancy }, { teamPrn: TEAM_A1, slug: 'models', name: 'Models' });

    if (result.ok) throw new Error('expected a denial');
    expect(result.error.correlationId).toBe('corr-create-project');
  });

  // The same defect as minor 11's orgPrn, one directory down: teamPrn had no .trim() either.
  it('trims the parent PRN, and refuses one that is only whitespace', () => {
    expect(createProjectForm.safeParse({ teamPrn: ` ${TEAM_A1} `, slug: 'a', name: 'A' }).data?.teamPrn).toBe(TEAM_A1);
    expect(createProjectForm.safeParse({ teamPrn: '  ', slug: 'a', name: 'A' }).success).toBe(false);
  });
});
