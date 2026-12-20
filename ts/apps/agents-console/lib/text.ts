// SPDX-License-Identifier: Apache-2.0
//
// Text helpers for the operator pages.

/** The most characters of a run output or a run error in a LIST of runs. The event page shows all of it. */
export const RUN_TEXT_LIST_MAX = 20_000;

/**
 * `text` cut to at most `max` UTF-16 code units. It never ends in the middle of a surrogate pair: when
 * the last kept unit is a high surrogate, the cut moves back one unit. `cut` says if the text was cut.
 */
export function cutText(text: string, max: number): { readonly text: string; readonly cut: boolean } {
  if (text.length <= max) return { text, cut: false };
  let end = max;
  const last = text.charCodeAt(end - 1);
  if (last >= 0xd800 && last <= 0xdbff) end -= 1;
  return { text: text.slice(0, end), cut: true };
}
