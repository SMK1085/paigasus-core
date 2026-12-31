// SPDX-License-Identifier: Apache-2.0
//
// The usage answers of the dev stack (SMA-1150). No gateway serves UsageService yet, so these answers
// show each state of the usage pages: a price, no price, an estimate, "Other", a loss, system calls
// that are left out and a long model name. The points come from `since` and `until` of the request.
// Each scope gives the same numbers, and the view is always that of an administrator. A filter other
// than "Calls" changes nothing.
import { UsageCalls, UsageDimension, UsageVisibility } from '@paigasus/proto/usage';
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
function totals(requests: bigint, noPrice: bigint = requests / 8n): Totals {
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
    ...(priced === 0n ? {} : { costUsd: usd(priced * PRICE) }),
    ...(estimated === 0n ? {} : { estimatedCostUsd: usd(estimated * PRICE) }),
  };
}

const LONG_MODEL = `a-very-long-model-name-of-a-local-server/${'quantised-and-fine-tuned-'.repeat(6)}v7`;

type Row = { id: string; name: string; keyPrefix?: string; share: bigint; priced?: boolean };

/** The rows of each breakdown, each with its share of the requests in percent. */
const ROWS: Readonly<Partial<Record<UsageDimension, readonly Row[]>>> = {
  [UsageDimension.MODEL]: [
    { id: 'm1', name: 'gpt-5.5', share: 55n },
    { id: 'm2', name: LONG_MODEL, share: 20n },
    { id: 'm3', name: 'llama-local', share: 12n, priced: false },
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

export function devUsageWorld(): FakeUsageHandlers {
  return {
    getUsageReport: (request) => {
      const calls = request.filter?.calls ?? UsageCalls.USER;
      const since = Number(request.since?.seconds ?? 0n);
      const until = Number(request.until?.seconds ?? 0n);
      const step = until - since <= 2 * DAY ? HOUR : DAY;
      const scale = step === HOUR ? 1 : 12;
      // System calls have no price.
      const of = (requests: bigint, priced = true): Totals => totals(requests, calls === UsageCalls.SYSTEM || !priced ? requests : requests / 8n);
      const counts = Array.from({ length: Math.max(0, Math.ceil((until - since) / step)) }, (_, index) => BigInt((30 + ((index * 17) % 41)) * scale));
      const all = counts.reduce((sum, count) => sum + count, 0n);
      return {
        visibility: UsageVisibility.SCOPE,
        totals: of(all),
        series: counts.map((count, index) => ({ start: { seconds: BigInt(since + index * step), nanos: 0 }, totals: of(count) })),
        breakdowns: request.breakdowns.map((dimension) => {
          const rows = ROWS[dimension] ?? [];
          const rest = 100n - rows.reduce((sum, row) => sum + row.share, 0n);
          return {
            dimension,
            rows: rows.map((row) => ({ id: row.id, name: row.name, keyPrefix: row.keyPrefix ?? '', totals: of((all * row.share) / 100n, row.priced !== false) })),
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
