// SPDX-License-Identifier: Apache-2.0

/**
 * The positions of the values that have no value directly before and after them (SMA-1129). A line
 * draws nothing for such a value, so it needs a dot.
 */
export function isolatedIndexes(values: readonly (number | null)[]): readonly number[] {
  return values.flatMap((value, index) => (value !== null && (values[index - 1] ?? null) === null && (values[index + 1] ?? null) === null ? [index] : []));
}
