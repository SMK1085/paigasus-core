// SPDX-License-Identifier: Apache-2.0
//
// The grants of a model (SMA-1019 spec § 5.3): the loader of the choices, and the three actions of
// the "Grants" panel against the stateful fake ModelService.
import { Code } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { organizationPrn, projectPrn, teamPrn, type IamClients } from '@paigasus/console-core';
import { denial, modelWorldHandlers, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { ModelProvider, NodeStatus } from '@paigasus/sdk/iam/types';
import { deleteGrantAction, loadGrantPanelAction, putGrantAction } from '../../app/(console)/models/actions';
import { loadGrantPanel } from '../../app/(console)/models/grantees';
import { revalidatedPaths } from '../support/next-cache';
import { IDS, callsSince, clientsFor, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const ORG = organizationPrn(IDS.orgA);
const id = (kind: 'a' | 'b', index: number): string => `0190a1f0-000${kind === 'a' ? '1' : '2'}-7000-8000-${index.toString().padStart(12, '0')}`;
const team = (index: number): string => teamPrn(IDS.orgA, id('a', index));
const project = (index: number): string => projectPrn(IDS.orgA, id('b', index));
const ORG_SCOPE = { kind: 'organization', prn: ORG } as const;

type Status = { status: NodeStatus; effectiveStatus: NodeStatus };
const ACTIVE: Status = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
const ARCHIVED: Status = { status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED };
type TeamNode = Status & { prn: string; name: string };
type ProjectNode = TeamNode & { teamPrn: string };

const teamNode = (index: number, name = `team-${String(index)}`, status = ACTIVE): TeamNode => ({ prn: team(index), name, ...status });
const projectNode = (index: number, teamIndex: number, name = `project-${String(index)}`, status = ACTIVE): ProjectNode => ({ prn: project(index), teamPrn: team(teamIndex), name, ...status });

type Tenancy = IamClients['tenancy'];
type PageRequest = { limit?: number; offset?: bigint };

/** A tenancy double that pages as IAM does, and records each call. */
function tenancyOf(
  teams: readonly TeamNode[],
  projects: readonly ProjectNode[],
  over: { listTeams?: (offset: bigint) => Promise<void>; listProjects?: (teamPrn: string, offset: bigint) => Promise<void>; getTeam?: () => Promise<never> } = {},
) {
  const calls: string[] = [];
  const signals: (AbortSignal | undefined)[] = [];
  let running = 0;
  let most = 0;
  const page = <T>(rows: readonly T[], request: PageRequest): T[] => rows.slice(Number(request.offset ?? 0n), Number(request.offset ?? 0n) + (request.limit ?? 50));
  const tenancy = {
    listTeams: async (request: PageRequest & { orgPrn: string }, options?: { signal?: AbortSignal }) => {
      calls.push('listTeams');
      signals.push(options?.signal);
      // The teams are those of ORG, so a wrong organization gets none.
      await over.listTeams?.(request.offset ?? 0n);
      return { teams: page(request.orgPrn === ORG ? teams : [], request) };
    },
    listProjects: async (request: PageRequest & { teamPrn: string }, options?: { signal?: AbortSignal }) => {
      calls.push('listProjects');
      signals.push(options?.signal);
      running += 1;
      most = Math.max(most, running);
      try {
        await new Promise((resolve) => setImmediate(resolve));
        await over.listProjects?.(request.teamPrn, request.offset ?? 0n);
        return {
          projects: page(
            projects.filter((node) => node.teamPrn === request.teamPrn),
            request,
          ),
        };
      } finally {
        running -= 1;
      }
    },
    getTeam: (request: { prn: string }, options?: { signal?: AbortSignal }) => {
      calls.push('getTeam');
      signals.push(options?.signal);
      return over.getTeam?.() ?? Promise.resolve({ team: teams.find((node) => node.prn === request.prn) });
    },
  } as unknown as Pick<Tenancy, 'listTeams' | 'listProjects' | 'getTeam'>;
  return { tenancy, calls, signals, mostAtOnce: () => most };
}

/** A model with no grant, so these cases see only the choices of the loader. */
const NO_GRANT_MODELS = { listModelGrants: () => Promise.resolve({ grants: [] }) } as unknown as Pick<IamClients['models'], 'listModelGrants'>;

const panelOf = (tenancy: Pick<Tenancy, 'listTeams' | 'listProjects' | 'getTeam'>, scope: { readonly kind?: string; readonly prn: string } = ORG_SCOPE) =>
  loadGrantPanel({ models: NO_GRANT_MODELS, tenancy }, { scopePrn: scope.prn, modelId: 'm1' });

async function loaded(tenancy: Parameters<typeof panelOf>[0], scope?: Parameters<typeof panelOf>[1]) {
  const result = await panelOf(tenancy, scope);
  if (!result.ok) throw new Error('the load failed');
  return { complete: result.complete, choices: result.choices };
}

describe('loadGrantPanel: the choices', () => {
  it('gives the teams of an organization and their projects, each project with its team', async () => {
    const { tenancy } = tenancyOf([teamNode(1, 'Search'), teamNode(2, 'Ads')], [projectNode(1, 1, 'Atlas'), projectNode(2, 2, 'Atlas')]);
    expect(await loaded(tenancy)).toEqual({
      complete: true,
      choices: [
        { prn: team(2), kind: 'team', label: 'Ads' },
        { prn: team(1), kind: 'team', label: 'Search' },
        { prn: project(2), kind: 'project', label: 'Atlas (team Ads)' },
        { prn: project(1), kind: 'project', label: 'Atlas (team Search)' },
      ],
    });
  });

  it('gives only the projects of a team for a team', async () => {
    const { tenancy, calls } = tenancyOf([teamNode(1, 'Search'), teamNode(2, 'Ads')], [projectNode(1, 1, 'Atlas'), projectNode(2, 2, 'Beta')]);
    expect(await loaded(tenancy, { kind: 'team', prn: team(1) })).toEqual({ complete: true, choices: [{ prn: project(1), kind: 'project', label: 'Atlas (team Search)' }] });
    expect(calls).not.toContain('listTeams');
  });

  it('leaves out each archived node', async () => {
    const parentArchived: Status = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED };
    const { tenancy } = tenancyOf(
      [teamNode(1, 'Search'), teamNode(2, 'Old', ARCHIVED)],
      [projectNode(1, 1, 'Atlas'), projectNode(2, 1, 'Gone', ARCHIVED), projectNode(3, 1, 'Under', parentArchived), projectNode(4, 2, 'Lost', parentArchived)],
    );
    expect((await loaded(tenancy)).choices.map((choice) => choice.prn)).toEqual([team(1), project(1)]);
  });

  it('reads each page of a long list', async () => {
    const projects = Array.from({ length: 201 }, (_, index) => projectNode(index, 1));
    const { tenancy } = tenancyOf([teamNode(1)], projects);
    const answer = await loaded(tenancy);
    expect(answer.complete).toBe(true);
    expect(answer.choices).toHaveLength(202);
  });

  it('is complete at exactly 500 nodes', async () => {
    const projects = Array.from({ length: 499 }, (_, index) => projectNode(index, 1));
    const answer = await loaded(tenancyOf([teamNode(1)], projects).tenancy);
    expect(answer.complete).toBe(true);
    expect(answer.choices).toHaveLength(500);
  });

  it('stops at 500 nodes', async () => {
    const projects = Array.from({ length: 700 }, (_, index) => projectNode(index, 1));
    const answer = await loaded(tenancyOf([teamNode(1)], projects).tenancy);
    expect(answer.complete).toBe(false);
    expect(answer.choices).toHaveLength(500);
  });

  it('stops at 100 calls', async () => {
    const teams = Array.from({ length: 150 }, (_, index) => teamNode(index));
    const { tenancy, calls } = tenancyOf(teams, []);
    const answer = await loaded(tenancy);
    expect(answer.complete).toBe(false);
    expect(calls).toHaveLength(100);
    expect(answer.choices).toHaveLength(150);
  });

  it('runs at most 8 calls at the same time', async () => {
    const teams = Array.from({ length: 30 }, (_, index) => teamNode(index));
    const { tenancy, mostAtOnce } = tenancyOf(teams, []);
    await loaded(tenancy);
    expect(mostAtOnce()).toBe(8);
  });

  it('shows the other teams when the list of one team fails', async () => {
    const { tenancy } = tenancyOf([teamNode(1, 'Search'), teamNode(2, 'Ads')], [projectNode(1, 1, 'Atlas'), projectNode(2, 2, 'Beta')], {
      listProjects: (prn) => (prn === team(2) ? Promise.reject(denial()) : Promise.resolve()),
    });
    const answer = await loaded(tenancy);
    expect(answer.complete).toBe(false);
    expect(answer.choices.map((choice) => choice.prn)).toEqual([team(2), team(1), project(1)]);
  });

  it('gives no choice and an incomplete list when the list of the teams fails', async () => {
    const { tenancy } = tenancyOf([], [], { listTeams: () => Promise.reject(denial()) });
    expect(await loaded(tenancy)).toEqual({ complete: false, choices: [] });
  });

  describe('a session that ends during the load of the choices', () => {
    const ended = () => Promise.reject(denial({ code: Code.Unauthenticated, reason: 'invalid-token' }));
    const RELOGIN = { ok: false, error: { presentation: 'relogin' } };
    const many = <T>(node: (index: number) => T): T[] => Array.from({ length: 201 }, (_, index) => node(index));
    const teamScope = { kind: 'team', prn: team(1) };
    const laterProjects = (fail: () => Promise<never>) =>
      tenancyOf(
        [teamNode(1, 'Search')],
        many((index) => projectNode(index, 1)),
        { listProjects: (_prn, offset) => (offset === 0n ? Promise.resolve() : fail()) },
      ).tenancy;
    const laterTeams = (fail: () => Promise<never>) =>
      tenancyOf(
        many((index) => teamNode(index)),
        [],
        { listTeams: (offset) => (offset === 0n ? Promise.resolve() : fail()) },
      ).tenancy;

    it.each([
      ['the projects of a team scope', laterProjects, teamScope],
      ['the teams of an organization', laterTeams, ORG_SCOPE],
    ])('gives relogin from a later page of %s', async (_label, tenancy, scope) => {
      expect(await panelOf(tenancy(ended), scope)).toMatchObject(RELOGIN);
    });

    it.each([
      ['the projects of a team scope', laterProjects, teamScope, 200],
      // The call limit stops the project lists, so only the teams of the first page are choices.
      ['the teams of an organization', laterTeams, ORG_SCOPE, 200],
    ])('keeps the first page when a later page of %s fails for another reason', async (_label, tenancy, scope, count) => {
      const answer = await loaded(
        tenancy(() => Promise.reject(denial())),
        scope,
      );
      expect(answer.complete).toBe(false);
      expect(answer.choices).toHaveLength(count);
    });

    const twoTeams = (fail: () => Promise<never>) =>
      tenancyOf([teamNode(1, 'Search'), teamNode(2, 'Ads')], [projectNode(1, 1, 'Atlas')], {
        listProjects: (prn) => (prn === team(2) ? fail() : Promise.resolve()),
      }).tenancy;

    // Another failure of this read: "shows the other teams when the list of one team fails".
    it('gives relogin from the projects of one team of an organization', async () => {
      expect(await panelOf(twoTeams(ended))).toMatchObject(RELOGIN);
    });

    const noTeam = (getTeam: () => Promise<never>) => tenancyOf([teamNode(1, 'Search')], [projectNode(1, 1, 'Atlas')], { getTeam }).tenancy;

    it('gives relogin from the read of the team in a team scope', async () => {
      expect(await panelOf(noTeam(ended), teamScope)).toMatchObject(RELOGIN);
    });

    it('keeps the list complete, with no team name, when the read of the team fails for another reason', async () => {
      expect(
        await loaded(
          noTeam(() => Promise.reject(denial())),
          teamScope,
        ),
      ).toEqual({ complete: true, choices: [{ prn: project(1), kind: 'project', label: 'Atlas' }] });
    });
  });

  describe('the time limit', () => {
    afterEach(() => {
      vi.useRealTimers();
    });

    it('gives what is loaded after 10 s, and says that the list is not complete', async () => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
      const { tenancy, signals } = tenancyOf([teamNode(1, 'Search'), teamNode(2, 'Ads')], [projectNode(1, 1, 'Atlas')], {
        listProjects: (prn) => (prn === team(2) ? new Promise<void>(() => undefined) : Promise.resolve()),
      });
      let answer: unknown = null;
      const running = panelOf(tenancy).then((result) => {
        answer = result;
      });
      await vi.advanceTimersByTimeAsync(9_999);
      expect(answer).toBeNull();
      // Each call gets the signal, so a transport stops a call that is in flight.
      expect(signals).toHaveLength(3);
      expect(signals.map((signal) => signal?.aborted)).toEqual([false, false, false]);
      await vi.advanceTimersByTimeAsync(1);
      expect(signals.map((signal) => signal?.aborted)).toEqual([true, true, true]);
      await running;
      expect(answer).toMatchObject({ ok: true, complete: false });
      expect((answer as { choices: { prn: string }[] }).choices.map((choice) => choice.prn)).toEqual([team(2), team(1), project(1)]);
    });
  });
});

