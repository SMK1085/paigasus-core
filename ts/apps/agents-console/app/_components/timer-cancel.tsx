// SPDX-License-Identifier: Apache-2.0
'use client';

// The dialog that asks before a timer is cancelled. A cancel is final, so only the confirm button sends.
// The panel holds one dialog for all rows: a row can go away while its dialog is open.
import type { ComponentPropsWithoutRef, ReactElement, ReactNode } from 'react';
import { ConfirmDialog } from '@paigasus/ui';
import { TIMER_COPY } from './timer-copy';

/** The text of the dialog. Apart from the dialog, so a static render shows it. In the dialog it is the description. */
export function TimerCancelDialogText(props: ComponentPropsWithoutRef<'span'>): ReactElement {
  return (
    <span {...props} className="text-foreground text-sm" data-testid="timer-cancel-text">
      {TIMER_COPY.cancelBody}
    </span>
  );
}

export function TimerCancelDialog(props: {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  /** Names the timer of the row. */
  readonly target: ReactNode;
  readonly pending: boolean;
  readonly error: ReactNode;
  readonly onConfirm: () => void;
  readonly onCloseAutoFocus: (event: Event) => void;
}): ReactElement {
  return (
    <ConfirmDialog
      data-testid="timer-cancel-dialog"
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={TIMER_COPY.cancelTitle}
      description={<TimerCancelDialogText />}
      confirmLabel={TIMER_COPY.cancelConfirm}
      cancelLabel={TIMER_COPY.cancelKeep}
      pending={props.pending}
      error={props.error}
      onConfirm={props.onConfirm}
      onCloseAutoFocus={props.onCloseAutoFocus}
    >
      {props.target}
    </ConfirmDialog>
  );
}
