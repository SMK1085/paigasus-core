// SPDX-License-Identifier: Apache-2.0
'use client';

// The Delete button of an open memory file, and the dialog that asks before the delete (SMA-799 PR 3,
// Task 9). The dialog names the file, and with a run of the inbox it warns first. The panel sends the
// loaded version. The PANEL holds the dialog: after a delete the editor and its button go away, and the
// answer must still close the dialog and show the message. The button uses aria-disabled after hydration,
// so it keeps the focus while a delete runs and after a failure.
import type { ReactElement, ReactNode } from 'react';
import { Button, ConfirmDialog } from '@paigasus/ui';
import { MEMORY_COPY } from './memory-copy';
import { Untrusted } from './untrusted';

/** The file and the warnings of the dialog. Apart from the dialog, so a static render shows it. */
export function MemoryDeleteText({ path, runActive, dirty }: { readonly path: string; readonly runActive: boolean; readonly dirty: boolean }): ReactElement {
  return (
    <div className="flex flex-col gap-2 text-sm" data-testid="memory-delete-text">
      <p className="break-all" data-testid="memory-delete-file">
        File: <Untrusted>{path}</Untrusted>
      </p>
      {runActive ? <p data-testid="memory-delete-run-warning">{MEMORY_COPY.deleteRunActive}</p> : null}
      {dirty ? <p data-testid="memory-delete-dirty">{MEMORY_COPY.deleteDirty}</p> : null}
    </div>
  );
}

export function MemoryDeleteDialog(props: {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly path: string;
  readonly runActive: boolean;
  readonly dirty: boolean;
  readonly pending: boolean;
  readonly error: ReactNode;
  readonly onConfirm: () => void;
  readonly onCloseAutoFocus: (event: Event) => void;
}): ReactElement {
  return (
    <ConfirmDialog
      data-testid="memory-delete-dialog"
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={MEMORY_COPY.deleteTitle}
      description={MEMORY_COPY.deleteBody}
      confirmLabel={MEMORY_COPY.deleteConfirm}
      cancelLabel={MEMORY_COPY.deleteCancel}
      pending={props.pending}
      error={props.error}
      onConfirm={props.onConfirm}
      onCloseAutoFocus={props.onCloseAutoFocus}
    >
      <MemoryDeleteText path={props.path} runActive={props.runActive} dirty={props.dirty} />
    </ConfirmDialog>
  );
}

export type MemoryDeleteProps = {
  readonly hydrated: boolean;
  /** The model allows a delete now (`deleteRequest` is not null). */
  readonly enabled: boolean;
  readonly deleting: boolean;
  /** Opens the dialog. */
  readonly onAsk: () => void;
};

export function MemoryDelete(props: MemoryDeleteProps): ReactElement {
  return (
    <Button
      disabled={!props.hydrated}
      aria-disabled={props.hydrated && !props.enabled ? true : undefined}
      aria-haspopup="dialog"
      onClick={() => {
        if (props.enabled) props.onAsk();
      }}
      data-testid="memory-delete"
    >
      {props.deleting ? MEMORY_COPY.deleting : MEMORY_COPY.delete}
    </Button>
  );
}
