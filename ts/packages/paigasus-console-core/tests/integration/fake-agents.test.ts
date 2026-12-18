// SPDX-License-Identifier: Apache-2.0
//
// SMA-795 plan Task 2. The fake ApprovalService answers a scripted call, records the call, and
// answers `approval-not-found` for a method with no handler.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { ApprovalDecisionKind, ApprovalState, createAgentServiceClient, createAgentsClient, disposeTransports } from '@paigasus/sdk/agents';
import { ErrorInfoSchema } from '@paigasus/proto';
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

describe('the fake AgentService', () => {
  it('answers each registry read and records the decoded request with the bearer', async () => {
    agents.setHandlers({
      listAgents: () => ({ agents: [{ name: 'support' }], nextPageToken: 'n1' }),
      getAgent: () => ({ agent: { name: 'support' } }),
      listInboxes: () => ({ inboxes: [{ inboxPrn: 'prn:inbox:m' }] }),
    });
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-r' });
    const before = agents.registryCalls.length;

    const list = await client.listAgents({ orgPrn: 'prn:org:a', pageSize: 7, pageToken: 'p', includeArchived: true });
    const one = await client.getAgent({ agentPrn: 'prn:agent:a' });
    const boxes = await client.listInboxes({ agentPrn: 'prn:agent:a', pageSize: 3 });

    expect(list.agents[0]?.name).toBe('support');
    expect(list.nextPageToken).toBe('n1');
    expect(one.agent?.name).toBe('support');
    expect(boxes.inboxes[0]?.inboxPrn).toBe('prn:inbox:m');
    const recorded = agents.registryCalls.slice(before);
    expect(recorded.map((c) => [c.method, c.authorization])).toEqual([
      ['ListAgents', 'Bearer tok-r'],
      ['GetAgent', 'Bearer tok-r'],
      ['ListInboxes', 'Bearer tok-r'],
    ]);
    expect(recorded[0]?.request).toMatchObject({ orgPrn: 'prn:org:a', pageSize: 7, pageToken: 'p', includeArchived: true });
    expect(recorded[1]?.request).toMatchObject({ agentPrn: 'prn:agent:a' });
  });

  it.each(['getAgent', 'listAgents', 'listInboxes'] as const)('answers agent-not-found with the agents domain when %s has no handler', async (method) => {
    agents.setHandlers({});
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-n' });
    const call = {
      getAgent: () => client.getAgent({ agentPrn: 'prn:agent:x' }),
      listAgents: () => client.listAgents({ orgPrn: 'prn:org:x' }),
      listInboxes: () => client.listInboxes({ agentPrn: 'prn:agent:x' }),
    }[method];
    const err: unknown = await call().catch((e: unknown) => e);

    expect(err).toBeInstanceOf(ConnectError);
    expect((err as ConnectError).code).toBe(Code.NotFound);
    const info = (err as ConnectError).findDetails(ErrorInfoSchema)[0];
    expect(info?.reason).toBe('agent-not-found');
    expect(info?.domain).toBe('agents.paigasus.io');
  });

  it('answers Unimplemented for a write RPC', async () => {
    agents.setHandlers({});
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-w' });
    const err: unknown = await client.createAgent({}).catch((e: unknown) => e);

    expect((err as ConnectError).code).toBe(Code.Unimplemented);
  });
});
