// SPDX-License-Identifier: Apache-2.0
//
// true after hydration; false in the server render and while React hydrates. The same hook as
// gateway-console's app/_components/use-hydrated.ts. useSyncExternalStore gives the server snapshot
// during hydration and the client snapshot after it, with no effect and no state. A button that needs
// JavaScript is disabled until this is true, so a click before hydration does nothing.
'use client';

import { useSyncExternalStore } from 'react';

const subscribe = (): (() => void) => () => undefined;

export function useHydrated(): boolean {
  return useSyncExternalStore(
    subscribe,
    () => true,
    () => false,
  );
}
