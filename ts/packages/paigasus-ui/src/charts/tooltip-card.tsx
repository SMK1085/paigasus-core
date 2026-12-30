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
 * The card carries its own colours: with a custom body, the chart library makes its own card
 * transparent, with no border and no padding.
 */
export function TooltipCard({ heading, lines, format }: TooltipCardProps): ReactElement {
  return (
    <div className="bg-popover text-popover-foreground border-border rounded-pgs border p-2 text-sm shadow-md">
      <p className="font-medium">{heading}</p>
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
