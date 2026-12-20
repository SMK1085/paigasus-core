// SPDX-License-Identifier: Apache-2.0
//
// The three Server Actions of the inbox (SMA-799 PR 2, Task 11), run through the real clients against a
// fake agent host. Each row of the answer table of the replay, the progress and the decision has a case.
// The result never holds a message of the host: the fake host sends a message with a marker, and the
// test looks for it in each result.
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { ApprovalDecisionKind, ApprovalState, InboxAccess, InboxEventStatus, createOperatorServiceClient } from '@paigasus/sdk/agents';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { EVENT, INBOX, ORG, T, eventSummary, inboxPrnOf, operatedInbox, operatorMethods, resetHost, run } from './operator-support';

const { decidePendingApprovalAction, eventProgressAction, replayEventAction } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/actions');

const MARKER = 'HOST-MESSAGE-MARKER-4711';
const APPROVAL_ID = '0190a1e3-0000-7000-8000-0000000000f1';
const INBOX_PRN = inboxPrnOf();

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  resetHost(env);
});
afterEach(() => {
  resetDiscoveryForTest();
});

function form(fields: Record<string, string>): FormData {
  const data = new FormData();
  for (const [name, value] of Object.entries(fields)) data.set(name, value);
  return data;
}
const replayForm = (over: Record<string, string> = {}): FormData => form({ inboxPrn: INBOX_PRN, eventId: EVENT, confirmEndApproval: 'false', ...over });
const decideForm = (over: Record<string, string> = {}): FormData => form({ inboxPrn: INBOX_PRN, approvalId: APPROVAL_ID, decision: 'approve', ...over });

const fail =
  (reason: string, code: Code): (() => never) =>
  () => {
    throw agentsError(code, reason, MARKER);
  };

