// SPDX-License-Identifier: Apache-2.0
//
// The loader of the logs page (SMA-1162), against the fake UsageService and a real client. One list call
// and one facets call, at the same time, and at most one BatchGetUsers call.
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import { startFakeUsage, usageError, type FakeUsage } from '@paigasus/console-core/testing';
import { createUsageClient, disposeTransports } from '@paigasus/sdk/usage';
import { UsageCalls, UsageKind, UsageOutcome, UsageVisibility } from '@paigasus/sdk/usage/types';
import { loadLogs, type LogsLoad, type LogsLoadDeps } from '../../app/(console)/logs/load';
import type { UsageScope } from '../../app/(console)/usage/load';
import { FACET_IDS, usageAnswers } from '../support/usage-handlers';
import { recordsAnswer, usageRecord } from '../support/usage-answers';
import { IDS } from './support';

const ORG: UsageScope = { kind: 'organization', orgId: IDS.orgA };
const NOW = new Date('2026-12-31T23:30:00Z');
const PERSONS = ['a', 'b', 'c'].map((name) => `prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000000${name}`);
const REQUEST = '0190a1e8-0000-7000-8000-000000000001';

let usage: FakeUsage;
let batchGetUsers = vi.fn();

beforeAll(async () => {
  usage = await startFakeUsage();
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
});

const RECORDS = [usageRecord()];
const list = (answer = recordsAnswer(RECORDS)) => usageAnswers({ listUsageRecords: () => answer });
const person = (index: number) => usageRecord({ id: `r${String(index)}`, principalPrn: PERSONS[index % PERSONS.length] ?? '', principalName: '', apiKeyId: '', keyPrefix: '' });

