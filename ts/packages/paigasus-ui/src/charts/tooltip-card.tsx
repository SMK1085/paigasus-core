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
  /** The largest width of the card in CSS pixels. */
  readonly maxWidth?: number | undefined;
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
 * The class of a card element in the top layer of the page. It has no limit here: such a card can be at
 * the end of the body, so the chart writes the limit on the content of the card (`maxWidth`).
 */
export const TOOLTIP_TOP_LAYER_CARD_CLASS = 'w-max!';

/*
 * The card carries its own colours: with a custom body, the chart library makes its own card
 * transparent, with no border and no padding.
 */
export function TooltipCard({ heading, lines, format, maxWidth }: TooltipCardProps): ReactElement {
  return (
    <div className="bg-popover text-popover-foreground border-border rounded-pgs border p-2 text-sm shadow-md" style={{ maxWidth }}>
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
