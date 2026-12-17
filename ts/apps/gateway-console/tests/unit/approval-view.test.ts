// SPDX-License-Identifier: Apache-2.0
//
// The approval view model (SMA-795, plan Task 3): the state mapping, the phase, the failure mapping
// and the fixed copy. The page and the server action render only these values.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { ApprovalDecisionKind, ApprovalState, type Approval } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';
import { COPY, failureCopy, phaseOf, storedDecisionText, type ApprovalStateName, type ApprovalView, type FailureKind } from '../../app/(approval)/approvals/[token]/state';
import { failureOf, toApprovalView } from '../../app/(approval)/approvals/[token]/view';

const STATE_FILE = fileURLToPath(new URL('../../app/(approval)/approvals/[token]/state.ts', import.meta.url));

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

function view(state: ApprovalStateName, decision: 'approve' | 'deny' | null, expiresAt = '2026-12-18T10:00:00Z'): ApprovalView {
  return { agentName: 'a', tool: 't', prompt: 'p', displayArgs: '{}', displayArgsTruncated: false, argsHash: 'h', expiresAt, state, decision, decidedAt: null };
}

describe('phaseOf', () => {
  const now = Date.parse('2026-12-17T10:00:00Z');
  it.each([
    ['open, future expiry', view('open', null), 'open'],
    ['open, expiresAt equal to now', view('open', null, '2026-12-17T10:00:00Z'), 'expired'],
    ['open, expiresAt past (Review Focus 2)', view('open', null, '2026-12-17T09:59:59Z'), 'expired'],
    ['open, expiresAt unreadable', view('open', null, ''), 'expired'],
    ['expired', view('expired', null), 'expired'],
    ['decided approve', view('decided', 'approve'), 'decided'],
    ['executing approve', view('executing', 'approve'), 'decided'],
    ['resolved deny', view('resolved', 'deny'), 'decided'],
    ['superseded', view('superseded', null), 'closed'],
    ['resolved, no decision', view('resolved', null), 'closed'],
    ['unknown', view('unknown', null), 'closed'],
  ] as const)('%s', (_label, v, phase) => {
    expect(phaseOf(v, now)).toBe(phase);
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

describe('failureOf', () => {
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
    expect(failureOf(error)).toBe(kind);
  });
});

describe('failureCopy', () => {
  it.each<[FailureKind, string]>([
    ['not-configured', COPY.notConfigured],
    ['invalid-link', COPY.invalidLink],
    ['forbidden', COPY.forbidden],
    ['expired', COPY.expired],
    ['closed', COPY.closedNoRecord],
    ['relogin', COPY.relogin],
    ['unavailable', COPY.unavailable],
    ['invalid-input', COPY.invalidInput],
  ])('%s', (kind, text) => {
    expect(failureCopy(kind)).toBe(text);
  });

  it('never claims the tool did not run for a failure with no row', () => {
    expect(failureCopy('closed')).not.toBe(COPY.closed);
  });
});

describe('COPY', () => {
  it('holds the fixed strings', () => {
    expect(COPY.notConfigured).toBe('Approvals are not available in this deployment.');
    expect(COPY.invalidLink).toBe('This approval link is not valid.');
    expect(COPY.forbidden).toBe('Only the owner of this agent inbox can decide.');
    expect(COPY.expired).toBe('This request expired. The agent did not run the tool.');
    expect(COPY.closed).toBe('This request is closed. The agent did not run the tool.');
    expect(COPY.closedNoRecord).toBe('This request is closed. It cannot be decided now.');
    expect(COPY.approvedNoTime).toBe('This request was approved.');
    expect(COPY.deniedNoTime).toBe('This request was denied.');
    expect(COPY.recordedApprove).toBe('You approved this request. The agent continues the run.');
    expect(COPY.recordedDeny).toBe('You denied this request. The agent does not run the tool.');
    expect(COPY.relogin).toBe('Your session ended. Sign in again to decide.');
    expect(COPY.unavailable).toBe('The approval service is not available. Try again later.');
    expect(COPY.invalidInput).toBe('Choose Approve or Deny.');
    expect(COPY.argsLabel).toBe('Arguments, written by the agent. Secrets are removed. Check them before you approve.');
    expect(COPY.argsCut).toBe('The arguments are cut. The hash covers the full arguments.');
  });

  it('builds the decided texts from the time', () => {
    expect(COPY.approvedAt('2026-12-18T10:00:00Z')).toBe('This request was approved at 2026-12-18T10:00:00Z.');
    expect(COPY.deniedAt('2026-12-18T10:00:00Z')).toBe('This request was denied at 2026-12-18T10:00:00Z.');
  });
});

/** Every import declaration of `source` that is not type-only. */
function valueImports(source: string): string[] {
  const file = ts.createSourceFile('x.ts', source, ts.ScriptTarget.Latest, true);
  const found: string[] = [];
  for (const node of file.statements) {
    if (ts.isExportDeclaration(node) && node.moduleSpecifier !== undefined && !node.isTypeOnly) found.push((node.moduleSpecifier as ts.StringLiteral).text);
    if (!ts.isImportDeclaration(node)) continue;
    const clause = node.importClause;
    // verbatimModuleSyntax (ts/tsconfig.base.json) keeps `import { type A } from 'x'` as `import 'x'`,
    // so only a clause-level `import type` is erased.
    const typeOnly = clause !== undefined && clause.isTypeOnly;
    if (!typeOnly) found.push((node.moduleSpecifier as ts.StringLiteral).text);
  }
  return found;
}

describe('state.ts imports no value', () => {
  it('is client-safe: every import is type-only', () => {
    expect(valueImports(readFileSync(STATE_FILE, 'utf8'))).toEqual([]);
  });

  it('the checker bites: it finds a value import', () => {
    expect(valueImports("import { a } from 'x';\nimport type { B } from 'y';\nimport z from 'w';\nimport 'side';")).toEqual(['x', 'w', 'side']);
    expect(valueImports("import { type A } from 'x';")).toEqual(['x']);
    expect(valueImports("import type { A } from 'x';\nimport type D from 'z';")).toEqual([]);
    expect(valueImports("export { a } from 'x';\nexport type { B } from 'y';")).toEqual(['x']);
  });
});

describe('storedDecisionText', () => {
  const base = { agentName: 'a', tool: 't', prompt: 'p', displayArgs: '{}', displayArgsTruncated: false, argsHash: 'h', expiresAt: '2026-12-18T10:00:00Z', state: 'decided' } as const;
  const at = '2026-12-15T09:00:00Z';
  it.each([
    ['approve', at, COPY.approvedAt(at)],
    ['deny', at, COPY.deniedAt(at)],
    ['approve', null, COPY.approvedNoTime],
    ['deny', null, COPY.deniedNoTime],
    [null, null, COPY.closed],
  ] as const)('%s at %s', (decision, decidedAt, text) => {
    expect(storedDecisionText({ ...base, decision, decidedAt })).toBe(text);
  });
});
