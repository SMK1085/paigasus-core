// SPDX-License-Identifier: Apache-2.0
//
// The calls of the timer panel. ONE wrapper makes every call safe, as in `memory-calls.ts`: a call that
// throws never reaches the panel as an exception. A change that throws gives `unknown-result`, because
// the host may have stored it before the answer got lost. A list that throws gives `unavailable`.
//
// The panel gets the Server Actions as a prop from the server page. This module only imports their
// types (SMA-976).
import type { changeTimerAction, listTimersAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { TimerChangeInput, TimerChangeResult, TimerFailure, TimerListInput, TimerListResult } from '../(console)/orgs/[org]/inboxes/[inbox]/timer-state';

const LOST_CHANGE: TimerFailure = { kind: 'unknown-result', correlationId: null };
const LOST_LIST: TimerFailure = { kind: 'unavailable', correlationId: null };

async function settle<R>(call: () => Promise<R>, whenThrown: TimerFailure): Promise<R | TimerFailure> {
  try {
    return await call();
  } catch {
    return whenThrown;
  }
}

/** The two Server Actions of the timer panel. */
export type TimerActions = { readonly list: typeof listTimersAction; readonly change: typeof changeTimerAction };

export function timerCalls(actions: TimerActions): {
  readonly listCall: (input: TimerListInput) => Promise<TimerListResult>;
  readonly changeCall: (input: TimerChangeInput) => Promise<TimerChangeResult>;
} {
  return {
    listCall: (input) => settle(() => actions.list(input), LOST_LIST),
    changeCall: (input) => settle(() => actions.change(input), LOST_CHANGE),
  };
}