describe('replayEventAction', () => {
  it('replays a dead event and carries waitingOnApproval', async () => {
    env.agents.setHandlers({ replayInboxEvent: () => ({ event: eventSummary({ status: InboxEventStatus.PENDING }), waitingOnApproval: true }) });
    expect(await replayEventAction(null, replayForm())).toEqual({ kind: 'replayed', waitingOnApproval: true });
    env.agents.setHandlers({ replayInboxEvent: () => ({ event: eventSummary({ status: InboxEventStatus.PENDING }), waitingOnApproval: false }) });
    expect(await replayEventAction(null, replayForm())).toEqual({ kind: 'replayed', waitingOnApproval: false });
  });

  it('sends the inbox PRN, the event id and the flag false in the first submit', async () => {
    env.agents.setHandlers({ replayInboxEvent: () => ({ waitingOnApproval: false }) });
    await replayEventAction(null, replayForm());
    expect(env.agents.operatorCalls.at(-1)).toMatchObject({ method: 'ReplayInboxEvent', request: { inboxPrn: INBOX_PRN, eventId: EVENT, confirmEndApproval: false } });
  });

  it('sends the flag true only when the form says true', async () => {
    env.agents.setHandlers({ replayInboxEvent: () => ({ waitingOnApproval: false }) });
    await replayEventAction(null, replayForm({ confirmEndApproval: 'true' }));
    expect(env.agents.operatorCalls.at(-1)).toMatchObject({ request: { confirmEndApproval: true } });
  });

  it('treats a missing or odd flag as false', async () => {
    env.agents.setHandlers({ replayInboxEvent: () => ({ waitingOnApproval: false }) });
    const data = replayForm();
    data.delete('confirmEndApproval');
    await replayEventAction(null, data);
    await replayEventAction(null, replayForm({ confirmEndApproval: 'yes' }));
    const sent = env.agents.operatorCalls.filter((call) => call.method === 'ReplayInboxEvent').map((call) => (call.request as { confirmEndApproval: boolean }).confirmEndApproval);
    expect(sent).toEqual([false, false]);
  });

  it('answers confirm-end-approval when the host refuses the first submit with replay-ends-approval', async () => {
    env.agents.setHandlers({ replayInboxEvent: fail('replay-ends-approval', Code.FailedPrecondition) });
    expect(await replayEventAction(null, replayForm())).toEqual({ kind: 'confirm-end-approval' });
  });

  it('answers the failure ends-approval when the host refuses the second submit too', async () => {
    env.agents.setHandlers({ replayInboxEvent: fail('replay-ends-approval', Code.FailedPrecondition) });
    expect(await replayEventAction(null, replayForm({ confirmEndApproval: 'true' }))).toMatchObject({ kind: 'failure', failure: 'ends-approval' });
  });

  it('answers not-dead for event-not-dead', async () => {
    env.agents.setHandlers({ replayInboxEvent: fail('event-not-dead', Code.FailedPrecondition) });
    expect(await replayEventAction(null, replayForm())).toEqual({ kind: 'not-dead' });
  });

  it.each([
    ['agent-archived', Code.FailedPrecondition, 'archived'],
    ['forbidden', Code.PermissionDenied, 'forbidden'],
    ['not-found', Code.NotFound, 'not-found'],
    // A write that fails with these reasons can follow a COMMIT whose answer was lost.
    ['store-unavailable', Code.Unavailable, 'unknown-result'],
    ['internal', Code.Internal, 'unknown-result'],
    // These come before any write.
    ['iam-unavailable', Code.Unavailable, 'unavailable'],
    ['service-migrating', Code.Unavailable, 'unavailable'],
  ] as const)('maps the host reason %s to the failure %s', async (reason, code, failure) => {
    env.agents.setHandlers({ replayInboxEvent: fail(reason, code) });
    expect(await replayEventAction(null, replayForm())).toMatchObject({ kind: 'failure', failure });
  });

  it('is "unknown-result", not "unavailable", when the answer of a replay is lost', async () => {
    for (const code of [Code.Unavailable, Code.DeadlineExceeded, Code.Unknown]) {
      env.agents.setHandlers({
        replayInboxEvent: () => {
          throw new ConnectError('the connection broke', code);
        },
      });
      expect(await replayEventAction(null, replayForm())).toMatchObject({ kind: 'failure', failure: 'unknown-result' });
    }
  });

  it('keeps "unavailable" for Unimplemented: the host said that nothing happened', async () => {
    env.agents.setHandlers({
      replayInboxEvent: () => {
        throw new ConnectError('no such service', Code.Unimplemented);
      },
    });
    expect(await replayEventAction(null, replayForm())).toMatchObject({ kind: 'failure', failure: 'unavailable' });
  });

  it('maps an unauthenticated answer to relogin', async () => {
    env.agents.setHandlers({
      replayInboxEvent: () => {
        throw agentsError(Code.Unauthenticated, 'invalid-token', MARKER);
      },
    });
    expect(await replayEventAction(null, replayForm())).toMatchObject({ kind: 'failure', failure: 'relogin' });
  });

  it('never returns a message of the host', async () => {
    for (const [reason, code] of [
      ['agent-archived', Code.FailedPrecondition],
      ['forbidden', Code.PermissionDenied],
      ['store-unavailable', Code.Unavailable],
    ] as const) {
      env.agents.setHandlers({ replayInboxEvent: fail(reason, code) });
      expect(JSON.stringify(await replayEventAction(null, replayForm()))).not.toContain(MARKER);
    }
  });

  it('makes no call without a session, and answers relogin', async () => {
    const { resetNextHeaders } = await import('../support/next-headers');
    resetNextHeaders();
    expect(await replayEventAction(null, replayForm())).toEqual({ kind: 'failure', failure: 'relogin', correlationId: null });
    expect(operatorMethods(env)).toEqual([]);
  });

  it.each([
    ['an inbox PRN that is not one', { inboxPrn: 'prn:pgs:agents::x:agent/y' }],
    ['an event id that is not a UUID', { eventId: 'not-a-uuid' }],
    ['no inbox PRN', { inboxPrn: '' }],
  ])('makes no host call for %s', async (_label, over) => {
    const result = await replayEventAction(null, replayForm(over));
    expect(result).toMatchObject({ kind: 'failure' });
    expect(operatorMethods(env)).toEqual([]);
  });
});

