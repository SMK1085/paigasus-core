// SPDX-License-Identifier: Apache-2.0
//
// Reads the DOM at the first mutation that shows an element. A `findBy` query resolves some time later, so an
// effect can run first and hide a wrong state. A MutationObserver callback runs after the commit and before
// that effect.
import { screen } from '@testing-library/react';

/** Call this before the action that shows `testId`. The returned function gives what `read` saw, or `undefined`. */
export function readAtFirstShow<T>(testId: string, read: () => T): () => T | undefined {
  let seen: T | undefined;
  const observer = new MutationObserver(() => {
    if (screen.queryByTestId(testId) === null) return;
    observer.disconnect();
    seen = read();
  });
  observer.observe(document.body, { childList: true, subtree: true });
  return () => seen;
}
