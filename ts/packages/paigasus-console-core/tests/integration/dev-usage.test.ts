// SPDX-License-Identifier: Apache-2.0
//
// The usage answers of the dev stack (SMA-1150), asked over real gRPC. They must show each state of the
// usage pages: a price, no price, an estimate, "Other", a loss and a long model name.
import { Code } from '@connectrpc/connect';
import {
  CostStatus,
  createUsageClient,
  disposeTransports,
  UsageBreakdownOrder,
  UsageBucket,
  UsageCalls,
  UsageDimension,
  UsageKind,
  UsageOutcome,
  UsageSource,
  UsageVisibility,
} from '@paigasus/sdk/usage';
import type { UsageRecord } from '@paigasus/sdk/usage';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { devUsageWorld, startFakeUsage, type FakeUsage } from '../../testing/index';

let usage: FakeUsage;

beforeAll(async () => {
  usage = await startFakeUsage({ handlers: devUsageWorld() });
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
});

const at = (text: string): { seconds: bigint; nanos: number } => ({ seconds: BigInt(Date.parse(text) / 1000), nanos: 0 });
const request = { scopePrn: 'prn:x', since: at('2026-12-25T00:00:00Z'), until: at('2027-01-01T00:00:00Z') };
const client = () => createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });

describe('devUsageWorld', () => {
  it('gives one point for each day, with the totals of the points', async () => {
    const answer = await client().getUsageReport({ ...request, breakdowns: [UsageDimension.MODEL] });
    expect(answer.visibility).toBe(UsageVisibility.SCOPE);
    expect(answer.series).toHaveLength(7);
    expect(answer.series.reduce((sum, point) => sum + (point.totals?.requests ?? 0n), 0n)).toBe(answer.totals?.requests);
  });

  it('has each state of the pages', async () => {
    const answer = await client().getUsageReport({ ...request, breakdowns: [UsageDimension.MODEL] });
    const rows = answer.breakdowns[0]?.rows ?? [];
    expect(rows.some((row) => row.totals?.costUsd !== undefined)).toBe(true);
    expect(rows.some((row) => row.totals?.costUsd === undefined && (row.totals?.noPriceRequests ?? 0n) > 0n)).toBe(true);
    expect(rows.some((row) => row.name.length > 100)).toBe(true);
    expect(answer.breakdowns[0]?.other).toBeDefined();
    expect(answer.totals?.estimatedRequests).toBeGreaterThan(0n);
    expect(answer.losses?.someMissing).toBe(true);
    expect(answer.excludedSystemRequests).toBeGreaterThan(0n);
  });

  it('has no price for system calls', async () => {
    const answer = await client().getUsageReport({ ...request, filter: { calls: UsageCalls.SYSTEM } });
    expect(answer.totals?.costUsd).toBeUndefined();
    expect(answer.totals?.noPriceRequests).toBe(answer.totals?.requests);
  });

  // SMA-1172. A judge record has no principal and no model of the registry.
  it('the system report has the judge model only', async () => {
    const breakdowns = [UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.PRINCIPAL];
    const answer = await client().getUsageReport({ ...request, filter: { calls: UsageCalls.SYSTEM }, breakdowns });
    const [model, keys, principals] = answer.breakdowns;
    expect(model?.rows.map((row) => [row.id, row.name])).toEqual([['', 'judge-model']]);
    expect(keys?.rows.length).toBeGreaterThan(0);
    expect(keys?.rows.every((row) => row.id !== '' && row.name === '' && row.keyPrefix !== '')).toBe(true);
    expect(principals?.rows.map((row) => row.id)).toEqual(['']);
    expect(answer.breakdowns.map((breakdown) => breakdown.other)).toEqual([undefined, undefined, undefined]);
    expect(answer.totals?.refused).toBe(0n);
  });

  it('the report of all calls has the user models and the judge model', async () => {
    const answer = await client().getUsageReport({ ...request, filter: { calls: UsageCalls.ALL }, breakdowns: [UsageDimension.MODEL] });
    const names = (answer.breakdowns[0]?.rows ?? []).map((row) => row.name);
    expect(names).toContain('gpt-5.5');
    expect(names).toContain('judge-model');
  });

  it('the filter lists of the system calls have the judge model and keys with no name', async () => {
    const lists = await client().listUsageFacets({ ...request, calls: UsageCalls.SYSTEM });
    expect(lists.models.map((model) => model.name)).toEqual(['judge-model']);
    expect(lists.apiKeys.every((key) => key.name === '' && key.keyPrefix !== '')).toBe(true);
    expect(lists.apiKeys.length).toBeGreaterThan(0);
  });

  it('gives hour points for a range of one day', async () => {
    const answer = await client().getUsageReport({ ...request, since: at('2026-12-31T00:00:00Z') });
    expect(answer.series).toHaveLength(24);
  });

  it('names the kinds and the bucket that the points have', async () => {
    const days = await client().getUsageReport(request);
    expect([days.bucket, days.includedKinds]).toEqual([UsageBucket.DAY, [UsageKind.MODEL]]);
    const hours = await client().getUsageReport({ ...request, since: at('2026-12-31T00:00:00Z'), filter: { calls: UsageCalls.ALL } });
    expect([hours.bucket, hours.includedKinds]).toEqual([UsageBucket.HOUR, [UsageKind.MODEL, UsageKind.JUDGE]]);
  });

  it('obeys the order of the breakdown', async () => {
    const names = async (breakdownOrder: UsageBreakdownOrder) =>
      ((await client().getUsageReport({ ...request, breakdowns: [UsageDimension.MODEL], breakdownOrder })).breakdowns[0]?.rows ?? []).map((row) => row.name.slice(0, 7));
    expect(await names(UsageBreakdownOrder.REQUESTS)).toEqual(['gpt-5.5', 'a-very-', 'llama-l', 'gpt-min']);
    expect(await names(UsageBreakdownOrder.UNSPECIFIED)).toEqual(await names(UsageBreakdownOrder.REQUESTS));
    // The row with no price comes last, also with more requests than a row with a price.
    expect(await names(UsageBreakdownOrder.COST)).toEqual(['gpt-min', 'gpt-5.5', 'a-very-', 'llama-l']);
  });

  it('gives a list for each filter', async () => {
    const lists = await client().listUsageFacets(request);
    expect([lists.models.length, lists.apiKeys.length, lists.teams.length, lists.projects.length].every((count) => count > 0)).toBe(true);
  });
});

