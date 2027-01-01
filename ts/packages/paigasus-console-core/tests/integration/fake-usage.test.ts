// SPDX-License-Identifier: Apache-2.0
//
// SMA-1149. The fake UsageService answers a scripted call, records the call, and answers
// `forbidden` for a method with no handler.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { ErrorInfoSchema } from '@paigasus/proto';
import { createUsageClient, disposeTransports } from '@paigasus/sdk/usage';
import { startFakeUsage, testTls, usageError, type FakeUsage } from '../../testing/index';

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

  it('answers ListUsageRecords and records the call', async () => {
    usage.setHandlers({ listUsageRecords: () => ({ records: [{ id: 'r-1' }] }) });
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    const answer = await client.listUsageRecords({ scopePrn: 'prn:x', pageSize: 50 });
    expect(answer.records.map((record) => record.id)).toEqual(['r-1']);
    expect(usage.calls.map((call) => [call.method, call.request.scopePrn])).toEqual([['ListUsageRecords', 'prn:x']]);
  });

  it('answers GetUsageRecord and records the call', async () => {
    usage.setHandlers({ getUsageRecord: (request) => ({ record: { id: request.id } }) });
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    const answer = await client.getUsageRecord({ scopePrn: 'prn:x', id: 'r-2' });
    expect(answer.record?.id).toBe('r-2');
    expect(usage.calls.map((call) => call.method)).toEqual(['GetUsageRecord']);
  });

  it('denies a record call with no handler', async () => {
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    await expect(client.listUsageRecords({ scopePrn: 'prn:x' })).rejects.toMatchObject({ code: Code.PermissionDenied });
    await expect(client.getUsageRecord({ scopePrn: 'prn:x', id: 'r' })).rejects.toMatchObject({ code: Code.PermissionDenied });
  });

  it('puts the metadata of an error beside the retryable flag', async () => {
    usage.setHandlers({
      listUsageRecords: () => {
        throw usageError(Code.InvalidArgument, 'usage-request-invalid', undefined, false, { field: 'page_token' });
      },
    });
    const client = createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' });
    const error: unknown = await client.listUsageRecords({ scopePrn: 'prn:x' }).catch((err: unknown) => err);
    expect(ConnectError.from(error).findDetails(ErrorInfoSchema)[0]?.metadata).toEqual({ retryable: 'false', field: 'page_token' });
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
