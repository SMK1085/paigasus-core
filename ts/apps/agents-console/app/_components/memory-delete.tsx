// SPDX-License-Identifier: Apache-2.0
'use client';

// The Delete button of an open memory file and its dialog (SMA-799 PR 3, Task 9). The dialog names the
// file, and with a run of the inbox it warns first. The panel sends the loaded version. Focus: a dialog
// that closes gives the focus back to the button. The button uses aria-disabled after hydration, so it
// keeps the focus while a delete runs and after a failure. After a success the button is gone, and the
// panel moves the focus to the list.
import { useRef, type ReactElement } from 'react';
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { MEMORY_COPY } from './memory-copy';
import { Untrusted } from './untrusted';

/** The text of the dialog. Apart from the dialog, so a static render shows it. */
export function MemoryDeleteText({ path, runActive, dirty }: { readonly path: string; readonly runActive: boolean; readonly dirty: boolean }): ReactElement {
  return (
    <div className="flex flex-col gap-2 text-sm" data-testid="memory-delete-text">
      <p className="break-all" data-testid="memory-delete-file">
        File: <Untrusted>{path}</Untrusted>
      </p>
      <p>{MEMORY_COPY.deleteBody}</p>
      {runActive ? <p data-testid="memory-delete-run-warning">{MEMORY_COPY.deleteRunActive}</p> : null}
      {dirty ? <p data-testid="memory-delete-dirty">{MEMORY_COPY.deleteDirty}</p> : null}
    </div>
  );
}

export type MemoryDeleteProps = {
  readonly path: string;
  readonly runActive: boolean;
  readonly dirty: boolean;
  readonly hydrated: boolean;
  /** The model allows a delete now (`deleteRequest` is not null). */
  readonly enabled: boolean;
  readonly deleting: boolean;
  readonly onConfirm: () => void;
};

export function MemoryDelete(props: MemoryDeleteProps): ReactElement {
  const triggerRef = useRef<HTMLButtonElement>(null);
  return (
    <Dialog>
      <DialogTrigger asChild>
        <button
          ref={triggerRef}
          type="button"
          className={`${SECONDARY_BUTTON_CLASS} aria-disabled:opacity-50`}
          disabled={!props.hydrated}
          aria-disabled={props.hydrated && !props.enabled ? true : undefined}
          onClick={(event) => {
            // Radix skips its own handler when the default is prevented, so the dialog does not open.
            if (!props.enabled) event.preventDefault();
          }}
          data-testid="memory-delete"
        >
          {props.deleting ? MEMORY_COPY.deleting : MEMORY_COPY.delete}
        </button>
      </DialogTrigger>
      <DialogContent
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          triggerRef.current?.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{MEMORY_COPY.deleteTitle}</DialogTitle>
          <DialogDescription className="sr-only">{MEMORY_COPY.deleteBody}</DialogDescription>
        </DialogHeader>
        <MemoryDeleteText path={props.path} runActive={props.runActive} dirty={props.dirty} />
        <DialogFooter>
          <DialogClose asChild>
            <button type="button" className={SECONDARY_BUTTON_CLASS} data-testid="memory-delete-cancel">
              {MEMORY_COPY.deleteCancel}
            </button>
          </DialogClose>
          <DialogClose asChild>
            <button type="button" className={PRIMARY_BUTTON_CLASS} data-testid="memory-delete-confirm" onClick={props.onConfirm}>
              {MEMORY_COPY.deleteConfirm}
            </button>
          </DialogClose>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
