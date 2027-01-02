// SPDX-License-Identifier: Apache-2.0
//
// The answer of GetUsageReport as plain data (SMA-1149). No bigint and no message object is in the
// result, so a part of it can go to a client component. Money stays decimal text.
import { UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';
import type { GetUsageReportResponse, UsageBreakdown, UsageLosses, UsagePoint, UsageTotals } from '@paigasus/sdk/usage';
import { formatCount } from './format';
import type { UsageRange } from './query';

export type TotalsView = {
  readonly requests: number;
  readonly succeeded: number;
  readonly failed: number;
  readonly refused: number;
  readonly cancelled: number;
  readonly input: number;
  readonly output: number;
  readonly cacheRead: number;
  readonly cacheWrite: number;
  readonly tokens: number;
  readonly costUsd: string | null;
  readonly estimatedCostUsd: string | null;
  readonly priced: number;
  readonly noPrice: number;
  readonly estimated: number;
};

export type BreakdownKind = 'model' | 'key' | 'team' | 'project' | 'principal';

export type BreakdownRowView = {
  readonly rowId: string;
  readonly id: string;
  readonly name: string;
  readonly keyPrefix: string;
  readonly mark: 'service account' | null;
  readonly other: boolean;
  readonly totals: TotalsView;
};

export type PointView = { readonly at: string; readonly totals: TotalsView };

export type ReportView = {
  readonly visibility: 'scope' | 'own';
  readonly totals: TotalsView;
  readonly points: readonly PointView[];
  readonly breakdowns: Readonly<Partial<Record<BreakdownKind, readonly BreakdownRowView[]>>>;
  readonly loss: string | null;
  readonly excludedSystem: number;
};

const STEP = { hour: 3_600_000, day: 86_400_000 } as const;

const KINDS: ReadonlyMap<UsageDimension, BreakdownKind> = new Map([
  [UsageDimension.MODEL, 'model'],
  [UsageDimension.API_KEY, 'key'],
  [UsageDimension.TEAM, 'team'],
  [UsageDimension.PROJECT, 'project'],
  [UsageDimension.PRINCIPAL, 'principal'],
]);

export const UNKNOWN: Readonly<Record<BreakdownKind, string>> = { model: 'Unknown model', key: 'No API key', team: 'No team', project: 'No project', principal: 'No user' };

/** The exact sum of two decimal texts. Null means "no price", not zero. */
function addDecimals(left: string | null, right: string | null): string | null {
  if (left === null) return right;
  if (right === null) return left;
  const split = (value: string): [string, string] => {
    const [whole = '0', fraction = ''] = value.split('.');
    return [whole, fraction];
  };
  const [leftWhole, leftFraction] = split(left);
  const [rightWhole, rightFraction] = split(right);
  const places = Math.max(leftFraction.length, rightFraction.length);
  const scaled = (whole: string, fraction: string): bigint => BigInt(`${whole}${fraction.padEnd(places, '0')}`);
  const sum = (scaled(leftWhole, leftFraction) + scaled(rightWhole, rightFraction)).toString().padStart(places + 1, '0');
  return places === 0 ? sum : `${sum.slice(0, -places)}.${sum.slice(-places)}`;
}

function totalsView(totals: UsageTotals | undefined): TotalsView {
  const count = (value: bigint | undefined): number => Number(value ?? 0n);
  const input = count(totals?.inputTokens);
  const output = count(totals?.outputTokens);
  const cacheRead = count(totals?.cacheReadTokens);
  const cacheWrite = count(totals?.cacheWriteTokens);
  return {
    requests: count(totals?.requests),
    succeeded: count(totals?.succeeded),
    failed: count(totals?.upstreamErrors) + count(totals?.gatewayErrors),
    refused: count(totals?.refused),
    cancelled: count(totals?.cancelled),
    input,
    output,
    cacheRead,
    cacheWrite,
    tokens: input + output + cacheRead + cacheWrite,
    costUsd: totals?.costUsd ?? null,
    estimatedCostUsd: totals?.estimatedCostUsd ?? null,
    priced: count(totals?.pricedRequests),
    noPrice: count(totals?.noPriceRequests),
    estimated: count(totals?.estimatedRequests),
  };
}

function addTotals(left: TotalsView, right: TotalsView): TotalsView {
  return {
    requests: left.requests + right.requests,
    succeeded: left.succeeded + right.succeeded,
    failed: left.failed + right.failed,
    refused: left.refused + right.refused,
    cancelled: left.cancelled + right.cancelled,
    input: left.input + right.input,
    output: left.output + right.output,
    cacheRead: left.cacheRead + right.cacheRead,
    cacheWrite: left.cacheWrite + right.cacheWrite,
    tokens: left.tokens + right.tokens,
    costUsd: addDecimals(left.costUsd, right.costUsd),
    estimatedCostUsd: addDecimals(left.estimatedCostUsd, right.estimatedCostUsd),
    priced: left.priced + right.priced,
    noPrice: left.noPrice + right.noPrice,
    estimated: left.estimated + right.estimated,
  };
}

/**
 * One point for each bucket from `since` to `until` (D2). A start moves down to its bucket, two
 * points of one bucket add up, and a point outside the range or with no start is dropped.
 */
export function completePoints(series: readonly UsagePoint[], range: UsageRange): readonly PointView[] {
  const step = STEP[range.bucket];
  const buckets = new Map<number, TotalsView>();
  for (let at = range.since.getTime(); at < range.until.getTime(); at += step) buckets.set(at, totalsView(undefined));
  for (const point of series) {
    if (point.start === undefined) continue;
    const at = Math.floor((Number(point.start.seconds) * 1000 + Math.floor(point.start.nanos / 1_000_000)) / step) * step;
    const sum = buckets.get(at);
    if (sum !== undefined) buckets.set(at, addTotals(sum, totalsView(point.totals)));
  }
  return [...buckets].map(([at, totals]) => ({ at: new Date(at).toISOString(), totals }));
}

/**
 * A model row with no id keeps its name: a row of the tool policy judge has one (R26). The name of a
 * key comes from its principal, and a judge record has none, so such a row shows the key prefix
 * (SMA-1172).
 */
function rowName(kind: BreakdownKind, id: string, name: string, keyPrefix: string): string {
  if (id === '') return kind === 'model' && name !== '' ? name : UNKNOWN[kind];
  if (name !== '') return name;
  return kind === 'key' && keyPrefix !== '' ? keyPrefix : id;
}

function breakdownRows(breakdown: UsageBreakdown, kind: BreakdownKind): readonly BreakdownRowView[] {
  const rows: BreakdownRowView[] = breakdown.rows.map((row, index) => ({
    // The index makes the key unique, also for two rows with one id.
    rowId: `${String(index)}:${row.id}`,
    id: row.id,
    name: rowName(kind, row.id, row.name, row.keyPrefix),
    keyPrefix: row.keyPrefix,
    // Only a service account has a name in a breakdown by principal (D10).
    mark: kind === 'principal' && row.id !== '' && row.name !== '' ? 'service account' : null,
    other: false,
    totals: totalsView(row.totals),
  }));
  if (breakdown.other !== undefined) {
    rows.push({ rowId: `${String(rows.length)}:other`, id: '', name: 'Other', keyPrefix: '', mark: null, other: true, totals: totalsView(breakdown.other) });
  }
  return rows;
}

export function lossText(losses: UsageLosses | undefined): string | null {
  if (losses?.someMissing !== true) return null;
  const records = Number(losses.records ?? 0n);
  if (records <= 0) return 'Some requests can be missing.';
  const what = records === 1 ? 'request is' : 'requests are';
  return `About ${formatCount(records)} ${what} missing in this period, because the usage store was not available.`;
}

/** An unknown value is the own view, which shows less (D6). */
export function visibilityOf(value: UsageVisibility): 'scope' | 'own' {
  return value === UsageVisibility.SCOPE ? 'scope' : 'own';
}

export function reportView(answer: GetUsageReportResponse, range: UsageRange): ReportView {
  const breakdowns: Partial<Record<BreakdownKind, readonly BreakdownRowView[]>> = {};
  for (const breakdown of answer.breakdowns) {
    const kind = KINDS.get(breakdown.dimension);
    if (kind !== undefined) breakdowns[kind] = breakdownRows(breakdown, kind);
  }
  return {
    visibility: visibilityOf(answer.visibility),
    totals: totalsView(answer.totals),
    points: completePoints(answer.series, range),
    breakdowns,
    loss: lossText(answer.losses),
    excludedSystem: Number(answer.excludedSystemRequests ?? 0n),
  };
}
