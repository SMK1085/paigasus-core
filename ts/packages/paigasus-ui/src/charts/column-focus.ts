// SPDX-License-Identifier: Apache-2.0
import type { ChartBounds, ChartFocusResolveContext, ChartPoint, ChartSpatialIndexFactoryContext, ChartValue } from '@tanstack/charts';
import { focusGroupX } from '@tanstack/charts/focus';

/**
 * The focus options of a chart with one column for each x value (SMA-1123). The tooltip opens in the
 * whole column of a bucket, at any distance from the bar, and only in the plot area.
 *
 * The library option `maxFocusDistance` alone is not sufficient. Its default of 48 px does not reach
 * the edge of a wide column. Without a limit, the pointer on an axis also opens the tooltip. A focus
 * strategy does not get the plot area. The spatial index factory gets the scene after each paint.
 *
 * Call it one time for each definition: the result keeps the plot area of its chart.
 */
export function columnFocus() {
  let plot: ChartBounds | undefined;
  const focus = {
    ...focusGroupX,
    resolve<TDatum, TXValue extends ChartValue, TYValue extends ChartValue>(points: readonly ChartPoint<TDatum, TXValue, TYValue>[], context: ChartFocusResolveContext) {
      const { x, y } = context;
      const inside = plot !== undefined && x >= plot.x && x <= plot.x + plot.width && y >= plot.y && y <= plot.y + plot.height;
      return inside ? focusGroupX.resolve(points, context) : [];
    },
  };
  // The factory is generic, so that the definition of each mark type accepts it.
  function spatialIndex<TDatum, TXValue extends ChartValue, TYValue extends ChartValue>(
    _points: readonly ChartPoint<TDatum, TXValue, TYValue>[],
    { scene }: ChartSpatialIndexFactoryContext<TDatum, TXValue, TYValue>,
  ) {
    plot = scene.chart;
    // The focus strategy resolves the pointer, so the library does not search this index.
    return { findNearest: () => null };
  }
  return { focus, spatialIndex, maxFocusDistance: Number.POSITIVE_INFINITY };
}
