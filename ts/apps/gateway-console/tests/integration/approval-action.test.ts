// SPDX-License-Identifier: Apache-2.0
//
// decideApprovalAction against the REAL lib/agents.ts, a fake IAM for the session and a scripted
// fake agent host (SMA-795, plan Task 5). The action never redirects (plan D1).
import { Code } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { SESSION_COOKIE } from '@paigasus/auth/server';
import { ApprovalDecisionKind, ApprovalState } from '@paigasus/sdk/agents';
import { agentsError, startFakeAgents, type FakeAgents } from '@paigasus/console-core/testing';
import { setRequestCookies, setRequestHeaders } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { decideApprovalAction } = await import('../../app/(approval)/approvals/[token]/actions');
const { approvalPath } = await import('../../lib/agents');

const T = `v1.${'A'.repeat(43)}.${'b-_'.repeat(14)}c`;
const HASH = 'ab'.repeat(32);
const DECIDED_AT = '2026-12-15T09:00:00Z';
const EXPIRES_AT_MS = Date.parse('2026-12-18T10:00:00Z');

let env: IntegrationEnv;
let agents: FakeAgents;

beforeAll(async () => {
  env = await startIntegrationEnv();
  agents = await startFakeAgents();
  // A second stubConsoleEnv call would reset the integration values, so stub one variable (F10).
  vi.stubEnv('PAIGASUS_AGENTS_GRPC_URL', agents.grpcUrl);
});

afterAll(async () => {
  await Promise.all([stopIntegrationEnv(env), agents.close()]);
});

beforeEach(async () => {
  await installSession();
  env.iam.setHandlers({});
  agents.setHandlers({});
  agents.calls.length = 0;
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
});

function seconds(ms: number): { seconds: bigint; nanos: number } {
  return { seconds: BigInt(Math.floor(ms / 1000)), nanos: 0 };
}

function approval(decision: ApprovalDecisionKind, over: Record<string, unknown> = {}): { approval: Record<string, unknown> } {
  return {
    approval: {
      deferralId: 'd-1',
      agentName: 'mailer',
      tool: 'send_email',
      prompt: 'Send the weekly report?',
      displayArgs: '{}',
      displayArgsTruncated: false,
      argsHash: HASH,
      expiresAt: seconds(EXPIRES_AT_MS),
      state: ApprovalState.DECIDED,
      decision,
      decidedAt: seconds(Date.parse(DECIDED_AT)),
      ...over,
    },
  };
}

function form(token: string, decision: string): FormData {
  const data = new FormData();
  data.set('token', token);
  data.set('decision', decision);
  return data;
}