// ---- The actions ----

const KEY = '0190a1f0-0000-7000-8000-000000000001';
const MODEL = '0190a1f0-0000-7000-8000-000000000002';
const TEAM_MODEL = '0190a1f0-0000-7000-8000-000000000003';
const TEAM_KEY = '0190a1f0-0000-7000-8000-000000000004';
const TEAM_ONE = teamNode(1, 'Search');
const PROJECT_ONE = projectNode(1, 1, 'Atlas');
const ARCHIVED_PROJECT = projectNode(2, 1, 'Gone', ARCHIVED);
let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

function world(grants: readonly string[] = [], over: FakeIamHandlers = {}): void {
  env.iam.setHandlers({
    ...modelWorldHandlers({
      nodes: {
        teams: [{ prn: TEAM_ONE.prn }],
        projects: [
          { prn: PROJECT_ONE.prn, teamPrn: TEAM_ONE.prn },
          { prn: ARCHIVED_PROJECT.prn, teamPrn: TEAM_ONE.prn, archived: true },
        ],
      },
      credentials: [
        { id: KEY, scopePrn: ORG, name: 'main', provider: ModelProvider.ANTHROPIC },
        { id: TEAM_KEY, scopePrn: TEAM_ONE.prn, name: 'team', provider: ModelProvider.ANTHROPIC },
      ],
      models: [
        { id: MODEL, scopePrn: ORG, name: 'claude-main', credentialId: KEY, vendorModel: 'vendor-a' },
        { id: TEAM_MODEL, scopePrn: TEAM_ONE.prn, name: 'team-model', credentialId: TEAM_KEY, vendorModel: 'vendor-a' },
      ],
      grants: grants.map((granteePrn) => ({ modelId: MODEL, granteePrn })),
    }),
    'tenancy.listTeams': (request: { orgPrn: string }) => ({ teams: request.orgPrn === ORG ? [TEAM_ONE] : [] }),
    'tenancy.listProjects': (request: { teamPrn: string }) => ({ projects: request.teamPrn === TEAM_ONE.prn ? [PROJECT_ONE, ARCHIVED_PROJECT] : [] }),
    'tenancy.getTeam': () => ({ team: TEAM_ONE }),
    ...over,
  });
}

