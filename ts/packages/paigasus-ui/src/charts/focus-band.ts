// SPDX-License-Identifier: Apache-2.0
import { crosshair } from '@tanstack/charts/crosshair';

/** The colour of the band. The token is the foreground at a low opacity, so it works in both themes. */
export const BAND_COLOR = 'var(--pgs-chart-band)';
/** The inner and outer padding of a band scale, as a share of one step. */
export const BAND_PADDING = 0.2;
/** The smallest width of the band in CSS pixels. A narrower band does not show beside its own bar. */
export const MIN_BAND = 6;

/**
 * A soft band behind the marks of the focused bucket (SMA-1123). `axis` is 'x' for the columns of a time
 * chart, and 'y' for the rows of a ranking. `count` is the number of buckets on that axis.
 *
 * The mark is the crosshair of the library. It follows the focus, so it shows in the same cases as the
 * tooltip. The library clips it to the plot, and it adds no point. Put it first in `marks`, so that it
 * paints behind them.
 *
 * The crosshair takes the width of a band scale. This function replaces it with the full step, and with
 * `MIN_BAND` when the step is smaller. A point scale has no band width, so the step is from `count`.
 */
export function focusBand(axis: 'x' | 'y', count: number) {
  const paint = { band: { fill: BAND_COLOR, fillOpacity: 1 } };
  const mark = crosshair(axis === 'x' ? { x: paint, y: false } : { x: false, y: paint });
  const initialize: typeof mark.initialize = (context) => {
    const initialized = mark.initialize(context);
    return {
      ...initialized,
      render: (renderContext) => {
        const scene = initialized.render(renderContext);
        const { chart, scales } = renderContext;
        const bandwidth = scales[axis]?.bandwidth ?? 0;
        const step = bandwidth > 0 ? bandwidth / (1 - BAND_PADDING) : (axis === 'x' ? chart.width : chart.height) / Math.max(count, 1);
        for (const guide of scene.focusGuides ?? []) {
          const band = guide[axis]?.band;
          if (band !== undefined) band.inset = (band.bandwidth - Math.max(step, MIN_BAND)) / 2;
        }
        return scene;
      },
    };
  };
  return { ...mark, initialize };
}
