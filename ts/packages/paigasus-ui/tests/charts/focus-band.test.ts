// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { focusBand } from '../../src/charts/focus-band';

/*
 * The size of the band in each direction (SMA-1123). The test calls the mark as the library does, with
 * only the parts that it reads. The row form has no wrapper yet.
 */
function bandOf(axis: 'x' | 'y', count: number, bandwidth: number) {
  const mark = focusBand(axis, count);
  const initialized = mark.initialize({ markIndex: 0 } as Parameters<typeof mark.initialize>[0]);
  const context = { chart: { x: 0, y: 0, width: 400, height: 112 }, surface: {}, scales: { [axis]: { bandwidth } }, theme: { foreground: 'none' }, layout: {} };
  const band = initialized.render(context as unknown as Parameters<typeof initialized.render>[0]).focusGuides![0]![axis]!.band!;
  // The library paints a band of `bandwidth - 2 * inset`.
  return band.bandwidth - 2 * band.inset;
}

describe.each(['x', 'y'] as const)('focusBand on the %s axis', (axis) => {
  it('takes the full step of a band scale', () => {
    expect(bandOf(axis, 4, 22.4)).toBeCloseTo(28);
  });

  it('takes the step from the count without a band scale', () => {
    expect(bandOf(axis, 4, 0)).toBeCloseTo(axis === 'x' ? 100 : 28);
  });

  it('is at least 6 px', () => {
    expect(bandOf(axis, 366, 0.2)).toBeCloseTo(6);
  });
});
