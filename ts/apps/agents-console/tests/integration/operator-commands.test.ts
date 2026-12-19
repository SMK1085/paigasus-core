// SPDX-License-Identifier: Apache-2.0
//
// The three Server Actions of the inbox (SMA-799 PR 2, Task 11), run through the real clients against a
// fake agent host. Each row of the answer table of the replay, the progress and the decision has a case.
// The result never holds a message of the host: the fake host sends a message with a marker, and the
// test looks for it in each result.
import { Code } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { ApprovalDecisionKind, ApprovalState, InboxEventStatus, PendingApprovalHidden } from '@paigasus/sdk/agents';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { EVENT, INBOX, ORG, T, eventSummary, inboxPrnOf, operatorMethods, pending, resetHost, run } from './operator-support';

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
    ['store-unavailable', Code.Unavailable, 'unavailable'],
  ] as const)('maps the host reason %s to the failure %s', async (reason, code, failure) => {
    env.agents.setHandlers({ replayInboxEvent: fail(reason, code) });
    expect(await replayEventAction(null, replayForm())).toMatchObject({ kind: 'failure', failure });
  });

  it('maps an unauthenticated answer to relogin', async () => {
    env.agents.setHandlers({
      replayInboxEvent: () => {
        throw agentsError(Code.Unauthenticated, 'unauthenticated', MARKER);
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

  it('answers done with the status of the newest run and the count of open approvals', async () => {
    env.agents.setHandlers({
      getInboxEvent: () => ({
        event: summaryOf(InboxEventStatus.DONE),
        runs: [run({ status: 'failed', startedAt: T }), run({ status: 'deferred', startedAt: { seconds: 1_700_000_500n, nanos: 0 } })],
      }),
      listPendingApprovals: () => ({ approvals: [pending(), pending({ approvalId: '0190a1e3-0000-7000-8000-0000000000f9' })] }),
    });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'done', waitingOnApproval: false, runStatus: 'deferred', openApprovals: 2 });
    expect(env.agents.operatorCalls.at(-1)).toMatchObject({ method: 'ListPendingApprovals', request: { inboxPrn: INBOX_PRN } });
  });

  it('asks for approvals only when the event is done', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.PENDING), runs: [] }) });
    await eventProgressAction(INBOX_PRN, EVENT);
    expect(operatorMethods(env)).toEqual(['GetInboxEvent']);
  });

  it('keeps done with 0 approvals when the approval list fails', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.DONE), runs: [] }) });
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toMatchObject({ kind: 'done', openApprovals: 0 });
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
    expect(await eventProgressAction(INBOX_PRN, EVENT)).toEqual({ kind: 'failure', relogin: false });
  });

  it('answers failure with relogin for an unauthenticated answer and for no session', async () => {
    env.agents.setHandlers({
      getInboxEvent: () => {
        throw agentsError(Code.Unauthenticated, 'unauthenticated');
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

  it('gives the read a short deadline', async () => {
    env.agents.setHandlers({ getInboxEvent: () => ({ event: summaryOf(InboxEventStatus.PENDING), runs: [] }) });
    const { PROGRESS_TIMEOUT_MS } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/commands');
    expect(PROGRESS_TIMEOUT_MS).toBeLessThanOrEqual(5_000);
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
    ['store-unavailable', Code.Unavailable, 'unavailable'],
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
        throw agentsError(Code.Unauthenticated, 'unauthenticated');
      },
    });
    expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'relogin' });
  });

  it('answers forbidden for approval-forbidden when the row is not hidden by a missing approver client', async () => {
    env.agents.setHandlers({
      decidePendingApproval: fail('approval-forbidden', Code.PermissionDenied),
      listPendingApprovals: () => ({ approvals: [pending({ hidden: PendingApprovalHidden.NOT_OWNER })] }),
    });
    expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'forbidden' });
  });

  it('answers approver-client-required when the row says that this console is not an approver client', async () => {
    env.agents.setHandlers({
      decidePendingApproval: fail('approval-forbidden', Code.PermissionDenied),
      listPendingApprovals: () => ({ approvals: [pending({ hidden: PendingApprovalHidden.APPROVER_CLIENT_REQUIRED })] }),
    });
    expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'approver-client-required' });
  });

  it('answers forbidden when the row cannot be read', async () => {
    env.agents.setHandlers({ decidePendingApproval: fail('approval-forbidden', Code.PermissionDenied) });
    expect(await decidePendingApprovalAction(null, decideForm())).toMatchObject({ kind: 'failure', failure: 'forbidden' });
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

  it('ignores a field that the action does not name', async () => {
    env.agents.setHandlers({ decidePendingApproval: () => ({ approval: approvalOf() }) });
    await decidePendingApprovalAction(null, decideForm({ access: 'owner', confirmEndApproval: 'true' }));
    expect(env.agents.operatorCalls.at(-1)?.request).not.toHaveProperty('access');
  });
});

describe('the inbox constants of the fixtures', () => {
  it('belong to the org of the fixtures', () => {
    expect(INBOX_PRN).toContain(ORG);
    expect(INBOX_PRN).toContain(INBOX);
  });
});
