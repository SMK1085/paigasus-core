// SPDX-License-Identifier: Apache-2.0
'use client';

// The state of the dialog that confirms one change of an external agent (SMA-1041, SMA-1045).
//
// After a success the dialog closes, a toast says what happened, the focus moves, then router.refresh()
// runs one time. A refusal that says that this page is old (staleText) stays in the dialog. When the user
// closes it, the message shows on the page, gets the focus, and the page refreshes. After a lost answer the
// change can be complete, so the page refreshes too when the user closes the dialog. It shows no message.
//
// The access card (SMA-1073) uses it with results of its own, so the type of the result is a parameter.
import { useRef, useState, useTransition, type RefObject } from 'react';
import { useRouter } from 'next/navigation';
import { useHydrated, useToast } from '@paigasus/ui';
import { closeFocus } from './bind-inbox-submit';
import { submitOnce, type LostAnswer } from './external-agent-submit';

/** The part of a result that the hook reads. */
type ChangeResult = { readonly kind: 'done' } | { readonly kind: 'invalid' } | { readonly kind: 'relogin' } | { readonly kind: 'failure'; readonly failure: string };
type Done<R> = Extract<R, { readonly kind: 'done' }>;

export type ExternalChangeDeps<K extends string, R extends ChangeResult> = {
  readonly initial: K;
  readonly call: (change: K) => Promise<R>;
  /** The text of the toast. */
  readonly doneText: (change: K, result: Done<R>) => string;
  /** A text that must stay on the page after a success, or null. */
  readonly doneMessage?: (change: K, result: Done<R>) => string | null;
  /** The message of the page after an answer that says that the page is old, else null. */
  readonly staleText: (result: R | LostAnswer) => string | null;
  /**
   * The focus when the dialog is gone, after a success or a lost answer. The refresh can remove the button of
   * the change, so the target must be an element that stays.
   */
  readonly focusAfter: (change: K, trigger: HTMLElement | null) => void;
};

export type ExternalChangeState<K extends string, R extends ChangeResult> = {
  readonly hydrated: boolean;
  readonly pending: boolean;
  readonly open: boolean;
  /** It stays after a close, so the text does not change while the dialog goes away. */
  readonly change: K;
  /** The refusal that the open dialog shows. */
  readonly outcome: R | LostAnswer | null;
  /** The message on the page: after the user closed the dialog of an old page, or from `doneMessage`. */
  readonly message: string | null;
  readonly messageRef: RefObject<HTMLDivElement | null>;
  /** Opens the dialog for `change`. `trigger` gets the focus back. */
  readonly begin: (change: K, trigger: HTMLButtonElement) => void;
  /** Does nothing while a change runs. */
  readonly close: () => void;
  readonly confirm: () => void;
  /** The `onCloseAutoFocus` of the dialog. */
  readonly closed: (event: Event) => void;
};

/** Moves the focus to the heading of a section, for when no button is left. */
export function focusHeading(testId: string): void {
  const heading = document.querySelector<HTMLElement>(`[data-testid="${testId}"] h2`);
  heading?.setAttribute('tabindex', '-1');
  heading?.focus();
}

export function useExternalChange<K extends string, R extends ChangeResult>(deps: ExternalChangeDeps<K, R>): ExternalChangeState<K, R> {
  const router = useRouter();
  const hydrated = useHydrated();
  const toast = useToast();
  const [pending, startTransition] = useTransition();
  const [open, setOpen] = useState(false);
  const [change, setChange] = useState<K>(deps.initial);
  const [outcome, setOutcome] = useState<R | LostAnswer | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  /** The message of an answer that says that this page is old. A later answer of another kind keeps it. */
  const [stale, setStale] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const messageRef = useRef<HTMLDivElement>(null);
  const lockRef = useRef(false);
  /** The page must refresh when the dialog is gone. */
  const refreshRef = useRef(false);
  /** The change worked. */
  const doneRef = useRef(false);

  const begin = (next: K, trigger: HTMLButtonElement): void => {
    triggerRef.current = trigger;
    lockRef.current = false;
    refreshRef.current = false;
    doneRef.current = false;
    setChange(next);
    setOutcome(null);
    setMessage(null);
    setStale(null);
    setOpen(true);
  };

  const close = (): void => {
    if (pending) return;
    setMessage(stale);
    setOpen(false);
  };

  const confirm = (): void => {
    // Enter in a form of the dialog does not go through the checks of the confirm button. The form stays in
    // the page for the close animation, so a closed dialog can get a submit too.
    if (!open || pending) return;
    setOutcome(null);
    submitOnce<R>(lockRef, () => deps.call(change), {
      run: startTransition,
      settle: (result) => {
        if (result.kind !== 'done') {
          const text = deps.staleText(result);
          const lost = result.kind === 'failure' && result.failure === 'unknown';
          if (text !== null || lost) refreshRef.current = true;
          // A state update after an `await` is not part of the transition. The second `startTransition` makes
          // the refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
          startTransition(() => {
            setOutcome(result);
            if (text !== null) setStale(text);
          });
          return false;
        }
        refreshRef.current = true;
        doneRef.current = true;
        // Called where the answer arrives, not in an effect.
        const done = result as Done<R>;
        toast(deps.doneText(change, done));
        setMessage(deps.doneMessage?.(change, done) ?? null);
        setOpen(false);
        return true;
      },
    });
  };

  const closed = (event: Event): void => {
    event.preventDefault();
    const done = doneRef.current;
    doneRef.current = false;
    closeFocus(refreshRef, {
      focusMessage: () => {
        if (done || stale === null) deps.focusAfter(change, triggerRef.current);
        else messageRef.current?.focus();
      },
      focusTrigger: () => {
        // A refresh can remove the button while its dialog is open.
        if (triggerRef.current?.isConnected === true) triggerRef.current.focus();
        else deps.focusAfter(change, triggerRef.current);
      },
      refresh: () => {
        router.refresh();
      },
    });
  };

  return { hydrated, pending, open, change, outcome, message, messageRef, begin, close, confirm, closed };
}
