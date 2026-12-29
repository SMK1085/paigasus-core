// SPDX-License-Identifier: Apache-2.0

/*
 * The scale of the bar chart (SMA-1123). Pure functions: no Intl, no Date.
 */

/** A relative tolerance for the error of binary floating point. */
const EPSILON = 1e-9;

/** The top of the axis: 1, 2 or 5 times a power of ten, at least `max`. 1 for a max of 0 or less. */
export function niceMax(max: number): number {
  if (!Number.isFinite(max) || max <= 0) return 1;
  const base = 10 ** Math.floor(Math.log10(max));
  for (const factor of [1, 2, 5, 10]) {
    if (factor * base >= max * (1 - EPSILON)) return factor * base;
  }
  return max;
}

/** True for 1, 2 or 5 times a power of ten. */
function isCleanStep(step: number): boolean {
  const mantissa = step / 10 ** Math.floor(Math.log10(step));
  return [1, 2, 5, 10].some((clean) => Math.abs(mantissa - clean) < EPSILON);
}

/** From 0 to `top`, in steps of equal size: 3 values, or 5 when `top / 4` is a clean step. */
export function axisTicks(top: number): readonly number[] {
  const parts = isCleanStep(top / 4) ? 4 : 2;
  return Array.from({ length: parts + 1 }, (_, index) => (top * index) / parts);
}

/** The indexes that get a label, at most `limit`. The first index is always there, the step is equal. */
export function labelIndexes(count: number, limit: number): readonly number[] {
  if (count <= 0 || limit <= 0) return [];
  const step = Math.ceil(count / limit);
  return Array.from({ length: Math.ceil(count / step) }, (_, index) => index * step);
}
