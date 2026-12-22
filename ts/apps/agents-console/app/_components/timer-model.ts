// SPDX-License-Identifier: Apache-2.0
//
// The pure rules of the Timers tab: which actions a row offers, and which time lines it shows. No
// React, no server module, so the browser can import it.
import type { AccessView, TimerStatusName, TimerView } from '../../lib/operator-view';
import type { TimerChange, TimerChangeResult, TimerFailure, TimerListResult } from '../(console)/orgs/[org]/inboxes/[inbox]/timer-state';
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

export type TimerNotice =
  | { readonly kind: 'changed'; readonly change: TimerChange; readonly status: TimerStatusName }
  | { readonly kind: 'reloaded'; readonly cause: 'not-active' | 'not-found' }
  | { readonly kind: 'reload-failed' }
  | { readonly kind: 'bad-token' }
  | TimerFailure;

export type PanelState = { readonly timers: readonly TimerView[]; readonly busy: string | null; readonly seq: number; readonly notice: TimerNotice | null };

export type PanelEvent =
  | { readonly type: 'rendered'; readonly timers: readonly TimerView[] }
  | { readonly type: 'sent'; readonly timerId: string }
  | { readonly type: 'answered'; readonly seq: number; readonly result: TimerChangeResult }
  | { readonly type: 'elapsed'; readonly seq: number }
  | { readonly type: 'listed'; readonly seq: number; readonly cause: 'not-active' | 'not-found' | 'asked'; readonly result: TimerListResult };

/** `not-active` and `not-found` ask for a list read; `unknown-result` offers it. */
export function needsReload(result: TimerChangeResult): result is { readonly kind: 'not-active' } | { readonly kind: 'not-found' } {
  return result.kind === 'not-active' || result.kind === 'not-found';
}

export function panelReducer(state: PanelState, event: PanelEvent): PanelState {
  switch (event.type) {
    case 'rendered':
      return { ...state, timers: event.timers };
    case 'sent':
      return { ...state, busy: event.timerId, seq: state.seq + 1, notice: null };
    case 'elapsed':
      // An old number is dropped. The late answer of this send still counts (same seq).
      if (event.seq !== state.seq || state.busy === null) return state;
      return { ...state, busy: null, notice: { kind: 'unknown-result', correlationId: null } };
    case 'answered': {
      if (event.seq !== state.seq) return state;
      const { result } = event;
      if (result.kind === 'changed') {
        const timers = state.timers.map((row) => (row.timerId === result.timer.timerId ? result.timer : row));
        return { ...state, timers, busy: null, notice: { kind: 'changed', change: result.change, status: result.timer.status } };
      }
      // The page reads the list next and clears `busy` with the answer of that read.
      if (needsReload(result)) return state;
      return { ...state, busy: null, notice: result };
    }
    case 'listed': {
      // A read that began before the latest send is old: it must not clear `busy` or replace newer rows.
      if (event.seq !== state.seq) return state;
      const { result, cause } = event;
      if (result.kind === 'ok') {
        return { ...state, timers: result.list.timers, busy: null, notice: cause === 'asked' ? null : { kind: 'reloaded', cause } };
      }
      if (result.kind === 'bad-token') return { ...state, busy: null, notice: { kind: 'bad-token' } };
      if (result.kind === 'relogin') return { ...state, busy: null, notice: result };
      return { ...state, busy: null, notice: { kind: 'reload-failed' } };
    }
  }
}
