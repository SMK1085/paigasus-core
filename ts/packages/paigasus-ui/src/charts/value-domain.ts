// SPDX-License-Identifier: Apache-2.0
import { scaleLinear } from '@tanstack/charts/scales/linear';

/** The space between two grid lines that the tick count aims for, in CSS pixels. */
const TICK_SPACE = 45;
const TOLERANCE = 1e-9;

/** The number of ticks that a plot of `pixels` pixels gets. */
function tickCount(pixels: number): number {
  return Math.min(5, Math.max(2, Math.round(pixels / TICK_SPACE)));
}

/**
 * The value domain of stacked bars (SMA-1123). The domain is from zero to `top`. `ticks` are round
 * numbers, and the last one is `top`, so the top grid line is the top of the plot. `floor` is the value
 * that a bar needs to be 1 pixel high in a plot of `pixels` pixels.
 *
 * The library option `nice` is not sufficient here. The drawing raises each value below `floor`. So a
 * stack can be higher than the sum of its values. The library does not clip a mark, so `top` must hold
 * the raised stack. A higher `top` also makes `floor` higher, so the function repeats until the stack
 * fits.
 */
export function stackDomain(stacks: readonly (readonly number[])[], pixels: number): { readonly top: number; readonly floor: number; readonly ticks: readonly number[] } {
  const positive = stacks.map((stack) => stack.filter((value) => value > 0));
  const most = positive.reduce((max, stack) => Math.max(max, stack.length), 0);
  // With very many series a segment is less than 1 px. Then raised segments take at most half of the plot.
  const share = Math.max(pixels, 2 * most, 1);
  const count = tickCount(pixels);
  const highest = (floor: number): number =>
    positive.reduce(
      (max, stack) =>
        Math.max(
          max,
          stack.reduce((sum, value) => sum + Math.max(value, floor), 0),
        ),
      0,
    );
  const scaleTo = (value: number) => scaleLinear().domain([0, value]).nice(count);
  let scale = scaleTo(highest(0) || 1);
  for (;;) {
    const top = scale.domain()[1];
    const floor = top / share;
    const needed = highest(floor);
    // The tolerance stops the loop: a rounded top can be below `needed` by a floating point error.
    if (!(needed > top * (1 + TOLERANCE))) {
      const ticks = scale.ticks(count);
      // The same error can remove the last tick: 6 * 0.0002 is above 0.0012.
      if ((ticks.at(-1) ?? 0) < top * (1 - TOLERANCE)) ticks.push(top);
      return { top, floor, ticks };
    }
    scale = scaleTo(needed);
  }
}

/**
 * The value domain of a line (SMA-1129). It includes zero, and zero is always a tick. `ticks` are round
 * numbers, and they start at `low` and end at `high`. So the lowest and the top grid line are the edges
 * of the plot.
 */
export function lineDomain(values: readonly number[], pixels: number): { readonly low: number; readonly high: number; readonly ticks: readonly number[] } {
  let smallest = 0;
  let largest = 0;
  for (const value of values) {
    smallest = Math.min(smallest, value);
    largest = Math.max(largest, value);
  }
  // With zeros only, or with no value, the domain is 0 to 1.
  const count = tickCount(pixels);
  const scale = scaleLinear()
    .domain([smallest, smallest === largest ? 1 : largest])
    .nice(count);
  const [low, high] = scale.domain();
  const ticks = scale.ticks(count);
  // A floating point error can remove the first or the last tick, as in `stackDomain`.
  const slack = (high - low) * TOLERANCE;
  if ((ticks[0] ?? high) > low + slack) ticks.unshift(low);
  if ((ticks.at(-1) ?? low) < high - slack) ticks.push(high);
  return { low, high, ticks };
}
