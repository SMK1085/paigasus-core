// SPDX-License-Identifier: Apache-2.0
//
// The usage answers the e2e tier scripts (SMA-1149). The points come from `since` and `until` of the
// request, so a row does not depend on the date of the run.
import { Code } from '@connectrpc/connect';
import { usageError, type FakeUsageHandlers } from '@paigasus/console-core/testing';
import { CostStatus, UsageCalls, UsageDimension, UsageKind, UsageOutcome, UsageSource, UsageVisibility } from '@paigasus/sdk/usage/types';
import { ORG_PRN, SEEDED_KEY_ID, SEEDED_KEY_PREFIX, SEEDED_SA_NAME } from './world';

export type UsageWorldOptions = {
  /** true: the view of a member. A scope that is not an organization is denied, as the gateway does. */
  readonly own?: boolean;
  /** Each other scope is denied. */
  readonly onlyScope?: string;
  /** true: the call for the filter lists fails as for a store that is not available. */
  readonly facetsFail?: boolean;
  /** true: the report call fails as for a store that is not available. */
  readonly reportFail?: boolean;
};

const TOKENS = { succeeded: 10n, upstreamErrors: 1n, refused: 1n, inputTokens: 1_200n, outputTokens: 300n };
// 12 requests with a price and 42 with none (SMA-1150).
const TOTALS = { ...TOKENS, requests: 54n, costUsd: '3.00', pricedRequests: 12n, noPriceRequests: 42n };
const PRICED = { ...TOKENS, requests: 12n, costUsd: '3.00', pricedRequests: 12n };
const NOT_PRICED = { requests: 42n, succeeded: 42n, noPriceRequests: 42n };
/** The system calls have no price. */
const SYSTEM = { ...TOKENS, requests: 12n, noPriceRequests: 12n };

/** The single requests of the Logs page (SMA-1162). Each fourth one is refused. */
const RECORD_COUNT = 120;

function records(until: bigint, outcome: UsageOutcome) {
  return Array.from({ length: RECORD_COUNT }, (_, index) => ({
    id: `0190a1e6-0000-7000-8000-${String(index).padStart(12, '0')}`,
    // One minute between two records, and each one inside the range of the request.
    occurredAt: { seconds: until - 60n * BigInt(index + 1), nanos: 0 },
    kind: UsageKind.MODEL,
    modelName: `e2e-model-${String(index).padStart(3, '0')}`,
    principalName: SEEDED_SA_NAME,
    apiKeyId: SEEDED_KEY_ID,
    keyPrefix: SEEDED_KEY_PREFIX,
    outcome: index % 4 === 3 ? UsageOutcome.REFUSED : UsageOutcome.SUCCEEDED,
    usageSource: UsageSource.REPORTED,
    inputTokens: 100n,
    outputTokens: 20n,
    costStatus: CostStatus.PRICED,
    costUsd: '0.25',
    durationMs: 850n,
  })).filter((record) => outcome === UsageOutcome.UNSPECIFIED || record.outcome === outcome);
}

export function usageHandlers(options: UsageWorldOptions = {}): FakeUsageHandlers {
  const check = (scopePrn: string): void => {
    const denied = (options.own === true && scopePrn !== ORG_PRN) || (options.onlyScope !== undefined && scopePrn !== options.onlyScope);
    if (denied) throw usageError(Code.PermissionDenied, 'forbidden');
  };
  return {
    getUsageReport: (request) => {
      check(request.scopePrn);
      if (options.reportFail === true) throw usageError(Code.Unavailable, 'store-unavailable');
      const system = request.filter?.calls === UsageCalls.SYSTEM;
      const totals = system ? SYSTEM : TOTALS;
      const last = { seconds: (request.until?.seconds ?? 0n) - 3_600n, nanos: 0 };
      return {
        visibility: options.own === true ? UsageVisibility.OWN : UsageVisibility.SCOPE,
        totals,
        series: [
          { start: request.since, totals },
          // The last hour of the range is a bucket start for an hour range only. A day range takes
          // the first point alone.
          ...((request.until?.seconds ?? 0n) - (request.since?.seconds ?? 0n) <= 86_400n ? [{ start: last, totals }] : []),
        ],
        breakdowns: request.breakdowns.map((dimension) => ({
          dimension,
          rows:
            dimension === UsageDimension.MODEL && !system
              ? [
                  { id: 'm1', name: 'e2e-model', totals: PRICED },
                  { id: 'm2', name: 'e2e-local-model', totals: NOT_PRICED },
                ]
              : [{ id: SEEDED_KEY_ID, name: SEEDED_SA_NAME, keyPrefix: SEEDED_KEY_PREFIX, totals }],
        })),
      };
    },
    listUsageRecords: (request) => {
      check(request.scopePrn);
      const all = records(request.until?.seconds ?? 0n, request.outcome);
      const from = Number(request.pageToken === '' ? '0' : request.pageToken);
      const end = from + request.pageSize;
      return {
        visibility: options.own === true ? UsageVisibility.OWN : UsageVisibility.SCOPE,
        records: all.slice(from, end),
        nextPageToken: end < all.length ? String(end) : '',
      };
    },
    getUsageRecord: (request) => {
      check(request.scopePrn);
      // The gateway gives one answer for each id that it does not give.
      const found = records(BigInt(Math.floor(Date.now() / 1000)), UsageOutcome.UNSPECIFIED).find((record) => record.id === request.id);
      if (found === undefined) throw usageError(Code.NotFound, 'usage-record-not-found');
      return { visibility: options.own === true ? UsageVisibility.OWN : UsageVisibility.SCOPE, record: found };
    },
    listUsageFacets: (request) => {
      check(request.scopePrn);
      if (options.facetsFail === true) throw usageError(Code.Unavailable, 'store-unavailable');
      return { visibility: options.own === true ? UsageVisibility.OWN : UsageVisibility.SCOPE, models: [{ id: 'm1', name: 'e2e-model' }] };
    },
  };
}
