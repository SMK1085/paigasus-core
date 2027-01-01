// SPDX-License-Identifier: Apache-2.0
//
// The usage answers of the dev stack (SMA-1150). No gateway serves UsageService yet, so these answers
// show each state of the usage pages: a price, no price, an estimate, "Other", a loss, system calls
// that are left out and a long model name. The points come from `since` and `until` of the request.
// Each scope gives the same numbers, and the view is always that of an administrator. A filter other
// than "Calls" changes nothing in a report. The rows of a breakdown obey `breakdown_order`, as at the
// gateway. The single requests and their filters are in dev-usage-records.ts.
import { UsageBreakdownOrder, UsageBucket, UsageCalls, UsageDimension, UsageKind, UsageVisibility } from '@paigasus/proto/usage';
import { devUsageRecords } from './dev-usage-records';
import type { FakeUsageHandlers } from './fake-usage';

const HOUR = 3_600;
const DAY = 24 * HOUR;

type Totals = {
  requests: bigint;
  succeeded: bigint;
  upstreamErrors: bigint;
  refused: bigint;
  inputTokens: bigint;
  outputTokens: bigint;
  cacheReadTokens: bigint;
  pricedRequests: bigint;
  noPriceRequests: bigint;
  estimatedRequests: bigint;
  costUsd?: string;
  estimatedCostUsd?: string;
};

/** Micro dollars as decimal text. */
const usd = (micros: bigint): string => `${String(micros / 1_000_000n)}.${String(micros % 1_000_000n).padStart(6, '0')}`;

/** The micro dollars of one priced request. */
const PRICE = 12_300n;

/** `requests` calls. A part `noPrice` of them have no price. */
function totals(requests: bigint, noPrice: bigint = requests / 8n, price: bigint = PRICE): Totals {
  const priced = requests - noPrice;
  const estimated = priced / 10n;
  return {
    requests,
    succeeded: requests - requests / 20n - requests / 40n,
    upstreamErrors: requests / 20n,
    refused: requests / 40n,
    inputTokens: requests * 900n,
    outputTokens: requests * 210n,
    cacheReadTokens: requests * 100n,
    pricedRequests: priced,
    noPriceRequests: noPrice,
    estimatedRequests: estimated,
    ...(priced === 0n ? {} : { costUsd: usd(priced * price) }),
    ...(estimated === 0n ? {} : { estimatedCostUsd: usd(estimated * price) }),
  };
}

// At most 128 characters, as the gateway allows (SMA-1162).
const LONG_MODEL = `a-very-long-model-name-of-a-local-server/${'quantised-and-fine-tuned-'.repeat(3)}v7`;

type Row = { id: string; name: string; keyPrefix?: string; share: bigint; priced?: boolean; price?: bigint };

