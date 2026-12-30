// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';

/**
 * The small mark of a series in the legend and the tooltip. The colour is an SVG attribute. The dash is
 * the mark of a missing value, so it has the shape of the mark in the drawing.
 */
export function LegendMark({ color, dash = false }: { readonly color: string; readonly dash?: boolean }): ReactElement {
  return (
    <svg aria-hidden="true" focusable="false" viewBox="0 0 4 4" className="size-3 shrink-0">
      <rect y={dash ? 1.5 : 0} width="4" height={dash ? 1 : 4} fill={color} />
    </svg>
  );
}
