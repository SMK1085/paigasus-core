// SPDX-License-Identifier: Apache-2.0
//
// The approval view model, client-safe part (SMA-795): the types, the fixed copy and the phase.
// This file holds no value import, so a client component can import it. The page and the server
// action show these texts and never a message from the agent host.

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

export type FailureKind = 'not-configured' | 'invalid-link' | 'forbidden' | 'expired' | 'closed' | 'relogin' | 'unavailable' | 'invalid-input';

export type ApprovalPageState =
  { readonly kind: 'approval'; readonly approval: ApprovalView; readonly phase: Phase } | { readonly kind: 'failure'; readonly failure: FailureKind; readonly correlationId: string | null };

export type DecideState =
  | null
  | { readonly kind: 'recorded'; readonly approval: ApprovalView }
  | { readonly kind: 'closed'; readonly approval: ApprovalView | null }
  | { readonly kind: 'failure'; readonly failure: FailureKind; readonly correlationId: string | null };

export const COPY = {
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
      return COPY.notConfigured;
    case 'invalid-link':
      return COPY.invalidLink;
    case 'forbidden':
      return COPY.forbidden;
    case 'expired':
      return COPY.expired;
    case 'closed':
      return COPY.closedNoRecord;
    case 'relogin':
      return COPY.relogin;
    case 'unavailable':
      return COPY.unavailable;
    case 'invalid-input':
      return COPY.invalidInput;
  }
}

/**
 * The text of a row with a stored decision. A decision whose time cannot be read gets a neutral
 * text. A row with no decision is a closed row that was read, so it gets `closed`.
 */
export function storedDecisionText(approval: ApprovalView): string {
  if (approval.decision === null) return COPY.closed;
  if (approval.decision === 'approve') return approval.decidedAt === null ? COPY.approvedNoTime : COPY.approvedAt(approval.decidedAt);
  return approval.decidedAt === null ? COPY.deniedNoTime : COPY.deniedAt(approval.decidedAt);
}
