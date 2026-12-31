// SPDX-License-Identifier: Apache-2.0
//
// The names of the usage pages (SMA-1149). A name comes from a tenant, so a hidden character shows
// as a code and a long name is cut where a list cannot wrap it (D14).

const MAX_OPTION = 80;

// Control characters, bidi marks, zero width characters, line separators and the byte order mark.
// eslint-disable-next-line no-control-regex -- the control characters are what this pattern finds.
const HIDDEN = /[\u0000-\u001F\u007F-\u009F\u061C\u200B-\u200F\u2028-\u202E\u2060-\u2069\uFEFF]/g;

export function visibleName(text: string): string {
  return text.replace(HIDDEN, (char) => `[U+${char.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}]`);
}

/** For an option of a list: visible, and cut to 80 characters. */
export function optionName(text: string): string {
  const chars = Array.from(visibleName(text));
  return chars.length <= MAX_OPTION ? chars.join('') : `${chars.slice(0, MAX_OPTION - 1).join('')}…`;
}
