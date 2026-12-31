// SPDX-License-Identifier: Apache-2.0

/*
 * The data and the sizes of the ranking chart (SMA-1130). Pure functions: they clean the values before
 * the chart library sees them, and they fit the item labels.
 */
import { chartColor } from './colors';
import { MARGIN } from './margin';
import { cleanValue } from './time-series';
import type { ChartItem } from './types';

/** The height of the row of one item, in CSS pixels. */
export const ROW = 28;
const ELLIPSIS = '…';

export interface RankingRow {
  /** The position in `items`. It is the key of the row. */
  readonly index: number;
  /** The full label. */
  readonly label: string;
  readonly value: number | null;
  readonly color: string;
}

/**
 * All bars have colour 1, so there is no limit on the number of items. An item colour has an effect only
 * for 'danger' and 'other'.
 */
export function prepareRanking(items: readonly ChartItem[]): readonly RankingRow[] {
  return items.map((item, index) => ({
    index,
    label: item.label,
    value: cleanValue(item.value, false),
    color: chartColor(item.color === 'danger' || item.color === 'other' ? item.color : 1, 0),
  }));
}

/*
 * The estimated widths of the characters of an 11 px axis text, in CSS pixels. They are high, for a wide
 * system font. A browser check with the macOS system font measured a digit at 7.05, an ellipsis at 8.9, an em dash at 9.6 and an emoji at 14.5.
 * Some rare characters are wider than the estimate: see the README.
 */
function characterWidth(character: string): number {
  // A non-spacing mark and a format character, for example a zero width joiner.
  if (/[\p{Mn}\p{Me}\p{Cf}]/u.test(character)) return 0;
  const code = character.codePointAt(0)!;
  if (code >= 0x1f000) return 15;
  if (code > 0x2e7f) return 14;
  if ('mwMW@%&—'.includes(character)) return 11;
  if (character === ELLIPSIS) return 9;
  if (character >= '0' && character <= '9') return 7.1;
  // Latin, Greek and Cyrillic beyond ASCII.
  if (code >= 0x80 && code < 0x590 && /\p{L}/u.test(character)) {
    const base = character.normalize('NFD')[0]!;
    if (base.charCodeAt(0) < 0x80) return characterWidth(base);
    // The digraphs "Ǆ" to "ǌ".
    return code >= 0x1c4 && code <= 0x1cc ? 16 : 11;
  }
  return /\p{Lu}/u.test(character) ? 8 : 7;
}

/** The estimated width of an axis text in CSS pixels. */
export function textWidth(text: string): number {
  return Array.from(text).reduce((sum, character) => sum + characterWidth(character), 0);
}

/** The label, or its longest start with "…" that is at most `pixels` wide. */
export function fitLabel(label: string, pixels: number): string {
  if (textWidth(label) <= pixels) return label;
  let width = textWidth(ELLIPSIS);
  if (width > pixels) return '';
  let start = '';
  // By code point, so that a character with two code units stays whole.
  for (const character of Array.from(label)) {
    width += characterWidth(character);
    if (width > pixels) break;
    start += character;
  }
  return `${start}${ELLIPSIS}`;
}

/** The height of the drawing. It has no lower limit: the limit of 120 px is for a chart over time. */
export function rankingHeight(count: number): number {
  return count * ROW + MARGIN.top + MARGIN.bottom;
}
