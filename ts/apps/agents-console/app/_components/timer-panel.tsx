// SPDX-License-Identifier: Apache-2.0
'use client';

// The Timers tab of an inbox, with Pause, Resume and Cancel. The page gives the server-rendered list and
// the two Server Actions as props (SMA-976). The reducer in `timer-model.ts` decides every state change.
//
// A change that has no answer after 20 seconds shows "The result is not known", and its late answer still
// replaces the row. A call that throws is an unknown result (`timer-calls.ts`). After `not-active` or
// `not-found` the panel reads the list again with the filter and the page token of the render.
import { useEffect, useReducer, useRef, useState, type ReactElement } from 'react';
import { EmptyState, Link, Pager, SECONDARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import type { TimerListView, TimerView } from '../../lib/operator-view';
import { CorrelationReference, SignInAgain } from './error-reference';
import type { TimerFilter } from './inbox-tabs';
import { startPendingGuard, type GuardEnv } from './pending-guard';
import { timerCalls, type TimerActions } from './timer-calls';
import { TimerCancel } from './timer-cancel';
import { TIMER_COPY } from './timer-copy';
import { needsReload, newAskTracker, newClock, nextHrefOf, panelReducer, rowActions, type TimerNotice } from './timer-model';
import { TimerRows } from './timer-rows';
import type { TimerChange } from '../(console)/orgs/[org]/inboxes/[inbox]/timer-state';

const browserEnv: GuardEnv = {
  setTimeout: (callback, ms) => window.setTimeout(callback, ms),
  clearTimeout: (handle) => {
    window.clearTimeout(handle as number);
  },
};

export type TimerPanelProps = {
  readonly actions: TimerActions;
  readonly inboxPrn: string;
  readonly filter: TimerFilter;
  readonly pageToken: string;
  /** The inbox path and the query entries that the Next link keeps (`tab`, `timers`). */
  readonly path: string;
  readonly keep: Readonly<Record<string, string>>;
  /** The Next page token of the render. The panel keeps the token of its latest list read. */
  readonly nextPageToken: string;
  readonly initial: TimerListView;
  readonly archived: boolean;
  readonly returnTo: string;
  readonly firstPage: string;
};

function changedText(notice: Extract<TimerNotice, { kind: 'changed' }>): string {
  if (notice.change === 'pause') return TIMER_COPY.changedPaused;
  if (notice.change === 'cancel') return TIMER_COPY.changedCancelled;
  return notice.status === 'failed' ? TIMER_COPY.changedResumeFailed : TIMER_COPY.changedResumed;
}

function LoadListButton({ canLoad, onLoad }: { readonly canLoad: boolean; readonly onLoad: () => void }): ReactElement {
  return (
    <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!canLoad} onClick={onLoad} data-testid="timer-reload">
      {TIMER_COPY.loadList}
    </button>
  );
}

export function NoticeBody({
  notice,
  returnTo,
  firstPage,
  canLoad,
  onLoad,
}: {
  readonly notice: TimerNotice;
  readonly returnTo: string;
  readonly firstPage: string;
  readonly canLoad: boolean;
  readonly onLoad: () => void;
}): ReactElement {
  switch (notice.kind) {
    case 'changed':
      return <p>{changedText(notice)}</p>;
    case 'reloaded':
      return <p>{notice.cause === 'not-active' ? TIMER_COPY.reloadedNotActive : TIMER_COPY.reloadedNotFound}</p>;
    case 'reload-failed':
      return (
        <>
          <p>{TIMER_COPY.reloadFailed}</p>
          <CorrelationReference id={notice.correlationId} />
          <LoadListButton canLoad={canLoad} onLoad={onLoad} />
        </>
      );
    case 'bad-token':
      return (
        <p>
          {TIMER_COPY.badToken}{' '}
          <Link prefetch={false} href={firstPage} className="hover:underline">
            {TIMER_COPY.firstPage}
          </Link>
        </p>
      );
    case 'not-active':
      return <p>{TIMER_COPY.reloadedNotActive}</p>;
    case 'not-found':
      return <p>{TIMER_COPY.reloadedNotFound}</p>;
    case 'archived':
      return <p>{TIMER_COPY.noticeArchived}</p>;
    case 'forbidden':
      return <p>{TIMER_COPY.noticeForbidden}</p>;
    case 'unavailable':
      return (
        <>
          <p>{TIMER_COPY.noticeUnavailable}</p>
          <CorrelationReference id={notice.correlationId} />
        </>
      );
    case 'relogin':
      return (
        <>
          <p>{TIMER_COPY.noticeRelogin}</p>
          <SignInAgain returnTo={returnTo} newTab />
        </>
      );
    case 'unknown-result':
      return (
        <>
          <p>{TIMER_COPY.noticeUnknownResult}</p>
          <CorrelationReference id={notice.correlationId} />
          <LoadListButton canLoad={canLoad} onLoad={onLoad} />
        </>
      );
  }
}

