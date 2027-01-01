// SPDX-License-Identifier: Apache-2.0
//
// The words of the logs pages (SMA-1162). CLIENT-SAFE: no import. Words that the usage pages have too
// are in usage/copy.ts.

export const LOGS_COPY = {
  subtitle: 'Single requests, newest first.',
  userCalls: 'User calls.',
  systemNotIncluded: 'System calls are not included.',
  retention: 'The gateway keeps single requests for a limited time. Older ones can be missing here.',
  badPage: 'This page link is not valid any more.',
  requestId: 'Enter a request ID in the form 00000000-0000-0000-0000-000000000000.',
  newest: 'Newest',
  older: 'Older',
  judge: 'Tool policy judge',
  errorTitle: 'Logs are not available',
  tableLabel: 'Requests',
  pagerLabel: 'Pages of requests',
} as const;

/** The texts of the results, also for the list of the filter bar. */
export const RESULT_TEXT = {
  succeeded: 'Succeeded',
  'upstream-error': 'Upstream error',
  'gateway-error': 'Gateway error',
  cancelled: 'Cancelled',
  refused: 'Refused',
} as const;
