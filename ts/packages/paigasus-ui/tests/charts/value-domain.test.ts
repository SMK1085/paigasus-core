// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { lineDomain, stackDomain } from '../../src/charts/value-domain';

/* The rules of the value domain over many sizes of value and of plot (SMA-1123). */
describe('stackDomain', () => {
  const values = [1e-9, 0.001, 0.3, 1, 7, 11, 99.998, 101, 12_345, 4.2e9];
  const pixels = [68, 97, 188, 250, 548];

  it('holds the raised stack and ends at a tick', () => {
    for (const large of values) {
      for (const small of [large / 1e6, large / 3, large]) {
        for (const height of pixels) {
          const stacks = [[large, small, small], [small, 0], []];
          const { top, floor, ticks } = stackDomain(stacks, height);
          const what = `${String(large)}, ${String(small)}, ${String(height)} px`;
          expect((floor / top) * height, what).toBeCloseTo(1);
          for (const stack of stacks)
            expect(
              stack.reduce((sum, value) => sum + (value > 0 ? Math.max(value, floor) : 0), 0),
              what,
            ).toBeLessThanOrEqual(top * (1 + 1e-9));
          expect(ticks[0], what).toBe(0);
          expect(ticks.at(-1)! / top, what).toBeCloseTo(1);
          // Equal steps.
          ticks.slice(1).forEach((tick, index) => expect((tick - ticks[index]!) / ticks[1]!, what).toBeCloseTo(1));
        }
      }
    }
  });

  it('has a domain to 1 with no value above zero', () => {
    expect(stackDomain([[0, 0], []], 188).top).toBe(1);
  });

  it('stops with more series than pixels', () => {
    const { top, floor } = stackDomain([Array.from({ length: 500 }, () => 1e-6).concat(100)], 68);
    expect(floor * 500).toBeLessThanOrEqual(top);
  });
});

/* The domain of a line (SMA-1129). It includes zero, and zero is always a tick. */
describe('lineDomain', () => {
  const sizes = [1e-9, 0.3, 7, 99.998, 4.2e9];
  const values = [0, ...sizes, ...sizes.map((size) => -size)];
  const pixels = [68, 188, 548];

  it('includes zero, ends at round ticks and has equal steps', () => {
    for (const first of values) {
      for (const second of values) {
        for (const height of pixels) {
          const { low, high, ticks } = lineDomain([first, second], height);
          const what = `${String(first)}, ${String(second)}, ${String(height)} px`;
          expect(low, what).toBeLessThanOrEqual(Math.min(0, first, second));
          expect(high, what).toBeGreaterThanOrEqual(Math.max(0, first, second));
          const slack = (high - low) * 1e-9;
          expect(Math.abs(ticks[0]! - low), what).toBeLessThanOrEqual(slack);
          expect(Math.abs(ticks.at(-1)! - high), what).toBeLessThanOrEqual(slack);
          expect(
            ticks.some((tick) => Math.abs(tick) <= slack),
            what,
          ).toBe(true);
          const step = ticks[1]! - ticks[0]!;
          ticks.slice(1).forEach((tick, index) => expect((tick - ticks[index]!) / step, what).toBeCloseTo(1));
        }
      }
    }
  });

  it('has a domain from 0 to 1 for no value and for zeros', () => {
    for (const data of [[], [0, 0]]) {
      const { low, high } = lineDomain(data, 188);
      expect([low, high]).toEqual([0, 1]);
    }
  });
});
