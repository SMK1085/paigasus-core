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
// announces the text that arrives in it. A failure has role=alert.
import { useActionState, useRef, useState, type ReactElement } from 'react';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { replayEventAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { ReplayState } from '../(console)/orgs/[org]/inboxes/[inbox]/state';
import { CorrelationReference, SignInAgain } from './error-reference';
import { REPLAY_COPY } from './replay-copy';
import { ReplayForm, replayStage } from './replay-model';
import { ReplayProgress } from './replay-progress';
import { useHydrated } from './use-hydrated';

export type ReplayButtonProps = {
  readonly inboxPrn: string;
  readonly eventId: string;
  /** True only when no tool can have run: a screened event, at its first attempt, never replayed before. */
  readonly noToolRan: boolean;
  /** The caller is the owner of the inbox, as the host says. */
  readonly owner: boolean;
  readonly archived: boolean;
  readonly approvalsHref: string;
  readonly reloadHref: string;
};

function Reload({ href }: { readonly href: string }): ReactElement {
  return (
    <a href={href} className="underline" data-testid="replay-reload">
      {REPLAY_COPY.reload}
    </a>
  );
}

function Status({ state, props }: { readonly state: ReplayState; readonly props: ReplayButtonProps }): ReactElement | null {
  if (state?.kind === 'replayed') {
    return (
      <ReplayProgress
        inboxPrn={props.inboxPrn}
        eventId={props.eventId}
        initialWaiting={state.waitingOnApproval}
        owner={props.owner}
        approvalsHref={props.approvalsHref}
        reloadHref={props.reloadHref}
        returnTo={props.reloadHref}
      />
    );
  }
  if (state?.kind === 'not-dead') {
    return (
      <p data-testid="replay-not-dead">
        {REPLAY_COPY.notDead} <Reload href={props.reloadHref} />
      </p>
    );
  }
  return null;
}

function Failure({ state, props }: { readonly state: ReplayState; readonly props: ReplayButtonProps }): ReactElement | null {
  if (state?.kind !== 'failure') return null;
  return (
    <div role="alert" data-testid="replay-failure" data-failure={state.failure} className="text-sm">
      <p>{REPLAY_COPY.failure[state.failure]}</p>
      {state.failure === 'relogin' ? <SignInAgain returnTo={props.reloadHref} /> : null}
      {state.failure === 'unavailable' || state.failure === 'unknown-result' ? <CorrelationReference id={state.correlationId} /> : null}
      {state.failure === 'unknown-result' ? <Reload href={props.reloadHref} /> : null}
    </div>
  );
}

export function ReplayButton(props: ReplayButtonProps): ReactElement {
  const hydrated = useHydrated();
  const [state, submit, pending] = useActionState(replayEventAction, null);
  const [open, setOpen] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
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
            <button ref={triggerRef} type="button" disabled={!hydrated || pending} data-testid="replay-button" className={SECONDARY_BUTTON_CLASS}>
              {REPLAY_COPY.trigger}
            </button>
          </DialogTrigger>
          <DialogContent onCloseAutoFocus={backToTrigger} closeDisabled={pending}>
            <DialogHeader>
              <DialogTitle>{REPLAY_COPY.title}</DialogTitle>
              <DialogDescription data-testid="replay-confirm-text">{props.noToolRan ? REPLAY_COPY.confirmScreened : REPLAY_COPY.confirm}</DialogDescription>
            </DialogHeader>
            <ReplayForm
              stage="first"
              inboxPrn={props.inboxPrn}
              eventId={props.eventId}
              pending={pending}
              submitLabel={REPLAY_COPY.trigger}
              submitTestId="replay-confirm"
              cancelLabel={REPLAY_COPY.cancel}
              onCancel={() => {
                setOpen(false);
              }}
              action={(data) => {
                setDismissed(false);
                setOpen(false);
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
          <ReplayForm
            stage="second"
            inboxPrn={props.inboxPrn}
            eventId={props.eventId}
            pending={pending}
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
      <div role="status" data-testid="replay-status" className="text-sm">
        <Status state={state} props={props} />
      </div>
      {stage === 'refused' ? (
        <p role="alert" data-testid="replay-failure" data-failure="ends-approval" className="text-sm">
          {REPLAY_COPY.endsApprovalRefused}
        </p>
      ) : (
        <Failure state={state} props={props} />
      )}
    </div>
  );
}
