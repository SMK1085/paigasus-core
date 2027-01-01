// SPDX-License-Identifier: Apache-2.0
//
// lib/usage.ts (SMA-1149). getRuntimeConfig() memoizes a successful parse, so each case imports a
// fresh copy after vi.resetModules(), as agents.test.ts does.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { CORRELATION_HEADER } from '@paigasus/console-core';
import { testTls, usageError } from '@paigasus/console-core/testing';
import type { ServiceState } from '@paigasus/discovery/types';
import { stubConsoleEnv } from '../support/env';

const REQUEST_ID = '0f8fad5b-d9cb-469f-a165-70867728950e';
const URL_ENV = { PAIGASUS_GATEWAY_GRPC_URL: 'https://gateway.internal:8089' };

const GATEWAY_UP: ServiceState = { state: 'available', service: 'gateway', descriptor: { service: 'gateway', version: '1', capabilities: ['gateway.usage'] }, capabilities: ['gateway.usage'] };

async function load(overrides: Record<string, string | undefined> = {}) {
  vi.resetModules();
  stubConsoleEnv(overrides);
  const { setRequestHeaders } = await import('../support/next-headers');
  return { ...(await import('../../lib/usage')), setRequestHeaders };
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  vi.doUnmock('@paigasus/sdk/usage');
  vi.doUnmock('../../lib/console');
});

describe('with no address', () => {
  it('has no URL and no client, and the state is absent', async () => {
    const mod = await load({ PAIGASUS_GATEWAY_GRPC_URL: undefined });
    expect(mod.usageGrpcUrl()).toBeNull();
    await expect(mod.usageClient()).resolves.toBeNull();
    expect(mod.usageState(GATEWAY_UP)).toBe('absent');
  });
});

describe('with an address', () => {
  it('gives the state of gateway.usage', async () => {
    const mod = await load(URL_ENV);
    expect(mod.usageState(GATEWAY_UP)).toBe('available');
    expect(mod.usageState({ state: 'absent', service: 'gateway' })).toBe('absent');
    expect(mod.usageState({ state: 'degraded', service: 'gateway', reason: 'timeout', descriptor: null, capabilities: [] })).toBe('degraded');
  });

  it('builds the client with the CA and the bearer of the session', async () => {
    const createUsageClient = vi.fn(() => ({}));
    vi.doMock('@paigasus/sdk/usage', async (importOriginal) => ({ ...(await importOriginal<object>()), createUsageClient }));
    vi.doMock('../../lib/console', () => ({ currentSession: () => Promise.resolve({ accessToken: 'tok-s' }) }));
    const { certPath, cert } = testTls();
    const mod = await load({ ...URL_ENV, PAIGASUS_GATEWAY_GRPC_CA_PATH: certPath });
    await expect(mod.usageClient()).resolves.not.toBeNull();
    expect(createUsageClient.mock.calls).toStrictEqual([[{ baseUrl: 'https://gateway.internal:8089', caCertPem: cert }, { bearer: 'tok-s' }]]);
  });

  it('sends the correlation id of the request', async () => {
    const mod = await load(URL_ENV);
    mod.setRequestHeaders({ [CORRELATION_HEADER]: REQUEST_ID });
    await expect(mod.usageCallOptions()).resolves.toEqual({ timeoutMs: 15_000, headers: { [CORRELATION_HEADER]: REQUEST_ID } });
  });

  // The worst case of one call at the gateway is 14 s, so the console waits longer than that.
  it('waits 15 s for a usage call, also with no correlation id', async () => {
    const mod = await load(URL_ENV);
    mod.setRequestHeaders({});
    await expect(mod.usageCallOptions()).resolves.toEqual({ timeoutMs: 15_000 });
  });
});

describe('callUsage', () => {
  it('returns the value of a call that succeeds', async () => {
    const mod = await load(URL_ENV);
    await expect(mod.callUsage('GetUsageReport', () => Promise.resolve(7))).resolves.toEqual({ ok: true, value: 7 });
  });

  it('logs one line with no message text for a ConnectError', async () => {
    const mod = await load(URL_ENV);
    const write = vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
    mod.setRequestHeaders({ [CORRELATION_HEADER]: REQUEST_ID });

    const result = await mod.callUsage('ListUsageFacets', () => Promise.reject(usageError(Code.Unavailable, 'store-unavailable', 'SECRET-TEXT')));

    expect(result.ok).toBe(false);
    const text = write.mock.calls.map((call) => String(call[0])).join('');
    const lines = text.split('\n').filter((line) => line !== '');
    expect(lines).toHaveLength(1);
    const line = JSON.parse(lines[0] ?? '{}') as { event: string; fields: Record<string, unknown> };
    expect(line.event).toBe('usage.call_failed');
    expect(Object.keys(line.fields).sort()).toEqual(['code', 'correlation_id', 'method', 'presentation', 'reason', 'request_correlation_id']);
    expect(line.fields['method']).toBe('ListUsageFacets');
    expect(line.fields['request_correlation_id']).toBe(REQUEST_ID);
    expect(text).not.toContain('SECRET-TEXT');
  });

  it('logs the method of a failed record call, and no request', async () => {
    const mod = await load(URL_ENV);
    const write = vi.spyOn(process.stdout, 'write').mockImplementation(() => true);

    await mod.callUsage('GetUsageRecord', () => Promise.reject(usageError(Code.NotFound, 'usage-record-not-found')));

    const line = JSON.parse(String(write.mock.calls[0]?.[0])) as { fields: Record<string, unknown> };
    expect(line.fields['method']).toBe('GetUsageRecord');
    expect(Object.keys(line.fields).sort()).toEqual(['code', 'correlation_id', 'method', 'presentation', 'reason', 'request_correlation_id']);
  });

  it('throws an error that is not a ConnectError again', async () => {
    const mod = await load(URL_ENV);
    const boom = new TypeError('a real bug');
    await expect(mod.callUsage('GetUsageReport', () => Promise.reject(boom))).rejects.toBe(boom);
    expect(boom).not.toBeInstanceOf(ConnectError);
  });
});
