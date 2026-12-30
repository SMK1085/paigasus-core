// SPDX-License-Identifier: Apache-2.0
//
// Reads the DOM at the first mutation that gives an element a text. A Playwright query resolves some time
// later, so a later commit can hide a wrong state. A MutationObserver callback runs after the commit and
// before the next task of the page.
import type { Page } from '@playwright/test';

/**
 * Call it before the action. It gives the `disabled` state of `button` with the text `name` at the first DOM
 * state in which `alert` has a text. It gives null when no such state came, or when that state has no such
 * button.
 */
export async function disabledAtFirstText(page: Page, find: { readonly alert: string; readonly button: string; readonly name: string }): Promise<() => Promise<boolean | null>> {
  const seen = await page.evaluateHandle(({ alert, button, name }) => {
    const result: { disabled: boolean | null } = { disabled: null };
    const observer = new MutationObserver(() => {
      if ((document.querySelector(alert)?.textContent ?? '').trim() === '') return;
      observer.disconnect();
      const found = [...document.querySelectorAll<HTMLButtonElement>(button)].find((element) => element.textContent.trim() === name);
      result.disabled = found?.disabled ?? null;
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    return result;
  }, find);
  return () => seen.evaluate((result) => result.disabled);
}
