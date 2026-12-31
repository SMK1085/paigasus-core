// SPDX-License-Identifier: Apache-2.0
'use client';

/*
 * Horizontal bars for a breakdown, such as spend by model (SMA-1130). The order of the caller is the
 * order from top to bottom. The height comes from the number of items.
 *
 * A chart of fewer than `TOOLTIP_MIN_ITEMS` items has no tooltip: it is too low for a card beside the
 * hovered row, so the card would cover that row. The soft band stays.
 */
import { barX, defineChart, text } from '@tanstack/charts';
import { Chart } from '@tanstack/charts/react/tooltip';
import { scaleBand } from '@tanstack/charts/scales/band';
import { scaleLinear } from '@tanstack/charts/scales/linear';
import { tooltip } from '@tanstack/charts/tooltip';
import { useMemo, type ReactElement } from 'react';
import { NO_VALUE_COLOR } from './colors';
import { rowFocus } from './column-focus';
import { BAND_PADDING, focusBand } from './focus-band';
import { formatAxisValue } from './format';
import { ChartFrame, MIN_CHART_HEIGHT } from './frame';
import { MARGIN } from './margin';
import { fitLabel, prepareRanking, rankingHeight, ROW, textWidth, type RankingRow } from './ranking-items';
import { TooltipCard } from './tooltip-card';
import type { ChartFormat, ItemChartProps } from './types';
import { stackDomain } from './value-domain';

/** The smallest number of items with a tooltip. */
export const TOOLTIP_MIN_ITEMS = 4;

/** One bar, or the mark of an item with no value. */
interface Datum {
  /** The position of the item in `items`. */
  readonly index: number;
  /** The drawn value. It can be higher than the true value, so that a small bar is visible. */
  readonly drawn: number;
}

/** The space at the left of the item labels, the tick and the gap after it, in CSS pixels. */
const BESIDE_LABEL = 12;
/** The largest share of the drawing width for the item labels. */
const LABEL_SHARE = 0.4;
/** The space at the right of the last value text, and the smallest space between two value texts. */
const GAP = 4;

/*
 * The place of the tooltip card. It must not cover the hovered row. So its corner is a half row below
 * the centre of the row, or above it if there is no room below. It hangs to the left from the right side
 * of the plot, so it stays away from the labels and from the start of the bars. The library keeps the
 * card in the drawing.
 */
const TOOLTIP_PLACE = { anchor: { x: 'plot-right', y: 'point' }, placement: ['bottom-left', 'top-left'], offset: ROW / 2 } as const;

/*
 * The width of the card element. The library measures the card while it is still at its old place. Without
 * a width of its own, the space to the right of that place limits it, and a long card grows over some
 * frames. `w-max` is the width of the content. The limit is the drawing less 8 px at each side, and 30rem,
 * so that a very long label does not make a card as wide as the drawing. The library sets
 * "max-width: none" inline, so both classes need "!".
 */
const TOOLTIP_WIDTH = 'w-max! max-w-[min(30rem,calc(100%-1rem))]!';

/**
 * The value axis of a plot of `pixels` pixels. If two value texts would be too near, only zero and the
 * top tick have a text. The grid lines stay.
 */
function valueAxis(stacks: readonly (readonly number[])[], pixels: number, format: ChartFormat) {
  const { top, floor, ticks } = stackDomain(stacks, pixels);
  const texts = ticks.map((value) => formatAxisValue(value, format));
  const needed = Math.max(...texts.map(textWidth)) + GAP;
  const near = ticks.some((value, at) => at > 0 && ((value - ticks[at - 1]!) / top) * pixels < needed);
  const labels = new Map(ticks.map((value, at) => [value, near && at > 0 && at < ticks.length - 1 ? '' : texts[at]!]));
  return { top, floor, ticks, labels, topText: texts.at(-1)! };
}

interface DefinitionInput {
  readonly rows: readonly RankingRow[];
  readonly format: ChartFormat;
  readonly valueLabel: string;
}

