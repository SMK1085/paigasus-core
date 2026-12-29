// SPDX-License-Identifier: Apache-2.0
'use client';

// The Timers tab of an inbox, with Pause, Resume and Cancel. The page gives the server-rendered list and
// the two Server Actions as props (SMA-976). The reducer in `timer-model.ts` decides every state change.
//
// A change that has no answer after 20 seconds shows "The result is not known", and its late answer still
// replaces the row. A call that throws is an unknown result (`timer-calls.ts`). After `not-active` or
// `not-found` the panel reads the list again with the filter and the page token of the render.
import { useEffect, useReducer, useRef, useState, type ReactElement } from 'react';
import { Button, EmptyState, Link, Pager, useHydrated, useToast } from '@paigasus/ui';
import type { TimerListView, TimerView } from '../../lib/operator-view';
import { CorrelationReference, SignInAgain } from './error-reference';
import type { TimerFilter } from './inbox-tabs';
import { startPendingGuard, type GuardEnv } from './pending-guard';
import { timerCalls, type TimerActions } from './timer-calls';
import { TimerCancelDialog } from './timer-cancel';
import { TIMER_COPY } from './timer-copy';
import { needsReload, newAskTracker, newClock, nextHrefOf, panelReducer, rowActions, timeLines, type TimerNotice } from './timer-model';
import { KIND, TimerRows, timerName } from './timer-rows';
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
    <Button disabled={!canLoad} onClick={onLoad} data-testid="timer-reload">
      {TIMER_COPY.loadList}
    </Button>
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

