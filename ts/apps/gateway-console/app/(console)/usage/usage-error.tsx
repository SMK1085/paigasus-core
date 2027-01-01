// SPDX-License-Identifier: Apache-2.0
//
// The report of a usage page failed (SMA-1149). SERVER component. The page head and the filter bar
// stay. The text names no service and repeats no message of the gateway. Its caller AWAITS it as a
// function (see error-tail.tsx).
import type { ReactElement } from 'react';
import { SectionErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { errorTail } from '../../_components/error-tail';
import { USAGE_COPY } from './copy';

/**
 * The text of the typed answer (SMA-1158): a rate limit, an IAM outage, a query that took too long
 * (`store-unavailable` with `retryable` false), and a call with no answer. A deadline or a cancel has
 * no reason of the gateway.
 */
function bodyOf(error: PaigasusError, oneRecord: boolean): string {
  if (error.rawReason === 'rate-limited') return USAGE_COPY.rateLimited;
  if (error.rawReason === 'iam-unavailable') return USAGE_COPY.permissionCheck;
  if (error.rawReason === 'store-unavailable' && error.retryable === false) return oneRecord ? USAGE_COPY.recordTooSlow : USAGE_COPY.tooSlow;
  const code = error.transport.kind === 'grpc' ? error.transport.codeName : null;
  if (error.rawReason === null && (code === 'DeadlineExceeded' || code === 'Canceled')) return oneRecord ? USAGE_COPY.recordNoAnswer : USAGE_COPY.noAnswer;
  return error.presentation === 'degraded' ? USAGE_COPY.notAnswering : USAGE_COPY.failed;
}

/**
 * `title` names the page that failed: the Spend page has its own (SMA-1150). `oneRecord`: the page of
 * one record has no time range, so its text does not ask for a shorter one (SMA-1163).
 */
export async function UsageSectionError({ error, title, oneRecord = false }: { readonly error: PaigasusError; readonly title: string; readonly oneRecord?: boolean }): Promise<ReactElement> {
  const body = bodyOf(error, oneRecord);
  return <SectionErrorView presentation={error.presentation} headingLevel={2} title={title} body={body} tail={await errorTail(error)} />;
}
