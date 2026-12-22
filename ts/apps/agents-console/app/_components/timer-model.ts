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
  /** The Next page token of the latest list answer (or of the render). `''` means there is no next page. */
  readonly nextPageToken: string;
  /** For each timer: the send number of the change answer that last replaced its row. */
  readonly rowSeq: Readonly<Record<string, number>>;
  /** The send number that was current when a list (or a render) last replaced the rows. */
  readonly listedAtSeq: number;
  /** True when the agent is archived: the render said so, or a change answered `archived`. No row has an action. */
  readonly archived: boolean;
  /** The clock tick of the last render or applied list read. A list read that began before it is old as a whole. */
  readonly wholeAt: number;
  /** For each timer: the clock tick of the last change answer that replaced its row. */
  readonly rowAt: Readonly<Record<string, number>>;
};

export type PanelEvent =
  | { readonly type: 'rendered'; readonly timers: readonly TimerView[]; readonly access?: AccessView; readonly nextPageToken?: string; readonly archived?: boolean; readonly at?: number }
  | { readonly type: 'sent'; readonly timerId: string }
  | { readonly type: 'answered'; readonly seq: number; readonly at?: number; readonly result: TimerChangeResult }
  | { readonly type: 'elapsed'; readonly seq: number }
  | { readonly type: 'reloadElapsed'; readonly seq: number }
  | { readonly type: 'askElapsed'; readonly seq: number }
  | { readonly type: 'listed'; readonly seq: number; readonly startedAt?: number; readonly cause: 'not-active' | 'not-found' | 'asked'; readonly result: TimerListResult };

/** `not-active` and `not-found` ask for a list read; `unknown-result` offers it. */
export function needsReload(result: TimerChangeResult): result is { readonly kind: 'not-active' } | { readonly kind: 'not-found' } {
  return result.kind === 'not-active' || result.kind === 'not-found';
}

/** The link to the next page, or null when the token is empty. `keep` entries come before the token. */
export function nextHrefOf(path: string, token: string, keep: Readonly<Record<string, string>>): string | null {
  if (token === '') return null;
  const params = new URLSearchParams(keep);
  params.set('pageToken', token);
  return `${path}?${params.toString()}`;
}

/**
 * The answer of a change that is not the newest send. It still replaces its own row when nothing newer
 * touched that row: no newer change answer for the timer, and no list read or render since the send.
 * It never touches `busy`, so the current send keeps its own guard. Any other old answer is dropped.
 */
function lateChange(state: PanelState, event: Extract<PanelEvent, { type: 'answered' }>): PanelState {
  const { result } = event;
  if (event.seq > state.seq || result.kind !== 'changed') return state;
  const id = result.timer.timerId;
  if (!state.timers.some((row) => row.timerId === id)) return state;
  if ((state.rowSeq[id] ?? 0) >= event.seq || state.listedAtSeq >= event.seq) return state;
  return {
    ...state,
    timers: state.timers.map((row) => (row.timerId === id ? result.timer : row)),
    rowSeq: { ...state.rowSeq, [id]: event.seq },
    rowAt: { ...state.rowAt, [id]: event.at ?? 0 },
    changedAt: Math.max(state.changedAt, event.at ?? 0),
    notice: { kind: 'changed', change: result.change, status: result.timer.status },
  };
}

/**
 * A list read that is old, so its rows are not applied. Two things still hold. The answer of the CURRENT reload
 * ends that reload, though newer rows are on screen: the controls come back, and the notice says that the change
 * was refused. A `relogin` or `bad-token` result shows its notice: it says the session or the token is bad,
 * which stays true, and it carries no row data.
 */
function staleList(state: PanelState, event: Extract<PanelEvent, { type: 'listed' }>): PanelState {
  const { result, cause } = event;
  // Only a reload (not an asked read) can end with the refusal notice of its cause.
  const refusal: TimerNotice | null = cause === 'asked' ? null : { kind: cause };
  const session = result.kind === 'relogin' || result.kind === 'bad-token';
  const ends = refusal !== null && state.reloading;
  if (!ends && !session) return state;
  const notice: TimerNotice | null = session ? (result.kind === 'relogin' ? { kind: 'relogin' } : { kind: 'bad-token' }) : refusal;
  if (notice === null) return state;
  return ends ? { ...state, busy: null, reloading: false, notice } : { ...state, notice };
}

/** A counter for the panel: each row change, render and list read takes the next tick. */
export function newClock(): { tick: () => number } {
  let now = 0;
  return {
    tick: () => {
      now += 1;
      return now;
    },
  };
}

/** Gives each manual "Load the list" read a number. Only the newest read owns the asking state and its deadline. */
export function newAskTracker(): { begin: () => number; owns: (id: number) => boolean } {
  let latest = 0;
  return {
    begin: () => {
      latest += 1;
      return latest;
    },
    owns: (id) => id === latest,
  };
}

