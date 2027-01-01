// SPDX-License-Identifier: Apache-2.0
//
// The usage answers of the dev stack (SMA-1150). No gateway serves UsageService yet, so these answers
// show each state of the usage pages: a price, no price, an estimate, "Other", a loss, system calls
// that are left out and a long model name. The points come from `since` and `until` of the request.
// Each scope gives the same numbers, and the view is always that of an administrator. A filter other
// than "Calls" changes nothing in a report. The rows of a breakdown obey `breakdown_order`, as at the
// gateway. The single requests and their filters are in dev-usage-records.ts. The system calls have the
// shape of the judge records of the gateway (SMA-1172): one judge model with no id, keys with no account
// name, no principal, no price, and no refused call.
import { UsageBreakdownOrder, UsageBucket, UsageCalls, UsageDimension, UsageKind, UsageVisibility } from '@paigasus/proto/usage';
import { devUsageRecords, JUDGE_MODEL } from './dev-usage-records';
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

/** `requests` calls. A part `noPrice` of them have no price. A judge call is never refused. */
function totals(requests: bigint, noPrice: bigint = requests / 8n, price: bigint = PRICE, system = false): Totals {
  const priced = requests - noPrice;
  const estimated = priced / 10n;
  const refused = system ? 0n : requests / 40n;
  return {
    requests,
    succeeded: requests - requests / 20n - refused,
    upstreamErrors: requests / 20n,
    refused,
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

const KEY_1 = '0190a1e5-0000-7000-8000-0000000000b1';
const KEY_2 = '0190a1e5-0000-7000-8000-0000000000b2';
const TEAM = { id: '0190a1b2-0000-7000-8000-00000000d003', name: 'Platform Team' };
const PROJECT = { id: '0190a1c3-0000-7000-8000-00000000d004', name: 'Inference Gateway' };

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
    { id: KEY_1, name: 'ci-bot', keyPrefix: 'pgs_dev_ci01', share: 40n },
    { id: KEY_2, name: 'batch-worker', keyPrefix: 'pgs_dev_bw02', share: 25n },
  ],
  [UsageDimension.TEAM]: [{ ...TEAM, share: 65n }],
  [UsageDimension.PROJECT]: [{ ...PROJECT, share: 45n }],
  [UsageDimension.PRINCIPAL]: [
    { id: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001', name: '', share: 50n },
    { id: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d002', name: 'ci-bot', share: 30n },
  ],
};

/** The judge model has no id, because it is no model of the registry. */
const JUDGE_ROW = { id: '', name: JUDGE_MODEL, priced: false };

/**
 * The rows of the system calls. A key has no name, because the name comes from the principal, and a
 * judge record has none. The calls of a person have no team and no project.
 */
const SYSTEM_ROWS: Readonly<Partial<Record<UsageDimension, readonly Row[]>>> = {
  [UsageDimension.MODEL]: [{ ...JUDGE_ROW, share: 100n }],
  [UsageDimension.API_KEY]: [
    { id: KEY_1, name: '', keyPrefix: 'pgs_dev_ci01', share: 60n },
    { id: KEY_2, name: '', keyPrefix: 'pgs_dev_bw02', share: 40n },
  ],
  [UsageDimension.TEAM]: [
    { ...TEAM, share: 65n },
    { id: '', name: '', share: 35n },
  ],
  [UsageDimension.PROJECT]: [
    { ...PROJECT, share: 45n },
    { id: '', name: '', share: 55n },
  ],
  [UsageDimension.PRINCIPAL]: [{ id: '', name: '', share: 100n }],
};

/** The rows of one breakdown for the choice of calls. */
function rowsOf(calls: UsageCalls, dimension: UsageDimension): readonly Row[] {
  if (calls === UsageCalls.SYSTEM) return SYSTEM_ROWS[dimension] ?? [];
  const rows = ROWS[dimension] ?? [];
  // With all calls, the judge model is one more model. Its share comes from "Other".
  return calls === UsageCalls.ALL && dimension === UsageDimension.MODEL ? [...rows, { ...JUDGE_ROW, share: 3n }] : rows;
}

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
      const system = calls === UsageCalls.SYSTEM;
      const of = (requests: bigint, priced = true, price = PRICE): Totals => totals(requests, system || !priced ? requests : requests / 8n, price, system);
      const counts = Array.from({ length: Math.max(0, Math.ceil((until - since) / step)) }, (_, index) => BigInt((30 + ((index * 17) % 41)) * scale));
      const all = counts.reduce((sum, count) => sum + count, 0n);
      return {
        visibility: UsageVisibility.SCOPE,
        includedKinds: kinds(calls),
        bucket: step === HOUR ? UsageBucket.HOUR : UsageBucket.DAY,
        totals: of(all),
        series: counts.map((count, index) => ({ start: { seconds: BigInt(since + index * step), nanos: 0 }, totals: of(count) })),
        breakdowns: request.breakdowns.map((dimension) => {
          const rows = rowsOf(calls, dimension);
          const rest = 100n - rows.reduce((sum, row) => sum + row.share, 0n);
          return {
            dimension,
            rows: ordered(
              rows.map((row) => ({ id: row.id, name: row.name, keyPrefix: row.keyPrefix ?? '', totals: of((all * row.share) / 100n, row.priced !== false, row.price) })),
              request.breakdownOrder,
            ),
            ...(rest === 0n ? {} : { other: of((all * rest) / 100n) }),
          };
        }),
        losses: { someMissing: true, records: 120n },
        ...(calls === UsageCalls.USER ? { excludedSystemRequests: 340n } : {}),
      };
    },
    listUsageFacets: (request) => {
      // A list holds no value for "no team" or "no project".
      const values = (dimension: UsageDimension): readonly Row[] => rowsOf(request.calls, dimension).filter((row) => row.id !== '' || row.name !== '');
      const plain = (row: Row): { id: string; name: string } => ({ id: row.id, name: row.name });
      return {
        visibility: UsageVisibility.SCOPE,
        models: values(UsageDimension.MODEL).map(plain),
        apiKeys: values(UsageDimension.API_KEY).map((row) => ({ ...plain(row), keyPrefix: row.keyPrefix ?? '' })),
        teams: values(UsageDimension.TEAM).map(plain),
        projects: values(UsageDimension.PROJECT).map(plain),
      };
    },
  };
}
