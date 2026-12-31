// SPDX-License-Identifier: Apache-2.0
//
// Plain objects with the fields of the usage messages (SMA-1149). This app has no dependency on
// @bufbuild/protobuf, so a test does not create() a message.
import { UsageBucket, UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';
import type { GetUsageReportResponse, UsageBreakdown, UsageLosses, UsagePoint, UsageTotals } from '@paigasus/sdk/usage';

type BreakdownInput = { readonly dimension: UsageDimension; readonly rows?: readonly RowInput[]; readonly other?: Partial<UsageTotals> };
type RowInput = { readonly id?: string; readonly name?: string; readonly keyPrefix?: string; readonly totals?: Partial<UsageTotals> };

export function totals(partial: Partial<UsageTotals> = {}): UsageTotals {
  return {
    requests: 0n,
    succeeded: 0n,
    upstreamErrors: 0n,
    gatewayErrors: 0n,
    cancelled: 0n,
    refused: 0n,
    inputTokens: 0n,
    outputTokens: 0n,
    cacheReadTokens: 0n,
    cacheWriteTokens: 0n,
    pricedRequests: 0n,
    noPriceRequests: 0n,
    estimatedRequests: 0n,
    ...partial,
  } as UsageTotals;
}

export function point(at: string, partial: Partial<UsageTotals> = {}): UsagePoint {
  const ms = Date.parse(at);
  return { start: { seconds: BigInt(Math.floor(ms / 1000)), nanos: (ms % 1000) * 1_000_000 }, totals: totals(partial) } as unknown as UsagePoint;
}

export function breakdown(input: BreakdownInput): UsageBreakdown {
  return {
    dimension: input.dimension,
    rows: (input.rows ?? []).map((row) => ({ id: row.id ?? '', name: row.name ?? '', keyPrefix: row.keyPrefix ?? '', totals: totals(row.totals) })),
    ...(input.other === undefined ? {} : { other: totals(input.other) }),
  } as unknown as UsageBreakdown;
}

export function answer(
  partial: {
    readonly visibility?: UsageVisibility;
    readonly totals?: Partial<UsageTotals>;
    readonly series?: readonly UsagePoint[];
    readonly breakdowns?: readonly BreakdownInput[];
    readonly losses?: Partial<UsageLosses>;
    readonly excludedSystemRequests?: bigint;
  } = {},
): GetUsageReportResponse {
  return {
    visibility: partial.visibility ?? UsageVisibility.SCOPE,
    includedKinds: [],
    bucket: UsageBucket.DAY,
    totals: totals(partial.totals),
    series: [...(partial.series ?? [])],
    breakdowns: (partial.breakdowns ?? []).map(breakdown),
    ...(partial.losses === undefined ? {} : { losses: { someMissing: false, ...partial.losses } }),
    ...(partial.excludedSystemRequests === undefined ? {} : { excludedSystemRequests: partial.excludedSystemRequests }),
  } as unknown as GetUsageReportResponse;
}

export { UsageDimension, UsageVisibility };
