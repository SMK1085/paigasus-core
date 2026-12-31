// SPDX-License-Identifier: Apache-2.0
//
// Scripted answers of the fake UsageService for the integration tests of the usage pages (SMA-1149).
import type { FakeUsageHandlers } from '@paigasus/console-core/testing';
import { UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';

// The ids of the filter lists are UUIDs, as the parser of the bar accepts only those.
export const FACET_IDS = { key: '0190a1e5-0000-7000-8000-0000000000b1', team: '0190a1b2-0000-7000-8000-0000000000f1', project: '0190a1c3-0000-7000-8000-0000000000f2' } as const;

export function usageAnswers(overrides: FakeUsageHandlers = {}): FakeUsageHandlers {
  return {
    getUsageReport: (request) => ({
      visibility: UsageVisibility.SCOPE,
      totals: { requests: 3n, succeeded: 2n, upstreamErrors: 1n, inputTokens: 10n, outputTokens: 5n },
      series: [{ start: request.since, totals: { requests: 3n, succeeded: 2n, upstreamErrors: 1n, inputTokens: 10n, outputTokens: 5n } }],
      breakdowns: request.breakdowns.map((dimension) => ({
        dimension,
        rows: [
          dimension === UsageDimension.API_KEY ? { id: FACET_IDS.key, name: 'seeded-bot', keyPrefix: 'pgs_1a2b', totals: { requests: 3n } } : { id: 'row1', name: 'gpt', totals: { requests: 3n } },
        ],
      })),
    }),
    listUsageFacets: () => ({
      visibility: UsageVisibility.SCOPE,
      models: [
        { id: 'm1', name: 'gpt' },
        { id: 'm2', name: 'gpt' },
      ],
      apiKeys: [{ id: FACET_IDS.key, name: 'seeded-bot', keyPrefix: 'pgs_1a2b' }],
      teams: [{ id: FACET_IDS.team, name: 'Team one' }],
      projects: [{ id: FACET_IDS.project, name: '' }],
    }),
    ...overrides,
  };
}
