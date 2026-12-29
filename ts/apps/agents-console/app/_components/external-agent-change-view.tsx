// SPDX-License-Identifier: Apache-2.0
//
// The content of the dialog of one change of an external agent (SMA-1041). No state: a test renders the
// parts with renderToStaticMarkup.
import { useEffect, useRef, type ReactElement } from 'react';
import { DialogDescription, DialogFooter, DialogHeader, DialogTitle, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { EXTERNAL_CHANGE_COPY, EXTERNAL_CHANGE_UNKNOWN, externalFailureText, type ExternalChange } from './external-copy';
import { Untrusted } from './untrusted';

export function ExternalChangeOutcome({ outcome, returnTo }: { readonly outcome: ChangeExternalResult | null; readonly returnTo: string }): ReactElement | null {
  if (outcome === null || outcome.kind === 'done') return null;
  if (outcome.kind === 'invalid') return <p>{PRESENTATION_COPY['invalid-input'].title}</p>;
  if (outcome.kind === 'relogin') {
    return (
      <>
        <p>
          {PRESENTATION_COPY.relogin.title}. {PRESENTATION_COPY.relogin.body}
        </p>
        <SignInAgain returnTo={returnTo} />
      </>
    );
  }
  return (
    <>
      <p>{externalFailureText(outcome, EXTERNAL_CHANGE_UNKNOWN)}</p>
      <CorrelationReference id={outcome.correlationId} />
    </>
  );
}

export type ExternalChangeStepProps = {
  readonly change: ExternalChange;
  readonly label: string;
  readonly outcome: ChangeExternalResult | null;
  readonly busy: boolean;
  readonly returnTo: string;
  readonly onCancel: () => void;
  readonly onConfirm: () => void;
};

export function ExternalChangeStep(props: ExternalChangeStepProps): ReactElement {
  const cancelRef = useRef<HTMLButtonElement>(null);
  // The focus starts on Cancel: Enter must not archive. The disabled buttons of a running change lose the
  // focus, so it comes back to Cancel after an error.
  useEffect(() => {
    if (!props.busy) cancelRef.current?.focus();
  }, [props.busy]);
  const copy = EXTERNAL_CHANGE_COPY[props.change];
  return (
    <div className="flex flex-col gap-4" data-testid="external-agent-confirm">
      <DialogHeader>
        <DialogTitle>{copy.title}</DialogTitle>
        <DialogDescription>{copy.body}</DialogDescription>
      </DialogHeader>
      <p className="text-sm wrap-anywhere">
        Agent: <Untrusted>{props.label}</Untrusted>
      </p>
      {/* Always mounted, so a screen reader announces the text that comes into it. */}
      <div role="alert" className="text-sm">
        <ExternalChangeOutcome outcome={props.outcome} returnTo={props.returnTo} />
      </div>
      <DialogFooter>
        <button ref={cancelRef} type="button" className={SECONDARY_BUTTON_CLASS} disabled={props.busy} onClick={props.onCancel}>
          Cancel
        </button>
        <button type="button" className={PRIMARY_BUTTON_CLASS} disabled={props.busy} data-testid="external-agent-confirm-button" onClick={props.onConfirm}>
          {copy.button}
        </button>
      </DialogFooter>
    </div>
  );
}
