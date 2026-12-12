// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { Link } from '../nav/link';

export type PagerProps = {
  /** The aria-label of the nav element. */
  readonly label: string;
  readonly previousHref: string | null;
  readonly nextHref: string | null;
  readonly previousLabel?: string;
  readonly nextLabel?: string;
  /** Passed to the injected Link. Not set means the Link's own default. */
  readonly prefetch?: boolean;
};

/**
 * Previous and Next links for a paged list. It takes finished hrefs, so it serves offset paging and
 * cursor paging alike: the caller builds each href. It renders nothing when both hrefs are null.
 * The links use the injected Link component, so an app keeps its zone-aware link.
 */
export function Pager({ label, previousHref, nextHref, previousLabel = 'Previous', nextLabel = 'Next', prefetch }: PagerProps): ReactElement | null {
  if (previousHref === null && nextHref === null) return null;
  const extra = prefetch === undefined ? {} : { prefetch };
  return (
    <nav aria-label={label} className="flex gap-4 text-sm">
      {previousHref === null ? null : (
        <Link href={previousHref} className="hover:underline" {...extra}>
          {previousLabel}
        </Link>
      )}
      {nextHref === null ? null : (
        <Link href={nextHref} className="hover:underline" {...extra}>
          {nextLabel}
        </Link>
      )}
    </nav>
  );
}
