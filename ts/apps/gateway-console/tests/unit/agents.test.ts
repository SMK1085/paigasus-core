// SPDX-License-Identifier: Apache-2.0
//
// lib/agents.ts (SMA-795 plan Task 2). getRuntimeConfig() memoizes a successful parse, so each case
// that needs its own config imports a fresh copy after vi.resetModules(), as config.test.ts does.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { SESSION_COOKIE } from '@paigasus/auth/server';
import { CORRELATION_HEADER } from '@paigasus/console-core';
import { agentsError, testTls } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { stubConsoleEnv } from '../support/env';

async function load(overrides: Record<string, string | undefined> = {}) {
  vi.resetModules();
  stubConsoleEnv(overrides);
  // vi.resetModules() drops the next/headers double too. The setters must come from the copy that
  // the fresh lib/agents reads, so they are imported after the reset and handed back with it.
  const { setRequestCookies, setRequestHeaders } = await import('../support/next-headers');
  const agents = await import('../../lib/agents');
  return { ...agents, setRequestCookies, setRequestHeaders };
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
});

const PART_A = 'A'.repeat(43);
const PART_B = '_'.repeat(43);
const REQUEST_ID = '0f8fad5b-d9cb-469f-a165-70867728950e';
const TOKEN = `v1.${PART_A}.${PART_B}`;

describe('isApprovalTokenShape', () => {
  it('accepts v1 plus two 43-character base64url parts', async () => {
    const { isApprovalTokenShape } = await load();
    expect(isApprovalTokenShape(TOKEN)).toBe(true);
  });

  it.each([
    ['a trailing dot', `${TOKEN}.`],
    ['a trailing >', `${TOKEN}>`],
    ['a 42-character part', `v1.${'A'.repeat(42)}.${PART_B}`],
    ['a 44-character part', `v1.${PART_A}.${'_'.repeat(44)}`],
    ['padding =', `v1.${PART_A}.${'_'.repeat(42)}=`],
    ['a +', `v1.${PART_A}.${'_'.repeat(42)}+`],
    ['a /', `v1.${PART_A}.${'_'.repeat(42)}/`],
    ['the prefix v2.', `v2.${PART_A}.${PART_B}`],
    ['a third dot segment', `v1.${PART_A}.${PART_B}.${PART_A}`],
    ['the empty string', ''],
    ['undefined', undefined],
  ])('refuses %s', async (_label, value) => {
    const { isApprovalTokenShape } = await load();
    expect(isApprovalTokenShape(value)).toBe(false);
  });
});

describe('approvalPath', () => {
  it('puts the token under the gateway base path', async () => {
    const { approvalPath } = await load();
    expect(approvalPath(TOKEN)).toBe(`/gateway/approvals/${TOKEN}`);
  });
});

describe('callAgents', () => {
  it('logs one line with exactly six fields and no token', async () => {
    const { approvalPath, callAgents, setRequestHeaders } = await load();
    const write = vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
    // The path header holds the secret token. The correlation header proves that the setter reaches
    // the next/headers copy that lib/agents reads: the log line must carry that id and no path.
    setRequestHeaders({ 'x-paigasus-request-path': approvalPath(TOKEN), [CORRELATION_HEADER]: REQUEST_ID });

    const result = await callAgents('GetApproval', () => Promise.reject(agentsError(Code.NotFound, 'approval-not-found', `SERVER-TEXT ${TOKEN}`)));

    expect(result.ok).toBe(false);
    if (result.ok) return;
    expect(result.error.reason).toBe(ErrorReason.APPROVAL_NOT_FOUND);
    const text = write.mock.calls.map((call) => String(call[0])).join('');
    const lines = text.split('\n').filter((line) => line !== '');
    expect(lines).toHaveLength(1);
    const line = JSON.parse(lines[0] ?? '{}') as { event: string; fields: Record<string, unknown> };
    expect(line.event).toBe('agents.call_failed');
    expect(Object.keys(line.fields).sort()).toEqual(['code', 'correlation_id', 'method', 'presentation', 'reason', 'request_correlation_id']);
    expect(line.fields['method']).toBe('GetApproval');
    expect(line.fields['request_correlation_id']).toBe(REQUEST_ID);
    expect(text).not.toContain(TOKEN);
    expect(text).not.toContain('/approvals/');
    expect(text).not.toContain('SERVER-TEXT');
  });

  it('throws a non-ConnectError again', async () => {
    const { callAgents } = await load();
    const boom = new Error('a real bug');
    await expect(callAgents('DecideApproval', () => Promise.reject(boom))).rejects.toBe(boom);
  });

  it('returns the value of a call that succeeds', async () => {
    const { callAgents } = await load();
    await expect(callAgents('GetApproval', () => Promise.resolve(7))).resolves.toEqual({ ok: true, value: 7 });
  });

  it('maps a ConnectError with no detail instead of throwing it', async () => {
    const { callAgents } = await load();
    vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
    const result = await callAgents('GetApproval', () => Promise.reject(new ConnectError('down', Code.Unavailable)));
    expect(result.ok).toBe(false);
  });
});