export function panelReducer(state: PanelState, event: PanelEvent): PanelState {
  switch (event.type) {
    case 'rendered':
      return {
        ...state,
        timers: event.timers,
        access: event.access ?? state.access,
        nextPageToken: event.nextPageToken ?? state.nextPageToken,
        listedAtSeq: state.seq,
        archived: event.archived ?? state.archived,
        // A read that began before this render is old: it must not overwrite the newer rows.
        wholeAt: Math.max(state.wholeAt, event.at ?? 0),
      };
    case 'sent':
      // An unknown result of an earlier send keeps its "Load the list" prompt until the new send ends.
      return { ...state, busy: event.timerId, seq: state.seq + 1, notice: state.notice?.kind === 'unknown-result' ? state.notice : null, reloading: false };
    case 'askElapsed':
      // A "Load the list" read has no answer in time. The controls come back; a late answer still applies.
      if (event.seq !== state.seq) return state;
      return { ...state, notice: { kind: 'reload-failed', correlationId: null } };
    case 'elapsed':
      // An old number is dropped. The late answer of this send still counts (same seq).
      if (event.seq !== state.seq || state.busy === null || state.reloading) return state;
      return { ...state, busy: null, notice: { kind: 'unknown-result', correlationId: null } };
    case 'reloadElapsed':
      // The list read after a not-active or not-found answer has no answer in time. A late answer still applies.
      if (event.seq !== state.seq || !state.reloading) return state;
      return { ...state, busy: null, reloading: false, notice: { kind: 'reload-failed', correlationId: null } };
    case 'answered': {
      if (event.seq !== state.seq) return lateChange(state, event);
      const { result } = event;
      if (result.kind === 'changed') {
        const timers = state.timers.map((row) => (row.timerId === result.timer.timerId ? result.timer : row));
        return {
          ...state,
          timers,
          busy: null,
          rowSeq: { ...state.rowSeq, [result.timer.timerId]: event.seq },
          rowAt: { ...state.rowAt, [result.timer.timerId]: event.at ?? state.changedAt },
          changedAt: event.at ?? state.changedAt,
          notice: { kind: 'changed', change: result.change, status: result.timer.status },
        };
      }
      // The page reads the list next and clears `busy` with the answer of that read.
      if (needsReload(result)) return { ...state, reloading: true };
      return { ...state, busy: null, archived: state.archived || result.kind === 'archived', notice: result };
    }
    case 'listed': {
      // A read that began before the latest send is old: it must not clear `busy` or replace newer rows.
      if (event.seq !== state.seq) return state;
      // A "Load the list" read never ends an open change: it must not clear `busy` or its guard.
      if (event.cause === 'asked' && state.busy !== null) return state;
      const { result, cause } = event;
      const startedAt = event.startedAt ?? 0;
      // A render or an applied list read after this read began is newer as a whole: drop the rows.
      // A change answer after it began is newer only for its own rows: an asked read still gives the rest.
      const mergeable = cause === 'asked' && result.kind === 'ok' && startedAt >= state.wholeAt;
      if (startedAt < state.wholeAt || (startedAt < state.changedAt && !mergeable)) return staleList(state, event);
      if (startedAt < state.changedAt && result.kind === 'ok') {
        // A row that a newer change answer replaced keeps that answer. Every other row comes from the read.
        const timers = result.list.timers.map((row) => ((state.rowAt[row.timerId] ?? 0) > startedAt ? (state.timers.find((now) => now.timerId === row.timerId) ?? row) : row));
        // A newer row that the read omits stays. It goes after the nearest earlier row of the current list that is kept.
        state.timers.forEach((row, index) => {
          if ((state.rowAt[row.timerId] ?? 0) <= startedAt || timers.some((kept) => kept.timerId === row.timerId)) return;
          const before = state.timers
            .slice(0, index)
            .reverse()
            .find((prev) => timers.some((kept) => kept.timerId === prev.timerId));
          timers.splice(before === undefined ? 0 : timers.findIndex((kept) => kept.timerId === before.timerId) + 1, 0, row);
        });
        return { ...state, timers, access: result.list.access, nextPageToken: result.nextPageToken, listedAtSeq: state.seq, wholeAt: Math.max(state.wholeAt, startedAt) };
      }
      const done = { ...state, busy: null, reloading: false };
      if (result.kind === 'ok') {
        return {
          ...done,
          wholeAt: Math.max(state.wholeAt, startedAt),
          timers: result.list.timers,
          access: result.list.access,
          nextPageToken: result.nextPageToken,
          listedAtSeq: state.seq,
          notice: cause === 'asked' ? null : { kind: 'reloaded', cause },
        };
      }
      if (result.kind === 'bad-token') return { ...done, notice: { kind: 'bad-token' } };
      if (result.kind === 'relogin') return { ...done, notice: result };
      return { ...done, notice: { kind: 'reload-failed', correlationId: result.kind === 'unavailable' ? result.correlationId : null } };
    }
  }
}
