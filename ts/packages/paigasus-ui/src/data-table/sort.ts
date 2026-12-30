// SPDX-License-Identifier: Apache-2.0
'use client';

const collator = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });

/** The parameter type tells the lint rule that the value has a text form. Each value but `null` has one. */
const textOf = (value: { toString(): string }): string => String(value);

/**
 * The compare function of the sort. Two numbers compare by their value. All other pairs compare as
 * text. `null` and `undefined` are last in both directions, so the direction does not apply to them.
 */
export function compareValues(a: unknown, b: unknown, direction: 'ascending' | 'descending'): number {
  const aAbsent = a === null || a === undefined;
  const bAbsent = b === null || b === undefined;
  if (aAbsent || bAbsent) {
    return Number(aAbsent) - Number(bAbsent);
  }
  const ascending = typeof a === 'number' && typeof b === 'number' ? a - b : collator.compare(textOf(a), textOf(b));
  return direction === 'ascending' ? ascending : -ascending;
}
