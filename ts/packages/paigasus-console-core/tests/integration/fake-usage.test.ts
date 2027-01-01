// SPDX-License-Identifier: Apache-2.0
//
// SMA-1149. The fake UsageService answers a scripted call, records the call, and answers
// `forbidden` for a method with no handler.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { ErrorInfoSchema } from '@paigasus/proto';
import { createUsageClient, disposeTransports } from '@paigasus/sdk/usage';
import { startFakeUsage, testTls, type FakeUsage } from '../../testing/index';

let usage: FakeUsage;

beforeAll(async () => {
  usage = await startFakeUsage();
});

beforeEach(() => {
  usage.calls.length = 0;
  usage.setHandlers({});
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
});

describe('the fake UsageService', () => {
  it('refuses a method with no handler, and records the call', async () => {
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    await expect(client.getUsageReport({ scopePrn: 'prn:x' })).rejects.toMatchObject({ code: Code.PermissionDenied });
    expect(usage.calls.map((call) => [call.method, call.authorization])).toEqual([['GetUsageReport', 'Bearer tok']]);
  });

  it('denies with the reason of the gateway', async () => {
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    const error: unknown = await client.listUsageFacets({ scopePrn: 'prn:x' }).catch((err: unknown) => err);
    expect(
      ConnectError.from(error)
        .findDetails(ErrorInfoSchema)
        .map((detail) => [detail.reason, detail.domain, detail.metadata['retryable']]),
    ).toEqual([['insufficient-permissions', 'gateway.paigasus.io', 'false']]);
  });

  it('answers a scripted call and records the request and the correlation id', async () => {
    usage.setHandlers({ getUsageReport: () => ({ totals: { requests: 3n } }) });
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    const answer = await client.getUsageReport({ scopePrn: 'prn:x' }, { headers: { 'paigasus-correlation-id': 'c-9' } });
    expect(answer.totals?.requests).toBe(3n);
    expect(usage.calls.at(-1)).toMatchObject({ correlationId: 'c-9', request: { scopePrn: 'prn:x' } });
  });

  it('has no record method', async () => {
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    await expect(client.listUsageRecords({ scopePrn: 'prn:x' })).rejects.toMatchObject({ code: Code.Unimplemented });
  });

  it('serves TLS with its own certificate', async () => {
    const tls = testTls();
    const secure = await startFakeUsage({ tls, handlers: { listUsageFacets: () => ({ models: [{ id: 'm', name: 'gpt' }] }) } });
    const answer = await createUsageClient({ baseUrl: secure.grpcUrl, caCertPem: tls.cert }, { bearer: 'tok' }).listUsageFacets({ scopePrn: 'prn:x' });
    expect(answer.models.map((facet) => facet.name)).toEqual(['gpt']);
    disposeTransports();
    await secure.close();
  });
});
