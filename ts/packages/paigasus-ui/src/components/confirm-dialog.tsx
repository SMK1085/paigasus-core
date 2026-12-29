// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement, ReactNode } from 'react';
import { AlertDialog } from 'radix-ui';
import { Button } from './button';
import { DialogFooter, DialogHeader } from './dialog';

export type ConfirmDialogProps = {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  /** One element, for example a Button. Omit it when a parent opens the dialog for a row. */
  readonly trigger?: ReactElement;
  readonly title: ReactNode;
  /** Says what happens, and names the object. */
  readonly description: ReactNode;
  /** More content below the description, for example a warning. */
  readonly children?: ReactNode;
  readonly confirmLabel: string;
  readonly cancelLabel?: string;
  readonly tone?: 'danger' | 'primary';
  readonly pending?: boolean;
  /** A refusal of the action. The caller renders the alert. */
  readonly error?: ReactNode;
  /** Does not close the dialog. The caller closes it after a success. */
  readonly onConfirm: () => void;
  /** With no trigger, call preventDefault and move the focus here. Otherwise the focus goes to the body. */
  readonly onCloseAutoFocus?: (event: Event) => void;
  readonly 'data-testid'?: string;
};

/*
 * A question before a destructive action. It uses AlertDialog, so a click outside does not close it.
 * The confirm button is not AlertDialog.Action, because that part closes the dialog on each click.
 * The overlay and content classes are those of dialog.tsx. See the note there about `duration-200`.
 */
export function ConfirmDialog({
  open,
  onOpenChange,
  trigger,
  title,
  description,
  children,
  confirmLabel,
  cancelLabel = 'Cancel',
  tone = 'danger',
  pending = false,
  error,
  onConfirm,
  onCloseAutoFocus,
  'data-testid': testId,
}: ConfirmDialogProps): ReactElement {
  return (
    <AlertDialog.Root open={open} onOpenChange={onOpenChange}>
      {trigger === undefined ? null : <AlertDialog.Trigger asChild>{trigger}</AlertDialog.Trigger>}
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 bg-overlay fixed inset-0 z-50 duration-200" />
        <AlertDialog.Content
          data-testid={testId}
          className="bg-popover text-popover-foreground border-border data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 fixed top-1/2 left-1/2 z-50 grid w-[calc(100%-2rem)] max-w-lg -translate-x-1/2 -translate-y-1/2 gap-4 border p-6 shadow-lg duration-200 rounded-pgs"
          onEscapeKeyDown={(event) => {
            if (pending) event.preventDefault();
          }}
          {...(onCloseAutoFocus === undefined ? {} : { onCloseAutoFocus })}
        >
          <DialogHeader>
            <AlertDialog.Title className="text-lg leading-none font-semibold">{title}</AlertDialog.Title>
            <AlertDialog.Description className="text-muted-foreground text-sm">{description}</AlertDialog.Description>
          </DialogHeader>
          {children}
          {error}
          <DialogFooter>
            <AlertDialog.Cancel asChild>
              <Button disabled={pending}>{cancelLabel}</Button>
            </AlertDialog.Cancel>
            <Button variant={tone} pending={pending} onClick={onConfirm}>
              {confirmLabel}
            </Button>
          </DialogFooter>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  );
}
