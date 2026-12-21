// SPDX-License-Identifier: Apache-2.0
'use client';

// The Replay button of a dead event (SMA-799 Task 11). The first dialog says what a replay does. For an
// OWNER whose replay would end an open approval request, a second dialog asks, and only its form sends
// `confirmEndApproval=true` (replay-model.tsx). An administrator gets the refusal text and no such
// button. The host decides: the `owner` prop only chooses what the page offers.
//
// The callers KEY this component by event id, replay count and status. When an event dies again after a
// replay, the count changes, so the next render of the page mounts a new button with a new state. The
// Reload links are plain anchors (a real document load), which also covers a state that the key cannot
// see (an answer that was lost, a refusal).
//
// The button is disabled before hydration and while a submit runs. While a submit runs, Cancel, the
// close button, Escape and a click outside do nothing. Focus moves into a dialog (Radix) and goes back to
// the button when a dialog closes. The live region (role=status) is always mounted, so a screen reader
// announces the text that arrives in it. A failure shows in a region that is
// always mounted (aria-live=assertive), so a screen reader announces the text that comes into it.
import { useActionState, useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger, SECONDARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import type { eventProgressAction, replayEventAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { ReplayState } from '../(console)/orgs/[org]/inboxes/[inbox]/state';
import { CorrelationReference, SignInAgain } from './error-reference';
import type { TimeView } from '../../lib/operator-view';
import { openEventText, REPLAY_COPY } from './replay-copy';
import { Untrusted } from './untrusted';
import { startPendingGuard, type GuardEnv } from './pending-guard';
import { ReplayForm, replayStage } from './replay-model';
import { ReplayProgress } from './replay-progress';

/**
 * The action, with one rule added: a call that THROWS (the browser lost the answer, or the server failed)
 * is an unknown result. The host may have replayed the event before the answer got lost, so the page must
 * not show the error page of the console, whose "Try again" asks for a second replay. The text says that
 * the result is not known, and gives the Reload link.
 */
function replayOrUnknown(replayAction: typeof replayEventAction): (previous: ReplayState, form: FormData) => Promise<ReplayState> {
  return async (previous, form) => {
    try {
      return await replayAction(previous, form);
    } catch {
      return { kind: 'failure', failure: 'unknown-result', correlationId: null };
    }
  };
}

// The timer functions of the browser, in a module constant: the effect below then has no object to rebuild.
const browserEnv: GuardEnv = {
  setTimeout: (callback, ms) => window.setTimeout(callback, ms),
  clearTimeout: (handle) => {
    window.clearTimeout(handle as number);
  },
};

export type ReplayButtonProps = {
  /**
   * The Server Actions of a replay. A server component passes them. A client module never imports an
   * action: its id would go into a static chunk, and each build would get other chunk names (SMA-976).
   */
  readonly replayAction: typeof replayEventAction;
  readonly progressAction: typeof eventProgressAction;
  readonly inboxPrn: string;
  readonly eventId: string;
  /** The event died because the screen stopped it. The dialog makes no claim on tools. */
  readonly screened: boolean;
  /** The caller is the owner of the inbox, as the host says. */
  readonly owner: boolean;
  readonly archived: boolean;
  /** The link to the approvals of the inbox. `null`: the host says that the caller cannot decide an approval. */
  readonly approvalsHref: string | null;
  /** This very page, with its page token. For a progress that ended dead again, where the filter still shows the event. */
  readonly reloadHref: string;
  /**
   * The page of the event, when the page is a list with the filter `dead`: the filter hides an event that is
   * not dead any more, so a Reload there would not show it. `null` on the event page, where Reload is right.
   */
  readonly openEventHref: string | null;
  /** The ids of the elements that name the event (its type and its time). The Replay button gets them as its description. */
  readonly describedBy: string;
  /** The type of the event, for the dialog. It is public to an admin (spec §3), and it is agent text. */
  readonly eventType: string;
  /** The time of the event, for the dialog. */
  readonly receivedAt: TimeView;
};

/** Names the event in a dialog, so a dialog opened from a table of many events says which event it replays. */
function ReplayTarget({ props }: { readonly props: ReplayButtonProps }): ReactElement {
  return (
    <p className="text-sm" data-testid="replay-target">
      Event: <Untrusted>{props.eventType}</Untrusted>
      {props.receivedAt === null ? null : (
        <>
          , received <time dateTime={props.receivedAt.iso}>{props.receivedAt.text}</time>
        </>
      )}
    </p>
  );
}

/** The link for a state that the filter `dead` can hide: not-dead, an unknown result. */
function Reload({ props }: { readonly props: ReplayButtonProps }): ReactElement {
  return (
    <a href={props.openEventHref ?? props.reloadHref} className="underline" data-testid="replay-reload">
      {props.openEventHref === null ? REPLAY_COPY.reload : REPLAY_COPY.openEvent}
    </a>
  );
}

function Status({ state, props }: { readonly state: ReplayState; readonly props: ReplayButtonProps }): ReactElement | null {
  if (state?.kind === 'replayed') {
    return (
      <ReplayProgress
        progressAction={props.progressAction}
        inboxPrn={props.inboxPrn}
        eventId={props.eventId}
        initialWaiting={state.waitingOnApproval}
        owner={props.owner}
        approvalsHref={props.approvalsHref}
        reloadHref={props.reloadHref}
        moveHref={props.openEventHref ?? props.reloadHref}
        openEvent={props.openEventHref !== null}
        returnTo={props.reloadHref}
      />
    );
  }
  if (state?.kind === 'not-dead') {
    return (
      <p data-testid="replay-not-dead">
        {openEventText(REPLAY_COPY.notDead, props.openEventHref !== null)} <Reload props={props} />
      </p>
    );
  }
  return null;
}

function Failure({ state, props }: { readonly state: ReplayState; readonly props: ReplayButtonProps }): ReactElement | null {
  if (state?.kind !== 'failure') return null;
  return (
    <div data-testid="replay-failure" data-failure={state.failure} className="text-sm">
      <p>{state.failure === 'unknown-result' ? openEventText(REPLAY_COPY.failure[state.failure], props.openEventHref !== null) : REPLAY_COPY.failure[state.failure]}</p>
      {state.failure === 'relogin' ? <SignInAgain returnTo={props.reloadHref} /> : null}
      {state.failure === 'unavailable' || state.failure === 'unknown-result' ? <CorrelationReference id={state.correlationId} /> : null}
      {state.failure === 'unknown-result' ? <Reload props={props} /> : null}
    </div>
  );
}

export function ReplayButton(props: ReplayButtonProps): ReactElement {
  const slowNotice = (
    <p>
      {openEventText(REPLAY_COPY.failure['unknown-result'], props.openEventHref !== null)} <Reload props={props} />
    </p>
  );
  const hydrated = useHydrated();
  const replay = useMemo(() => replayOrUnknown(props.replayAction), [props.replayAction]);
  const [state, submit, pending] = useActionState(replay, null);
  const [open, setOpen] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const [slow, setSlow] = useState(false);
  // The first dialog closes when the submit ends (set during render, as React documents).
  const [wasPending, setWasPending] = useState(false);
  if (pending !== wasPending) {
    setWasPending(pending);
    if (!pending) setOpen(false);
  }
  const triggerRef = useRef<HTMLButtonElement>(null);
  // A submit that does not end after 20 seconds: the answer may be lost, so say that nothing is known.
  useEffect(() => {
    if (!pending) return undefined;
    const stop = startPendingGuard(() => {
      setSlow(true);
    }, browserEnv);
    return () => {
      stop();
      setSlow(false);
    };
  }, [pending]);
  const backToTrigger = (event: Event): void => {
    event.preventDefault();
    triggerRef.current?.focus();
  };

  if (props.archived) {
    return (
      <p data-testid="replay-archived" className="text-sm">
        {REPLAY_COPY.archived}
      </p>
    );
  }
  const stage = replayStage(state, { owner: props.owner, dismissed });
  const replayed = state?.kind === 'replayed';
  return (
    <div className="flex flex-col gap-2" data-testid="replay-control">
      {replayed ? null : (
        <Dialog
          open={open}
          onOpenChange={(next) => {
            if (!next && pending) return;
            setOpen(next);
          }}
        >
          <DialogTrigger asChild>
            <button ref={triggerRef} type="button" disabled={!hydrated || pending} aria-describedby={props.describedBy} data-testid="replay-button" className={SECONDARY_BUTTON_CLASS}>
              {REPLAY_COPY.trigger}
            </button>
          </DialogTrigger>
          <DialogContent onCloseAutoFocus={backToTrigger} closeDisabled={pending}>
            <DialogHeader>
              <DialogTitle>{REPLAY_COPY.title}</DialogTitle>
              <DialogDescription data-testid="replay-confirm-text">{props.screened ? REPLAY_COPY.confirmScreened : REPLAY_COPY.confirm}</DialogDescription>
            </DialogHeader>
            <ReplayTarget props={props} />
            <ReplayForm
              stage="first"
              inboxPrn={props.inboxPrn}
              eventId={props.eventId}
              pending={pending}
              slow={slow}
              slowNotice={slowNotice}
              submitLabel={REPLAY_COPY.trigger}
              submitTestId="replay-confirm"
              cancelLabel={REPLAY_COPY.cancel}
              onCancel={() => {
                setOpen(false);
              }}
              action={(data) => {
                setDismissed(false);
                // The dialog stays open while the submit runs, so the late-answer notice shows in it.
                submit(data);
              }}
            />
          </DialogContent>
        </Dialog>
      )}
      <Dialog
        open={stage === 'second'}
        onOpenChange={(next) => {
          if (next) return;
          if (!pending) setDismissed(true);
        }}
      >
        <DialogContent onCloseAutoFocus={backToTrigger} closeDisabled={pending}>
          <DialogHeader>
            <DialogTitle>{REPLAY_COPY.secondTitle}</DialogTitle>
            <DialogDescription data-testid="replay-second-text">{REPLAY_COPY.secondConfirm}</DialogDescription>
          </DialogHeader>
          <ReplayTarget props={props} />
          <ReplayForm
            stage="second"
            inboxPrn={props.inboxPrn}
            eventId={props.eventId}
            pending={pending}
            slow={slow}
            slowNotice={slowNotice}
            submitLabel={REPLAY_COPY.secondButton}
            submitTestId="replay-second-confirm"
            cancelLabel={REPLAY_COPY.cancel}
            onCancel={() => {
              setDismissed(true);
            }}
            action={(data) => {
              submit(data);
            }}
          />
        </DialogContent>
      </Dialog>
      <div role="status" aria-live="polite" data-testid="replay-status" className="text-sm">
        <Status state={state} props={props} />
      </div>
      {/* Mounted before a failure arrives, so a screen reader announces the text that comes into it. */}
      <div aria-live="assertive" data-testid="replay-failure-region">
        {stage === 'refused' ? (
          <p data-testid="replay-failure" data-failure="ends-approval" className="text-sm">
            {REPLAY_COPY.endsApprovalRefused}
          </p>
        ) : (
          <Failure state={state} props={props} />
        )}
      </div>
    </div>
  );
}
