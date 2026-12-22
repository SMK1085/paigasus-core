// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the two timer actions (SMA-963 PR 2, Task 4). Each host call goes through
// callAgents, after a zod check: the input comes from the browser and can have any shape. A bad shape
// makes no host call and gives `forbidden`.
//
// PRIVACY. A failure result holds no host message, no note and no failure text, and a log line holds
// none of them: callAgents logs the method and the reason only. A `changed` or `ok` result holds the view
// of the answer. The view reads the note and the failure text only for an access that may see them.
import 'server-only';
import { z } from 'zod';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { TimerListFilter, type OperatorServiceClient } from '@paigasus/sdk/agents';
import { callAgents } from '../../../../../../lib/agents';
import { toTimerListView, toTimerView } from '../../../../../../lib/operator-view';
import { PAGE_SIZE, parsePageToken } from '../../../../../../lib/page-token';
import { resultUnknown } from '@paigasus/console-core';
import { inboxField, uuidField } from './commands';
import type { TimerChange, TimerChangeResult, TimerFailure, TimerListResult } from './timer-state';

type Deps = { readonly operator: OperatorServiceClient };

const FORBIDDEN: TimerFailure = { kind: 'forbidden' };

/** The host failure as fixed data. A list never gives `unknown-result`: nothing changed. */
function failureOf(error: PaigasusError, write: boolean): TimerFailure {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  switch (error.reason) {
    case ErrorReason.TIMER_NOT_ACTIVE:
      return { kind: 'not-active' };
    case ErrorReason.AGENT_ARCHIVED:
      return { kind: 'archived' };
    case ErrorReason.NOT_FOUND:
      return { kind: 'not-found' };
    case ErrorReason.FORBIDDEN:
      return FORBIDDEN;
    default:
      break;
  }
  if (error.transport.kind === 'grpc' && error.transport.codeName === 'NotFound') return { kind: 'not-found' };
  if (error.presentation === 'forbidden') return FORBIDDEN;
  return { kind: write && resultUnknown(error) ? 'unknown-result' : 'unavailable', correlationId: error.correlationId };
}

const listInput = z.object({
  inboxPrn: inboxField,
  filter: z.enum(['live', 'failed']),
  pageToken: z.string().transform((value) => parsePageToken(value)),
});
const changeInput = z.object({
  inboxPrn: inboxField,
  timerId: uuidField.transform((value) => value.toLowerCase()),
  change: z.enum(['pause', 'resume', 'cancel']),
});

export async function listTimers(deps: Deps, input: unknown): Promise<TimerListResult> {
  const parsed = listInput.safeParse(input);
  if (!parsed.success) return FORBIDDEN;
  const { inboxPrn, filter, pageToken } = parsed.data;
  const result = await callAgents('ListTimers', () =>
    deps.operator.listTimers({ inboxPrn: inboxPrn.prn, filter: filter === 'failed' ? TimerListFilter.FAILED : TimerListFilter.LIVE, pageSize: PAGE_SIZE, pageToken }),
  );
  if (!result.ok) {
    // The reason is the only sign of a bad token: another InvalidArgument answer is an error.
    if (result.error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
    return failureOf(result.error, false);
  }
  return { kind: 'ok', list: toTimerListView(result.value), nextPageToken: result.value.nextPageToken };
}

export async function changeTimer(deps: Deps, input: unknown): Promise<TimerChangeResult> {
  const parsed = changeInput.safeParse(input);
  if (!parsed.success) return FORBIDDEN;
  const { inboxPrn, timerId, change } = parsed.data;
  const request = { inboxPrn: inboxPrn.prn, timerId };
  const result =
    change === 'pause'
      ? await callAgents('PauseTimer', () => deps.operator.pauseTimer(request))
      : change === 'resume'
        ? await callAgents('ResumeTimer', () => deps.operator.resumeTimer(request))
        : await callAgents('CancelTimer', () => deps.operator.cancelTimer(request));
  if (!result.ok) return failureOf(result.error, true);
  const answer = result.value;
  // The call succeeded, so the host may have stored the change. An answer with no timer, or with
  // the timer of another id, is not usable: the result is unknown, not "did not change".
  if (answer.timer === undefined || answer.timer.timerId !== timerId) return { kind: 'unknown-result', correlationId: null };
  return { kind: 'changed', change: change satisfies TimerChange, timer: toTimerView(answer.timer, answer.access) };
}
