// SPDX-License-Identifier: Apache-2.0
'use client';

// The Bind inbox button of the agent page, its dialog of two steps, and the message after a bind
// (SMA-1001). The server page passes the Server Actions: a client module never imports one (SMA-976).
//
// The list of service accounts loads when the dialog opens, not with the page.
//
// After a success the order is: the dialog closes, the message shows, the focus goes to the message, then
// router.refresh() runs one time. onCloseAutoFocus does the last two: it runs when the dialog is gone,
// so the focus trap of the dialog cannot take the focus back, and it stops the return to the button.
// This component stays mounted through the refresh, so the message stays.
import { useRef, useState, useTransition, type ReactElement } from 'react';
import { useRouter } from 'next/navigation';
import { Dialog, DialogContent, DialogTrigger, SECONDARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import type { bindInboxAction, checkPrincipalPrnAction, listBindableServiceAccountsAction } from '../(console)/orgs/[org]/agents/actions';
import type { BindInboxResult, ServiceAccountChoices } from '../(console)/orgs/[org]/agents/setup-state';
import { closeFocus, continueBind, loadChoices, principalLabel, submitBind, targetOf, type BindChoice } from './bind-inbox-submit';
import { BindChooseStep, BindConfirmStep, BoundMessage } from './bind-inbox-view';

export type BindInboxProps = {
  readonly action: typeof bindInboxAction;
  readonly listAction: typeof listBindableServiceAccountsAction;
  readonly checkAction: typeof checkPrincipalPrnAction;
  readonly orgId: string;
  /** The organization page, as the ingress sees it. */
  readonly orgHref: string;
  readonly agentPrn: string;
  readonly agentName: string;
  readonly callerName: string | null;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
};

const NO_CHOICE: BindChoice = { kind: 'me', listed: '', other: '' };

export function BindInbox(props: BindInboxProps): ReactElement {
  const router = useRouter();
  const hydrated = useHydrated();
  const [pending, startTransition] = useTransition();
  const [open, setOpen] = useState(false);
  const [step, setStep] = useState<'choose' | 'confirm'>('choose');
  const [choice, setChoice] = useState<BindChoice>(NO_CHOICE);
  const [missing, setMissing] = useState(false);
  const [invalid, setInvalid] = useState(false);
  // Its own transition: `pending` blocks the close of the dialog, and a check must not.
  const [checking, startCheck] = useTransition();
  // A change or a close makes the answer of a running check old.
  const editRef = useRef(0);
  const [choices, setChoices] = useState<ServiceAccountChoices | null>(null);
  const [outcome, setOutcome] = useState<BindInboxResult | null>(null);
  const [inboxId, setInboxId] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const messageRef = useRef<HTMLDivElement>(null);
  const lockRef = useRef(false);
  const boundRef = useRef(false);
  // The number of the latest opening, so a late list of an earlier one goes nowhere.
  const openingRef = useRef(0);

  const start = (): void => {
    setStep('choose');
    setChoice(NO_CHOICE);
    setMissing(false);
    setInvalid(false);
    setChoices(null);
    setOutcome(null);
    setInboxId(null);
    lockRef.current = false;
    boundRef.current = false;
    const opening = ++openingRef.current;
    void loadChoices(props.listAction, props.orgId, (answer) => {
      if (openingRef.current === opening) setChoices(answer);
    });
  };

  const change = (next: boolean): void => {
    // While a bind runs, Escape, the close button and a click outside do nothing.
    if (!next && pending) return;
    editRef.current += 1;
    if (next) start();
    setOpen(next);
  };

  const target = targetOf(choice);

  return (
    <div className="flex flex-col items-start gap-2">
      <Dialog open={open} onOpenChange={change}>
        <DialogTrigger asChild>
          <button ref={triggerRef} type="button" className={SECONDARY_BUTTON_CLASS} disabled={!hydrated} data-testid="bind-inbox">
            Bind inbox
          </button>
        </DialogTrigger>
        <DialogContent
          closeDisabled={pending}
          // On the second step a click or a tap outside does not close the dialog. That step can be
          // smaller than the first one, so the second click of a double click on Continue can be outside.
          onPointerDownOutside={(event) => {
            if (step === 'confirm') event.preventDefault();
          }}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            closeFocus(boundRef, {
              focusMessage: () => messageRef.current?.focus(),
              focusTrigger: () => triggerRef.current?.focus(),
              refresh: () => {
                router.refresh();
              },
            });
          }}
        >
          {step === 'choose' || target === null ? (
            <BindChooseStep
              agentName={props.agentName}
              callerName={props.callerName}
              choices={choices}
              choice={choice}
              missing={missing}
              invalid={invalid}
              checking={checking}
              returnTo={props.returnTo}
              onChange={(next) => {
                editRef.current += 1;
                setMissing(false);
                setInvalid(false);
                setChoice((previous) => ({ ...previous, ...next }));
              }}
              onContinue={() => {
                const edit = editRef.current;
                setInvalid(false);
                continueBind(choice, {
                  check: props.checkAction,
                  run: startCheck,
                  current: () => editRef.current === edit,
                  missing: () => {
                    setMissing(true);
                  },
                  invalid: () => {
                    setInvalid(true);
                  },
                  proceed: () => {
                    setStep('confirm');
                  },
                });
              }}
              onCancel={() => {
                change(false);
              }}
            />
          ) : (
            <BindConfirmStep
              name={principalLabel(choice, props.callerName, choices)}
              target={target.kind}
              outcome={outcome}
              busy={pending}
              returnTo={props.returnTo}
              onBack={() => {
                setOutcome(null);
                setStep('choose');
              }}
              onConfirm={() => {
                submitBind(
                  lockRef,
                  { agentPrn: props.agentPrn, target },
                  {
                    action: props.action,
                    run: startTransition,
                    show: setOutcome,
                    succeed: (id) => {
                      boundRef.current = true;
                      setInboxId(id);
                      setOpen(false);
                    },
                  },
                );
              }}
            />
          )}
        </DialogContent>
      </Dialog>
      {/* Always mounted, so a screen reader announces the text, and the focus has a place to go. */}
      <div ref={messageRef} tabIndex={-1} role="status" data-testid="bind-inbox-message">
        <BoundMessage orgHref={props.orgHref} inboxId={inboxId} />
      </div>
    </div>
  );
}
