// SPDX-License-Identifier: Apache-2.0
//
// The server part of the approval view (SMA-795, SMA-799): the state mapping and the failure
// mapping. The phase and the fixed texts live in @paigasus/ui and have their own tests there.
import { ApprovalDecisionKind, ApprovalState, type Approval } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { describe, expect, it } from 'vitest';
import { approvalFailureOf, toApprovalView, type ApprovalFailure, type ApprovalStateName } from '../../src/approval-view';

function timestamp(iso: string) {
  return { $typeName: 'google.protobuf.Timestamp' as const, seconds: BigInt(Date.parse(iso) / 1000), nanos: 0 };
}

function approval(over: Partial<Approval> = {}): Approval {
  return {
    $typeName: 'paigasus.agents.v1.Approval',
    deferralId: 'd-1',
    tool: 'send_email',
    prompt: 'Send the report?',
    displayArgs: '{"to":"a@example.com"}',
    displayArgsTruncated: false,
    argsHash: 'abc123',
    expiresAt: timestamp('2026-12-18T10:00:00Z'),
    state: ApprovalState.OPEN,
    agentName: 'reporter',
    inboxPrn: 'prn:inbox',
    decision: ApprovalDecisionKind.UNSPECIFIED,
    ...over,
  };
}

describe('toApprovalView', () => {
  it.each<[ApprovalState, ApprovalStateName]>([
    [ApprovalState.OPEN, 'open'],
    [ApprovalState.DECIDED, 'decided'],
    [ApprovalState.EXPIRED, 'expired'],
    [ApprovalState.SUPERSEDED, 'superseded'],
    [ApprovalState.EXECUTING, 'executing'],
    [ApprovalState.RESOLVED, 'resolved'],
    [ApprovalState.UNSPECIFIED, 'unknown'],
    [999 as ApprovalState, 'unknown'],
  ])('maps state %s to %s', (state, name) => {
    expect(toApprovalView(approval({ state })).state).toBe(name);
  });

  it.each<[ApprovalDecisionKind, 'approve' | 'deny' | null]>([
    [ApprovalDecisionKind.APPROVE, 'approve'],
    [ApprovalDecisionKind.DENY, 'deny'],
    [ApprovalDecisionKind.UNSPECIFIED, null],
  ])('maps decision %s to %s', (decision, name) => {
    expect(toApprovalView(approval({ decision })).decision).toBe(name);
  });

  it('writes times as UTC RFC 3339 with whole seconds, and a missing decidedAt as null', () => {
    const open = toApprovalView(approval());
    expect(open.expiresAt).toBe('2026-12-18T10:00:00Z');
    expect(open.decidedAt).toBeNull();
    const decided = toApprovalView(approval({ decidedAt: timestamp('2026-12-17T09:30:15Z') }));
    expect(decided.decidedAt).toBe('2026-12-17T09:30:15Z');
  });

  it.each([BigInt('1000000000000000000000'), BigInt(-1e15), 253_402_300_800n])('gives null for a timestamp out of range (%s)', (seconds) => {
    const view = toApprovalView(approval({ expiresAt: { ...timestamp('2026-12-18T10:00:00Z'), seconds }, decidedAt: { ...timestamp('2026-12-18T10:00:00Z'), seconds } }));
    expect(view.expiresAt).toBe('');
    expect(view.decidedAt).toBeNull();
  });

  it('copies the display fields', () => {
    expect(toApprovalView(approval({ displayArgsTruncated: true }))).toMatchObject({
      agentName: 'reporter',
      tool: 'send_email',
      prompt: 'Send the report?',
      displayArgs: '{"to":"a@example.com"}',
      displayArgsTruncated: true,
      argsHash: 'abc123',
    });
  });
});

function err(over: Partial<PaigasusError>): PaigasusError {
  return {
    presentation: 'generic',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'm',
    correlationId: null,
    requestId: null,
    retryable: null,
    metadata: {},
    transport: { kind: 'grpc', code: 13, codeName: 'Internal' },
    ...over,
  };
}

describe('approvalFailureOf', () => {
  it.each([
    ['APPROVAL_NOT_FOUND', err({ reason: ErrorReason.APPROVAL_NOT_FOUND, presentation: 'not-found' }), 'invalid-link'],
    ['APPROVAL_FORBIDDEN', err({ reason: ErrorReason.APPROVAL_FORBIDDEN, presentation: 'forbidden' }), 'forbidden'],
    ['APPROVAL_EXPIRED', err({ reason: ErrorReason.APPROVAL_EXPIRED, presentation: 'conflict' }), 'expired'],
    ['APPROVAL_CLOSED', err({ reason: ErrorReason.APPROVAL_CLOSED, presentation: 'generic' }), 'closed'],
    ['a reason beats the presentation', err({ reason: ErrorReason.APPROVAL_CLOSED, presentation: 'relogin' }), 'closed'],
    ['INVALID_TOKEN with relogin', err({ reason: ErrorReason.INVALID_TOKEN, presentation: 'relogin' }), 'relogin'],
    ['forbidden presentation, no reason', err({ presentation: 'forbidden' }), 'forbidden'],
    ['STORE_UNAVAILABLE', err({ reason: ErrorReason.STORE_UNAVAILABLE, presentation: 'degraded' }), 'unavailable'],
    ['a transport timeout', err({ presentation: 'degraded', transport: { kind: 'transport', cause: 'timeout' } }), 'unavailable'],
    ['Unimplemented with no reason (F2)', err({ transport: { kind: 'grpc', code: 12, codeName: 'Unimplemented' } }), 'not-configured'],
    ['Unimplemented with a reason is not "not configured"', err({ reason: ErrorReason.STORE_UNAVAILABLE, transport: { kind: 'grpc', code: 12, codeName: 'Unimplemented' } }), 'unavailable'],
  ] as const)('%s', (_label, error, kind) => {
    expect(approvalFailureOf(error)).toBe(kind);
  });
});

describe('the failure kinds', () => {
  it('are the ten fixed kinds', () => {
    const kinds: readonly ApprovalFailure[] = [
      'not-configured',
      'invalid-link',
      'forbidden',
      'expired',
      'closed',
      'relogin',
      'unavailable',
      'invalid-input',
      'approver-client-required',
      'unknown-result',
    ];
    expect(new Set(kinds).size).toBe(10);
  });
});
