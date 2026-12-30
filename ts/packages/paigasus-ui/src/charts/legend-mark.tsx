// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';

/** The small square of a series in the legend and the tooltip. The colour is an SVG attribute. */
export function LegendMark({ color }: { readonly color: string }): ReactElement {
  return (
    <svg aria-hidden="true" focusable="false" viewBox="0 0 1 1" className="size-3 shrink-0">
      <rect width="1" height="1" fill={color} />
    </svg>
  );
}
