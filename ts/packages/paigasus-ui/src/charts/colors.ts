// SPDX-License-Identifier: Apache-2.0

/*
 * The colours of the charts (SMA-1123). The values are CSS variables of the token layer, so the
 * dark theme works with CSS only.
 */
import type { ChartColor } from './types';

/** `color`, or the colour of the position (0-based). A position after the eighth gives 'other'. */
export function chartColor(color: ChartColor | undefined, position: number): string {
  const name = color ?? (position < 8 ? position + 1 : 'other');
  return name === 'danger' ? 'var(--pgs-destructive)' : `var(--pgs-chart-${String(name)})`;
}

/** The colour of the mark of a missing value. */
export const NO_VALUE_COLOR = 'var(--pgs-chart-no-data)';