beforeEach(() => {
  world();
});

function form(values: Record<string, string>): FormData {
  const data = new FormData();
  for (const [name, value] of Object.entries(values)) data.set(name, value);
  return data;
}

const PAGES = { path: '/orgs', type: 'layout' };
const INPUT = { scopePrn: ORG, modelId: MODEL };

describe('loadGrantPanelAction', () => {
  it('names the grantees, also an archived one, and offers no archived node', async () => {
    world([TEAM_ONE.prn, ARCHIVED_PROJECT.prn]);
    await installSession();
    expect(await loadGrantPanelAction(INPUT)).toEqual({
      ok: true,
      complete: true,
      granted: [
        { prn: TEAM_ONE.prn, kind: 'team', label: 'Search' },
        { prn: ARCHIVED_PROJECT.prn, kind: 'project', label: 'Gone (team Search)' },
      ],
      choices: [
        { prn: TEAM_ONE.prn, kind: 'team', label: 'Search' },
        { prn: PROJECT_ONE.prn, kind: 'project', label: 'Atlas (team Search)' },
      ],
    });
    expect(revalidatedPaths).toEqual([]);
  });

  it('shows the PRN of a grantee that the list does not name', async () => {
    world([PROJECT_ONE.prn], { 'tenancy.listProjects': () => ({ projects: [] }) });
    await installSession();
    expect(await loadGrantPanelAction(INPUT)).toMatchObject({ ok: true, granted: [{ prn: PROJECT_ONE.prn, kind: 'project', label: PROJECT_ONE.prn }] });
  });

  it('gives an error, and no empty list, when the grants of the model do not load', async () => {
    world([TEAM_ONE.prn], {
      'models.listModelGrants': () => {
        throw denial();
      },
    });
    await installSession();
    const answer = await loadGrantPanelAction(INPUT);
    expect(answer).toMatchObject({ ok: false, error: { presentation: 'forbidden', message: 'The request failed.' } });
    expect(answer).not.toHaveProperty('granted');
  });

  it.each([
    ['the teams of an organization', ORG, 'tenancy.listTeams'],
    ['the projects of a team', TEAM_ONE.prn, 'tenancy.listProjects'],
  ])('keeps the grants, by PRN, when %s do not load', async (_label, scopePrn, method) => {
    const modelId = scopePrn === ORG ? MODEL : TEAM_MODEL;
    world([PROJECT_ONE.prn], {
      [method]: () => {
        throw denial();
      },
    });
    await installSession();
    if (modelId === TEAM_MODEL) await putGrantAction(null, form({ modelId, granteePrn: PROJECT_ONE.prn }));
    expect(await loadGrantPanelAction({ scopePrn, modelId })).toEqual({
      ok: true,
      complete: false,
      choices: [],
      granted: [{ prn: PROJECT_ONE.prn, kind: 'project', label: PROJECT_ONE.prn }],
    });
  });

  it('gives an error when the session is refused at the list of the teams', async () => {
    world([TEAM_ONE.prn], {
      'tenancy.listTeams': () => {
        throw denial({ code: Code.Unauthenticated, reason: 'invalid-token' });
      },
    });
    await installSession();
    expect(await loadGrantPanelAction(INPUT)).toMatchObject({ ok: false, error: { presentation: 'relogin' } });
  });

  it.each([
    ['a project scope', { scopePrn: PROJECT_ONE.prn, modelId: MODEL }],
    ['a scope that is no tenancy node', { scopePrn: 'prn:x', modelId: MODEL }],
    ['no model id', { scopePrn: ORG, modelId: '' }],
  ])('refuses %s with no call to IAM', async (_label, input) => {
    await installSession();
    const since = callsSince(env.iam);
    expect(await loadGrantPanelAction(input)).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(since('models.listModelGrants')).toEqual([]);
    expect(since('tenancy.listTeams')).toEqual([]);
  });

  it('refuses an input that is no object', async () => {
    await installSession();
    expect(await loadGrantPanelAction(null as never)).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
  });

  it('answers relogin with no session', async () => {
    expect(await loadGrantPanelAction(INPUT)).toMatchObject({ ok: false, error: { presentation: 'relogin' } });
  });
});