describe('decideApprovalAction', () => {
  it('approve sends APPROVE with the session bearer and shows the result', async () => {
    agents.setHandlers({ decideApproval: () => approval(ApprovalDecisionKind.APPROVE) });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(agents.calls).toHaveLength(1);
    expect(agents.calls[0]).toMatchObject({ method: 'DecideApproval', authorization: 'Bearer tok-integration', token: T, decision: ApprovalDecisionKind.APPROVE });
    expect(state).toMatchObject({ kind: 'recorded', approval: { decision: 'approve' } });
  });

  it('deny sends DENY', async () => {
    agents.setHandlers({ decideApproval: () => approval(ApprovalDecisionKind.DENY) });

    const state = await decideApprovalAction(null, form(T, 'deny'));

    expect(agents.calls[0]).toMatchObject({ method: 'DecideApproval', decision: ApprovalDecisionKind.DENY });
    expect(state).toMatchObject({ kind: 'recorded', approval: { decision: 'deny' } });
  });

  it('a repeated approve shows the recorded result again', async () => {
    agents.setHandlers({ decideApproval: () => approval(ApprovalDecisionKind.APPROVE) });

    const first = await decideApprovalAction(null, form(T, 'approve'));
    const second = await decideApprovalAction(first, form(T, 'approve'));

    expect(first).toMatchObject({ kind: 'recorded', approval: { decision: 'approve' } });
    expect(second).toEqual(first);
  });

  it('a matching 200 on a row that has left decided shows the stored decision, not "continues the run" (S1)', async () => {
    agents.setHandlers({ decideApproval: () => approval(ApprovalDecisionKind.APPROVE, { state: ApprovalState.RESOLVED }) });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toMatchObject({ kind: 'closed', approval: { decision: 'approve', state: 'resolved', decidedAt: DECIDED_AT } });
  });

  it('a matching 200 on an executing row is a recorded result', async () => {
    agents.setHandlers({ decideApproval: () => approval(ApprovalDecisionKind.APPROVE, { state: ApprovalState.EXECUTING }) });

    expect(await decideApprovalAction(null, form(T, 'approve'))).toMatchObject({ kind: 'recorded' });
  });

  it.each([
    ['a null decision', ApprovalDecisionKind.UNSPECIFIED],
    ['another decision than the one sent', ApprovalDecisionKind.DENY],
  ])('a 200 with %s is not a recorded result', async (_name, answered) => {
    agents.setHandlers({ decideApproval: () => approval(answered) });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toEqual({ kind: 'failure', failure: 'unavailable', correlationId: null });
  });

  it('a closed answer shows the stored decision', async () => {
    agents.setHandlers({
      decideApproval: () => {
        throw agentsError(Code.FailedPrecondition, 'approval-closed', 'SERVER-TEXT');
      },
      getApproval: () => approval(ApprovalDecisionKind.DENY),
    });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toMatchObject({ kind: 'closed', approval: { decision: 'deny', decidedAt: DECIDED_AT } });
    expect(agents.calls.map((call) => call.method)).toEqual(['DecideApproval', 'GetApproval']);
  });

  it('a closed answer with a failing re-read shows no record (D4, F3)', async () => {
    agents.setHandlers({
      decideApproval: () => {
        throw agentsError(Code.FailedPrecondition, 'approval-closed');
      },
      getApproval: () => {
        throw agentsError(Code.Unavailable, 'store-unavailable');
      },
    });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toEqual({ kind: 'closed', approval: null });
    expect(agents.calls.map((call) => call.method)).toEqual(['DecideApproval', 'GetApproval']);
  });

  it.each([
    ['an expired answer', Code.FailedPrecondition, 'approval-expired', 'expired'],
    ['a forbidden answer', Code.PermissionDenied, 'approval-forbidden', 'forbidden'],
    ['a not-found answer', Code.NotFound, 'approval-not-found', 'invalid-link'],
  ])('%s', async (_name, code, reason, failure) => {
    agents.setHandlers({
      decideApproval: () => {
        throw agentsError(code, reason, 'SERVER-TEXT');
      },
    });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toMatchObject({ kind: 'failure', failure });
    expect(JSON.stringify(state)).not.toContain('SERVER-TEXT');
  });

  it('an unavailable agent host shows the unavailable failure', async () => {
    agents.setHandlers({
      decideApproval: () => {
        throw agentsError(Code.Unavailable, 'store-unavailable');
      },
    });

    expect(await decideApprovalAction(null, form(T, 'deny'))).toMatchObject({ kind: 'failure', failure: 'unavailable' });
  });

  it('an action with no session returns relogin and calls nothing', async () => {
    setRequestCookies({ [SESSION_COOKIE]: 'unknown-sid' });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toEqual({ kind: 'failure', failure: 'relogin', correlationId: null });
    expect(agents.calls).toEqual([]);
  });

  it('a marked request returns relogin and calls nothing', async () => {
    setRequestHeaders({ 'paigasus-agent-egress': '1' });

    const state = await decideApprovalAction(null, form(T, 'approve'));

    expect(state).toEqual({ kind: 'failure', failure: 'relogin', correlationId: null });
    expect(agents.calls).toEqual([]);
  });

  it('a bad decision value is refused before any call', async () => {
    expect(await decideApprovalAction(null, form(T, 'maybe'))).toMatchObject({ kind: 'failure', failure: 'invalid-input' });
    expect(agents.calls).toEqual([]);
  });

  it('a bad token is refused before any call', async () => {
    expect(await decideApprovalAction(null, form(`${T}>`, 'approve'))).toMatchObject({ kind: 'failure', failure: 'invalid-link' });
    expect(agents.calls).toEqual([]);
  });

  it('no log line holds the token', async () => {
    const lines: string[] = [];
    const capture = (chunk: unknown): boolean => {
      lines.push(typeof chunk === 'string' ? chunk : String(chunk));
      return true;
    };
    vi.spyOn(process.stdout, 'write').mockImplementation(capture);
    vi.spyOn(process.stderr, 'write').mockImplementation(capture);
    for (const method of ['error', 'warn', 'log'] as const) vi.spyOn(console, method).mockImplementation((...args: unknown[]) => void lines.push(args.map(String).join(' ')));
    setRequestHeaders({ 'x-paigasus-request-path': approvalPath(T) });

    for (const [code, reason] of [
      [Code.PermissionDenied, 'approval-forbidden'],
      [Code.Unavailable, 'store-unavailable'],
    ] as const) {
      agents.setHandlers({
        decideApproval: () => {
          throw agentsError(code, reason);
        },
      });
      await decideApprovalAction(null, form(T, 'approve'));
    }

    const text = lines.join('\n');
    expect(text).toContain('agents.call_failed');
    expect(text).not.toContain(T);
    expect(text).not.toContain('/approvals/');
  });
});
