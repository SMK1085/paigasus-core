// SPDX-License-Identifier: Apache-2.0
//
// The words of the usage pages (SMA-1149). CLIENT-SAFE: no import. No text names IAM, and no text
// repeats a message of the gateway.

export const USAGE_COPY = {
  unavailable: 'Usage is not available on this deployment.',
  member: 'You see your own calls. Calls of API keys are not included.',
  subtitle: 'Requests and tokens.',
  spendSubtitle: 'Calculated from the prices in Models. It is not an invoice.',
  empty: 'No requests in this period.',
  noPriceRequests: 'Show the requests with no price',
  removeFilters: 'Remove all filters',
  refused: 'The gateway refused this filter. Change it and try again.',
  listsFailed: 'The filter lists are not available. Try again in a moment.',
  errorTitle: 'Usage is not available',
  spendErrorTitle: 'Spend is not available',
  notAnswering: 'The gateway or its usage store did not answer. Try again in a moment.',
  failed: 'The request failed. Try again.',
  rateLimited: 'Too many usage requests at the same time. Try again in a moment.',
  permissionCheck: 'The permission check did not answer. Try again in a moment.',
  tooSlow: 'The usage query took too long. Use a shorter time range.',
  noAnswer: 'The usage query did not answer in time. Try again, or use a shorter time range.',
  recordTooSlow: 'The usage query took too long. Try again in a moment.',
  recordNoAnswer: 'The usage query did not answer in time. Try again in a moment.',
  cancelled: 'Cancelled requests are not in this chart.',
  estimate: 'A part of this value is an estimate.',
  lastDay: 'The last day is not complete.',
  lastHour: 'The last hour is not complete.',
  userCalls: 'User calls.',
  systemCalls: 'Calls of the tool policy judge. No user asked for them.',
  systemSpend: 'The operator pays for these calls.',
  allCalls: 'User calls and system calls.',
  allSpend: 'System calls have no price and are not in the sum.',
} as const;
