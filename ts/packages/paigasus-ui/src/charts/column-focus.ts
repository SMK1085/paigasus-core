// SPDX-License-Identifier: Apache-2.0
import type { ChartBounds, ChartFocusResolveContext, ChartPoint, ChartSpatialIndexFactoryContext, ChartValue } from '@tanstack/charts';
import { focusGroupX, focusGroupY } from '@tanstack/charts/focus';

type Group = typeof focusGroupX;

/**
 * The focus options of a chart with one column for each x value (SMA-1123). The tooltip opens in the
 * whole column of a bucket, at any distance from the bar, and only in the plot area.
 *
 * The library option `maxFocusDistance` alone is not sufficient. Its default of 48 px does not reach
 * the edge of a wide column. Without a limit, the pointer on an axis also opens the tooltip. A focus
 * strategy does not get the plot area. The spatial index factory gets the scene after each paint.
 *
 * Call it one time for each definition: the result keeps the plot area of its chart.
 *
 * `slack` makes the pointer area wider than the plot at the left and at the right, in CSS pixels. A chart
 * with points on those edges needs it. Then the pointer up to `slack` pixels left of the value axis also
 * opens the first bucket, and up to `slack` pixels right of the plot the last one.
 */
export function columnFocus(slack = 0) {
  return plotFocus(focusGroupX, slack);
}

/**
 * The same rule as `columnFocus`, for a chart with one row for each y value (SMA-1130). The tooltip opens
 * in the whole row, and only in the plot area.
 */
export function rowFocus() {
  return plotFocus(focusGroupY);
}

/** `group`, only for a pointer in the plot area, or `slack` pixels beside it, at any distance from a point. */
function plotFocus(group: Group, slack = 0) {
  let plot: ChartBounds | undefined;
  const focus = {
    ...group,
    resolve<TDatum, TXValue extends ChartValue, TYValue extends ChartValue>(points: readonly ChartPoint<TDatum, TXValue, TYValue>[], context: ChartFocusResolveContext) {
      const { x, y } = context;
      const inside = plot !== undefined && x >= plot.x - slack && x <= plot.x + plot.width + slack && y >= plot.y && y <= plot.y + plot.height;
      return inside ? group.resolve(points, context) : [];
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
