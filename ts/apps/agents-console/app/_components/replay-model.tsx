// SPDX-License-Identifier: Apache-2.0
//
// The model of the replay dialogs (SMA-799 Task 11), with no hooks and no 'use client' marker, so a test
// renders it with renderToStaticMarkup.
//
// THE FLAG. `confirmEndApproval` is a literal of the FORM of a stage: the first dialog has `false`, the
// second has `true`. No state holds it. So a user who closes the second dialog and starts again has the
// first form again, and the first submit sends false.
import type { ReactElement } from 'react';
import { DialogFooter, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ReplayState } from '../(console)/orgs/[org]/inboxes/[inbox]/state';

export type ReplayFormStage = 'first' | 'second';

export function ReplayFields({ stage, inboxPrn, eventId }: { readonly stage: ReplayFormStage; readonly inboxPrn: string; readonly eventId: string }): ReactElement {
  return (
    <>
      <input type="hidden" name="inboxPrn" value={inboxPrn} />
      <input type="hidden" name="eventId" value={eventId} />
      <input type="hidden" name="confirmEndApproval" value={stage === 'second' ? 'true' : 'false'} />
    </>
  );
}

/**
 * What the result of the first submit asks for. `second`: the owner confirms that the replay ends the
 * approval request. `refused`: an administrator, or a refusal after the confirmation, gets the refusal
 * text and no button that sends the flag. `closed`: nothing to ask.
 */
export function replayStage(state: ReplayState, input: { readonly owner: boolean; readonly dismissed: boolean }): 'second' | 'refused' | 'closed' {
  if (state === null) return 'closed';
  if (state.kind === 'failure' && state.failure === 'ends-approval') return 'refused';
  if (state.kind !== 'confirm-end-approval') return 'closed';
  if (!input.owner) return 'refused';
  return input.dismissed ? 'closed' : 'second';
}

/**
 * The form of one dialog. While a submit runs (`pending`) Cancel and the submit button are disabled, so a
 * dialog cannot be left half way: the answer may still say that the replay happened.
 */
export function ReplayForm({
  stage,
  slow,
  slowNotice,
  inboxPrn,
  eventId,
  pending,
  submitLabel,
  submitTestId,
  cancelLabel,
  onCancel,
  action,
}: {
  readonly stage: ReplayFormStage;
  /** The submit lasts long, so the answer may be lost: the notice shows INSIDE the dialog, which blocks the page behind it. */
  readonly slow: boolean;
  readonly slowNotice: ReactElement;
  readonly inboxPrn: string;
  readonly eventId: string;
  readonly pending: boolean;
  readonly submitLabel: string;
  readonly submitTestId: string;
  readonly cancelLabel: string;
  readonly onCancel: () => void;
  readonly action: (data: FormData) => void;
}): ReactElement {
  return (
    <form action={action}>
      <ReplayFields stage={stage} inboxPrn={inboxPrn} eventId={eventId} />
      {/* Always mounted, so a screen reader announces the notice when it comes in. The link works while Cancel and Close are disabled. */}
      <div aria-live="polite" data-testid="replay-slow-region">
        {pending && slow ? <div data-testid="replay-slow">{slowNotice}</div> : null}
      </div>
      <DialogFooter>
        <button type="button" disabled={pending} onClick={onCancel} className={SECONDARY_BUTTON_CLASS} data-testid="replay-cancel">
          {cancelLabel}
        </button>
        <button type="submit" disabled={pending} className={PRIMARY_BUTTON_CLASS} data-testid={submitTestId}>
          {submitLabel}
        </button>
      </DialogFooter>
    </form>
  );
}
