// SPDX-License-Identifier: Apache-2.0
//
// The usage answers of the dev stack (SMA-1150), asked over real gRPC. They must show each state of the
// usage pages: a price, no price, an estimate, "Other", a loss and a long model name.
import { createUsageClient, disposeTransports, UsageBreakdownOrder, UsageBucket, UsageCalls, UsageDimension, UsageKind, UsageVisibility } from '@paigasus/sdk/usage';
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
