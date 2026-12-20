// SPDX-License-Identifier: Apache-2.0
//
// The approval view model, server part (SMA-795, SMA-799): the agent host's Approval as a page
// shows it, and the mapping from an SDK error to a fixed failure kind. It branches on `reason`,
// `presentation` and the transport code, never on `message`.
//
// This package does not depend on @paigasus/ui, so the two types below repeat the shapes of
// ApprovalView and FailureKind. A type test in each console proves that they fit.
import 'server-only';
import { ApprovalDecisionKind, ApprovalState, type Approval } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';

export type ApprovalStateName = 'open' | 'decided' | 'expired' | 'superseded' | 'executing' | 'resolved' | 'unknown';

/** Times are UTC RFC 3339 with whole seconds, for example `2026-12-18T10:00:00Z`. */
export type ApprovalViewData = {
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

// `approver-client-required` and `unknown-result` are never returned by approvalFailureOf. The host answers
// `approval-forbidden` for a missing approver client too, so the agents console finds that kind from the
// access of the inbox (SMA-799 Task 11). The agents console also makes `unknown-result` itself, for a
// write whose answer was lost. Both kinds are here so that the type test of each console (GC and AC,
// tests/unit/approval-types.test.ts) keeps the two unions equal.
export type ApprovalFailure = 'not-configured' | 'invalid-link' | 'forbidden' | 'expired' | 'closed' | 'relogin' | 'unavailable' | 'invalid-input' | 'approver-client-required' | 'unknown-result';

const STATE_NAME: Readonly<Record<number, ApprovalStateName>> = {
  [ApprovalState.OPEN]: 'open',
  [ApprovalState.DECIDED]: 'decided',
  [ApprovalState.EXPIRED]: 'expired',
  [ApprovalState.SUPERSEDED]: 'superseded',
  [ApprovalState.EXECUTING]: 'executing',
  [ApprovalState.RESOLVED]: 'resolved',
};

// Years 0000 to 9999: the range in which toISOString writes four digits.
const MIN_MS = -62_135_596_800_000;
const MAX_MS = 253_402_300_799_000;

/** A protobuf Timestamp as UTC RFC 3339 with whole seconds, or null when it is unset or out of range. */
function rfc3339(value: { readonly seconds: bigint } | undefined): string | null {
  if (value === undefined) return null;
  const ms = Number(value.seconds) * 1000;
  if (!Number.isFinite(ms) || ms < MIN_MS || ms > MAX_MS) return null;
  return `${new Date(ms).toISOString().slice(0, 19)}Z`;
}

export function toApprovalView(approval: Approval): ApprovalViewData {
  return {
    agentName: approval.agentName,
    tool: approval.tool,
    prompt: approval.prompt,
    displayArgs: approval.displayArgs,
    displayArgsTruncated: approval.displayArgsTruncated,
    argsHash: approval.argsHash,
    expiresAt: rfc3339(approval.expiresAt) ?? '',
    state: STATE_NAME[approval.state] ?? 'unknown',
    decision: approval.decision === ApprovalDecisionKind.APPROVE ? 'approve' : approval.decision === ApprovalDecisionKind.DENY ? 'deny' : null,
    decidedAt: rfc3339(approval.decidedAt),
  };
}

export function approvalFailureOf(error: PaigasusError): ApprovalFailure {
  switch (error.reason) {
    case ErrorReason.APPROVAL_NOT_FOUND:
      return 'invalid-link';
    case ErrorReason.APPROVAL_FORBIDDEN:
      return 'forbidden';
    case ErrorReason.APPROVAL_EXPIRED:
      return 'expired';
    case ErrorReason.APPROVAL_CLOSED:
      return 'closed';
  }
  if (error.presentation === 'relogin') return 'relogin';
  if (error.presentation === 'forbidden') return 'forbidden';
  // The agent host mounts ApprovalService only when `[approvals]` is set. Without it both RPCs
  // answer Unimplemented with no registry reason (F2).
  if (error.reason === null && error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented') return 'not-configured';
  return 'unavailable';
}
