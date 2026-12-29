// SPDX-License-Identifier: Apache-2.0
//
// callAgents() in lib/agents.ts. tests/integration/agent-client.test.ts covers agentClient().
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { CORRELATION_HEADER, REQUEST_PATH_HEADER } from '@paigasus/console-core';
import { agentsError, testTls } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { callAgents } from '../../lib/agents';
import { stubConsoleEnv } from '../support/env';
import { setRequestHeaders } from '../support/next-headers';

const REQUEST_ID = '0f8fad5b-d9cb-469f-a165-70867728950e';
const SERVER_TEXT = 'Agent "Support triage" refused: you are a helpful assistant';

let written: string[];

beforeEach(() => {
  written = [];
  vi.spyOn(process.stdout, 'write').mockImplementation((chunk) => {
    written.push(String(chunk));
    return true;
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('callAgents', () => {
  it('turns a ConnectError into a failure, with one log line that has exactly six fields and no request text', async () => {
    setRequestHeaders({ [REQUEST_PATH_HEADER]: '/agents/orgs/secret-path', [CORRELATION_HEADER]: REQUEST_ID });

    const result = await callAgents('GetAgent', () => Promise.reject(agentsError(Code.PermissionDenied, 'forbidden', SERVER_TEXT)));

    expect(result.ok).toBe(false);
    if (result.ok) return;
    expect(result.error.presentation).toBe('forbidden');
    expect(result.error.reason).toBe(ErrorReason.FORBIDDEN);

    const text = written.join('');
    const lines = text.split('\n').filter((line) => line !== '');
    expect(lines).toHaveLength(1);
    const line = JSON.parse(lines[0] ?? '{}') as { event: string; fields: Record<string, unknown> };
    expect(line.event).toBe('agents.call_failed');
    expect(line.fields).toEqual({
      method: 'GetAgent',
      presentation: 'forbidden',
      reason: 'forbidden',
      code: 'PermissionDenied',
      correlation_id: result.error.correlationId,
      request_correlation_id: REQUEST_ID,
    });
    expect(text).not.toContain('Support triage');
    expect(text).not.toContain('secret-path');
  });

  it('turns a ConnectError with no detail into a failure', async () => {
    const result = await callAgents('ListAgents', () => Promise.reject(new ConnectError('down', Code.Unavailable)));
    expect(result.ok).toBe(false);
    expect(written).toHaveLength(1);
  });

  it('throws any other error again, and logs nothing', async () => {
    const boom = new Error('a real defect');
    await expect(callAgents('ListInboxes', () => Promise.reject(boom))).rejects.toBe(boom);
    expect(written).toEqual([]);
  });

  it('returns the value of a call that succeeds, and logs nothing', async () => {
    await expect(callAgents('ListAgents', () => Promise.resolve(7))).resolves.toEqual({ ok: true, value: 7 });
    expect(written).toEqual([]);
  });
});

describe('the CA of the IAM connection (SMA-972)', () => {
  afterEach(() => {
    vi.doUnmock('@paigasus/sdk/agents');
    vi.doUnmock('../../lib/console');
    vi.unstubAllEnvs();
  });

  it('does not reach a transport to PAIGASUS_AGENTS_GRPC_URL', async () => {
    const factory = vi.fn(() => ({}));
    vi.resetModules();
    vi.doMock('@paigasus/sdk/agents', async (importOriginal) => ({
      ...(await importOriginal<object>()),
      createAgentServiceClient: factory,
      createAgentsClient: factory,
      createExternalAgentServiceClient: factory,
      createOperatorServiceClient: factory,
    }));
    const session = { accessToken: 'token' };
    vi.doMock('../../lib/console', () => ({ currentSession: () => Promise.resolve(session), optionalSession: () => Promise.resolve(session) }));
    const { certPath, cert } = testTls();
    stubConsoleEnv({ PAIGASUS_AGENTS_GRPC_URL: 'https://agent-host.internal:9096', PAIGASUS_IAM_GRPC_CA_PATH: certPath });

    const agents = await import('../../lib/agents');
    // The CA is set, so this test says something.
    const { getRuntimeConfig } = await import('../../lib/config');
    expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH?.pem).toBe(cert);

    await agents.agentClient();
    await agents.operatorClient();
    await agents.approvalClient();
    await agents.externalAgentClient();
    await agents.agentClientsForAction();

    const call = [{ baseUrl: 'https://agent-host.internal:9096' }, { bearer: 'token' }];
    expect(factory.mock.calls).toStrictEqual(Array.from({ length: 8 }, () => call));
  });
});

describe('the CA of the agent host connection (SMA-1064)', () => {
  afterEach(() => {
    vi.doUnmock('@paigasus/sdk/agents');
    vi.doUnmock('../../lib/console');
    vi.unstubAllEnvs();
  });

  it('reaches every transport when PAIGASUS_AGENTS_GRPC_CA_PATH is set', async () => {
    const factory = vi.fn(() => ({}));
    vi.resetModules();
    vi.doMock('@paigasus/sdk/agents', async (importOriginal) => ({
      ...(await importOriginal<object>()),
      createAgentServiceClient: factory,
      createAgentsClient: factory,
      createExternalAgentServiceClient: factory,
      createOperatorServiceClient: factory,
    }));
    const session = { accessToken: 'token' };
    vi.doMock('../../lib/console', () => ({ currentSession: () => Promise.resolve(session), optionalSession: () => Promise.resolve(session) }));
    const { certPath, cert } = testTls();
    stubConsoleEnv({ PAIGASUS_AGENTS_GRPC_URL: 'https://agent-host.internal:9096', PAIGASUS_AGENTS_GRPC_CA_PATH: certPath });

    const agents = await import('../../lib/agents');
    await agents.agentClient();
    await agents.operatorClient();
    await agents.approvalClient();
    await agents.externalAgentClient();
    await agents.agentClientsForAction();

    const call = [{ baseUrl: 'https://agent-host.internal:9096', caCertPem: cert }, { bearer: 'token' }];
    expect(factory.mock.calls).toStrictEqual(Array.from({ length: 8 }, () => call));
  });
});
