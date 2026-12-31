// SPDX-License-Identifier: Apache-2.0
'use client';

// A position is the only unique key: two series or two buckets can have the same text.
/* eslint-disable @eslint-react/no-array-index-key */

import type { ReactElement } from 'react';
import { formatValue } from './format';
import { LegendMark } from './legend-mark';
import type { ChartFormat } from './types';

export interface TooltipLine {
  readonly label: string;
  readonly color: string;
  readonly value: number | null;
}

export interface TooltipCardProps {
  readonly heading: string;
  readonly lines: readonly TooltipLine[];
  readonly format: ChartFormat;
}

/*
 * The classes of the card element of the library, for the tooltip option `className` of each chart. The
 * library measures the card while it is still at its old place. Without a width of its own, the space to
 * the right of that place limits it, and a long card grows over some frames. `w-max` is the width of the
 * content. The limit is the drawing less 8 px at each side, and 30rem, so that a very long label does not
 * make a card as wide as the drawing. The library sets "max-width: none" inline, so both classes need "!".
 */
export const TOOLTIP_CARD_CLASS = 'w-max! max-w-[min(30rem,calc(100%-1rem))]!';

/*
 * The same rule for a card in the top layer of the page. There "100%" is the viewport, so the limit is a
 * unit of the nearest container: the chart puts one around its drawing. The limit is the drawing less
 * 24 px, so that a card which starts 14 px from the left side of the drawing ends inside it. The chart
 * writes `--ranking-card-room`: the space in the viewport at the right of the left side of the card.
 */
export const TOOLTIP_TOP_LAYER_CARD_CLASS = 'w-max! max-w-[min(30rem,calc(100cqw-1.5rem),var(--ranking-card-room,30rem))]!';

/*
 * The card carries its own colours: with a custom body, the chart library makes its own card
 * transparent, with no border and no padding.
 */
export function TooltipCard({ heading, lines, format }: TooltipCardProps): ReactElement {
  return (
    <div className="bg-popover text-popover-foreground border-border rounded-pgs border p-2 text-sm shadow-md">
      {/* A name can be very long. The table of the chart has the complete text. */}
      <p className="line-clamp-3 font-medium">{heading}</p>
      <ul>
        {lines.map((line, position) => (
          <li key={position} className="flex items-center gap-2">
            <LegendMark color={line.color} />
            <span className="flex-1">{line.label}</span>
            <span className="tabular-nums">{line.value === null ? 'No value' : formatValue(line.value, format)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
