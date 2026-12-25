// SPDX-License-Identifier: Apache-2.0
'use client';

import { useEffect, useRef } from 'react';
import type { ActionState } from '@paigasus/console-core';

/** Closes a dialog one time for each successful result of its action. */
export function useCloseOnSuccess(state: ActionState, close: () => void): void {
  const handledRef = useRef<unknown>(null);
  const closeRef = useRef(close);
  useEffect(() => {
    closeRef.current = close;
  });
  useEffect(() => {
    if (state?.ok === true && handledRef.current !== state) {
      handledRef.current = state;
      closeRef.current();
    }
  }, [state]);
}
