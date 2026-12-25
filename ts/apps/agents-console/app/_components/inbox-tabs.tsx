// SPDX-License-Identifier: Apache-2.0
//
// The tabs of the inbox page, and the status filter of its events tab. Each one is a list of links,
// and the current one has `aria-current="page"`. A link carries no page token, so a change of tab or
// filter starts at the first page.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';

export type InboxTab = 'events' | 'runs' | 'approvals' | 'timers' | 'memory';
export type TimerFilter = 'live' | 'failed';
export type EventFilter = 'dead' | 'pending' | 'done';

export const INBOX_TABS: readonly { readonly tab: InboxTab; readonly label: string }[] = [
  { tab: 'events', label: 'Events' },
  { tab: 'runs', label: 'Runs' },
  { tab: 'approvals', label: 'Approvals' },
  { tab: 'timers', label: 'Timers' },
  { tab: 'memory', label: 'Memory' },
];

export const TIMER_FILTERS: readonly { readonly filter: TimerFilter; readonly label: string }[] = [
  { filter: 'live', label: 'Live' },
  { filter: 'failed', label: 'Failed' },
];

export const EVENT_FILTERS: readonly { readonly filter: EventFilter; readonly label: string }[] = [
  { filter: 'dead', label: 'Dead' },
  { filter: 'pending', label: 'Pending' },
  { filter: 'done', label: 'Done' },
];

const LINK = 'rounded px-2 py-1 hover:underline aria-[current=page]:font-semibold aria-[current=page]:underline';

/** `memory` and `timers` are false when the host lacks `agents.memory` or `agents.timers`: that tab is not offered. */
export function InboxTabs({ path, tab, memory, timers }: { readonly path: string; readonly tab: InboxTab; readonly memory: boolean; readonly timers: boolean }): ReactElement {
  return (
    <nav aria-label="Inbox sections" data-testid="inbox-tabs">
      <ul className="flex flex-wrap gap-2 border-b text-sm">
        {INBOX_TABS.filter((entry) => (entry.tab !== 'memory' || memory) && (entry.tab !== 'timers' || timers)).map((entry) => (
          <li key={entry.tab}>
            {/* No prefetch: each tab is a server render that calls the agent host. */}
            <ZoneLink prefetch={false} href={`${path}?tab=${entry.tab}`} className={LINK} aria-current={entry.tab === tab ? 'page' : undefined} data-testid={`tab-${entry.tab}`}>
              {entry.label}
            </ZoneLink>
          </li>
        ))}
      </ul>
    </nav>
  );
}

export function EventStatusFilter({ path, filter }: { readonly path: string; readonly filter: EventFilter }): ReactElement {
  return (
    <nav aria-label="Event status" data-testid="event-filter">
      <ul className="flex gap-2 text-sm">
        {EVENT_FILTERS.map((entry) => (
          <li key={entry.filter}>
            <ZoneLink
              prefetch={false}
              href={`${path}?tab=events&status=${entry.filter}`}
              className={LINK}
              aria-current={entry.filter === filter ? 'page' : undefined}
              data-testid={`status-${entry.filter}`}
            >
              {entry.label}
            </ZoneLink>
          </li>
        ))}
      </ul>
    </nav>
  );
}

export function TimerFilterNav({ path, filter }: { readonly path: string; readonly filter: TimerFilter }): ReactElement {
  return (
    <nav aria-label="Timer status" data-testid="timer-filter">
      <ul className="flex gap-2 text-sm">
        {TIMER_FILTERS.map((entry) => (
          <li key={entry.filter}>
            <ZoneLink
              prefetch={false}
              href={`${path}?tab=timers&timers=${entry.filter}`}
              className={LINK}
              aria-current={entry.filter === filter ? 'page' : undefined}
              data-testid={`timers-${entry.filter}`}
            >
              {entry.label}
            </ZoneLink>
          </li>
        ))}
      </ul>
    </nav>
  );
}
