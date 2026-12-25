// SPDX-License-Identifier: Apache-2.0
//
// The decide handler of the e2e fake host (tests/e2e/support/ops-world.ts). The real host refuses a token
// that is not from an approver client with PermissionDenied, before it records a decision. The fake host
// must refuse the same caller with the same error, and must record nothing.
import { Code, ConnectError } from '@connectrpc/connect';
import { ApprovalDecisionKind, errorInfoOf, type FakeAgentsHandlers } from '@paigasus/console-core/testing';
import { describe, expect, it } from 'vitest';
import { createOps, EXISTING_APPROVAL_ID, INBOX_A_PRN } from '../e2e/support/ops-world';

type DecideRequest = Parameters<NonNullable<FakeAgentsHandlers['decidePendingApproval']>>[0];

const request = (): DecideRequest => ({ approvalId: EXISTING_APPROVAL_ID, inboxPrn: INBOX_A_PRN, decision: ApprovalDecisionKind.APPROVE }) as DecideRequest;

/** The handler as a promise-returning call. The fake answers with a promise, so the cast is safe here. */
const decideOf = (decide: unknown): ((req: DecideRequest) => Promise<unknown>) => decide as (req: DecideRequest) => Promise<unknown>;

describe('the decide handler of the e2e fake host', () => {
  it('refuses an owner whose token is not from an approver client, and records no decision', async () => {
    const ops = createOps({ approverClient: false, existingApproval: true });
    const decide = decideOf(ops.handlers.decidePendingApproval);
    let failure: unknown;
    try {
      await decide(request());
    } catch (error) {
      failure = error;
    }
    expect(failure).toBeInstanceOf(ConnectError);
    expect((failure as ConnectError).code).toBe(Code.PermissionDenied);
    expect(errorInfoOf(failure)?.reason).toBe('approval-forbidden');
    expect(ops.approvalState(EXISTING_APPROVAL_ID)).toBe('open');
  });

  it('records the decision when approverClient is absent (the default)', async () => {
    const ops = createOps({ existingApproval: true });
    await decideOf(ops.handlers.decidePendingApproval)(request());
    expect(ops.approvalState(EXISTING_APPROVAL_ID)).toBe('decided');
  });
});
