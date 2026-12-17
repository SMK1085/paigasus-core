// SPDX-License-Identifier: Apache-2.0
//
// SMA-795 plan Task 2. The fake ApprovalService answers a scripted call, records the call, and
// answers `approval-not-found` for a method with no handler.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { ConnectError } from '@connectrpc/connect';
import { ApprovalDecisionKind, ApprovalState, createAgentsClient, disposeTransports } from '@paigasus/sdk/agents';
import { mapError } from '@paigasus/sdk/errors';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { startFakeAgents, type FakeAgents } from '../../testing/index';

const TOKEN = `v1.${'A'.repeat(43)}.${'B'.repeat(43)}`;

let agents: FakeAgents;

beforeAll(async () => {
  agents = await startFakeAgents();
});

afterAll(async () => {
  disposeTransports();
  await agents.close();
});

describe('the fake ApprovalService', () => {
  it('answers a scripted getApproval and records the call', async () => {
    agents.setHandlers({ getApproval: () => ({ approval: { state: ApprovalState.OPEN, tool: 'send_mail' } }) });
    const client = createAgentsClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-x' });

    const answer = await client.getApproval({ token: TOKEN });

    expect(answer.approval?.tool).toBe('send_mail');
    expect(agents.calls.at(-1)).toEqual({ method: 'GetApproval', authorization: 'Bearer tok-x', token: TOKEN, decision: null });
  });

  it('records the decision of decideApproval', async () => {
    agents.setHandlers({ decideApproval: () => ({ approval: { state: ApprovalState.DECIDED } }) });
    const client = createAgentsClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-y' });

    await client.decideApproval({ token: TOKEN, decision: ApprovalDecisionKind.DENY });

    expect(agents.calls.at(-1)).toEqual({ method: 'DecideApproval', authorization: 'Bearer tok-y', token: TOKEN, decision: ApprovalDecisionKind.DENY });
  });

  it('answers approval-not-found when no handler is set', async () => {
    agents.setHandlers({});
    const client = createAgentsClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-z' });

    const err: unknown = await client.getApproval({ token: TOKEN }).catch((e: unknown) => e);

    expect(err).toBeInstanceOf(ConnectError);
    expect(mapError({ kind: 'grpc', error: err as ConnectError }).reason).toBe(ErrorReason.APPROVAL_NOT_FOUND);
  });
});