/** The rows of each breakdown, each with its share of the requests in percent. */
const ROWS: Readonly<Partial<Record<UsageDimension, readonly Row[]>>> = {
  [UsageDimension.MODEL]: [
    { id: 'm1', name: 'gpt-5.5', share: 55n },
    { id: 'm2', name: LONG_MODEL, share: 20n },
    { id: 'm3', name: 'llama-local', share: 12n, priced: false },
    // Few requests and a high price: the order by cost puts it first.
    { id: 'm4', name: 'gpt-mini-batch', share: 8n, price: PRICE * 20n },
  ],
  [UsageDimension.API_KEY]: [
    { id: '0190a1e5-0000-7000-8000-0000000000b1', name: 'ci-bot', keyPrefix: 'pgs_dev_ci01', share: 40n },
    { id: '0190a1e5-0000-7000-8000-0000000000b2', name: 'batch-worker', keyPrefix: 'pgs_dev_bw02', share: 25n },
  ],
  [UsageDimension.TEAM]: [{ id: '0190a1b2-0000-7000-8000-00000000d003', name: 'Platform Team', share: 65n }],
  [UsageDimension.PROJECT]: [{ id: '0190a1c3-0000-7000-8000-00000000d004', name: 'Inference Gateway', share: 45n }],
  [UsageDimension.PRINCIPAL]: [
    { id: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001', name: '', share: 50n },
    { id: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d002', name: 'ci-bot', share: 30n },
  ],
};

/** The cost of a row in micro dollars, or null when no request of it has a price. */
const costOf = (row: Totals): number | null => (row.costUsd === undefined ? null : Number(row.costUsd));

/** The order of the gateway: by requests, or by cost with the rows with no price last (R21, R30). */
function ordered<T extends { readonly totals: Totals }>(rows: readonly T[], order: UsageBreakdownOrder): T[] {
  const byRequests = (a: T, b: T): number => Number(b.totals.requests - a.totals.requests);
  if (order !== UsageBreakdownOrder.COST) return [...rows].sort(byRequests);
  return [...rows].sort((a, b) => {
    const [left, right] = [costOf(a.totals), costOf(b.totals)];
    if (left === null || right === null) return (left === null ? 1 : 0) - (right === null ? 1 : 0) || byRequests(a, b);
    return right - left || byRequests(a, b);
  });
}

/** The kinds of the answer, for the view of an administrator. */
function kinds(calls: UsageCalls): UsageKind[] {
  if (calls === UsageCalls.SYSTEM) return [UsageKind.JUDGE];
  return calls === UsageCalls.ALL ? [UsageKind.MODEL, UsageKind.JUDGE] : [UsageKind.MODEL];
}

export function devUsageWorld(): FakeUsageHandlers {
  return {
    ...devUsageRecords(),
    getUsageReport: (request) => {
      const calls = request.filter?.calls ?? UsageCalls.USER;
      const since = Number(request.since?.seconds ?? 0n);
      const until = Number(request.until?.seconds ?? 0n);
      const step = until - since <= 2 * DAY ? HOUR : DAY;
      const scale = step === HOUR ? 1 : 12;
      // System calls have no price.
      const of = (requests: bigint, priced = true, price = PRICE): Totals => totals(requests, calls === UsageCalls.SYSTEM || !priced ? requests : requests / 8n, price);
      const counts = Array.from({ length: Math.max(0, Math.ceil((until - since) / step)) }, (_, index) => BigInt((30 + ((index * 17) % 41)) * scale));
      const all = counts.reduce((sum, count) => sum + count, 0n);
      return {
        visibility: UsageVisibility.SCOPE,
        includedKinds: kinds(calls),
        bucket: step === HOUR ? UsageBucket.HOUR : UsageBucket.DAY,
        totals: of(all),
        series: counts.map((count, index) => ({ start: { seconds: BigInt(since + index * step), nanos: 0 }, totals: of(count) })),
        breakdowns: request.breakdowns.map((dimension) => {
          const rows = ROWS[dimension] ?? [];
          const rest = 100n - rows.reduce((sum, row) => sum + row.share, 0n);
          return {
            dimension,
            rows: ordered(
              rows.map((row) => ({ id: row.id, name: row.name, keyPrefix: row.keyPrefix ?? '', totals: of((all * row.share) / 100n, row.priced !== false, row.price) })),
              request.breakdownOrder,
            ),
            other: of((all * rest) / 100n),
          };
        }),
        losses: { someMissing: true, records: 120n },
        ...(calls === UsageCalls.USER ? { excludedSystemRequests: 340n } : {}),
      };
    },
    listUsageFacets: () => ({
      visibility: UsageVisibility.SCOPE,
      models: (ROWS[UsageDimension.MODEL] ?? []).map((row) => ({ id: row.id, name: row.name })),
      apiKeys: (ROWS[UsageDimension.API_KEY] ?? []).map((row) => ({ id: row.id, name: row.name, keyPrefix: row.keyPrefix ?? '' })),
      teams: (ROWS[UsageDimension.TEAM] ?? []).map((row) => ({ id: row.id, name: row.name })),
      projects: (ROWS[UsageDimension.PROJECT] ?? []).map((row) => ({ id: row.id, name: row.name })),
    }),
  };
}
