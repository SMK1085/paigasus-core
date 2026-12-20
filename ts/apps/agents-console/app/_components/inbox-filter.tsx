// SPDX-License-Identifier: Apache-2.0
//
// The filter of the inbox section of the organization page: the inboxes that need attention, or all
// inboxes of the caller. Each one is a link, and the current one has `aria-current="page"`. A link carries
// no inbox page token, so a change of filter starts at the first page. The host binds the filter into the
// page token, and it refuses a token of the other filter.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { pathWith } from '../../lib/page-token';

export type InboxFilterName = 'attention' | 'all';

export const INBOX_FILTERS: readonly { readonly filter: InboxFilterName; readonly label: string }[] = [
  { filter: 'attention', label: 'Needs attention' },
  { filter: 'all', label: 'All inboxes' },
];

const LINK = 'rounded px-2 py-1 hover:underline aria-[current=page]:font-semibold aria-[current=page]:underline';

/** `keep` holds the query entries that the other sections need. It must not hold `inboxPageToken`. */
export function InboxFilter({ path, filter, keep }: { readonly path: string; readonly filter: InboxFilterName; readonly keep: Readonly<Record<string, string>> }): ReactElement {
  return (
    <nav aria-label="Inbox filter" data-testid="inbox-filter">
      <ul className="flex gap-2 text-sm">
        {INBOX_FILTERS.map((entry) => (
          <li key={entry.filter}>
            <ZoneLink
              prefetch={false}
              href={pathWith(path, { ...keep, inboxes: entry.filter })}
              className={LINK}
              aria-current={entry.filter === filter ? 'page' : undefined}
              data-testid={`inboxes-${entry.filter}`}
            >
              {entry.label}
            </ZoneLink>
          </li>
        ))}
      </ul>
    </nav>
  );
}
