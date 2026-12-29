// SPDX-License-Identifier: Apache-2.0
//
// The numbers of the stat cards on the organization page (SMA-1095). Each number has its own call;
// a failed call gives "No access" or "Not available" on its card only. Without iam.models, or with
// an IAM that is not available, no ModelService call is made.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { organizationPrn, type AnsweringMayI } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam, type FakeIamHandlers, type FakeIamMethod } from '@paigasus/console-core/testing';
import type { ProjectsView, TeamGroup } from '../../app/(console)/orgs/[org]/load';
import { loadOrganizationStats, tenancyStats, type OrganizationStatsDeps } from '../../app/(console)/orgs/[org]/stats';
import { IDS, callsSince, clientsFor, scriptedMayI } from './support';

const ORG = organizationPrn(IDS.orgA);
const ACTIVE_ORG = { prn: ORG, archived: false };
const IAM: ServiceState = {
  state: 'available',
  service: 'iam',
  descriptor: { service: 'iam', version: '1.0.0', capabilities: ['iam.models'] },
  capabilities: ['iam.models'],
};

const rows = (count: number) => Array.from({ length: count }, () => ({}));

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'models.listModels': () => ({ models: rows(3) }),
    'models.listModelCredentials': () => ({ credentials: rows(2) }),
    'serviceAccounts.listServiceAccounts': () => ({ serviceAccounts: rows(1) }),
    ...overrides,
  };
}

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

function deps(over: Partial<OrganizationStatsDeps> = {}): OrganizationStatsDeps {
  const clients = clientsFor(iam);
  return { iam: IAM, mayI: scriptedMayI({ ManageModels: true }), models: clients.models, serviceAccounts: clients.serviceAccounts, ...over };
}

const denied = () => {
  throw denial();
};
const failed = () => {
  throw new ConnectError('down', Code.Unavailable);
};

const number = (value: string) => ({ value, note: null });
const NO_ACCESS = { value: null, note: 'No access' };
const NOT_AVAILABLE = { value: null, note: 'Not available' };

describe('loadOrganizationStats', () => {
  it('counts the models, the vendor keys and the service accounts of the organization', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);

    expect(await loadOrganizationStats(deps(), ACTIVE_ORG)).toEqual({ models: number('3'), vendorKeys: number('2'), serviceAccounts: number('1') });

    expect(calls('models.listModels').map((call) => call.request)).toEqual([expect.objectContaining({ scopePrn: ORG })]);
    expect(calls('models.listModelCredentials').map((call) => call.request)).toEqual([expect.objectContaining({ scopePrn: ORG })]);
    expect(calls('serviceAccounts.listServiceAccounts').map((call) => call.request)).toEqual([expect.objectContaining({ ownerPrn: ORG, limit: 51, offset: 0n })]);
  });

  it.each([
    [0, '0'],
    [1, '1'],
    [50, '50'],
    [51, '50+'],
  ])('shows %i service accounts as "%s"', async (count, shown) => {
    iam.setHandlers(world({ 'serviceAccounts.listServiceAccounts': () => ({ serviceAccounts: rows(count) }) }));
    expect((await loadOrganizationStats(deps(), ACTIVE_ORG)).serviceAccounts).toEqual(number(shown));
  });

  it.each([
    ['models', 'models.listModels'],
    ['vendorKeys', 'models.listModelCredentials'],
    ['serviceAccounts', 'serviceAccounts.listServiceAccounts'],
  ] as const)('says why %s has no number, and keeps the other cards', async (card, method: FakeIamMethod) => {
    iam.setHandlers(world({ [method]: denied }));
    const stats = await loadOrganizationStats(deps(), ACTIVE_ORG);
    expect(stats[card]).toEqual(NO_ACCESS);
    expect(Object.values(stats).filter((stat) => stat?.value !== null)).toHaveLength(2);

    iam.setHandlers(world({ [method]: failed }));
    expect((await loadOrganizationStats(deps(), ACTIVE_ORG))[card]).toEqual(NOT_AVAILABLE);
  });

  it('reads no key for a person without ManageModels: "No access"', async () => {
    iam.setHandlers(world());
    const calls = callsSince(iam);
    expect((await loadOrganizationStats(deps({ mayI: scriptedMayI({}) }), ACTIVE_ORG)).vendorKeys).toEqual(NO_ACCESS);
    expect(calls('models.listModelCredentials')).toHaveLength(0);
  });

  it('reads no key when IAM does not answer the permission question: "Not available"', async () => {
    // mayI itself fails open. Only `answer` decides the key read.
    const silent: AnsweringMayI = Object.assign(() => Promise.resolve(true), { answer: () => Promise.resolve(null) });
    iam.setHandlers(world());
    const calls = callsSince(iam);
    expect((await loadOrganizationStats(deps({ mayI: silent }), ACTIVE_ORG)).vendorKeys).toEqual(NOT_AVAILABLE);
    expect(calls('models.listModelCredentials')).toHaveLength(0);
  });

  it('counts the keys of an archived organization for a person who can restore it', async () => {
    const mayI = scriptedMayI({ RestoreOrganization: true });
    iam.setHandlers(world());
    expect((await loadOrganizationStats(deps({ mayI }), { prn: ORG, archived: true })).vendorKeys).toEqual(number('2'));
    expect(mayI.asked.map(([action]) => action)).toEqual(['ManageModels', 'RestoreOrganization']);
  });

  const NO_MODELS: ServiceState = { ...IAM, capabilities: [] };
  const DEGRADED: ServiceState = { state: 'degraded', service: 'iam', reason: 'timeout', descriptor: null, capabilities: ['iam.models'] };

  it.each([
    ['without iam.models', NO_MODELS, null],
    ['with an IAM that is not available', DEGRADED, NOT_AVAILABLE],
  ])('makes no ModelService call %s', async (_label, state, expected) => {
    const mayI = scriptedMayI({ ManageModels: true });
    iam.setHandlers(world());
    const calls = callsSince(iam);

    const stats = await loadOrganizationStats(deps({ iam: state, mayI }), ACTIVE_ORG);

    expect(stats.models).toEqual(expected);
    expect(stats.vendorKeys).toEqual(expected);
    expect(stats.serviceAccounts).toEqual(number('1'));
    expect(calls('models.listModels')).toHaveLength(0);
    expect(calls('models.listModelCredentials')).toHaveLength(0);
    expect(mayI.asked).toEqual([]);
  });
});

function team(projects: number, moreProjects = false): TeamGroup {
  return { teamId: null, name: 't', moreProjects, projects: Array.from({ length: projects }, () => ({ projectId: null, name: 'p', slug: 'p' })) };
}

function view(teams: readonly TeamGroup[], moreTeams = false): ProjectsView {
  return { kind: 'ok', teams, moreTeams };
}

describe('tenancyStats', () => {
  it.each([
    ['all teams and projects shown', view([team(3), team(1)]), '2', '4'],
    ['more teams', view([team(3), team(1)], true), '2+', '4+'],
    ['more projects in one team', view([team(3, true), team(1)]), '2', '4+'],
    ['no team', view([]), '0', '0'],
  ])('counts %s', (_label, projects, teams, total) => {
    expect(tenancyStats(projects)).toEqual({ teams: number(teams), projects: number(total) });
  });

  it.each([
    ['forbidden', NO_ACCESS],
    ['degraded', NOT_AVAILABLE],
  ])('gives no number on both cards for a %s error', (presentation, stat) => {
    const error = { presentation } as PaigasusError;
    expect(tenancyStats({ kind: 'error', error })).toEqual({ teams: stat, projects: stat });
  });
});
