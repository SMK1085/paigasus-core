// SPDX-License-Identifier: Apache-2.0
//
// The usage answers the e2e tier scripts (SMA-1149). The points come from `since` and `until` of the
// request, so a row does not depend on the date of the run.
import { Code } from '@connectrpc/connect';
import { usageError, type FakeUsageHandlers } from '@paigasus/console-core/testing';
import { UsageVisibility } from '@paigasus/sdk/usage/types';
import { ORG_PRN, SEEDED_KEY_ID, SEEDED_KEY_PREFIX, SEEDED_SA_NAME } from './world';

export type UsageWorldOptions = {
  /** true: the view of a member. A scope that is not an organization is denied, as the gateway does. */
  readonly own?: boolean;
  /** Each other scope is denied. */
  readonly onlyScope?: string;
  /** true: the call for the filter lists fails as for a store that is not available. */
  readonly facetsFail?: boolean;
};

const TOTALS = { requests: 12n, succeeded: 10n, upstreamErrors: 1n, refused: 1n, inputTokens: 1_200n, outputTokens: 300n };

export function usageHandlers(options: UsageWorldOptions = {}): FakeUsageHandlers {
  const check = (scopePrn: string): void => {
    const denied = (options.own === true && scopePrn !== ORG_PRN) || (options.onlyScope !== undefined && scopePrn !== options.onlyScope);
    if (denied) throw usageError(Code.PermissionDenied, 'forbidden');
  };
  return {
    getUsageReport: (request) => {
      check(request.scopePrn);
      const last = { seconds: (request.until?.seconds ?? 0n) - 3_600n, nanos: 0 };
      return {
        visibility: options.own === true ? UsageVisibility.OWN : UsageVisibility.SCOPE,
        totals: TOTALS,
        series: [
          { start: request.since, totals: TOTALS },
          // The last hour of the range is a bucket start for an hour range only. A day range takes
          // the first point alone.
          ...((request.until?.seconds ?? 0n) - (request.since?.seconds ?? 0n) <= 86_400n ? [{ start: last, totals: TOTALS }] : []),
        ],
        breakdowns: request.breakdowns.map((dimension) => ({ dimension, rows: [{ id: SEEDED_KEY_ID, name: SEEDED_SA_NAME, keyPrefix: SEEDED_KEY_PREFIX, totals: TOTALS }] })),
      };
    },
    listUsageFacets: (request) => {
      check(request.scopePrn);
      if (options.facetsFail === true) throw usageError(Code.Unavailable, 'store-unavailable');
      return { visibility: options.own === true ? UsageVisibility.OWN : UsageVisibility.SCOPE, models: [{ id: 'm1', name: 'e2e-model' }] };
    },
  };
}
