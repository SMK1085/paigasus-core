// SPDX-License-Identifier: Apache-2.0
//
// The results of the actions of the inbox (SMA-799 Task 11). This file holds types only, and no
// 'use client' or 'server-only' marker, so a server module and a client component can both import it.
// A result is fixed data. It never holds a message of the agent host, an id or the text of an event.

/**
 * The failures of a replay. `not-found` is an addition: the event is not in this inbox.
 * `unknown-result`: nobody knows if the replay happened. It is a lost answer (a timeout or a transport
 * error), or `store-unavailable` or `internal` from the write, which can follow a lost COMMIT. Any other
 * refusal with a known reason keeps its own text, and the reasons `iam-unavailable` and
 * `service-migrating` stay `unavailable`.
 */
export type ReplayFailure = 'archived' | 'ends-approval' | 'forbidden' | 'not-found' | 'relogin' | 'unavailable' | 'unknown-result';

export type ReplayState =
  | null
  | { readonly kind: 'replayed'; readonly waitingOnApproval: boolean }
  // The host refused the first submit: the replay would end an approval request. Only the owner may confirm.
  | { readonly kind: 'confirm-end-approval' }
  | { readonly kind: 'not-dead' }
  | { readonly kind: 'failure'; readonly failure: ReplayFailure; readonly correlationId: string | null };

export type EventProgress =
  | {
      readonly kind: 'pending' | 'done' | 'dead';
      readonly waitingOnApproval: boolean;
      /** The status word of the newest run, or null. Only a short lower-case word passes. */
      readonly runStatus: string | null;
      /** The approvals that wait in the inbox, from GetOperatedInbox. Set only when the event is done. `null`: not known. */
      readonly openApprovals: number | null;
    }
  | {
      readonly kind: 'failure';
      readonly relogin: boolean;
      /** True for a read that failed in a way that may pass (the host was not available or too slow). The poller tries again. */
      readonly retry?: true;
    };