describe('the grant actions', () => {
  const grantsOfModel = async (): Promise<string[]> => {
    const listed = await clientsFor(env.iam).models.listModelGrants({ subject: { case: 'modelId', value: MODEL } });
    return listed.grants.map((grant) => grant.granteePrn);
  };

  it('add and remove a grant, and refresh the settings pages after each', async () => {
    await installSession();
    expect(await putGrantAction(null, form({ modelId: MODEL, granteePrn: `  ${PROJECT_ONE.prn} ` }))).toEqual({ ok: true });
    expect(await grantsOfModel()).toEqual([PROJECT_ONE.prn]);
    expect(await deleteGrantAction(null, form({ modelId: MODEL, granteePrn: PROJECT_ONE.prn }))).toEqual({ ok: true });
    expect(await grantsOfModel()).toEqual([]);
    expect(revalidatedPaths).toEqual([PAGES, PAGES]);
  });

  it('succeed when the grant exists, and when it is already gone', async () => {
    world([PROJECT_ONE.prn]);
    await installSession();
    expect(await putGrantAction(null, form({ modelId: MODEL, granteePrn: PROJECT_ONE.prn }))).toEqual({ ok: true });
    expect(await deleteGrantAction(null, form({ modelId: MODEL, granteePrn: TEAM_ONE.prn }))).toEqual({ ok: true });
  });

  it('give the reason of IAM for a grantee that IAM refuses', async () => {
    await installSession();
    const result = await putGrantAction(null, form({ modelId: TEAM_MODEL, granteePrn: TEAM_ONE.prn }));
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_GRANT_INVALID, message: 'The request failed.' } });
    expect(result).not.toHaveProperty('unknownResult');
  });

  it('say that the result is unknown when no readable answer came back', async () => {
    world([], {
      'models.putModelGrant': () => {
        throw new Error('boom');
      },
    });
    await installSession();
    expect(await putGrantAction(null, form({ modelId: MODEL, granteePrn: TEAM_ONE.prn }))).toMatchObject({ ok: false, unknownResult: true });
    expect(revalidatedPaths).toEqual([PAGES]);
  });

  it.each([
    ['add', putGrantAction],
    ['remove', deleteGrantAction],
  ])('%s refuses a form with a field that is missing, with no refresh', async (_label, action) => {
    await installSession();
    const since = callsSince(env.iam);
    for (const values of [{ modelId: MODEL }, { granteePrn: TEAM_ONE.prn }]) {
      expect(await action(null, form(values as Record<string, string>))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    }
    expect(since('models.putModelGrant')).toEqual([]);
    expect(since('models.deleteModelGrant')).toEqual([]);
    expect(revalidatedPaths).toEqual([]);
  });

  it('answer relogin with no session, with no refresh', async () => {
    for (const action of [putGrantAction, deleteGrantAction]) {
      expect(await action(null, form({ modelId: MODEL, granteePrn: TEAM_ONE.prn }))).toMatchObject({ ok: false, error: { presentation: 'relogin' } });
    }
    expect(revalidatedPaths).toEqual([]);
  });
});
