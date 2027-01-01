// SPDX-License-Identifier: Apache-2.0
//
// A fake gateway: the four read calls of UsageService (SMA-1149, SMA-1162). HTTP/2
// cleartext with connectNodeAdapter, or HTTP/2 over TLS with `tls`, as fake-agents.ts does. A test
// scripts an answer per method; a handler throws a ConnectError (see `usageError`) for an error
// answer. A method with no handler answers `insufficient-permissions`, as the gateway
// denies.
//
// It imports NO `server-only` module, for the reason fake-iam.ts gives. The service descriptor
// comes from @paigasus/proto.
import { createSecureServer, createServer, type ServerHttp2Session } from 'node:http2';
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code, ConnectError, type HandlerContext } from '@connectrpc/connect';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { ErrorInfoSchema } from '@paigasus/proto';
import {
  UsageService,
  type GetUsageRecordRequest,
  type GetUsageRecordResponseSchema,
  type GetUsageReportRequest,
  type GetUsageReportResponseSchema,
  type ListUsageFacetsRequest,
  type ListUsageFacetsResponseSchema,
  type ListUsageRecordsRequest,
  type ListUsageRecordsResponseSchema,
} from '@paigasus/proto/usage';
import type { TlsMaterial } from './tls';
import type { Answer } from './fake-agents';

const GATEWAY_ERROR_DOMAIN = 'gateway.paigasus.io';

export type FakeUsageCall = {
  readonly method: 'GetUsageReport' | 'ListUsageFacets' | 'ListUsageRecords' | 'GetUsageRecord';
  readonly authorization: string | null;
  readonly correlationId: string | null;
  readonly request: GetUsageReportRequest | ListUsageFacetsRequest | ListUsageRecordsRequest | GetUsageRecordRequest;
};

/** Scripted answers. A handler throws a ConnectError (use `usageError`) for an error answer. */
export type FakeUsageHandlers = {
  readonly getUsageReport?: (req: GetUsageReportRequest) => Answer<MessageInitShape<typeof GetUsageReportResponseSchema>>;
  readonly listUsageFacets?: (req: ListUsageFacetsRequest) => Answer<MessageInitShape<typeof ListUsageFacetsResponseSchema>>;
  readonly listUsageRecords?: (req: ListUsageRecordsRequest) => Answer<MessageInitShape<typeof ListUsageRecordsResponseSchema>>;
  readonly getUsageRecord?: (req: GetUsageRecordRequest) => Answer<MessageInitShape<typeof GetUsageRecordResponseSchema>>;
};

export type FakeUsage = {
  readonly grpcUrl: string;
  readonly calls: FakeUsageCall[];
  /** Replaces the whole map. */
  setHandlers(next: FakeUsageHandlers): void;
  close(): Promise<void>;
};

/** The reasons that the gateway marks as retryable. A usage read that took too long is the one exception. */
const RETRYABLE_REASONS: ReadonlySet<string> = new Set(['rate-limited', 'iam-unavailable', 'store-unavailable']);

/**
 * A ConnectError shaped as the gateway shapes one: ErrorInfo with the domain `gateway.paigasus.io`.
 * `retryable` follows the gateway. Give false with `store-unavailable` for a query that took too long.
 * `metadata` holds the other keys of the gateway, for example `field` of an invalid request.
 */
export function usageError(
  code: Code,
  reason: string,
  message = 'the fake gateway refused the call',
  retryable: boolean = RETRYABLE_REASONS.has(reason),
  metadata: Readonly<Record<string, string>> = {},
): ConnectError {
  return new ConnectError(message, code, undefined, [{ desc: ErrorInfoSchema, value: { reason, domain: GATEWAY_ERROR_DOMAIN, metadata: { retryable: String(retryable), ...metadata } } }]);
}

export async function startFakeUsage(opts: { handlers?: FakeUsageHandlers; tls?: Pick<TlsMaterial, 'cert' | 'key'> } = {}): Promise<FakeUsage> {
  let handlers: FakeUsageHandlers = opts.handlers ?? {};
  const calls: FakeUsageCall[] = [];
  const forbidden = (): ConnectError => usageError(Code.PermissionDenied, 'insufficient-permissions');
  const record = (method: FakeUsageCall['method'], request: FakeUsageCall['request'], ctx: HandlerContext): void => {
    calls.push({ method, request, authorization: ctx.requestHeader.get('authorization'), correlationId: ctx.requestHeader.get('paigasus-correlation-id') });
  };

  const handler = connectNodeAdapter({
    routes(router) {
      router.service(UsageService, {
        getUsageReport(req: GetUsageReportRequest, ctx: HandlerContext) {
          record('GetUsageReport', req, ctx);
          if (handlers.getUsageReport === undefined) throw forbidden();
          return handlers.getUsageReport(req);
        },
        listUsageFacets(req: ListUsageFacetsRequest, ctx: HandlerContext) {
          record('ListUsageFacets', req, ctx);
          if (handlers.listUsageFacets === undefined) throw forbidden();
          return handlers.listUsageFacets(req);
        },
        listUsageRecords(req: ListUsageRecordsRequest, ctx: HandlerContext) {
          record('ListUsageRecords', req, ctx);
          if (handlers.listUsageRecords === undefined) throw forbidden();
          return handlers.listUsageRecords(req);
        },
        getUsageRecord(req: GetUsageRecordRequest, ctx: HandlerContext) {
          record('GetUsageRecord', req, ctx);
          if (handlers.getUsageRecord === undefined) throw forbidden();
          return handlers.getUsageRecord(req);
        },
      });
    },
  });
  const { tls } = opts;
  // The real listener takes TLS 1.3 only, so the fake does too.
  const server = tls === undefined ? createServer(handler) : createSecureServer({ cert: tls.cert, key: tls.key, minVersion: 'TLSv1.3' }, handler);
  const sessions = new Set<ServerHttp2Session>();
  server.on('session', (session) => {
    sessions.add(session);
    session.once('close', () => sessions.delete(session));
  });

  const grpcUrl = await new Promise<string>((resolve, reject) => {
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (address === null || typeof address === 'string') {
        reject(new Error('fake usage: could not read the listening port'));
        return;
      }
      resolve(`${tls === undefined ? 'http' : 'https'}://127.0.0.1:${String(address.port)}`);
    });
  });

  return {
    grpcUrl,
    calls,
    setHandlers(next) {
      handlers = next;
    },
    async close() {
      for (const session of sessions) session.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}
