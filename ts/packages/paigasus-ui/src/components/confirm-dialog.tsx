// SPDX-License-Identifier: Apache-2.0
'use client';

import { useLayoutEffect, useRef, useState, type ReactElement, type ReactNode } from 'react';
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
  /**
   * The action runs. The buttons are disabled and Escape does not close the dialog.
   * The caller owns this flag when `onConfirm` returns no promise. Set it in the click itself, or
   * call the action in a transition. Clear it after each result, errors included.
   */
  readonly pending?: boolean;
  /** A refusal of the action. The caller renders the alert, and clears it when the action starts again. */
  readonly error?: ReactNode;
  /**
   * Does not close the dialog. The caller closes it after a success.
   *
   * If it returns a promise, the dialog is pending until the promise settles, and it does not call
   * `onConfirm` again in that time. A rejection ends the pending state and goes to `reportError`.
   * The promise must settle: the user cannot close the dialog before that.
   *
   * If it returns no promise, the dialog ignores only the second click of a mouse double click.
   * Use `pending` to refuse all other presses.
   */
  readonly onConfirm: () => unknown;
  /**
   * Gives the element for the first focus, for example the only field of `children`. Omit it for Cancel. Cancel also
   * gets the focus when this gives null. While the dialog is pending, the content gets the focus in all cases.
   */
  readonly initialFocus?: () => HTMLElement | null;
  /**
   * Runs when the dialog closes, before the focus moves. With a trigger, the focus goes to the
   * trigger. With no trigger, it goes back to the element that had the focus when the dialog opened.
   * If that element can be gone after the action (a deleted row), call preventDefault and move the
   * focus here. preventDefault stops the default in all cases.
   */
  readonly onCloseAutoFocus?: (event: Event) => void;
  readonly 'data-testid'?: string;
};

function isThenable(value: unknown): value is PromiseLike<unknown> {
  return typeof (value as { then?: unknown } | null | undefined)?.then === 'function';
}

/*
 * A question before a destructive action. It uses AlertDialog, so a click outside does not close it.
 * The confirm button is not AlertDialog.Action, because that part closes the dialog on each click.
 * The overlay and content classes are those of dialog.tsx. See the note there about `duration-200`.
 * The content also has a maximum height and scrolls, so a tall dialog stays on a short screen.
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
  initialFocus,
  onCloseAutoFocus,
  'data-testid': testId,
}: ConfirmDialogProps): ReactElement {
  // The promise of onConfirm did not settle yet. The ref stops a press that comes before a render.
  const inFlightRef = useRef(false);
  const [running, setRunning] = useState(false);
  const busy = pending || running;

  const contentRef = useRef<HTMLDivElement>(null);
  const openerRef = useRef<Element | null>(null);

  // A layout effect of the first commit runs before the content mounts, so the focus is on the opener.
  useLayoutEffect(() => {
    if (open) openerRef.current = document.activeElement;
  }, [open]);

  // The browser drops the focus of a button that becomes disabled. The focus must not leave the dialog.
  useLayoutEffect(() => {
    if (busy) contentRef.current?.focus();
  }, [busy]);

  // The content stays for the close animation and the buttons are disabled. Keep the focus in it.
  useLayoutEffect(() => {
    if (!open && contentRef.current?.contains(document.activeElement)) contentRef.current.focus();
  }, [open]);

  function settle(): void {
    inFlightRef.current = false;
    setRunning(false);
  }

  function confirm(): void {
    // A closed dialog can stay on the screen for its close animation.
    if (!open || inFlightRef.current) return;
    inFlightRef.current = true;
    let result: unknown;
    try {
      result = onConfirm();
    } catch (error_) {
      settle();
      throw error_;
    }
    if (!isThenable(result)) {
      settle();
      return;
    }
    setRunning(true);
    result.then(settle, (reason: unknown) => {
      settle();
      reportError(reason);
    });
  }

  function handleOpenAutoFocus(event: Event): void {
    // While the dialog is pending, Cancel is disabled, so it cannot take the focus.
    const target = busy ? contentRef.current : (initialFocus?.() ?? null);
    // Radix gives the focus to Cancel.
    if (target === null) return;
    event.preventDefault();
    target.focus();
  }

  function handleCloseAutoFocus(event: Event): void {
    onCloseAutoFocus?.(event);
    // Strict mode runs this while the dialog stays open. A real close removes the content first.
    if (event.defaultPrevented || trigger !== undefined || contentRef.current?.isConnected) return;
    // Radix would focus its trigger, and there is none.
    const opener = openerRef.current;
    if (opener instanceof HTMLElement && opener.isConnected) {
      event.preventDefault();
      opener.focus();
    }
  }

  return (
    <AlertDialog.Root open={open} onOpenChange={onOpenChange}>
      {trigger === undefined ? null : <AlertDialog.Trigger asChild>{trigger}</AlertDialog.Trigger>}
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 bg-overlay fixed inset-0 z-50 duration-200" />
        <AlertDialog.Content
          ref={contentRef}
          tabIndex={-1}
          data-testid={testId}
          className="bg-popover text-popover-foreground border-border data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 fixed top-1/2 left-1/2 z-50 grid max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] max-w-lg -translate-x-1/2 -translate-y-1/2 gap-4 overflow-y-auto border p-6 shadow-lg duration-200 rounded-pgs"
          onEscapeKeyDown={(event) => {
            if (busy) event.preventDefault();
          }}
          onOpenAutoFocus={handleOpenAutoFocus}
          onCloseAutoFocus={handleCloseAutoFocus}
        >
          <DialogHeader>
            <AlertDialog.Title className="text-lg leading-none font-semibold">{title}</AlertDialog.Title>
            <AlertDialog.Description className="text-muted-foreground text-sm">{description}</AlertDialog.Description>
          </DialogHeader>
          {children}
          {error}
          <DialogFooter>
            <AlertDialog.Cancel asChild>
              <Button disabled={busy || !open}>{cancelLabel}</Button>
            </AlertDialog.Cancel>
            <Button
              variant={tone}
              pending={busy}
              disabled={!open}
              onClick={(event) => {
                // detail counts the clicks of a mouse multiple click. A key press gives 0.
                if (event.detail > 1) return;
                confirm();
              }}
            >
              {confirmLabel}
            </Button>
          </DialogFooter>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  );
}
