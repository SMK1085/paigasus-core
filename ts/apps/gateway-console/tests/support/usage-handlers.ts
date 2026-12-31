// SPDX-License-Identifier: Apache-2.0
//
// Scripted answers of the fake UsageService for the integration tests of the usage pages (SMA-1149).
import type { FakeUsageHandlers } from '@paigasus/console-core/testing';
import { UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';

export function usageAnswers(overrides: FakeUsageHandlers = {}): FakeUsageHandlers {
  return {
    getUsageReport: (request) => ({
      visibility: UsageVisibility.SCOPE,
      totals: { requests: 3n, succeeded: 2n, upstreamErrors: 1n, inputTokens: 10n, outputTokens: 5n },
      series: [{ start: request.since, totals: { requests: 3n, succeeded: 2n, upstreamErrors: 1n, inputTokens: 10n, outputTokens: 5n } }],
      breakdowns: request.breakdowns.map((dimension) => ({
        dimension,
        rows: [dimension === UsageDimension.API_KEY ? { id: 'k1', name: 'seeded-bot', keyPrefix: 'pgs_1a2b', totals: { requests: 3n } } : { id: 'row1', name: 'gpt', totals: { requests: 3n } }],
      })),
    }),
    listUsageFacets: () => ({
      visibility: UsageVisibility.SCOPE,
      models: [
        { id: 'm1', name: 'gpt' },
        { id: 'm2', name: 'gpt' },
      ],
      apiKeys: [{ id: 'k1', name: 'seeded-bot', keyPrefix: 'pgs_1a2b' }],
      teams: [{ id: 't1', name: 'Team one' }],
      projects: [{ id: 'p1', name: '' }],
    }),
    ...overrides,
  };
}
