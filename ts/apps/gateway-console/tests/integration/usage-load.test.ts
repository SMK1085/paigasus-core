// SPDX-License-Identifier: Apache-2.0
//
// The loader of the usage pages (SMA-1149), against the fake UsageService and a real client. Exactly
// one report call and one facets call, and no call at all when the head of the page stops it.
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import { devUsageWorld, startFakeUsage, usageError, type FakeUsage } from '@paigasus/console-core/testing';
import { createUsageClient, disposeTransports } from '@paigasus/sdk/usage';
import { UsageBreakdownOrder, UsageCalls, UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';
import { breakdownsOf, loadUsage, type UsageLoadDeps, type UsageScope } from '../../app/(console)/usage/load';
import { parseUsageQuery } from '../../app/(console)/usage/query';
import { IDS } from './support';
import { FACET_IDS, usageAnswers } from '../support/usage-handlers';

const ORG: UsageScope = { kind: 'organization', orgId: IDS.orgA };
const NOW = new Date('2026-12-31T23:30:00Z');

let usage: FakeUsage;

beforeAll(async () => {
  usage = await startFakeUsage();
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
});

beforeEach(() => {
  usage.calls.length = 0;
  usage.setHandlers(usageAnswers());
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

const deps = (): UsageLoadDeps => ({ state: 'available', client: createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' }), options: {}, now: NOW });

describe('loadUsage', () => {
  it('makes one report call and one facets call', async () => {
    const loaded = await loadUsage(deps(), ORG, { team: IDS.teamA1, model: 'gpt', calls: 'all' });
    expect(loaded.kind).toBe('ok');
    expect(usage.calls.map((call) => [call.method, call.request.scopePrn]).sort()).toEqual([
      ['GetUsageReport', teamPrn(IDS.orgA, IDS.teamA1)],
      ['ListUsageFacets', organizationPrn(IDS.orgA)],
    ]);
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({
      filter: { calls: UsageCalls.ALL, modelName: 'gpt', teamId: IDS.teamA1 },
      breakdowns: [UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.PROJECT],
      breakdownLimit: 0,
      breakdownOrder: UsageBreakdownOrder.REQUESTS,
    });
    expect(usage.calls.find((call) => call.method === 'ListUsageFacets')?.request).toMatchObject({ calls: UsageCalls.ALL });
  });

  it('sends the order that the page asks for', async () => {
    await loadUsage(deps(), ORG, {}, { principals: true, order: UsageBreakdownOrder.COST });
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({ breakdownOrder: UsageBreakdownOrder.COST });
  });

  it('sends the range as UTC seconds and the call options', async () => {
    await loadUsage({ ...deps(), options: { headers: { 'paigasus-correlation-id': 'c-1' } } }, ORG, {});
    const request = usage.calls.find((call) => call.method === 'GetUsageReport')?.request;
    expect(request).toMatchObject({ since: { seconds: BigInt(Date.parse('2026-12-25T00:00:00Z') / 1000) }, until: { seconds: BigInt(Date.parse('2027-01-01T00:00:00Z') / 1000) } });
    expect(usage.calls.map((call) => call.correlationId)).toEqual(['c-1', 'c-1']);
  });

  it('asks for the project when both a team and a project are set', async () => {
    await loadUsage(deps(), ORG, { team: IDS.teamA1, project: IDS.projectA1 });
    const report = usage.calls.find((call) => call.method === 'GetUsageReport')?.request;
    expect(report).toMatchObject({ scopePrn: projectPrn(IDS.orgA, IDS.projectA1), filter: { teamId: IDS.teamA1 }, breakdowns: [UsageDimension.MODEL, UsageDimension.API_KEY] });
  });

  it('asks a node page for its own scope', async () => {
    await loadUsage(deps(), { kind: 'team', orgId: IDS.orgA, teamId: IDS.teamA1 }, {});
    expect(usage.calls.map((call) => call.request.scopePrn)).toEqual([teamPrn(IDS.orgA, IDS.teamA1), teamPrn(IDS.orgA, IDS.teamA1)]);
  });

  it('gives each name one time in the model list, and labels a key with its prefix', async () => {
    const loaded = await loadUsage(deps(), ORG, {});
    expect(loaded).toMatchObject({
      kind: 'ok',
      facets: {
        failed: false,
        models: [{ value: 'gpt', label: 'gpt' }],
        keys: [{ value: FACET_IDS.key, label: 'seeded-bot (pgs_1a2b)' }],
        teams: [{ value: FACET_IDS.team, label: 'Team one' }],
        projects: [{ value: FACET_IDS.project, label: FACET_IDS.project }],
      },
    });
  });

  // SMA-1172. A key of a system call has no account name.
  it('a key with no account name has no empty text in the filter', async () => {
    usage.setHandlers(
      usageAnswers({
        listUsageFacets: () => ({
          visibility: UsageVisibility.SCOPE,
          apiKeys: [
            { id: FACET_IDS.key, name: '', keyPrefix: 'pgs_1a2b' },
            { id: IDS.teamA1, name: '', keyPrefix: '' },
          ],
        }),
      }),
    );
    const loaded = await loadUsage(deps(), ORG, { calls: 'system' });
    if (loaded.kind !== 'ok') throw new Error(loaded.kind);
    expect(loaded.facets.keys).toEqual([
      { value: FACET_IDS.key, label: 'pgs_1a2b' },
      { value: IDS.teamA1, label: IDS.teamA1 },
    ]);
  });

  it.each([
    ['no capability', { state: 'absent' as const }, {}, 'unavailable'],
    ['no address', { client: null }, {}, 'unavailable'],
  ])('makes no usage call for %s', async (_name, change, raw, kind) => {
    expect((await loadUsage({ ...deps(), ...change }, ORG, raw)).kind).toBe(kind);
    expect(usage.calls).toEqual([]);
  });

  it('runs the facets call only for a bad filter, and no report', async () => {
    expect(await loadUsage(deps(), ORG, { team: 'x' })).toMatchObject({ kind: 'refused', facets: { view: 'scope', teams: [{ value: FACET_IDS.team }] } });
    expect(usage.calls.map((call) => [call.method, call.request.scopePrn])).toEqual([['ListUsageFacets', organizationPrn(IDS.orgA)]]);
  });

  it('makes both calls for a degraded discovery state', async () => {
    expect((await loadUsage({ ...deps(), state: 'degraded' }, ORG, {})).kind).toBe('ok');
    expect(usage.calls).toHaveLength(2);
  });

  it.each([
    [Code.PermissionDenied, 'forbidden', 'page-error'],
    [Code.NotFound, 'not-found', 'page-error'],
    [Code.Unauthenticated, 'invalid-token', 'page-error'],
    [Code.Unavailable, 'store-unavailable', 'section-error'],
    [Code.DeadlineExceeded, 'x', 'section-error'],
    [Code.InvalidArgument, 'invalid-query-parameter', 'refused'],
    [Code.Unimplemented, 'x', 'unavailable'],
  ])('maps the code %s (%s) to %s', async (code, reason, kind) => {
    usage.setHandlers(
      usageAnswers({
        getUsageReport: () => {
          throw usageError(code, reason);
        },
      }),
    );
    expect((await loadUsage(deps(), ORG, {})).kind).toBe(kind);
  });

  it('keeps the report when the facets fail, and keeps the selected model in its list', async () => {
    usage.setHandlers(
      usageAnswers({
        listUsageFacets: () => {
          throw usageError(Code.Unavailable, 'store-unavailable');
        },
      }),
    );
    expect(await loadUsage(deps(), ORG, { model: 'gpt' })).toMatchObject({ kind: 'ok', facets: { failed: true, models: [{ value: 'gpt', label: 'gpt' }], keys: [] } });
  });

  it('adds a selected value that is not in its list', async () => {
    const loaded = await loadUsage(deps(), ORG, { team: IDS.teamA1 });
    expect(loaded).toMatchObject({ kind: 'ok', facets: { teams: [{ value: FACET_IDS.team }, { value: IDS.teamA1, label: IDS.teamA1 }] } });
  });
});

// The bar sends each value of a list back in the URL. So the parser must accept each value that the
// data of the dev stack and of the tests gives (SMA-1150).
describe.each([
  ['the dev stack', devUsageWorld()],
  ['the integration tests', usageAnswers()],
])('the filter lists of %s', (_name, handlers) => {
  it('give only values that parseUsageQuery accepts', async () => {
    usage.setHandlers(handlers);
    const loaded = await loadUsage(deps(), ORG, {});
    if (loaded.kind !== 'ok') throw new Error(loaded.kind);
    const { models, keys, teams, projects } = loaded.facets;
    for (const [name, list] of Object.entries({ model: models, key: keys, team: teams, project: projects })) {
      expect(list.length, name).toBeGreaterThan(0);
      for (const { value } of list) expect(parseUsageQuery({ [name]: value }, deps().now), `${name}=${value}`).toMatchObject({ ok: true });
    }
  });
});

describe('breakdownsOf', () => {
  it('has the dimensions of the scope, and adds the principals on request', () => {
    expect(breakdownsOf(ORG, false)).toEqual([UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.TEAM, UsageDimension.PROJECT]);
    expect(breakdownsOf({ kind: 'team', orgId: IDS.orgA, teamId: IDS.teamA1 }, false)).toEqual([UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.PROJECT]);
    expect(breakdownsOf({ kind: 'project', orgId: IDS.orgA, projectId: IDS.projectA1 }, true)).toEqual([UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.PRINCIPAL]);
  });
});