/** The refusals that leave the cancel dialog open. Every other answer closes it, and the panel says what happened. */
function cancelErrorOf(notice: TimerNotice | null, returnTo: string): ReactElement | null {
  if (notice === null) return null;
  let text: string;
  let tail: ReactElement | null = null;
  switch (notice.kind) {
    case 'forbidden':
      text = TIMER_COPY.noticeForbidden;
      break;
    case 'unavailable':
    case 'unknown-result':
      text = notice.kind === 'unavailable' ? TIMER_COPY.noticeUnavailable : TIMER_COPY.noticeUnknownResult;
      tail = <CorrelationReference id={notice.correlationId} />;
      break;
    case 'relogin':
      text = TIMER_COPY.noticeRelogin;
      tail = <SignInAgain returnTo={returnTo} newTab />;
      break;
    default:
      return null;
  }
  return (
    <div role="alert" className="text-sm">
      <p>{text}</p>
      {tail}
    </div>
  );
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
  const rootRef = useRef<HTMLDivElement>(null);
  const toast = useToast();
  // The pressed button of a row, so only that one shows the pending state.
  const [pressed, setPressed] = useState<TimerChange | null>(null);
  // The cancel dialog of the list. The row stays in state while the dialog closes, so its text does not change.
  const [cancel, setCancel] = useState<{ readonly open: boolean; readonly view: TimerView | null }>({ open: false, view: null });
  // The send number of the cancel that the open dialog sent, or null. Its refusal shows in the dialog.
  const [asked, setAsked] = useState<number | null>(null);
  /** Where the focus goes when the dialog closes: `null` for the button that opened it. */
  const afterCloseRef = useRef<'row' | 'notice' | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  /** The timer of the open cancel dialog, or null. A late answer reads it. */
  const dialogTimerRef = useRef<string | null>(null);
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
    setPressed(change);
    if (change === 'cancel') setAsked(sentSeq);
    dispatch({ type: 'sent', timerId: view.timerId });
    void changeCall({ inboxPrn, timerId: view.timerId, change }).then(async (result) => {
      dispatch({ type: 'answered', seq: sentSeq, at: clock.tick(), result });
      // The toast is called here, where the answer arrives, and not in an effect.
      if (change === 'cancel') {
        // A late answer can come when the user left the dialog, or has the dialog of another timer open.
        // Then it does not close a dialog and does not move the focus, and the message names its timer.
        const own = dialogTimerRef.current === view.timerId;
        if (result.kind === 'changed') toast(own ? TIMER_COPY.changedCancelled : TIMER_COPY.cancelledNamed(timerName(view)));
        if (own && (result.kind === 'changed' || needsReload(result) || result.kind === 'archived')) {
          afterCloseRef.current = result.kind === 'changed' ? 'row' : 'notice';
          setCancel((previous) => ({ ...previous, open: false }));
        }
      }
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
  const cancelled = cancel.view;
  const refusal = asked === state.seq && state.busy === null && !state.reloading ? cancelErrorOf(state.notice, returnTo) : null;
  // A cancel that worked shows a toast, so the notice does not say it a second time.
  const notice = state.notice?.kind === 'changed' && state.notice.change === 'cancel' ? null : state.notice;
  const closeFocus = (event: Event): void => {
    event.preventDefault();
    const target = afterCloseRef.current;
    afterCloseRef.current = null;
    const row = cancelled === null ? null : (rootRef.current?.querySelector<HTMLElement>(`[data-timer-id="${CSS.escape(cancelled.timerId)}"]`) ?? null);
    const opener = openerRef.current;
    if (target === 'row' && row !== null) row.focus();
    else if (target === null && refusal === null && opener !== null && opener.isConnected) opener.focus();
    else noticeRef.current?.focus();
  };
  return (
    <div ref={rootRef} className="flex flex-col gap-4" data-testid="timer-panel">
      <div ref={noticeRef} tabIndex={-1} role="status" aria-live="polite" data-testid="timer-notice" className="outline-none">
        {notice === null ? null : <NoticeBody notice={notice} returnTo={returnTo} firstPage={firstPage} canLoad={hydrated && !asking && busy === null && !reloading} onLoad={ask} />}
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
                  <Button
                    disabled={!enabled}
                    pending={busy === view.timerId && pressed === 'pause'}
                    aria-describedby={`timer-head-${view.timerId}`}
                    onClick={() => {
                      send(view, 'pause');
                    }}
                    data-testid="timer-pause"
                  >
                    {TIMER_COPY.pause}
                  </Button>
                ) : null}
                {offered.includes('resume') ? (
                  <Button
                    disabled={!enabled}
                    pending={busy === view.timerId && pressed === 'resume'}
                    aria-describedby={`timer-head-${view.timerId}`}
                    onClick={() => {
                      send(view, 'resume');
                    }}
                    data-testid="timer-resume"
                  >
                    {TIMER_COPY.resume}
                  </Button>
                ) : null}
                {offered.includes('cancel') ? (
                  <Button
                    disabled={!enabled}
                    pending={busy === view.timerId && pressed === 'cancel'}
                    aria-describedby={`timer-head-${view.timerId}`}
                    aria-haspopup="dialog"
                    onClick={(event) => {
                      openerRef.current = event.currentTarget;
                      afterCloseRef.current = null;
                      setAsked(null);
                      dialogTimerRef.current = view.timerId;
                      setCancel({ open: true, view });
                    }}
                    data-testid="timer-cancel"
                  >
                    {TIMER_COPY.cancel}
                  </Button>
                ) : null}
              </div>
            );
          }}
        />
      )}
      <TimerCancelDialog
        open={cancel.open}
        onOpenChange={(open) => {
          if (!open) dialogTimerRef.current = null;
          setCancel((previous) => ({ ...previous, open }));
        }}
        target={
          cancelled === null ? null : (
            <p className="text-sm wrap-anywhere">
              {KIND[cancelled.kind]}
              {timeLines(cancelled)[0] === undefined ? null : `. ${timeLines(cancelled)[0]}`}
            </p>
          )
        }
        pending={cancelled !== null && busy === cancelled.timerId}
        error={refusal}
        onConfirm={() => {
          if (cancelled !== null) send(cancelled, 'cancel');
        }}
        onCloseAutoFocus={closeFocus}
      />
      <Pager label="Timers pages" previousHref={pageToken === '' ? null : firstPage} previousLabel="First page" nextHref={nextHrefOf(path, state.nextPageToken, keep)} prefetch={false} />
    </div>
  );
}
