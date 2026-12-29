// SPDX-License-Identifier: Apache-2.0
//
// The approval view model, shared part (SMA-795, SMA-799): the types, the fixed copy and the phase.
// This file has no 'use client' directive, and its only value import is the pure date format, so a
// server component and a client component can both import it. Both consoles show these texts and
// never a message from the agent host. Page-specific types stay in the console that owns the page.
import { formatDateTime } from '../lib/date-time';

export type ApprovalStateName = 'open' | 'decided' | 'expired' | 'superseded' | 'executing' | 'resolved' | 'unknown';

/** Times are UTC RFC 3339 with whole seconds, for example `2026-12-18T10:00:00Z`. */
export type ApprovalView = {
  readonly agentName: string;
  readonly tool: string;
  readonly prompt: string;
  readonly displayArgs: string;
  readonly displayArgsTruncated: boolean;
  readonly argsHash: string;
  readonly expiresAt: string;
  readonly state: ApprovalStateName;
  readonly decision: 'approve' | 'deny' | null;
  readonly decidedAt: string | null;
};

export type Phase = 'open' | 'expired' | 'decided' | 'closed';

export type FailureKind = 'not-configured' | 'invalid-link' | 'forbidden' | 'expired' | 'closed' | 'relogin' | 'unavailable' | 'invalid-input' | 'approver-client-required' | 'unknown-result';

export type DecideState =
  | null
  | { readonly kind: 'recorded'; readonly approval: ApprovalView }
  | { readonly kind: 'closed'; readonly approval: ApprovalView | null }
  | { readonly kind: 'failure'; readonly failure: FailureKind; readonly correlationId: string | null };

export const APPROVAL_COPY = {
  notConfigured: 'Approvals are not available in this deployment.',
  invalidLink: 'This approval link is not valid.',
  forbidden: 'Only the owner of this agent inbox can decide.',
  expired: 'This request expired. The agent did not run the tool.',
  // A row was read and it is closed, so the tool did not run.
  closed: 'This request is closed. The agent did not run the tool.',
  // A closed failure with no row. The tool may have run, so the text makes no claim about it (F3).
  closedNoRecord: 'This request is closed. It cannot be decided now.',
  approvedAt: (decidedAt: string): string => `This request was approved at ${decidedAt}.`,
  deniedAt: (decidedAt: string): string => `This request was denied at ${decidedAt}.`,
  // A decision whose time cannot be read. The text makes no claim about the run.
  approvedNoTime: 'This request was approved.',
  deniedNoTime: 'This request was denied.',
  recordedApprove: 'You approved this request. The agent continues the run.',
  recordedDeny: 'You denied this request. The agent does not run the tool.',
  relogin: 'Your session ended. Sign in again to decide.',
  unavailable: 'The approval service is not available. Try again later.',
  invalidInput: 'Choose Approve or Deny.',
  // A write whose answer was lost (a timeout or a transport error): nothing is known about the decision.
  unknownResult: 'The result is not known. Reload to see the state.',
  // The caller owns the inbox, but the token does not come from an approver client (SMA-954). A wrong configuration.
  approverClientRequired: 'This console is not an approver client of the agent host. Ask your administrator.',
  expiresUnknown: 'Unknown',
  argsLabel: 'Arguments, written by the agent. Secrets are removed. Check them before you approve.',
  argsCut: 'The arguments are cut. The hash covers the full arguments.',
} as const;

/**
 * The phase of a row at `nowMs`. A row that still says `open` after `expiresAt` is `expired`: the
 * expiry timer may not have fired yet. An expiry that cannot be read is also `expired`, so the
 * page never offers buttons on a time it cannot check.
 */
export function phaseOf(view: ApprovalView, nowMs: number): Phase {
  if (view.decision !== null) return 'decided';
  if (view.state === 'expired') return 'expired';
  if (view.state === 'open') return Date.parse(view.expiresAt) > nowMs ? 'open' : 'expired';
  return 'closed';
}

/** The fixed text of a failure. `closed` here has no row, so it makes no claim about the tool (F3). */
export function failureCopy(kind: FailureKind): string {
  switch (kind) {
    case 'not-configured':
      return APPROVAL_COPY.notConfigured;
    case 'invalid-link':
      return APPROVAL_COPY.invalidLink;
    case 'forbidden':
      return APPROVAL_COPY.forbidden;
    case 'expired':
      return APPROVAL_COPY.expired;
    case 'closed':
      return APPROVAL_COPY.closedNoRecord;
    case 'relogin':
      return APPROVAL_COPY.relogin;
    case 'unavailable':
      return APPROVAL_COPY.unavailable;
    case 'invalid-input':
      return APPROVAL_COPY.invalidInput;
    case 'approver-client-required':
      return APPROVAL_COPY.approverClientRequired;
    case 'unknown-result':
      return APPROVAL_COPY.unknownResult;
  }
}

/**
 * The text of a row with a stored decision. A decision whose time cannot be read gets a neutral
 * text. A row with no decision is a closed row that was read, so it gets `closed`.
 */
export function storedDecisionText(approval: ApprovalView): string {
  if (approval.decision === null) return APPROVAL_COPY.closed;
  const decidedAt = approval.decidedAt === null ? null : formatDateTime(approval.decidedAt);
  if (approval.decision === 'approve') return decidedAt === null ? APPROVAL_COPY.approvedNoTime : APPROVAL_COPY.approvedAt(decidedAt);
  return decidedAt === null ? APPROVAL_COPY.deniedNoTime : APPROVAL_COPY.deniedAt(decidedAt);
}
