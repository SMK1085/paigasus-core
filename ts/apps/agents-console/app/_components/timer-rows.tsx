// SPDX-License-Identifier: Apache-2.0
//
// The rows of the Timers tab. No `'use client'` marker: the server page and the client panel both render
// it. Every time text comes ready from `toTimerView`, so a hydration cannot differ. The cron, the zone,
// the note and the failure text are agent text: React text children only (Untrusted, PrivateField).
import type { ReactElement, ReactNode } from 'react';
import type { TimerView } from '../../lib/operator-view';
import { PrivateField } from './private-field';
import { TIMER_COPY } from './timer-copy';
import { timeLines } from './timer-model';
import { isolated, Untrusted } from './untrusted';

export const KIND = { 'follow-up': TIMER_COPY.kindFollowUp, schedule: TIMER_COPY.kindSchedule, unknown: TIMER_COPY.kindUnknown } as const;
const STATUS = {
  active: TIMER_COPY.statusActive,
  paused: TIMER_COPY.statusPaused,
  done: TIMER_COPY.statusDone,
  cancelled: TIMER_COPY.statusCancelled,
  failed: TIMER_COPY.statusFailed,
  unknown: TIMER_COPY.statusUnknown,
} as const;

/** The name of one timer in a plain string: its kind, its cron text and its first time line. */
export function timerName(view: TimerView): string {
  const cron = view.kind === 'schedule' && view.cron !== null ? `, ${TIMER_COPY.cronLabel.toLowerCase()} ${isolated(view.cron)}` : '';
  const line = timeLines(view)[0];
  return `${KIND[view.kind]}${cron}${line === undefined ? '' : `. ${line}`}`;
}

export function TimerRows({ timers, actions }: { readonly timers: readonly TimerView[]; readonly actions?: (view: TimerView) => ReactNode }): ReactElement {
  return (
    <ul className="flex flex-col gap-3" data-testid="timer-rows">
      {timers.map((view) => (
        // The panel moves the focus to a row after a cancel.
        <li key={view.timerId} tabIndex={-1} className="flex flex-col gap-2 rounded border p-3 text-sm" data-testid="timer-row" data-timer-id={view.timerId} data-status={view.status}>
          <div id={`timer-head-${view.timerId}`} className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span className="font-medium" data-testid="timer-kind">
              {KIND[view.kind]}
            </span>
            <span data-testid="timer-status">{STATUS[view.status]}</span>
            {view.kind === 'schedule' && view.cron !== null ? (
              <span data-testid="timer-cron">
                {TIMER_COPY.cronLabel}: <Untrusted>{view.cron}</Untrusted>
              </span>
            ) : null}
            {view.kind === 'schedule' && view.tz !== null ? (
              <span data-testid="timer-zone">
                {TIMER_COPY.zoneLabel}: <Untrusted>{view.tz}</Untrusted>
              </span>
            ) : null}
          </div>
          <ul className="text-muted-foreground" data-testid="timer-times">
            {timeLines(view).map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
          <div data-testid="timer-note">
            <span className="font-medium">{TIMER_COPY.noteLabel}: </span>
            <PrivateField state={view.privateState} value={view.note} />
          </div>
          {view.status === 'failed' ? (
            <div data-testid="timer-failure">
              <span className="font-medium">{TIMER_COPY.failureLabel}: </span>
              <PrivateField state={view.privateState} value={view.failure} />
            </div>
          ) : null}
          {actions === undefined ? null : actions(view)}
        </li>
      ))}
    </ul>
  );
}