describe('eventProgressAction', () => {
  const summaryOf = (status: InboxEventStatus, over: Record<string, unknown> = {}): Record<string, unknown> => eventSummary({ status, ...over });

  it('answers pending for a pending event', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.PENDING), runs: [] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'pending', waitingOnApproval: false, runStatus: null, openApprovals: 0 });
  });

  it('carries waitingOnApproval', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.PENDING, { waitingOnApproval: true }), runs: [] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toMatchObject({ kind: 'pending', waitingOnApproval: true });
  });

  it('answers dead for a dead event', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.DEAD), runs: [] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toMatchObject({ kind: 'dead' });
  });

  it('answers done with the status of the newest run and the exact count of the inbox', async () => {
    env.agents.setHandlers({
      getInboxEvent: () => ({
        event: summaryOf(InboxEventStatus.DONE),
        runs: [run({ status: 'failed', startedAt: T }), run({ status: 'deferred', startedAt: { seconds: 1_700_000_500n, nanos: 0 } })],
      }),
      getOperatedInbox: () => ({ inbox: operatedInbox({ openApprovals: 2n }) }),
    });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'done', waitingOnApproval: false, runStatus: 'deferred', openApprovals: 2 });
    expect(env.agents.operatorCalls.at(-1)).toMatchObject({ method: 'GetOperatedInbox', request: { inboxPrn: INBOX_PRN } });
  });

  it('reads the count only when the event is done', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.PENDING), runs: [] }) });
    await eventProgressAction(INBOX_PRN, EVENT);
    expect(operatorMethods(env)).toEqual(['GetInboxEvent']);
  });

  it('says that the count is not known (null), not 0, when the inbox read fails', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.DONE), runs: [] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toMatchObject({ kind: 'done', openApprovals: null });
  });

  it('drops a run status that is not a short lower-case word', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.PENDING), runs: [run({ status: `<b>${MARKER}</b>` })] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toMatchObject({ runStatus: null });
  });

  it('answers a failure for an event that the host did not return', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.DONE, { eventId: '0190a1e1-0000-7000-8000-0000000000c9' }), runs: [] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false });
  });

  it('answers a failure, not a throw, when the host fails', async () => {
    env.agents.setHandlers({ getInboxEvent: fail('store-unavailable', Code.Unavailable) });
    // The host could not finish the read, so the poller may try again: `retry`.
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false, retry: true });
  });

  it('marks no retry for a refusal or a missing event: those reads will not pass', async () => {
    env.agents.setHandlers({ getInboxEvent: fail('forbidden', Code.PermissionDenied) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false });
    env.agents.setHandlers({ getInboxEvent: fail('not-found', Code.NotFound) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false });
  });

  it('marks no retry for a bare NotFound or Internal with no reason code', async () => {
    for (const code of [Code.NotFound, Code.Internal, Code.InvalidArgument]) {
      env.agents.setHandlers({
        getInboxEvent: () => {
          throw new ConnectError('bare', code);
        },
      });
      expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false });
    }
  });

  it('marks retry for ResourceExhausted with no reason code', async () => {
    env.agents.setHandlers({
      getInboxEvent: () => {
        throw new ConnectError('bare', Code.ResourceExhausted);
      },
    });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false, retry: true });
  });

  it('answers failure with relogin for an unauthenticated answer and for no session', async () => {
    env.agents.setHandlers({
      getInboxEvent: () => {
        throw agentsError(Code.Unauthenticated, 'invalid-token');
      },
    });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: true });
    const { resetNextHeaders } = await import('../support/next-headers');
    resetNextHeaders();
    env.agents.operatorCalls.length = 0;
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: true });
    expect(operatorMethods(env)).toEqual([]);
  });

  it('makes no host call for a bad inbox PRN or event id', async () => {
    expect(await eventProgressAction('nope', EVENT)).toEqual({ kind: 'failure', relogin: false });
    expect(await eventProgressAction(INBOX_PRN, 'nope')).toEqual({ kind: 'failure', relogin: false });
    expect(operatorMethods(env)).toEqual([]);
  });

  it('gives the read a deadline: a host that hangs gets an answer at the deadline', async () => {
    // The fake host answers after 2.5 seconds. The deadline is 300 ms, so the failure comes first.
    env.agents.setHandlers({
      getInboxEvent: (() =>
        new Promise((resolve) => {
          setTimeout(() => {
            resolve({ event: summaryOf(InboxEventStatus.PENDING), runs: [] });
          }, 2_500);
        })) as never,
    });
    const { eventProgress, PROGRESS_TIMEOUT_MS } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/commands');
    const operator = createOperatorServiceClient({ baseUrl: env.agents.grpcUrl }, { bearer: 'tok-integration' });
    const started = Date.now();
    const result = await eventProgress({ operator, timeoutMs: 300 }, INBOX_PRN, EVENT);
    expect(result).toEqual({ kind: 'failure', relogin: false, retry: true });
    expect(Date.now() - started).toBeLessThan(1_500);
    // The default deadline is short, so a hanging host holds a request for a few seconds only.
    expect(PROGRESS_TIMEOUT_MS).toBeLessThanOrEqual(5_000);
  });
});

