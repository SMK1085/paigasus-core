// SPDX-License-Identifier: Apache-2.0

/**
 * Moves the focus to the `h2` of the SectionCard around `anchor`. A row that goes away takes the focus
 * with it, and the focus must not go to the body. SectionCard has no ref for its heading, so this
 * function finds the heading in the page.
 */
export function focusCardHeading(anchor: Element | null): void {
  const heading = anchor?.closest('[role="region"]')?.querySelector('h2');
  if (heading === null || heading === undefined) return;
  heading.tabIndex = -1;
  heading.focus();
}