describe('devUsageWorld records', () => {
  const NOW_MS = Date.now();
  const stamp = (ms: number): { seconds: bigint; nanos: number } => ({ seconds: BigInt(Math.floor(ms / 1000)), nanos: 0 });
  const week = { scopePrn: 'prn:pgs:iam:::organization/0190a1b2-0000-7000-8000-00000000d001', since: stamp(NOW_MS - 8 * 86_400_000), until: stamp(NOW_MS + 3_600_000) };
  const time = (record: UsageRecord): number => Number(record.occurredAt?.seconds ?? 0n);

  /** Each page of one view, until the last one. */
  async function all(extra: Record<string, unknown> = {}): Promise<readonly UsageRecord[]> {
    const records: UsageRecord[] = [];
    let pageToken = '';
    do {
      const answer = await client().listUsageRecords({ ...week, ...extra, pageToken });
      records.push(...answer.records);
      pageToken = answer.nextPageToken;
    } while (pageToken !== '');
    return records;
  }

  it('gives pages of the asked size, newest first, with no row twice', async () => {
    const first = await client().listUsageRecords({ ...week, pageSize: 50, filter: { calls: UsageCalls.ALL } });
    expect(first.records).toHaveLength(50);
    expect(first.visibility).toBe(UsageVisibility.SCOPE);
    expect(first.losses?.someMissing).toBe(true);
    const records = await all({ filter: { calls: UsageCalls.ALL }, pageSize: 50 });
    expect(records).toHaveLength(120);
    expect(new Set(records.map((record) => record.id)).size).toBe(120);
    expect(records.map(time)).toEqual([...records].map(time).sort((a, b) => b - a));
  });

  it('has each outcome and each cost status, an estimate and a record with no project', async () => {
    const records = await all({ filter: { calls: UsageCalls.ALL } });
    expect(new Set(records.map((record) => record.outcome))).toEqual(
      new Set([UsageOutcome.SUCCEEDED, UsageOutcome.UPSTREAM_ERROR, UsageOutcome.GATEWAY_ERROR, UsageOutcome.CANCELLED, UsageOutcome.REFUSED]),
    );
    expect(new Set(records.map((record) => record.costStatus))).toEqual(new Set([CostStatus.PRICED, CostStatus.NO_PRICE, CostStatus.NO_TOKENS]));
    expect(records.some((record) => record.usageSource === UsageSource.ESTIMATED)).toBe(true);
    expect(records.some((record) => record.projectId === '')).toBe(true);
  });

  it('leaves system calls out by default, and gives a person no team and no project', async () => {
    const records = await all();
    expect(records.every((record) => record.kind === UsageKind.MODEL)).toBe(true);
    const persons = records.filter((record) => record.apiKeyId === '');
    expect(persons.length).toBeGreaterThan(0);
    expect(persons.every((record) => record.teamId === '' && record.projectId === '')).toBe(true);
    const system = await all({ filter: { calls: UsageCalls.SYSTEM } });
    expect(system.length).toBeGreaterThan(0);
    expect(system.every((record) => record.kind === UsageKind.JUDGE)).toBe(true);
  });

  // SMA-1172. A system record has the shape that the gateway writes.
  const system = (): Promise<readonly UsageRecord[]> => all({ filter: { calls: UsageCalls.SYSTEM } });

  it('a system record has the shape of the writer', async () => {
    for (const record of await system()) {
      expect(record).toMatchObject({
        principalPrn: '',
        principalName: '',
        modelId: '',
        modelCredentialId: '',
        errorCode: '',
        provider: 'openai_compatible',
        endpoint: 'chat_completions',
        stream: false,
        usageAsked: false,
        modelName: 'judge-model',
        vendorModel: 'judge-model',
      });
      expect([record.httpStatus, record.firstByteMs, record.credentialGeneration, record.costUsd, record.cacheWriteTokens]).toEqual([undefined, undefined, undefined, undefined, undefined]);
      expect([record.priceInput, record.priceOutput, record.priceCacheRead, record.priceCacheWrite]).toEqual([undefined, undefined, undefined, undefined]);
      expect(record.costStatus).toBe(record.usageSource === UsageSource.NONE ? CostStatus.NO_TOKENS : CostStatus.NO_PRICE);
    }
  });

  it('a system record has the request of its parent', async () => {
    const parents = new Map((await all()).map((record) => [record.id, record]));
    const children = (await system()).filter((record) => record.parentId !== '');
    expect(children.length).toBeGreaterThan(0);
    for (const record of children) {
      const parent = parents.get(record.parentId);
      if (parent === undefined) throw new Error(`no parent ${record.parentId}`);
      const of = (item: UsageRecord): readonly string[] => [item.requestId, item.correlationId, item.teamId, item.teamName, item.projectId, item.projectName, item.apiKeyId, item.keyPrefix];
      expect(of(record)).toEqual(of(parent));
      // The judge call is made while the request runs.
      expect(time(record)).toBeGreaterThanOrEqual(time(parent));
    }
  });

  it('system records have more than one result', async () => {
    const records = await system();
    expect(new Set(records.map((record) => record.outcome))).toEqual(new Set([UsageOutcome.SUCCEEDED, UsageOutcome.GATEWAY_ERROR, UsageOutcome.UPSTREAM_ERROR, UsageOutcome.CANCELLED]));
    expect(records.filter((record) => record.outcome === UsageOutcome.SUCCEEDED).every((record) => (record.inputTokens ?? 0n) > 0n && (record.outputTokens ?? 0n) > 0n)).toBe(true);
    expect(records.filter((record) => record.outcome === UsageOutcome.CANCELLED).every((record) => record.usageSource === UsageSource.ESTIMATED && record.outputTokens === 0n)).toBe(true);
  });

  it('one system record has no parent', async () => {
    // The shape of the screen route of the agent host: a key, and no team and no project.
    const screened = (await system()).filter((record) => record.parentId === '');
    expect(screened).toHaveLength(1);
    expect(screened[0]).toMatchObject({ teamId: '', teamName: '', projectId: '', projectName: '' });
    expect(screened[0]?.apiKeyId).not.toBe('');
    expect(screened[0]?.keyPrefix).not.toBe('');
  });

  it('applies the range, each filter and the scope', async () => {
    const records = await all();
    const [newest] = records;
    if (newest === undefined) throw new Error('no record');
    expect((await all({ until: newest.occurredAt })).map((record) => record.id)).not.toContain(newest.id);
    expect((await all({ filter: { modelName: 'llama-local' } })).every((record) => record.modelName === 'llama-local')).toBe(true);
    expect((await all({ outcome: UsageOutcome.REFUSED })).every((record) => record.outcome === UsageOutcome.REFUSED)).toBe(true);
    expect((await all({ onlyNoPrice: true })).every((record) => record.costStatus === CostStatus.NO_PRICE)).toBe(true);
    expect((await all({ onlyEstimated: true })).every((record) => record.usageSource === UsageSource.ESTIMATED)).toBe(true);
    expect((await all({ requestId: newest.requestId })).map((record) => record.id)).toEqual([newest.id]);
    expect((await all({ filter: { apiKeyId: '0190a1e5-0000-7000-8000-0000000000b2' } })).every((record) => record.principalName === 'batch-worker')).toBe(true);
    const project = await all({ scopePrn: 'prn:pgs:iam::0190a1b2-0000-7000-8000-00000000d001:project/0190a1c3-0000-7000-8000-00000000d004' });
    expect(project.length).toBeGreaterThan(0);
    expect(project.every((record) => record.projectId === '0190a1c3-0000-7000-8000-00000000d004')).toBe(true);
    expect(await all({ filter: { teamId: '0190a1b2-0000-7000-8000-0000000000aa' } })).toEqual([]);
  });

  it('refuses a page token of another view, and a page size over 200', async () => {
    const first = await client().listUsageRecords({ ...week, pageSize: 10 });
    await expect(client().listUsageRecords({ ...week, pageSize: 10, onlyNoPrice: true, pageToken: first.nextPageToken })).rejects.toMatchObject({ code: Code.InvalidArgument });
    await expect(client().listUsageRecords({ ...week, pageToken: 'nonsense' })).rejects.toMatchObject({ code: Code.InvalidArgument });
    await expect(client().listUsageRecords({ ...week, pageSize: 201 })).rejects.toMatchObject({ code: Code.InvalidArgument });
    expect(first.nextPageToken).toMatch(/^[A-Za-z0-9_-]{1,256}$/);
  });

  it('gives one record by its id, and not-found for another id and another scope', async () => {
    const [record] = (await client().listUsageRecords(week)).records;
    if (record === undefined) throw new Error('no record');
    expect((await client().getUsageRecord({ scopePrn: week.scopePrn, id: record.id })).record?.requestId).toBe(record.requestId);
    await expect(client().getUsageRecord({ scopePrn: week.scopePrn, id: 'abc' })).rejects.toMatchObject({ code: Code.NotFound });
    await expect(client().getUsageRecord({ scopePrn: 'prn:pgs:iam::o:project/0190a1c3-0000-7000-8000-0000000000aa', id: record.id })).rejects.toMatchObject({ code: Code.NotFound });
  });

  it('gives a record the fields of the record page, and a cost that agrees with its prices', async () => {
    const records = await all({ filter: { calls: UsageCalls.ALL } });
    const sent = records.filter((record) => record.kind === UsageKind.MODEL && record.outcome === UsageOutcome.SUCCEEDED);
    expect(sent.every((record) => record.provider !== '' && record.vendorModel !== '' && record.modelId !== '' && record.modelCredentialId !== '' && record.firstByteMs !== undefined)).toBe(true);
    expect(records.every((record) => record.endpoint === 'chat_completions')).toBe(true);
    expect(records.some((record) => record.usageAsked && record.outcome === UsageOutcome.UPSTREAM_ERROR)).toBe(true);
    expect(records.filter((record) => record.outcome === UsageOutcome.REFUSED).every((record) => record.errorCode === 'rate-limited')).toBe(true);
    const priced = records.filter((record) => record.costStatus === CostStatus.PRICED);
    for (const record of priced) {
      const parts: readonly (readonly [bigint | undefined, string | undefined])[] = [
        [record.inputTokens, record.priceInput],
        [record.outputTokens, record.priceOutput],
        [record.cacheReadTokens, record.priceCacheRead],
      ];
      expect(parts.every(([tokens, price]) => (tokens ?? 0n) === 0n || price !== undefined)).toBe(true);
      const usd = parts.reduce((sum, [tokens, price]) => sum + (Number(tokens ?? 0n) * Number(price ?? 0)) / 1_000_000, 0);
      expect(Number(record.costUsd)).toBeCloseTo(usd, 9);
    }
    expect(priced.some((record) => Number(record.costUsd) < 0.01)).toBe(true);
  });
});
