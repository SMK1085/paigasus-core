// SPDX-License-Identifier: Apache-2.0
//
// SMA-795. `createAgentsClient` against an in-process HTTP/2 server that serves ApprovalService.
import { createServer } from 'node:http2';
import type { Http2Server } from 'node:http2';
import type { AddressInfo } from 'node:net';
import { afterAll, afterEach, beforeAll, describe, expect, expectTypeOf, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import type { ConnectRouter } from '@connectrpc/connect';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { ErrorInfoSchema, ErrorReason } from '@paigasus/proto';
import { AgentService, ApprovalDecisionKind, ApprovalService, ExternalAgentService } from '@paigasus/proto/agents';
import { createAgentServiceClient, createAgentsClient, createExternalAgentServiceClient, disposeTransports } from '../src/agents.js';
import type { Auth } from '../src/agents.js';
import { mapError } from '../src/errors/map-error.js';

type Seen = { readonly method: string; readonly authorization: string | null; readonly token: string; readonly decision: ApprovalDecisionKind | null };

const seen: Seen[] = [];
const seenLists: { readonly authorization: string | null; readonly orgPrn: string }[] = [];
let failWith: string | null = null;
let server: Http2Server;
let baseUrl: string;

const FAILURES: Record<string, Code> = {
  'approval-not-found': Code.NotFound,
  'approval-forbidden': Code.PermissionDenied,
  'approval-expired': Code.FailedPrecondition,
  'approval-closed': Code.FailedPrecondition,
};

function failIfAsked(): void {
  if (failWith === null) return;
  const reason = failWith;
  throw new ConnectError(reason, FAILURES[reason], undefined, [{ desc: ErrorInfoSchema, value: { domain: 'agents.paigasus.io', reason } }]);
}

function routes(router: ConnectRouter): void {
  router.service(AgentService, {
    listAgents(req, ctx) {
      seenLists.push({ authorization: ctx.requestHeader.get('authorization'), orgPrn: req.orgPrn });
      return { agents: [{ name: 'support' }] };
    },
  });
  router.service(ExternalAgentService, {
    listExternalAgents(req, ctx) {
      seenLists.push({ authorization: ctx.requestHeader.get('authorization'), orgPrn: req.orgPrn });
      return { agents: [{ label: 'planner' }] };
    },
  });
  router.service(ApprovalService, {
    getApproval(req, ctx) {
      seen.push({ method: 'GetApproval', authorization: ctx.requestHeader.get('authorization'), token: req.token, decision: null });
      failIfAsked();
      return {};
    },
    decideApproval(req, ctx) {
      seen.push({ method: 'DecideApproval', authorization: ctx.requestHeader.get('authorization'), token: req.token, decision: req.decision });
      failIfAsked();
      return {};
    },
  });
}

beforeAll(async () => {
  server = createServer(connectNodeAdapter({ routes }));
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

afterEach(() => {
  disposeTransports();
  seen.length = 0;
  seenLists.length = 0;
  failWith = null;
});

describe('createAgentsClient', () => {
  it('sends the bearer on GetApproval and DecideApproval', async () => {
    const client = createAgentsClient({ baseUrl }, { bearer: 'tok-a' });
    await client.getApproval({ token: 'T1' });
    await client.decideApproval({ token: 'T2', decision: ApprovalDecisionKind.APPROVE });

    expect(seen).toEqual([
      { method: 'GetApproval', authorization: 'Bearer tok-a', token: 'T1', decision: null },
      { method: 'DecideApproval', authorization: 'Bearer tok-a', token: 'T2', decision: ApprovalDecisionKind.APPROVE },
    ]);
  });

  it('two clients over one transport keep their bearers apart', async () => {
    const a = createAgentsClient({ baseUrl }, { bearer: 'tok-a' });
    const b = createAgentsClient({ baseUrl }, { bearer: 'tok-b' });
    await Promise.all([a.getApproval({ token: 'A' }), b.getApproval({ token: 'B' })]);

    expect(seen.find((s) => s.token === 'A')?.authorization).toBe('Bearer tok-a');
    expect(seen.find((s) => s.token === 'B')?.authorization).toBe('Bearer tok-b');
  });

  it('refuses a client with no auth at compile time', () => {
    expectTypeOf(createAgentsClient).parameter(1).toEqualTypeOf<Auth>();
  });

  it.each([
    ['approval-not-found', Code.NotFound, ErrorReason.APPROVAL_NOT_FOUND, 'not-found'],
    ['approval-forbidden', Code.PermissionDenied, ErrorReason.APPROVAL_FORBIDDEN, 'forbidden'],
    ['approval-expired', Code.FailedPrecondition, ErrorReason.APPROVAL_EXPIRED, 'conflict'],
    ['approval-closed', Code.FailedPrecondition, ErrorReason.APPROVAL_CLOSED, 'conflict'],
  ] as const)('maps each approval reason: %s', async (reason, code, errorReason, presentation) => {
    failWith = reason;
    const client = createAgentsClient({ baseUrl }, { bearer: 'tok-a' });
    const error = await client.getApproval({ token: 'T' }).then(
      () => null,
      (e: unknown) => e,
    );

    expect(error).toBeInstanceOf(ConnectError);
    expect((error as ConnectError).code).toBe(code);
    const mapped = mapError({ kind: 'grpc', error: error as ConnectError });
    expect(mapped.reason).toBe(errorReason);
    expect(mapped.presentation).toBe(presentation);
  });

  it('presents an HTTP 410 approval-expired as conflict', () => {
    const mapped = mapError({
      kind: 'http',
      status: 410,
      headers: new Headers(),
      body: { error: { code: 'approval-expired', message: 'expired' } },
    });
    expect(mapped.presentation).toBe('conflict');
  });
});

describe('createAgentServiceClient', () => {
  it('sends the bearer on ListAgents and returns the agents', async () => {
    const client = createAgentServiceClient({ baseUrl }, { bearer: 't1' });
    const answer = await client.listAgents({ orgPrn: 'prn:org:acme', pageSize: 50 });

    expect(answer.agents.map((a) => a.name)).toEqual(['support']);
    expect(seenLists).toEqual([{ authorization: 'Bearer t1', orgPrn: 'prn:org:acme' }]);
  });

  it('refuses a client with no auth at compile time', () => {
    expectTypeOf(createAgentServiceClient).parameter(1).toEqualTypeOf<Auth>();
  });
});

describe('createExternalAgentServiceClient', () => {
  it('sends the bearer on ListExternalAgents and returns the agents', async () => {
    const client = createExternalAgentServiceClient({ baseUrl }, { bearer: 't1' });
    const answer = await client.listExternalAgents({ orgPrn: 'prn:org:acme', pageSize: 50 });

    expect(answer.agents.map((a) => a.label)).toEqual(['planner']);
    expect(seenLists).toEqual([{ authorization: 'Bearer t1', orgPrn: 'prn:org:acme' }]);
  });

  it('refuses a client with no auth at compile time', () => {
    expectTypeOf(createExternalAgentServiceClient).parameter(1).toEqualTypeOf<Auth>();
  });
});