describe('eventProgress, the read of the count', () => {
  it('gives the second read (GetOperatedInbox) a deadline too: a host that hangs gives null at the deadline', async () => {
    env.agents.setHandlers({
      getInboxEvent: () => ({ event: eventSummary({ status: InboxEventStatus.DONE }), runs: [] }),
      getOperatedInbox: (() =>
        new Promise((resolve) => {
          setTimeout(() => {
            resolve({ inbox: operatedInbox({ openApprovals: 2n }) });
          }, 2_500);
        })) as never,
    });
    const { eventProgress } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/commands');
    const operator = createOperatorServiceClient({ baseUrl: env.agents.grpcUrl }, { bearer: 'tok-integration' });
    const started = Date.now();
    const result = await eventProgress({ operator, timeoutMs: 300 }, INBOX_PRN, EVENT);
    expect(result).toMatchObject({ kind: 'done', openApprovals: null });
    expect(Date.now() - started).toBeLessThan(1_500);
  });
});

describe('decidePendingApprovalAction', () => {
  const approvalOf = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
    tool: 'send_refund',
    prompt: 'p',
    displayArgs: '{}',
    argsHash: 'sha256:abc',
    expiresAt: { seconds: 4_102_444_800n, nanos: 0 },
    state: ApprovalState.DECIDED,
    agentName: 'support',
    decision: ApprovalDecisionKind.APPROVE,
    decidedAt: T,
    ...over,
  });

  it('records an approval and sends the inbox PRN, the id and the decision', async () => {
    env.agents.setHandlers({ decidePendingApproval: () => ({ approval: approvalOf() }) });
    const result = await decidePendingApprovalAction(null, decideForm());
    expect(result).toMatchObject({ kind: 'recorded', approval: { decision: 'approve' } });
    expect(env.agents.operatorCalls.at(-1)).toMatchObject({ method: 'DecidePendingApproval', request: { inboxPrn: INBOX_PRN, approvalId: APPROVAL_ID, decision: ApprovalDecisionKind.APPROVE } });
  });

  it('records a denial', async () => {
    env.agents.setHandlers({ decidePendingApproval: () => ({ approval: approvalOf({ decision: ApprovalDecisionKind.DENY }) }) });
    expect(await decidePendingApprovalAction(null, decideForm({ decision: 'deny' }))).toMatchObject({ kind: 'recorded', approval: { decision: 'deny' } });
  });

  it('does not show a decision that is not the one sent as recorded', async () => {
    env.agents.setHandlers({ decidePendingApproval: () => ({ approval: approvalOf({ decision: ApprovalDecisionKind.DENY }) }) });
    expect(await decidePendingApprovalAction(null, decideForm({ decision: 'approve' }))).toMatchObject({ kind: 'failure', failure: 'unavailable' });
  });

  it('shows closed with the stored row when the row is already resolved', async () => {
    env.agents.setHandlers({ decidePendingApproval: () => ({ approval: approvalOf({ state: ApprovalState.RESOLVED }) }) });
    expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'closed', approval: { decision: 'approve' } });
  });

  it('answers closed with no row for approval-closed, and makes no claim on the tool', async () => {
    env.agents.setHandlers({ decidePendingApproval: fail('approval-closed', Code.FailedPrecondition) });
    expect(await decidePendingApprovalAction(null, decideForm())).toEqual({ kind: 'closed', approval: null });
    // The by-id path has no token and no read of a closed row: only the one decide call.
    expect(operatorMethods(env)).toEqual(['DecidePendingApproval']);
  });

  it.each([
    ['approval-expired', Code.FailedPrecondition, 'expired'],
    ['store-unavailable', Code.Unavailable, 'unknown-result'],
    ['internal', Code.Internal, 'unknown-result'],
    ['iam-unavailable', Code.Unavailable, 'unavailable'],
    ['service-migrating', Code.Unavailable, 'unavailable'],
    ['approval-not-found', Code.NotFound, 'closed'],
  ] as const)('maps %s to the failure %s', async (reason, code, failure) => {
    env.agents.setHandlers({ decidePendingApproval: fail(reason, code) });
    const result = await decidePendingApprovalAction(null, decideForm());
    expect(result).toMatchObject({ kind: 'failure', failure });
    expect(JSON.stringify(result)).not.toContain(MARKER);
  });

  it('maps an unauthenticated answer to relogin', async () => {
    env.agents.setHandlers({
      decidePendingApproval: () => {
        throw agentsError(Code.Unauthenticated, 'invalid-token');
      },
    });
    expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'relogin' });
  });

  describe('approval-forbidden: the access of the inbox tells who is refused', () => {
    const refuse = { decidePendingApproval: fail('approval-forbidden', Code.PermissionDenied) };

    it('tells an OWNER about the approver client, never that only the owner can decide', async () => {
      env.agents.setHandlers({ ...refuse, getOperatedInbox: () => ({ inbox: operatedInbox({ access: InboxAccess.OWNER }) }) });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'approver-client-required' });
    });

    it.each([InboxAccess.ADMIN, InboxAccess.ADMIN_SERVICE_ACCOUNT, InboxAccess.UNSPECIFIED])('answers forbidden for the access %s', async (access) => {
      env.agents.setHandlers({ ...refuse, getOperatedInbox: () => ({ inbox: operatedInbox({ access }) }) });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'forbidden' });
    });

    it('answers forbidden when the read of the inbox is refused too', async () => {
      env.agents.setHandlers({ ...refuse, getOperatedInbox: fail('forbidden', Code.PermissionDenied) });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'forbidden' });
    });

    it('says that the session ended when it ends between the refusal and the read of the inbox', async () => {
      env.agents.setHandlers({ ...refuse, getOperatedInbox: fail('invalid-token', Code.Unauthenticated) });
      expect(await decidePendingApprovalAction(null, decideForm())).toEqual({ kind: 'failure', failure: 'relogin', correlationId: null });
    });

    it('answers unavailable, with a reference, when the read of the inbox fails in another way', async () => {
      env.agents.setHandlers({ ...refuse, getOperatedInbox: fail('store-unavailable', Code.Unavailable) });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'unavailable' });
    });

    it('reads the inbox and not the open rows, so a row that closed meanwhile does not matter', async () => {
      env.agents.setHandlers({ ...refuse, getOperatedInbox: () => ({ inbox: operatedInbox() }) });
      await decidePendingApprovalAction(null, decideForm());
      expect(operatorMethods(env)).toEqual(['DecidePendingApproval', 'GetOperatedInbox']);
    });
  });

  describe('a lost answer', () => {
    const lost = (): never => {
      throw new ConnectError('the connection broke', Code.Unavailable);
    };

    it('is "unknown-result" for a decision, not "unavailable"', async () => {
      env.agents.setHandlers({ decidePendingApproval: lost });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'unknown-result' });
    });

    it('is "unknown-result" for a deadline', async () => {
      env.agents.setHandlers({
        decidePendingApproval: () => {
          throw new ConnectError('too late', Code.DeadlineExceeded);
        },
      });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'unknown-result' });
    });

    it('keeps the text of a refusal with a known reason that comes before the write', async () => {
      env.agents.setHandlers({ decidePendingApproval: fail('iam-unavailable', Code.Unavailable) });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'unavailable' });
    });

    it('answers not-configured for Unimplemented (an approval service that is not mounted)', async () => {
      env.agents.setHandlers({
        decidePendingApproval: () => {
          throw new ConnectError('no such service', Code.Unimplemented);
        },
      });
      expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'not-configured' });
    });
  });

  it('makes no call without a session, and answers relogin', async () => {
    const { resetNextHeaders } = await import('../support/next-headers');
    resetNextHeaders();
    expect(await decidePendingApprovalAction(null, decideForm())).toEqual({ kind: 'failure', failure: 'relogin', correlationId: null });
    expect(operatorMethods(env)).toEqual([]);
  });

  it.each([
    ['an approval id that is not a UUID', { approvalId: 'x' }, 'invalid-link'],
    ['an inbox PRN that is not one', { inboxPrn: 'prn:x' }, 'invalid-link'],
    ['a decision that is neither choice', { decision: 'maybe' }, 'invalid-input'],
    ['no decision', { decision: '' }, 'invalid-input'],
  ])('makes no host call for %s', async (_label, over, failure) => {
    expect(await decidePendingApprovalAction(null, decideForm(over))).toMatchObject({ kind: 'failure', failure });
    expect(operatorMethods(env)).toEqual([]);
  });
});

describe('the inbox constants of the fixtures', () => {
  it('belong to the org of the fixtures', () => {
    expect(INBOX_PRN).toContain(ORG);
    expect(INBOX_PRN).toContain(INBOX);
  });
});
