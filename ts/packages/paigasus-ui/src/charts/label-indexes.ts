// SPDX-License-Identifier: Apache-2.0

/** The indexes that get a label, at most `limit`. The first index is always there, the step is equal. */
export function labelIndexes(count: number, limit: number): readonly number[] {
  if (count <= 0 || limit <= 0) return [];
  const step = Math.ceil(count / limit);
  return Array.from({ length: Math.ceil(count / step) }, (_, index) => index * step);
}
