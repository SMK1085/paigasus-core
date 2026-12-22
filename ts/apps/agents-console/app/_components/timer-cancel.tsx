// SPDX-License-Identifier: Apache-2.0
'use client';

// The Cancel button of a timer row and its dialog. A cancel is final, so only the confirm button sends.
// A dialog that closes gives the focus back to the row button.
import { useRef, type ReactElement } from 'react';
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { TIMER_COPY } from './timer-copy';

/** The text of the dialog. Apart from the dialog, so a static render shows it. */
export function TimerCancelDialogText(): ReactElement {
  return (
    <p className="text-sm" data-testid="timer-cancel-text">
      {TIMER_COPY.cancelBody}
    </p>
  );
}

export function TimerCancel({ enabled, onConfirm }: { readonly enabled: boolean; readonly onConfirm: () => void }): ReactElement {
  const triggerRef = useRef<HTMLButtonElement>(null);
  return (
    <Dialog>
      <DialogTrigger asChild>
        <button ref={triggerRef} type="button" className={SECONDARY_BUTTON_CLASS} disabled={!enabled} data-testid="timer-cancel">
          {TIMER_COPY.cancel}
        </button>
      </DialogTrigger>
      <DialogContent
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          triggerRef.current?.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{TIMER_COPY.cancelTitle}</DialogTitle>
          <DialogDescription className="sr-only">{TIMER_COPY.cancelBody}</DialogDescription>
        </DialogHeader>
        <TimerCancelDialogText />
        <DialogFooter>
          <DialogClose asChild>
            <button type="button" className={SECONDARY_BUTTON_CLASS} data-testid="timer-cancel-keep">
              {TIMER_COPY.cancelKeep}
            </button>
          </DialogClose>
          <DialogClose asChild>
            <button type="button" className={PRIMARY_BUTTON_CLASS} data-testid="timer-cancel-confirm" onClick={onConfirm}>
              {TIMER_COPY.cancelConfirm}
            </button>
          </DialogClose>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
