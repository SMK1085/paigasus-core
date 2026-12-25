// SPDX-License-Identifier: Apache-2.0
//
// The results of the timer actions of the inbox (SMA-963 PR 2, Task 4). This file holds types only, and
// no 'use client' or 'server-only' marker, so a server module and a client component can both import it.
// The view types come in with `import type`, so the client bundle gets no server module. A result is
// fixed data. It never holds a message of the agent host, a note or a failure text.
import type { TimerListView, TimerView } from '../../../../../../lib/operator-view';
import type { TimerFilter } from '../../../../../_components/inbox-tabs';

export type TimerChange = 'pause' | 'resume' | 'cancel';

/**
 * `unknown-result` is for a change only: the answer was lost, or the host said `store-unavailable` or
 * `internal`, which can follow a COMMIT. A list gives `unavailable`.
 */
export type TimerFailure =
  | { readonly kind: 'not-active' }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'archived' }
  | { readonly kind: 'forbidden' }
  | { readonly kind: 'relogin' }
  | { readonly kind: 'unavailable' | 'unknown-result'; readonly correlationId: string | null };

export type TimerChangeResult = { readonly kind: 'changed'; readonly change: TimerChange; readonly timer: TimerView } | TimerFailure;
export type TimerListResult = { readonly kind: 'ok'; readonly list: TimerListView; readonly nextPageToken: string } | { readonly kind: 'bad-token' } | TimerFailure;

export type TimerListInput = { readonly inboxPrn: string; readonly filter: TimerFilter; readonly pageToken: string };
export type TimerChangeInput = { readonly inboxPrn: string; readonly timerId: string; readonly change: TimerChange };
