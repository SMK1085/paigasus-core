// SPDX-License-Identifier: Apache-2.0
'use client';

// The Replay button of a dead event (SMA-799 Task 11). The first dialog says what a replay does. For an
// OWNER whose replay would end an open approval request, a second dialog asks, and only its form sends
// `confirmEndApproval=true` (replay-model.tsx). An administrator gets the refusal text and no such
// button. The host decides: the `owner` prop only chooses what the page offers.
//
// The button is disabled before hydration and while a submit runs. Focus moves into a dialog (Radix) and
// goes back to the button when a dialog closes. A result has role=status or role=alert.
import { useActionState, useRef, useState, type ReactElement } from 'react';
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger, Link, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { replayEventAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { ReplayState } from '../(console)/orgs/[org]/inboxes/[inbox]/state';
import { CorrelationReference, SignInAgain } from './error-reference';
import { REPLAY_COPY } from './replay-copy';
import { ReplayFields, replayStage } from './replay-model';
import { ReplayProgress } from './replay-progress';
import { useHydrated } from './use-hydrated';

export type ReplayButtonProps = {
  readonly inboxPrn: string;
  readonly eventId: string;
  /** The event died because the screen stopped it, as the stored reason of the host says. */
  readonly screened: boolean;
  /** The caller is the owner of the inbox, as the host says. */
  readonly owner: boolean;
  readonly archived: boolean;
  readonly approvalsHref: string;
  readonly reloadHref: string;
};

function Result({ state, props }: { readonly state: ReplayState; readonly props: ReplayButtonProps }): ReactElement | null {
  if (state === null) return null;
  if (state.kind === 'replayed') {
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
  if (state.kind === 'not-dead') {
    return (
      <p role="status" data-testid="replay-not-dead" className="text-sm">
        {REPLAY_COPY.notDead}{' '}
        <Link prefetch={false} href={props.reloadHref} className="underline">
          {REPLAY_COPY.reload}
        </Link>
      </p>
    );
  }
  if (state.kind === 'failure') {
    return (
      <div role="alert" data-testid="replay-failure" data-failure={state.failure} className="text-sm">
        <p>{REPLAY_COPY.failure[state.failure]}</p>
        {state.failure === 'relogin' ? <SignInAgain returnTo={props.reloadHref} /> : null}
        {state.failure === 'unavailable' ? <CorrelationReference id={state.correlationId} /> : null}
      </div>
    );
  }
  return null;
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
        <Dialog open={open} onOpenChange={setOpen}>
          <DialogTrigger asChild>
            <button ref={triggerRef} type="button" disabled={!hydrated || pending} data-testid="replay-button" className={SECONDARY_BUTTON_CLASS}>
              {REPLAY_COPY.trigger}
            </button>
          </DialogTrigger>
          <DialogContent onCloseAutoFocus={backToTrigger}>
            <DialogHeader>
              <DialogTitle>{REPLAY_COPY.title}</DialogTitle>
              <DialogDescription data-testid="replay-confirm-text">{props.screened ? REPLAY_COPY.confirmScreened : REPLAY_COPY.confirm}</DialogDescription>
            </DialogHeader>
            <form
              action={(data) => {
                setDismissed(false);
                setOpen(false);
                submit(data);
              }}
            >
              <ReplayFields stage="first" inboxPrn={props.inboxPrn} eventId={props.eventId} />
              <DialogFooter>
                <DialogClose asChild>
                  <button type="button" className={SECONDARY_BUTTON_CLASS}>
                    {REPLAY_COPY.cancel}
                  </button>
                </DialogClose>
                <button type="submit" disabled={pending} className={PRIMARY_BUTTON_CLASS} data-testid="replay-confirm">
                  {REPLAY_COPY.trigger}
                </button>
              </DialogFooter>
            </form>
          </DialogContent>
        </Dialog>
      )}
      <Dialog
        open={stage === 'second'}
        onOpenChange={(next) => {
          if (!next) setDismissed(true);
        }}
      >
        <DialogContent onCloseAutoFocus={backToTrigger}>
          <DialogHeader>
            <DialogTitle>{REPLAY_COPY.secondTitle}</DialogTitle>
            <DialogDescription data-testid="replay-second-text">{REPLAY_COPY.secondConfirm}</DialogDescription>
          </DialogHeader>
          <form
            action={(data) => {
              submit(data);
            }}
          >
            <ReplayFields stage="second" inboxPrn={props.inboxPrn} eventId={props.eventId} />
            <DialogFooter>
              <DialogClose asChild>
                <button type="button" className={SECONDARY_BUTTON_CLASS}>
                  {REPLAY_COPY.cancel}
                </button>
              </DialogClose>
              <button type="submit" disabled={pending} className={PRIMARY_BUTTON_CLASS} data-testid="replay-second-confirm">
                {REPLAY_COPY.secondButton}
              </button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      {stage === 'refused' ? (
        <p role="alert" data-testid="replay-failure" data-failure="ends-approval" className="text-sm">
          {REPLAY_COPY.endsApprovalRefused}
        </p>
      ) : (
        <Result state={state} props={props} />
      )}
    </div>
  );
}