describe('approvalClientForAction', () => {
  it('returns not-configured with no URL', async () => {
    const { approvalClientForAction } = await load({ PAIGASUS_AGENTS_GRPC_URL: undefined });
    await expect(approvalClientForAction()).resolves.toEqual({ kind: 'not-configured' });
  });

  it('returns relogin with a URL and no session', async () => {
    const { approvalClientForAction, setRequestCookies } = await load({ PAIGASUS_AGENTS_GRPC_URL: 'http://agent-host:9096' });
    setRequestCookies({ [SESSION_COOKIE]: 'an-unknown-sid' });
    await expect(approvalClientForAction()).resolves.toEqual({ kind: 'relogin' });
  });
});

describe('agentsGrpcUrl and approvalClientForToken', () => {
  it('answer null with no URL', async () => {
    const mod = await load({ PAIGASUS_AGENTS_GRPC_URL: undefined });
    expect(mod.agentsGrpcUrl()).toBeNull();
    expect(mod.approvalClientForToken('tok')).toBeNull();
  });

  it('build a client with a URL', async () => {
    const mod = await load({ PAIGASUS_AGENTS_GRPC_URL: 'http://agent-host:9096/' });
    expect(mod.agentsGrpcUrl()).toBe('http://agent-host:9096');
    expect(mod.approvalClientForToken('tok')).not.toBeNull();
  });
});

describe('the CA of the IAM connection (SMA-972)', () => {
  it('does not reach the transport to PAIGASUS_AGENTS_GRPC_URL', async () => {
    const createAgentsClient = vi.fn(() => ({}));
    vi.doMock('@paigasus/sdk/agents', async (importOriginal) => ({ ...(await importOriginal<object>()), createAgentsClient }));
    try {
      const { certPath, cert } = testTls();
      const { approvalClientForToken } = await load({ PAIGASUS_AGENTS_GRPC_URL: 'https://agent-host.internal:9096', PAIGASUS_IAM_GRPC_CA_PATH: certPath });
      // The CA is set, so this test says something.
      const { getRuntimeConfig } = await import('../../lib/config');
      expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH?.pem).toBe(cert);

      approvalClientForToken('token');

      expect(createAgentsClient.mock.calls).toStrictEqual([[{ baseUrl: 'https://agent-host.internal:9096' }, { bearer: 'token' }]]);
    } finally {
      vi.doUnmock('@paigasus/sdk/agents');
    }
  });
});

describe('the CA of the agent host connection (SMA-1064)', () => {
  it('reaches the transport when PAIGASUS_AGENTS_GRPC_CA_PATH is set', async () => {
    const createAgentsClient = vi.fn(() => ({}));
    vi.doMock('@paigasus/sdk/agents', async (importOriginal) => ({ ...(await importOriginal<object>()), createAgentsClient }));
    try {
      const { certPath, cert } = testTls();
      const { approvalClientForToken } = await load({ PAIGASUS_AGENTS_GRPC_URL: 'https://agent-host.internal:9096', PAIGASUS_AGENTS_GRPC_CA_PATH: certPath });
      approvalClientForToken('token');
      expect(createAgentsClient.mock.calls).toStrictEqual([[{ baseUrl: 'https://agent-host.internal:9096', caCertPem: cert }, { bearer: 'token' }]]);
    } finally {
      vi.doUnmock('@paigasus/sdk/agents');
    }
  });
});
