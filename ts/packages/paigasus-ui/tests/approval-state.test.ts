// SPDX-License-Identifier: Apache-2.0
//
// The approval view model, client-safe part (SMA-795, SMA-799): the phase, the failure text and the
// fixed copy. Both consoles show only these texts and never a message from the agent host.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';
import { APPROVAL_COPY, failureCopy, phaseOf, storedDecisionText, type ApprovalStateName, type ApprovalView, type FailureKind } from '../src/index';

const STATE_FILE = join(process.cwd(), 'src', 'approval', 'state.ts');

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

describe('failureCopy', () => {
  it.each<[FailureKind, string]>([
    ['not-configured', APPROVAL_COPY.notConfigured],
    ['invalid-link', APPROVAL_COPY.invalidLink],
    ['forbidden', APPROVAL_COPY.forbidden],
    ['expired', APPROVAL_COPY.expired],
    ['closed', APPROVAL_COPY.closedNoRecord],
    ['relogin', APPROVAL_COPY.relogin],
    ['unavailable', APPROVAL_COPY.unavailable],
    ['invalid-input', APPROVAL_COPY.invalidInput],
    ['approver-client-required', APPROVAL_COPY.approverClientRequired],
    ['unknown-result', APPROVAL_COPY.unknownResult],
  ])('%s', (kind, text) => {
    expect(failureCopy(kind)).toBe(text);
  });

  it('never claims the tool did not run for a failure with no row', () => {
    expect(failureCopy('closed')).not.toBe(APPROVAL_COPY.closed);
  });
});

describe('APPROVAL_COPY', () => {
  it('holds the fixed strings', () => {
    expect(APPROVAL_COPY.notConfigured).toBe('Approvals are not available in this deployment.');
    expect(APPROVAL_COPY.invalidLink).toBe('This approval link is not valid.');
    expect(APPROVAL_COPY.forbidden).toBe('Only the owner of this agent inbox can decide.');
    expect(APPROVAL_COPY.expired).toBe('This request expired. The agent did not run the tool.');
    expect(APPROVAL_COPY.closed).toBe('This request is closed. The agent did not run the tool.');
    expect(APPROVAL_COPY.closedNoRecord).toBe('This request is closed. It cannot be decided now.');
    expect(APPROVAL_COPY.approvedNoTime).toBe('This request was approved.');
    expect(APPROVAL_COPY.deniedNoTime).toBe('This request was denied.');
    expect(APPROVAL_COPY.recordedApprove).toBe('You approved this request. The agent continues the run.');
    expect(APPROVAL_COPY.recordedDeny).toBe('You denied this request. The agent does not run the tool.');
    expect(APPROVAL_COPY.relogin).toBe('Your session ended. Sign in again to decide.');
    expect(APPROVAL_COPY.unavailable).toBe('The approval service is not available. Try again later.');
    expect(APPROVAL_COPY.invalidInput).toBe('Choose Approve or Deny.');
    expect(APPROVAL_COPY.argsLabel).toBe('Arguments, written by the agent. Secrets are removed. Check them before you approve.');
    expect(APPROVAL_COPY.argsCut).toBe('The arguments are cut. The hash covers the full arguments.');
  });

  it('builds the decided texts from the time', () => {
    expect(APPROVAL_COPY.approvedAt('2026-12-18T10:00:00Z')).toBe('This request was approved at 2026-12-18T10:00:00Z.');
    expect(APPROVAL_COPY.deniedAt('2026-12-18T10:00:00Z')).toBe('This request was denied at 2026-12-18T10:00:00Z.');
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

describe('state.ts imports only the date format', () => {
  it('is usable from a server component and a client component: the one value import is pure', () => {
    expect(valueImports(readFileSync(STATE_FILE, 'utf8'))).toEqual(['../lib/date-time']);
    const dateTime = readFileSync(join(process.cwd(), 'src', 'lib', 'date-time.ts'), 'utf8');
    expect(valueImports(dateTime)).toEqual([]);
    expect(dateTime).not.toMatch(/^['"]use client['"]/m);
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
    ['approve', at, APPROVAL_COPY.approvedAt('15 Dec 2026, 09:00 UTC')],
    ['deny', at, APPROVAL_COPY.deniedAt('15 Dec 2026, 09:00 UTC')],
    ['approve', null, APPROVAL_COPY.approvedNoTime],
    ['deny', null, APPROVAL_COPY.deniedNoTime],
    [null, null, APPROVAL_COPY.closed],
  ] as const)('%s at %s', (decision, decidedAt, text) => {
    expect(storedDecisionText({ ...base, decision, decidedAt })).toBe(text);
  });

  it('writes the time in the one date format', () => {
    const row = { ...base, decision: 'approve', decidedAt: '2026-12-18T10:00:00Z' } as const;
    expect(storedDecisionText(row)).toBe('This request was approved at 18 Dec 2026, 10:00 UTC.');
  });

  it.each([
    ['approve', APPROVAL_COPY.approvedNoTime],
    ['deny', APPROVAL_COPY.deniedNoTime],
  ] as const)('%s with a time that cannot be read gets the neutral text', (decision, text) => {
    expect(storedDecisionText({ ...base, decision, decidedAt: 'soon' })).toBe(text);
  });
});
