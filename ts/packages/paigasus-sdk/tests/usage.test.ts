// SPDX-License-Identifier: Apache-2.0
//
// SMA-1149. `createUsageClient` against an in-process HTTP/2 server that serves UsageService.
import { createServer } from 'node:http2';
import type { Http2Server } from 'node:http2';
import type { AddressInfo } from 'node:net';
import { afterAll, afterEach, beforeAll, describe, expect, expectTypeOf, it } from 'vitest';
import type { ConnectRouter } from '@connectrpc/connect';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { UsageService } from '@paigasus/proto/usage';
import { createUsageClient, disposeTransports, UsageDimension, UsageVisibility } from '../src/usage.js';
import type { Auth } from '../src/usage.js';
import { CostStatus, UsageOutcome, UsageSource } from '../src/usage/types.js';

type Seen = { readonly authorization: string | null; readonly correlationId: string | null; readonly scopePrn: string };

const seen: Seen[] = [];
let server: Http2Server;
let baseUrl: string;

function routes(router: ConnectRouter): void {
  router.service(UsageService, {
    getUsageReport(req, ctx) {
      seen.push({ authorization: ctx.requestHeader.get('authorization'), correlationId: ctx.requestHeader.get('paigasus-correlation-id'), scopePrn: req.scopePrn });
      return { visibility: UsageVisibility.OWN };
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
});

describe('createUsageClient', () => {
  it('sends the bearer, the correlation id and the request', async () => {
    const client = createUsageClient({ baseUrl }, { bearer: 'tok-1' });
    const answer = await client.getUsageReport({ scopePrn: 'prn:x', breakdowns: [UsageDimension.MODEL] }, { headers: { 'paigasus-correlation-id': 'c-1' } });
    expect(answer.visibility).toBe(UsageVisibility.OWN);
    expect(seen).toEqual([{ authorization: 'Bearer tok-1', correlationId: 'c-1', scopePrn: 'prn:x' }]);
  });

  it('exports the enums of a usage record with no server guard', () => {
    expect([UsageOutcome.REFUSED, UsageSource.ESTIMATED, CostStatus.NO_PRICE]).toEqual([5, 2, 2]);
  });

  it('requires the auth argument', () => {
    expectTypeOf(createUsageClient).parameter(1).toEqualTypeOf<Auth>();
  });
});