function definitionOf({ rows, format, valueLabel }: DefinitionInput) {
  const ids = rows.map((row) => String(row.index));
  const stacks = rows.map((row) => [row.value ?? 0]);
  const missing: Datum[] = rows.filter((row) => row.value === null).map((row) => ({ index: row.index, drawn: 0 }));
  const widest = Math.max(0, ...rows.map((row) => textWidth(row.label)));

  return defineChart(
    ({ width }) => {
      const labelSpace = Math.min(widest, Math.floor(width * LABEL_SHARE));
      const left = labelSpace + BESIDE_LABEL;
      // The right margin holds a half of the top value text. The ticks need the plot width, so there are
      // two passes: the first one with no right margin.
      const right = Math.ceil(textWidth(valueAxis(stacks, width - left, format).topText) / 2) + GAP;
      const plot = width - left - right;
      // A value above zero is at least 1 pixel wide.
      const axis = valueAxis(stacks, plot, format);
      const bars: Datum[] = rows.flatMap((row) => (row.value === null ? [] : [{ index: row.index, drawn: row.value > 0 ? Math.max(row.value, axis.floor) : 0 }]));
      return {
        marks: [
          // First, so that it paints behind the bars.
          focusBand('y', rows.length),
          barX(bars, { x: 'drawn', y: (datum) => String(datum.index), fill: (datum) => rows[datum.index]!.color }),
          text(missing, { x: () => 0, y: (datum) => String(datum.index), text: () => '–', dx: 6, anchor: 'start', fill: NO_VALUE_COLOR }),
        ],
        scales: {
          x: {
            scale: scaleLinear().domain([0, axis.top]),
            grid: true,
            // No thinning by the library: see `valueAxis`.
            axis: { label: valueLabel, ticks: { values: axis.ticks, format: (value: number) => axis.labels.get(value) ?? '' }, tickLabels: { thin: false } },
          },
          y: {
            // The first id of a band scale is at the top, so the order of the caller stays.
            scale: scaleBand<string>().domain(ids).padding(BAND_PADDING),
            // No thinning: the height of a row gives each label its space.
            axis: { ticks: { values: ids, format: (id: string) => fitLabel(rows[Number(id)]?.label ?? '', labelSpace) }, tickLabels: { thin: false } },
          },
        },
        margin: { ...MARGIN, left, right },
      };
    },
    // No focus ring: it hides the mark of a missing value. A bar needs no point marker.
    { ...rowFocus(), focusRing: false, keyboard: false, tooltip: rows.length < TOOLTIP_MIN_ITEMS ? false : { use: tooltip, sticky: false, className: TOOLTIP_WIDTH, ...TOOLTIP_PLACE } },
  );
}

export function RankingChart(props: ItemChartProps): ReactElement {
  const { items, itemLabel, ...frame } = props;
  const { title, valueLabel, format = 'number' } = frame;
  const rows = useMemo(() => prepareRanking(items), [items]);
  const definition = useMemo(() => definitionOf({ rows, format, valueLabel }), [rows, format, valueLabel]);
  const isEmpty = rows.every((row) => row.value === null);
  // Not `chartHeight()`: its limit of 120 px is for a chart over time. One item needs only 80 px.
  const height = isEmpty ? Math.max(rankingHeight(rows.length), MIN_CHART_HEIGHT) : rankingHeight(rows.length);
  return (
    <ChartFrame
      {...frame}
      legend={[]}
      hasMissing={rows.some((row) => row.value === null)}
      isEmpty={isEmpty}
      height={height}
      rowLabel={itemLabel}
      valueHeads={[valueLabel]}
      rows={rows.map((row) => ({ name: row.label, values: [row.value] }))}
    >
      <Chart
        definition={definition}
        ariaLabel={title}
        height={height}
        initialWidth={640}
        renderTooltipBody={({ points: focused }) => {
          const index = focused[0]?.datum.index;
          const row = index === undefined ? undefined : rows[index];
          if (row === undefined) return null;
          return <TooltipCard heading={row.label} format={format} lines={[{ label: valueLabel, color: row.color, value: row.value }]} />;
        }}
      />
    </ChartFrame>
  );
}
