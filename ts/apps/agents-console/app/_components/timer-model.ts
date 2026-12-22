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
  | { readonly kind: 'reload-failed'; readonly correlationId: string | null }
  | { readonly kind: 'bad-token' }
  | TimerFailure;

export type PanelState = {
  readonly timers: readonly TimerView[];
  readonly busy: string | null;
  readonly seq: number;
  readonly notice: TimerNotice | null;
  /** True from a `not-active` or `not-found` answer until the list read ends. The 20 s guard does not apply. */
  readonly reloading: boolean;
  /** The clock tick of the last change answer that replaced a row. A list read that began before it is old. */
  readonly changedAt: number;
  /** The access of the latest list answer (or of the render). The row buttons use it. */
  readonly access: AccessView;
};

export type PanelEvent =
  | { readonly type: 'rendered'; readonly timers: readonly TimerView[]; readonly access?: AccessView }
  | { readonly type: 'sent'; readonly timerId: string }
  | { readonly type: 'answered'; readonly seq: number; readonly at?: number; readonly result: TimerChangeResult }
  | { readonly type: 'elapsed'; readonly seq: number }
  | { readonly type: 'reloadElapsed'; readonly seq: number }
  | { readonly type: 'listed'; readonly seq: number; readonly startedAt?: number; readonly cause: 'not-active' | 'not-found' | 'asked'; readonly result: TimerListResult };

/** `not-active` and `not-found` ask for a list read; `unknown-result` offers it. */
export function needsReload(result: TimerChangeResult): result is { readonly kind: 'not-active' } | { readonly kind: 'not-found' } {
  return result.kind === 'not-active' || result.kind === 'not-found';
}

export function panelReducer(state: PanelState, event: PanelEvent): PanelState {
  switch (event.type) {
    case 'rendered':
      return { ...state, timers: event.timers, access: event.access ?? state.access };
    case 'sent':
      return { ...state, busy: event.timerId, seq: state.seq + 1, notice: null, reloading: false };
    case 'elapsed':
      // An old number is dropped. The late answer of this send still counts (same seq).
      if (event.seq !== state.seq || state.busy === null || state.reloading) return state;
      return { ...state, busy: null, notice: { kind: 'unknown-result', correlationId: null } };
    case 'reloadElapsed':
      // The list read after a not-active or not-found answer has no answer in time. A late answer still applies.
      if (event.seq !== state.seq || !state.reloading) return state;
      return { ...state, busy: null, reloading: false, notice: { kind: 'reload-failed', correlationId: null } };
    case 'answered': {
      if (event.seq !== state.seq) return state;
      const { result } = event;
      if (result.kind === 'changed') {
        const timers = state.timers.map((row) => (row.timerId === result.timer.timerId ? result.timer : row));
        return { ...state, timers, busy: null, changedAt: event.at ?? state.changedAt, notice: { kind: 'changed', change: result.change, status: result.timer.status } };
      }
      // The page reads the list next and clears `busy` with the answer of that read.
      if (needsReload(result)) return { ...state, reloading: true };
      return { ...state, busy: null, notice: result };
    }
    case 'listed': {
      // A read that began before the latest send is old: it must not clear `busy` or replace newer rows.
      if (event.seq !== state.seq) return state;
      // A change answer that replaced a row after this read began is newer than the read: drop the read.
      if ((event.startedAt ?? 0) < state.changedAt) return state;
      const { result, cause } = event;
      const done = { ...state, busy: null, reloading: false };
      if (result.kind === 'ok') {
        return {
          ...done,
          changedAt: Math.max(state.changedAt, event.startedAt ?? 0),
          timers: result.list.timers,
          access: result.list.access,
          notice: cause === 'asked' ? null : { kind: 'reloaded', cause },
        };
      }
      if (result.kind === 'bad-token') return { ...done, notice: { kind: 'bad-token' } };
      if (result.kind === 'relogin') return { ...done, notice: result };
      return { ...done, notice: { kind: 'reload-failed', correlationId: result.kind === 'unavailable' ? result.correlationId : null } };
    }
  }
}