beforeEach(() => {
  usage.calls.length = 0;
  usage.setHandlers(list());
  batchGetUsers = vi.fn(() => Promise.resolve({ users: PERSONS.map((prn, index) => ({ prn, email: `p${String(index)}@example.test` })) }));
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

const deps = (): LogsLoadDeps => ({
  state: 'available',
  client: createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' }),
  options: {},
  now: NOW,
  users: { batchGetUsers },
});

const listRequest = () => usage.calls.find((call) => call.method === 'ListUsageRecords')?.request;
const methods = () => usage.calls.map((call) => [call.method, call.request.scopePrn]).sort();
const fails = (code: Code, reason: string, metadata: Record<string, string> = {}, retryable?: boolean) =>
  usageAnswers({
    listUsageRecords: () => {
      throw usageError(code, reason, undefined, retryable, metadata);
    },
  });

function ok(load: LogsLoad): Extract<LogsLoad, { kind: 'ok' }> {
  if (load.kind !== 'ok') throw new Error(`not ok: ${load.kind}`);
  return load;
}

describe('loadLogs', () => {
  it('makes one list call and one facets call', async () => {
    const loaded = ok(await loadLogs(deps(), ORG, {}));
    expect(methods()).toEqual([
      ['ListUsageFacets', organizationPrn(IDS.orgA)],
      ['ListUsageRecords', organizationPrn(IDS.orgA)],
    ]);
    expect(listRequest()).toMatchObject({
      pageSize: 50,
      pageToken: '',
      filter: { calls: UsageCalls.USER },
      since: { seconds: BigInt(Date.parse('2026-12-25T00:00:00Z') / 1000) },
      until: { seconds: BigInt(Date.parse('2027-01-01T00:00:00Z') / 1000) },
    });
    expect(loaded).toMatchObject({ visibility: 'scope', nextToken: null, loss: null, rows: [{ model: 'gpt' }], facets: { failed: false } });
    expect(batchGetUsers).not.toHaveBeenCalled();
  });

  it.each([
    ['team', { team: FACET_IDS.team }, { filter: { teamId: FACET_IDS.team } }],
    ['project', { project: FACET_IDS.project }, { filter: { projectId: FACET_IDS.project } }],
    ['API key', { key: FACET_IDS.key }, { filter: { apiKeyId: FACET_IDS.key } }],
    ['model', { model: 'gpt' }, { filter: { modelName: 'gpt' } }],
    ['calls', { calls: 'system' }, { filter: { calls: UsageCalls.SYSTEM } }],
    ['result', { result: 'gateway-error' }, { outcome: UsageOutcome.GATEWAY_ERROR }],
    ['no price', { noprice: '1' }, { onlyNoPrice: true }],
    ['estimated', { estimated: '1' }, { onlyEstimated: true }],
    ['request id', { request: REQUEST }, { requestId: REQUEST }],
    ['request id, typed in upper case with a space', { request: `${REQUEST.toUpperCase()} ` }, { requestId: REQUEST }],
    ['page', { pageToken: 'tok_1' }, { pageToken: 'tok_1' }],
  ])('sends the %s filter', async (_name, raw, request) => {
    await loadLogs(deps(), ORG, raw);
    expect(listRequest()).toMatchObject(request);
  });

  it('links each record in the scope of the list', async () => {
    const id = usageRecord().id;
    expect(ok(await loadLogs(deps(), ORG, {})).rows[0]?.href).toBe(`/gateway/orgs/${IDS.orgA}/logs/${id}`);
    expect(ok(await loadLogs(deps(), ORG, { team: IDS.teamA1 })).rows[0]?.href).toBe(`/gateway/orgs/${IDS.orgA}/teams/${IDS.teamA1}/logs/${id}`);
  });

  it('asks for the project of the query as the scope', async () => {
    const loaded = ok(await loadLogs(deps(), ORG, { project: IDS.projectA1 }));
    expect(listRequest()?.scopePrn).toBe(projectPrn(IDS.orgA, IDS.projectA1));
    expect(loaded.scope).toEqual({ kind: 'project', orgId: IDS.orgA, projectId: IDS.projectA1 });
  });

  it('names all people of the page with one BatchGetUsers call', async () => {
    usage.setHandlers(list(recordsAnswer(Array.from({ length: 50 }, (_, index) => person(index)))));
    const loaded = ok(await loadLogs(deps(), ORG, {}));
    expect(batchGetUsers.mock.calls).toEqual([[{ scopePrn: organizationPrn(IDS.orgA), principalPrns: PERSONS }, { timeoutMs: 2000 }]]);
    expect(loaded.rows[1]?.caller).toEqual({ name: 'p1@example.test', keyPrefix: null });
  });

  it.each([
    ['the own view', recordsAnswer([person(0)], { visibility: UsageVisibility.OWN }), {}],
    ['only service accounts', recordsAnswer(RECORDS), {}],
    ['judge calls', recordsAnswer([usageRecord({ kind: UsageKind.JUDGE, principalName: '', apiKeyId: '' })]), {}],
    ['a team scope', recordsAnswer([person(0)]), { team: IDS.teamA1 }],
  ])('makes no BatchGetUsers call for %s', async (_name, answer, raw) => {
    usage.setHandlers(list(answer));
    await loadLogs(deps(), ORG, raw);
    expect(batchGetUsers).not.toHaveBeenCalled();
  });

  it('keeps the rows when BatchGetUsers fails', async () => {
    usage.setHandlers(list(recordsAnswer([person(0)])));
    batchGetUsers = vi.fn(() => Promise.reject(usageError(Code.PermissionDenied, 'insufficient-permissions')));
    const loaded = ok(await loadLogs(deps(), ORG, {}));
    expect(loaded.rows[0]?.caller?.name).toBe(PERSONS[0]);
  });

  it('gives the token of the next page and the loss text', async () => {
    usage.setHandlers(list(recordsAnswer(RECORDS, { nextPageToken: 'next', losses: { someMissing: true, records: 2n } as never })));
    expect(ok(await loadLogs(deps(), ORG, {}))).toMatchObject({ nextToken: 'next', loss: 'About 2 requests are missing in this period, because the usage store was not available.' });
  });

  it('reads the facets of the scope in a second step when the page scope has only the own view', async () => {
    usage.setHandlers({
      ...list(),
      listUsageFacets: (request) => ({ visibility: request.scopePrn === organizationPrn(IDS.orgA) ? UsageVisibility.OWN : UsageVisibility.SCOPE }),
    });
    await loadLogs(deps(), ORG, { team: IDS.teamA1 });
    expect(usage.calls.map((call) => [call.method, call.request.scopePrn]).slice(2)).toEqual([['ListUsageFacets', teamPrn(IDS.orgA, IDS.teamA1)]]);
    expect(usage.calls).toHaveLength(3);
  });

  it.each([
    ['page_token', true, 'This page link is not valid any more.'],
    ['filter.model_name', false, 'The gateway refused this filter. Change it and try again.'],
  ])('maps a refused %s', async (field, badPage, message) => {
    usage.setHandlers(fails(Code.InvalidArgument, 'usage-request-invalid', { field }, false));
    expect(await loadLogs(deps(), ORG, { pageToken: 'tok' })).toMatchObject({ kind: 'refused', badPage, message });
  });

  it.each([
    ['a bad filter', { result: 'nope' }, false],
    ['a bad page link', { at: 'abc' }, true],
  ])('runs the facets call only for %s', async (_name, raw, badPage) => {
    expect(await loadLogs(deps(), ORG, raw)).toMatchObject({ kind: 'refused', badPage });
    expect(methods()).toEqual([['ListUsageFacets', organizationPrn(IDS.orgA)]]);
  });

  it.each([
    ['a denial', Code.PermissionDenied, 'insufficient-permissions', undefined, 'page-error'],
    ['a gateway with no UsageService', Code.Unimplemented, 'x', undefined, 'unavailable'],
    ['a slow query', Code.Unavailable, 'store-unavailable', false, 'section-error'],
    ['a rate limit', Code.ResourceExhausted, 'rate-limited', true, 'section-error'],
    ['an IAM outage', Code.Unavailable, 'iam-unavailable', true, 'section-error'],
  ])('maps %s', async (_name, code, reason, retryable, kind) => {
    usage.setHandlers(fails(code, reason, {}, retryable));
    expect((await loadLogs(deps(), ORG, {})).kind).toBe(kind);
  });

  it.each([
    ['no capability', { state: 'absent' as const }],
    ['no address', { client: null }],
  ])('makes no call for %s', async (_name, change) => {
    expect((await loadLogs({ ...deps(), ...change }, ORG, {})).kind).toBe('unavailable');
    expect(usage.calls).toEqual([]);
  });
});
