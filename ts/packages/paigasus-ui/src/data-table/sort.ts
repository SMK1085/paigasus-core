// SPDX-License-Identifier: Apache-2.0
'use client';

import type { Row } from '@tanstack/react-table';
import type { LayerFeatures, LayerRow } from './features';

const collator = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });

/** The parameter type tells the lint rule that the value has a text form. Each value but `null` has one. */
export const textOf = (value: { toString(): string }): string => String(value);

/**
 * The compare function of the sort. Two numbers compare by their value. All other pairs compare as
 * text. `null`, `undefined` and an empty text are last in both directions, so the direction does not
 * apply to them. This is a deliberate difference from `useTableView`: there, an empty text is a text,
 * and it is first in the ascending direction.
 */
export function compareValues(a: unknown, b: unknown, direction: 'ascending' | 'descending'): number {
  const aAbsent = a === null || a === undefined || a === '';
  const bAbsent = b === null || b === undefined || b === '';
  if (aAbsent || bAbsent) {
    return Number(aAbsent) - Number(bAbsent);
  }
  const ascending = typeof a === 'number' && typeof b === 'number' ? a - b : collator.compare(textOf(a), textOf(b));
  return direction === 'ascending' ? ascending : -ascending;
}

/**
 * The sort function of each column. The library calls it with no direction, and it changes the sign of
 * the result for a descending sort. This function changes the sign first, so the two changes cancel
 * and an absent value stays last.
 */
export function compareRows(a: Row<LayerFeatures, LayerRow>, b: Row<LayerFeatures, LayerRow>, columnId: string): number {
  const descending = a.table.getColumn(columnId)?.getIsSorted() === 'desc';
  const order = compareValues(a.getValue(columnId), b.getValue(columnId), descending ? 'descending' : 'ascending');
  return descending ? -order : order;
}
