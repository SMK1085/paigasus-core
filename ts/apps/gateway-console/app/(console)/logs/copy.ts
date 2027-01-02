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
  logs: 'Logs',
  record: 'Request',
  recordErrorTitle: 'The request is not available',
  notFoundTitle: 'Request not found',
  notFoundBody: 'This request does not exist, or it is not in your view. The gateway also removes single requests after a limited time. The Usage page shows totals for longer.',
  partsLabel: 'Parts of the cost',
  you: 'You',
  userCall: 'User call',
  /** The link of a user call to the list of its judge calls (SMA-1174). */
  showJudgeCalls: 'Show the judge calls of this request',
} as const;

/** The notes below the cost of one record. */
export const RECORD_NOTES = {
  noPrice: 'No price. The model had no price when the call ran.',
  /** A call of the tool policy judge has no price by design (SMA-1172). */
  systemNoPrice: 'The operator pays for this call. It has no price here.',
  /** Below the card "Caller": a judge record takes these fields from the call that caused it. */
  systemCaller: 'The key, team and project are those of the call that the judge checked.',
  /** Below the card "References" of a record with a parent. The parent is written at its end, and it can be lost. */
  parent: 'The gateway writes the record of the parent call when that call ends. Before that, and after the gateway removes it, the link shows no request.',
  estimated: 'The gateway estimated the tokens. The server sent no usage numbers.',
  asked: 'The gateway asked for usage numbers. If the server refuses the option, turn it off in Models.',
} as const;

/** The texts of the results, also for the list of the filter bar. */
export const RESULT_TEXT = {
  succeeded: 'Succeeded',
  'upstream-error': 'Upstream error',
  'gateway-error': 'Gateway error',
  cancelled: 'Cancelled',
  refused: 'Refused',
} as const;
