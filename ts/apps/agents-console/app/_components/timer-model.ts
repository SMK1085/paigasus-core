// SPDX-License-Identifier: Apache-2.0
//
// The pure rules of the Timers tab: which actions a row offers, and which time lines it shows. No
// React, no server module, so the browser can import it.
import type { AccessView, TimerView } from '../../lib/operator-view';
import { TIMER_COPY } from './timer-copy';

export type TimerAction = 'pause' | 'resume' | 'cancel';

/** An archived agent and an unknown access get no action. Only an active or a paused timer can change. */
export function rowActions(view: TimerView, ctx: { readonly archived: boolean; readonly access: AccessView }): readonly TimerAction[] {
  if (ctx.archived || ctx.access.privateState === 'unknown') return [];
  if (view.status === 'active') return ['pause', 'cancel'];
  if (view.status === 'paused') return ['resume', 'cancel'];
  return [];
}

/** The time lines of a row (spec section 6). Every time text comes ready from `toTimerView`. */
export function timeLines(view: TimerView): readonly string[] {
  const lines: string[] = [];
  const scheduled = view.scheduledAt?.text;
  const next = view.nextFireAt?.text;
  if (view.status === 'active') {
    if (view.backOff && scheduled !== undefined && next !== undefined) lines.push(TIMER_COPY.slotRetry(scheduled, next));
    else if (next !== undefined) lines.push(TIMER_COPY.next(next));
  } else if (view.status === 'paused') {
    if (view.kind === 'schedule') lines.push(TIMER_COPY.pausedSchedule);
    else {
      if (scheduled !== undefined) lines.push(TIMER_COPY.due(scheduled));
      if (view.duePast) lines.push(TIMER_COPY.firesAtOnce);
    }
  } else if (view.status === 'failed') {
    if (scheduled !== undefined) lines.push(TIMER_COPY.due(scheduled));
    lines.push(TIMER_COPY.tried(view.fireAttempts));
  } else if (view.status !== 'done' && view.status !== 'cancelled') {
    return [];
  }
  if (view.kind === 'schedule') {
    lines.push(TIMER_COPY.fired(view.fireCount));
    if (view.zoneFallback) lines.push(TIMER_COPY.zoneFallback);
  }
  return lines;
}