export function TimerPanel({ actions, inboxPrn, filter, pageToken, path, keep, nextPageToken, initial, archived, returnTo, firstPage }: TimerPanelProps): ReactElement {
  const hydrated = useHydrated();
  // The calls of the first render: a new render sends the actions as new objects.
  const [{ listCall, changeCall }] = useState(() => timerCalls(actions));
  const [state, dispatch] = useReducer(panelReducer, {
    timers: initial.timers,
    busy: null,
    seq: 0,
    notice: null,
    reloading: false,
    changedAt: 0,
    access: initial.access,
    nextPageToken,
    rowSeq: {},
    listedAtSeq: 0,
    archived,
    wholeAt: 0,
    rowAt: {},
  });
  // A tick for every row change, every render and every list read, so a read that began before is old.
  const [clock] = useState(newClock);
  const [seen, setSeen] = useState(initial);
  if (seen !== initial) {
    setSeen(initial);
    dispatch({ type: 'rendered', timers: initial.timers, access: initial.access, nextPageToken, archived, at: clock.tick() });
  }
  const [asking, setAsking] = useState(false);
  const [asks] = useState(newAskTracker);
  const clickedRef = useRef(false);
  const noticeRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    clickedRef.current = false;
  });

  const { busy, seq } = state;
  useEffect(() => {
    if (busy === null) return undefined;
    return startPendingGuard(() => {
      dispatch({ type: 'elapsed', seq });
    }, browserEnv);
  }, [busy, seq]);

  const { reloading } = state;
  // The list read after `not-active` or `not-found` has its own deadline: the guard above does not apply to it.
  useEffect(() => {
    if (!reloading) return undefined;
    return startPendingGuard(() => {
      dispatch({ type: 'reloadElapsed', seq });
    }, browserEnv);
  }, [reloading, seq]);

  // No send while the list reloads: a second send would drop the answer of that read.
  const enabled = hydrated && busy === null && !asking && !reloading;
  const read = async (cause: 'not-active' | 'not-found' | 'asked', readSeq: number): Promise<void> => {
    const startedAt = clock.tick();
    const result = await listCall({ inboxPrn, filter, pageToken });
    dispatch({ type: 'listed', seq: readSeq, startedAt, cause, result });
  };
  const send = (view: TimerView, change: TimerChange): void => {
    if (!enabled || clickedRef.current) return;
    clickedRef.current = true;
    const sentSeq = state.seq + 1;
    dispatch({ type: 'sent', timerId: view.timerId });
    void changeCall({ inboxPrn, timerId: view.timerId, change }).then(async (result) => {
      dispatch({ type: 'answered', seq: sentSeq, at: clock.tick(), result });
      if (needsReload(result)) await read(result.kind, sentSeq);
    });
  };
  const ask = (): void => {
    if (asking || busy !== null || reloading) return;
    setAsking(true);
    const askedSeq = state.seq;
    const askId = asks.begin();
    // The read has its own deadline. When it ends first, the controls come back and the notice says so.
    // A late answer still applies under the rules of the reducer.
    const stop = startPendingGuard(() => {
      if (!asks.owns(askId)) return;
      setAsking(false);
      dispatch({ type: 'askElapsed', seq: askedSeq });
    }, browserEnv);
    void read('asked', askedSeq).finally(() => {
      stop();
      if (asks.owns(askId)) setAsking(false);
    });
  };

  const ctx = { archived: state.archived, access: state.access };
  return (
    <div className="flex flex-col gap-4" data-testid="timer-panel">
      <div ref={noticeRef} tabIndex={-1} role="status" aria-live="polite" data-testid="timer-notice" className="outline-none">
        {state.notice === null ? null : <NoticeBody notice={state.notice} returnTo={returnTo} firstPage={firstPage} canLoad={hydrated && !asking && busy === null && !reloading} onLoad={ask} />}
      </div>
      {state.timers.length === 0 ? (
        <EmptyState title={filter === 'failed' ? TIMER_COPY.emptyFailed : TIMER_COPY.emptyLive} headingLevel={3} />
      ) : (
        <TimerRows
          timers={state.timers}
          actions={(view) => {
            const offered = rowActions(view, ctx);
            if (offered.length === 0) return null;
            return (
              <div className="flex gap-2" data-testid="timer-actions">
                {offered.includes('pause') ? (
                  <button
                    type="button"
                    className={SECONDARY_BUTTON_CLASS}
                    disabled={!enabled}
                    onClick={() => {
                      send(view, 'pause');
                    }}
                    data-testid="timer-pause"
                  >
                    {TIMER_COPY.pause}
                  </button>
                ) : null}
                {offered.includes('resume') ? (
                  <button
                    type="button"
                    className={SECONDARY_BUTTON_CLASS}
                    disabled={!enabled}
                    onClick={() => {
                      send(view, 'resume');
                    }}
                    data-testid="timer-resume"
                  >
                    {TIMER_COPY.resume}
                  </button>
                ) : null}
                {offered.includes('cancel') ? (
                  <TimerCancel
                    enabled={enabled}
                    focusAfterConfirm={() => {
                      noticeRef.current?.focus();
                    }}
                    onConfirm={() => {
                      send(view, 'cancel');
                    }}
                  />
                ) : null}
              </div>
            );
          }}
        />
      )}
      <Pager label="Timers pages" previousHref={pageToken === '' ? null : firstPage} previousLabel="First page" nextHref={nextHrefOf(path, state.nextPageToken, keep)} prefetch={false} />
    </div>
  );
}
