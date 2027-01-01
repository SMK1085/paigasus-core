// SPDX-License-Identifier: Apache-2.0
//
// Plain objects with the fields of the usage messages (SMA-1149). This app has no dependency on
// @bufbuild/protobuf, so a test does not create() a message.
import { CostStatus, UsageBucket, UsageDimension, UsageKind, UsageOutcome, UsageSource, UsageVisibility } from '@paigasus/sdk/usage/types';
import type { GetUsageReportResponse, ListUsageRecordsResponse, UsageBreakdown, UsageLosses, UsagePoint, UsageRecord, UsageTotals } from '@paigasus/sdk/usage';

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

/** One priced call of a service account. A test changes the fields that it needs. */
export function usageRecord(partial: Partial<UsageRecord> = {}): UsageRecord {
  return {
    id: '0190a1e6-0000-7000-8000-000000000001',
    occurredAt: { seconds: BigInt(Date.parse('2026-12-31T10:00:05Z') / 1000), nanos: 0 },
    kind: UsageKind.MODEL,
    parentId: '',
    orgId: '',
    teamId: '',
    projectId: '',
    principalPrn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e7',
    principalName: 'ci-bot',
    apiKeyId: '0190a1e5-0000-7000-8000-0000000000b1',
    keyPrefix: 'pgs_1a2b',
    teamName: '',
    projectName: '',
    modelName: 'gpt',
    endpoint: '',
    stream: false,
    modelId: '',
    modelCredentialId: '',
    provider: '',
    vendorModel: '',
    errorCode: '',
    usageAsked: false,
    requestId: '',
    correlationId: '',
    outcome: UsageOutcome.SUCCEEDED,
    usageSource: UsageSource.REPORTED,
    inputTokens: 100n,
    outputTokens: 40n,
    costStatus: CostStatus.PRICED,
    costUsd: '1.5',
    durationMs: 850n,
    ...partial,
  } as unknown as UsageRecord;
}

export function recordsAnswer(records: readonly UsageRecord[], partial: Partial<ListUsageRecordsResponse> = {}): ListUsageRecordsResponse {
  return { visibility: UsageVisibility.SCOPE, includedKinds: [UsageKind.MODEL], records: [...records], nextPageToken: '', ...partial } as unknown as ListUsageRecordsResponse;
}

export { UsageDimension, UsageVisibility };
