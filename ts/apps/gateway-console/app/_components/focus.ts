// SPDX-License-Identifier: Apache-2.0
//
// Where the keyboard focus goes after an action on the Models tab (SMA-1019). CLIENT module.
//
// A control that opens, closes or runs something often goes away or gets `disabled`, and the focus
// then falls to <body>. The component asks for a target, and the focus moves there after the first
// render in which the component is ready. A person who moved to another control keeps the focus
// there. Only an action of the person asks: an automatic event never does.
'use client';

import { useCallback, useEffect, useRef } from 'react';

export type FocusTarget = () => HTMLElement | null | undefined;

/** The first field of a form that the person can change. */
export const FIRST_FIELD = 'input:not([type="hidden"]):not([readonly]), select, textarea';

/**
 * `ready` is false while the target cannot take the focus, for example while its button is
 * disabled. `from` is the control that started the work: capture it at the start, not at the end.
 */
export function useFocusRequest(ready: boolean): (target: FocusTarget, from?: Element | null) => void {
  const requestRef = useRef<{ readonly target: FocusTarget; readonly from: Element | null } | null>(null);
  useEffect(() => {
    const request = requestRef.current;
    if (request === null || !ready) return;
    requestRef.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body && active !== request.from) return;
    request.target()?.focus();
  });
  return useCallback((target: FocusTarget, from: Element | null = document.activeElement): void => {
    requestRef.current = { target, from };
  }, []);
}

/** The first field with an error in a form, else the message of the form. */
export function errorTarget(root: HTMLElement | null): HTMLElement | null {
  return root?.querySelector<HTMLElement>('[aria-invalid="true"]') ?? root?.querySelector<HTMLElement>('[data-form-message]') ?? null;
}
