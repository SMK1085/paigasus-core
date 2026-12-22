// SPDX-License-Identifier: Apache-2.0
//
// The two steps of the Bind inbox dialog and the message after a bind (SMA-1001). No state of the
// dialog: bind-inbox.tsx owns it, so a test renders these with renderToStaticMarkup. A step uses the title of
// the dialog, so it must be inside a Dialog.
import { useEffect, useId, useRef, type ReactElement, type ReactNode } from 'react';
import { DialogDescription, DialogFooter, DialogHeader, DialogTitle, Link, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import type { BindInboxResult, BindTarget, ServiceAccountChoices } from '../(console)/orgs/[org]/agents/setup-state';
import { targetOf, type BindChoice } from './bind-inbox-submit';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { BIND_FAILURE_COPY, BIND_LIST_CUT_EMPTY_TEXT, BIND_LIST_CUT_TEXT, BIND_LIST_FORBIDDEN_TEXT, BIND_PRN_MISSING_TEXT, BIND_WARNING, BOUND_LINK, BOUND_TEXT } from './setup-copy';

const CONTROL_CLASS = 'border-input bg-background text-foreground focus-visible:ring-ring rounded-pgs h-9 w-full border px-3 py-1 text-sm focus-visible:ring-1 focus-visible:outline-hidden';

export type BindChooseStepProps = {
  readonly agentName: string;
  readonly callerName: string | null;
  /** `null` while the list loads. */
  readonly choices: ServiceAccountChoices | null;
  readonly choice: BindChoice;
  /** Continue was pressed with an empty PRN field. */
  readonly missing: boolean;
  /** The typed PRN is not the PRN of a principal. */
  readonly invalid: boolean;
  /** The check of the typed PRN runs. */
  readonly checking: boolean;
  readonly returnTo: string;
  readonly onChange: (change: Partial<BindChoice>) => void;
  readonly onContinue: () => void;
  readonly onCancel: () => void;
};

function Choice({ name, checked, onSelect, children }: { name: string; checked: boolean; onSelect: () => void; children: ReactNode }): ReactElement {
  return (
    <label className="flex items-center gap-2 text-sm">
      <input type="radio" name={name} checked={checked} onChange={onSelect} />
      {children}
    </label>
  );
}

export function BindChooseStep(props: BindChooseStepProps): ReactElement {
  const id = useId();
  const { choices, choice } = props;
  const accounts = choices?.kind === 'ok' ? choices.accounts : [];
  // IAM refuses the list exactly when the caller cannot bind a service account, so both choices go.
  const offersPrn = choices !== null && choices.kind !== 'forbidden';
  const formRef = useRef<HTMLFormElement>(null);
  const prnRef = useRef<HTMLInputElement>(null);
  const prnError = props.missing ? BIND_PRN_MISSING_TEXT : props.invalid ? BIND_FAILURE_COPY.invalid : null;
  useEffect(() => {
    if (props.invalid) prnRef.current?.focus();
  }, [props.invalid]);
  // After Back the focus would go to the dialog itself. It goes to the chosen radio button. At the first
  // opening that is the first control, where the dialog puts the focus too.
  useEffect(() => {
    formRef.current?.querySelector<HTMLInputElement>('input[type="radio"]:checked')?.focus();
  }, []);
  return (
    <form
      ref={formRef}
      className="flex flex-col gap-4"
      noValidate
      data-testid="bind-inbox-choose"
      onSubmit={(event) => {
        event.preventDefault();
        props.onContinue();
        // An empty PRN keeps the step. The field with the mistake gets the focus.
        if (targetOf(props.choice) === null) prnRef.current?.focus();
      }}
    >
      <DialogHeader>
        <DialogTitle className="break-words">Bind an inbox to {props.agentName}</DialogTitle>
        <DialogDescription className="sr-only">Choose the principal of the inbox.</DialogDescription>
      </DialogHeader>
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-2 text-sm font-medium">Principal</legend>
        <Choice
          name={id}
          checked={choice.kind === 'me'}
          onSelect={() => {
            props.onChange({ kind: 'me' });
          }}
        >
          {props.callerName === null ? 'Me' : `Me (${props.callerName})`}
        </Choice>
        {accounts.length === 0 ? null : (
          <>
            <Choice
              name={id}
              checked={choice.kind === 'listed'}
              onSelect={() => {
                props.onChange({ kind: 'listed', listed: choice.listed === '' ? (accounts[0]?.prn ?? '') : choice.listed });
              }}
            >
              A service account of this organization
            </Choice>
            <select
              className={CONTROL_CLASS}
              aria-label="Service account"
              value={choice.listed === '' ? accounts[0]?.prn : choice.listed}
              onChange={(event) => {
                props.onChange({ kind: 'listed', listed: event.currentTarget.value });
              }}
            >
              {accounts.map((account) => (
                <option key={account.prn} value={account.prn}>
                  {account.name}
                </option>
              ))}
            </select>
          </>
        )}
        {offersPrn ? (
          <>
            <Choice
              name={id}
              checked={choice.kind === 'other'}
              onSelect={() => {
                props.onChange({ kind: 'other' });
              }}
            >
              Another service account (PRN)
            </Choice>
            <input
              ref={prnRef}
              className={CONTROL_CLASS}
              aria-label="PRN of the service account"
              {...(prnError === null ? {} : { 'aria-invalid': true, 'aria-describedby': `${id}-error` })}
              value={choice.other}
              spellCheck={false}
              autoCapitalize="off"
              autoComplete="off"
              onChange={(event) => {
                props.onChange({ kind: 'other', other: event.currentTarget.value });
              }}
            />
          </>
        ) : null}
      </fieldset>
      <div role="status" className="text-sm">
        {choices === null ? <p>Loading the service accounts…</p> : null}
        {choices?.kind === 'ok' && choices.truncated ? <p>{accounts.length === 0 ? BIND_LIST_CUT_EMPTY_TEXT : BIND_LIST_CUT_TEXT}</p> : null}
        {choices?.kind === 'forbidden' ? <p>{BIND_LIST_FORBIDDEN_TEXT}</p> : null}
        {choices?.kind === 'unavailable' ? <p>The list of service accounts is not available.</p> : null}
        {choices?.kind === 'relogin' ? (
          <>
            <p>
              {PRESENTATION_COPY.relogin.title}. {PRESENTATION_COPY.relogin.body}
            </p>
            <SignInAgain returnTo={props.returnTo} newTab />
          </>
        ) : null}
        {prnError === null ? null : (
          <p id={`${id}-error`} className="text-destructive">
            {prnError}
          </p>
        )}
      </div>
      <DialogFooter>
        <button type="button" className={SECONDARY_BUTTON_CLASS} onClick={props.onCancel}>
          Cancel
        </button>
        <button type="submit" className={PRIMARY_BUTTON_CLASS} disabled={props.checking}>
          Continue
        </button>
      </DialogFooter>
    </form>
  );
}

function Outcome({ outcome, target, returnTo }: { outcome: BindInboxResult | null; target: BindTarget['kind']; returnTo: string }): ReactElement | null {
  if (outcome === null || outcome.kind === 'bound') return null;
  if (outcome.kind === 'invalid') return <p>{BIND_FAILURE_COPY.invalid}</p>;
  if (outcome.kind === 'relogin') {
    return (
      <>
        <p>
          {PRESENTATION_COPY.relogin.title}. {PRESENTATION_COPY.relogin.body}
        </p>
        {/* A new tab, so this dialog keeps the choice. */}
        <SignInAgain returnTo={returnTo} newTab />
      </>
    );
  }
  const { failure } = outcome;
  const text =
    failure === 'inbox-exists' || failure === 'agent-archived' || failure === 'unknown'
      ? BIND_FAILURE_COPY[failure]
      : failure === 'forbidden'
        ? BIND_FAILURE_COPY[target === 'me' ? 'forbiddenMe' : 'forbiddenServiceAccount']
        : `${PRESENTATION_COPY[outcome.presentation].title}. ${PRESENTATION_COPY[outcome.presentation].body}`;
  return (
    <>
      <p>{text}</p>
      <CorrelationReference id={outcome.correlationId} />
    </>
  );
}

export type BindConfirmStepProps = {
  readonly name: string;
  readonly target: BindTarget['kind'];
  readonly outcome: BindInboxResult | null;
  readonly busy: boolean;
  readonly returnTo: string;
  readonly onBack: () => void;
  readonly onConfirm: () => void;
};

export function BindConfirmStep(props: BindConfirmStepProps): ReactElement {
  const backRef = useRef<HTMLButtonElement>(null);
  // The focus starts on Back: Enter must not bind, because a bind cannot be undone. The disabled
  // buttons of a running bind lose the focus, so it comes back to Back after an error.
  useEffect(() => {
    if (!props.busy) backRef.current?.focus();
  }, [props.busy]);
  return (
    <div className="flex flex-col gap-4" data-testid="bind-inbox-confirm">
      <DialogHeader>
        <DialogTitle className="break-all">Bind an inbox for {props.name}?</DialogTitle>
        <DialogDescription>{BIND_WARNING}</DialogDescription>
      </DialogHeader>
      {/* Always mounted, so a screen reader announces the text that comes into it. */}
      <div role="alert" className="text-sm">
        <Outcome outcome={props.outcome} target={props.target} returnTo={props.returnTo} />
      </div>
      <DialogFooter>
        <button ref={backRef} type="button" className={SECONDARY_BUTTON_CLASS} disabled={props.busy} onClick={props.onBack}>
          Back
        </button>
        <button
          type="button"
          className={PRIMARY_BUTTON_CLASS}
          disabled={props.busy}
          onClick={(event) => {
            // A double click on Continue can put its second click on this button: the place of the button
            // depends on the height of the two steps. That click must not bind.
            if (event.detail > 1) return;
            props.onConfirm();
          }}
        >
          Bind inbox
        </button>
      </DialogFooter>
    </div>
  );
}

/** The message of the page after a bind. `orgHref` is the organization page: lib/nav.ts is server-only. */
export function BoundMessage({ orgHref, inboxId }: { orgHref: string; inboxId: string | null }): ReactElement | null {
  if (inboxId === null) return null;
  return (
    <p className="text-sm">
      {BOUND_TEXT}{' '}
      <Link prefetch={false} href={`${orgHref}/inboxes/${inboxId}`} className="underline">
        {BOUND_LINK}
      </Link>
    </p>
  );
}
