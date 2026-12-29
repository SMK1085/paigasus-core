// SPDX-License-Identifier: Apache-2.0
'use client';

import { createContext, use, useCallback, useEffect, useRef, useState, type ReactElement, type ReactNode } from 'react';

/*
 * Hand-written, no dependency. A toast is one plain sentence after an action whose form or dialog
 * goes away.
 *
 * The region is always in the DOM. Screen readers only announce a change of a live region that
 * exists already. `aria-live` also keeps the region out of the `aria-hidden` that an open Radix
 * dialog sets on the page. The region has no `role="status"`: a page can have its own status.
 */

const TOAST_DURATION_MS = 8_000;
const MAX_TOASTS = 3;

type ShowToast = (message: string) => void;

type Toast = { readonly id: number; readonly message: string };

const ToastContext = createContext<ShowToast | null>(null);

// The events with which an open Radix layer reads that the user went outside it, and then closes.
const OUTSIDE_EVENTS = ['pointerdown', 'focusin'] as const;

/*
 * Stops those events on the region, before they reach `document`, where Radix listens. A React
 * `stopPropagation` cannot do this: the Next app router hydrates `document`, so React's listener is
 * on the same node as the Radix listener.
 *
 * A React handler for one of these events, in a toast, must be a capture handler. A bubble handler
 * never runs.
 */
function keepEventsInRegion(region: HTMLDivElement): () => void {
  const stop = (event: Event): void => {
    event.stopPropagation();
  };
  for (const type of OUTSIDE_EVENTS) region.addEventListener(type, stop);
  return () => {
    for (const type of OUTSIDE_EVENTS) region.removeEventListener(type, stop);
  };
}

function ToastItem({ toast, onDismiss }: { readonly toast: Toast; readonly onDismiss: (id: number) => void }): ReactElement {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const remainingRef = useRef(TOAST_DURATION_MS);
  const paused = hovered || focused;

  useEffect(() => {
    if (paused) return undefined;
    const startedAt = Date.now();
    const timer = setTimeout(() => {
      onDismiss(toast.id);
    }, remainingRef.current);
    return () => {
      clearTimeout(timer);
      remainingRef.current -= Date.now() - startedAt;
    };
  }, [paused, toast.id, onDismiss]);

  return (
    <div
      // `pointer-events-auto`: an open modal dialog turns pointer events off on the body.
      className="bg-popover text-popover-foreground border-border pointer-events-auto flex items-start gap-3 border p-3 text-sm shadow-lg rounded-pgs"
      onPointerEnter={() => {
        setHovered(true);
      }}
      onPointerLeave={() => {
        setHovered(false);
      }}
      // Capture: the region stops `focusin`, see `keepEventsInRegion`.
      onFocusCapture={() => {
        setFocused(true);
      }}
      onBlur={() => {
        setFocused(false);
      }}
    >
      <p className="flex-1">{toast.message}</p>
      <button
        type="button"
        className="text-muted-foreground hover:text-foreground focus-visible:ring-ring font-medium focus-visible:ring-1 focus-visible:outline-hidden"
        onClick={() => {
          onDismiss(toast.id);
        }}
      >
        Dismiss
      </button>
    </div>
  );
}

export type ToastProviderProps = { readonly children: ReactNode };

export function ToastProvider({ children }: ToastProviderProps): ReactElement {
  const [toasts, setToasts] = useState<readonly Toast[]>([]);
  const lastIdRef = useRef(0);

  const show = useCallback<ShowToast>((message) => {
    lastIdRef.current += 1;
    const toast: Toast = { id: lastIdRef.current, message };
    setToasts((current) => [...current, toast].slice(-MAX_TOASTS));
  }, []);

  const dismiss = useCallback((id: number) => {
    setToasts((current) => current.filter((toast) => toast.id !== id));
  }, []);

  return (
    <ToastContext value={show}>
      {children}
      <div ref={keepEventsInRegion} aria-live="polite" data-testid="toast-region" className="fixed right-4 bottom-4 z-60 flex w-[calc(100%-2rem)] max-w-sm flex-col gap-2 pointer-events-none">
        {toasts.map((toast) => (
          <ToastItem key={toast.id} toast={toast} onDismiss={dismiss} />
        ))}
      </div>
    </ToastContext>
  );
}

/** Returns a function that shows a toast. Throws when there is no ToastProvider. */
export function useToast(): (message: string) => void {
  const show = use(ToastContext);
  if (show === null) throw new Error('useToast needs a ToastProvider above the component.');
  return show;
}

/**
 * Wraps an action of `useActionState`. Shows `messageOf(result)` when it is not null.
 *
 * The call is in the action, not in an effect that reads the state. A successful action can remove
 * the component in the same commit, and such an effect then never runs.
 */
export function useToastAction<S>(action: (previous: S, form: FormData) => Promise<S>, messageOf: (result: S) => string | null): (previous: S, form: FormData) => Promise<S> {
  const toast = useToast();
  return useCallback(
    async (previous: S, form: FormData) => {
      const result = await action(previous, form);
      const message = messageOf(result);
      if (message !== null) toast(message);
      return result;
    },
    [action, messageOf, toast],
  );
}
