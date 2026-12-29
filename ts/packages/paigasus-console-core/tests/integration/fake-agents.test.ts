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
import { startFakeAgents, testTls, type FakeAgents } from '../../testing/index';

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

  it.each(['getAgent', 'listAgents', 'listInboxes'] as const)('answers forbidden with the agents domain when %s has no handler', async (method) => {
    agents.setHandlers({});
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-n' });
    const call = {
      getAgent: () => client.getAgent({ agentPrn: 'prn:agent:x' }),
      listAgents: () => client.listAgents({ orgPrn: 'prn:org:x' }),
      listInboxes: () => client.listInboxes({ agentPrn: 'prn:agent:x' }),
    }[method];
    const err: unknown = await call().catch((e: unknown) => e);

    expect(err).toBeInstanceOf(ConnectError);
    expect((err as ConnectError).code).toBe(Code.PermissionDenied);
    const info = (err as ConnectError).findDetails(ErrorInfoSchema)[0];
    expect(info?.reason).toBe('forbidden');
    expect(info?.domain).toBe('agents.paigasus.io');
  });

  // SMA-1001: the setup of an agent in the console.
  it('answers each setup call and records the decoded request with the bearer', async () => {
    agents.setHandlers({
      getAgentOptions: () => ({ models: ['m1'], tools: ['memory'], egressAllowDomains: ['*.example.com'], gatewayOrgTaken: true }),
      createAgent: () => ({ agent: { name: 'support' } }),
      createInbox: () => ({ inbox: { inboxPrn: 'prn:inbox:m' } }),
    });
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-s' });
    const before = agents.registryCalls.length;

    const options = await client.getAgentOptions({ orgPrn: 'prn:org:a' });
    const agent = await client.createAgent({ orgPrn: 'prn:org:a', name: 'support', model: 'm1' });
    const inbox = await client.createInbox({ agentPrn: 'prn:agent:a', principalPrn: 'prn:principal:a' });

    expect(options).toMatchObject({ models: ['m1'], tools: ['memory'], egressAllowDomains: ['*.example.com'], gatewayOrgTaken: true });
    expect(agent.agent?.name).toBe('support');
    expect(inbox.inbox?.inboxPrn).toBe('prn:inbox:m');
    const recorded = agents.registryCalls.slice(before);
    expect(recorded.map((c) => [c.method, c.authorization])).toEqual([
      ['GetAgentOptions', 'Bearer tok-s'],
      ['CreateAgent', 'Bearer tok-s'],
      ['CreateInbox', 'Bearer tok-s'],
    ]);
    expect(recorded[0]?.request).toMatchObject({ orgPrn: 'prn:org:a' });
    expect(recorded[1]?.request).toMatchObject({ orgPrn: 'prn:org:a', name: 'support', model: 'm1' });
    expect(recorded[2]?.request).toMatchObject({ agentPrn: 'prn:agent:a', principalPrn: 'prn:principal:a' });
  });

  it.each(['getAgentOptions', 'createAgent', 'createInbox'] as const)('answers forbidden when %s has no handler, and records the call', async (method) => {
    agents.setHandlers({});
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-f' });
    const before = agents.registryCalls.length;
    const call = {
      getAgentOptions: () => client.getAgentOptions({ orgPrn: 'prn:org:x' }),
      createAgent: () => client.createAgent({ orgPrn: 'prn:org:x' }),
      createInbox: () => client.createInbox({ agentPrn: 'prn:agent:x' }),
    }[method];
    const err: unknown = await call().catch((e: unknown) => e);

    expect((err as ConnectError).code).toBe(Code.PermissionDenied);
    expect((err as ConnectError).findDetails(ErrorInfoSchema)[0]?.reason).toBe('forbidden');
    expect(agents.registryCalls.slice(before).map((c) => c.authorization)).toEqual(['Bearer tok-f']);
  });

  it('answers Unimplemented for a write RPC with no script', async () => {
    agents.setHandlers({});
    const client = createAgentServiceClient({ baseUrl: agents.grpcUrl }, { bearer: 'tok-w' });
    const err: unknown = await client.archiveAgent({}).catch((e: unknown) => e);

    expect((err as ConnectError).code).toBe(Code.Unimplemented);
  });
});

describe('the fake agent host over TLS (SMA-1064)', () => {
  it('answers a client that has the CA, and refuses a client that does not', async () => {
    const tls = testTls();
    const secure = await startFakeAgents({ handlers: { listAgents: () => ({ agents: [] }) }, tls });
    try {
      expect(secure.grpcUrl).toMatch(/^https:/);
      await expect(createAgentServiceClient({ baseUrl: secure.grpcUrl, caCertPem: tls.cert }, { bearer: 'tok' }).listAgents({})).resolves.toMatchObject({ agents: [] });
      await expect(createAgentServiceClient({ baseUrl: secure.grpcUrl }, { bearer: 'tok' }).listAgents({})).rejects.toBeInstanceOf(ConnectError);
      expect(secure.registryCalls).toHaveLength(1);
    } finally {
      disposeTransports();
      await secure.close();
    }
  });
});
