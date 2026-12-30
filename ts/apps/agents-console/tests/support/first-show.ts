// SPDX-License-Identifier: Apache-2.0
//
// Reads the DOM at the first mutation that shows an element. A `findBy` query resolves some time later, so an
// effect can run first and hide a wrong state. A MutationObserver callback runs after the commit and before
// that effect.
import { within } from '@testing-library/react';

/**
 * Call this before the action that shows `testId`. The returned function gives what `read` saw, or `undefined`.
 * `root` limits the search, for a page that shows the same test id in another place.
 */
export function readAtFirstShow<T>(testId: string, read: () => T, root: () => HTMLElement | null = () => document.body): () => T | undefined {
  let seen: T | undefined;
  const observer = new MutationObserver(() => {
    const scope = root();
    if (scope === null || within(scope).queryByTestId(testId) === null) return;
    observer.disconnect();
    seen = read();
  });
  observer.observe(document.body, { childList: true, subtree: true });
  return () => seen;
}

/**
 * The same as `readAtFirstShow`, for a dialog whose refusal has no test id. It reads at the first mutation
 * that gives an alert of the open alert dialog or dialog a text.
 */
export function readAtFirstAlert<T>(read: (dialog: HTMLElement) => T): () => T | undefined {
  let seen: T | undefined;
  const observer = new MutationObserver(() => {
    const dialog = document.querySelector<HTMLElement>('[role="alertdialog"], [role="dialog"]');
    if (dialog === null) return;
    const alerts = dialog.querySelectorAll('[role="alert"]');
    if (![...alerts].some((alert) => alert.textContent !== '')) return;
    observer.disconnect();
    seen = read(dialog);
  });
  observer.observe(document.body, { childList: true, subtree: true, characterData: true });
  return () => seen;
}
