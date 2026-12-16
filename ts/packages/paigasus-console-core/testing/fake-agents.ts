// SPDX-License-Identifier: Apache-2.0
//
// A fake agent host ApprovalService (SMA-795). HTTP/2 cleartext with connectNodeAdapter, like the
// gRPC half of fake-iam.ts. A test scripts an answer per method; a handler throws a ConnectError
// (see `agentsError`) for an error answer. A method with no handler answers `approval-not-found`.
//
// It imports NO `server-only` module, for the reason fake-iam.ts gives. The service descriptor
// comes from @paigasus/proto.
import { createServer, type ServerHttp2Session } from 'node:http2';
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code, ConnectError, type HandlerContext } from '@connectrpc/connect';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { ErrorInfoSchema } from '@paigasus/proto';
import {
  type ApprovalDecisionKind,
  ApprovalService,
  type DecideApprovalRequest,
  type DecideApprovalResponseSchema,
  type GetApprovalRequest,
  type GetApprovalResponseSchema,
} from '@paigasus/proto/agents';

const AGENTS_ERROR_DOMAIN = 'agents.paigasus.io';

export type FakeAgentsCall = {
  readonly method: 'GetApproval' | 'DecideApproval';
  readonly authorization: string | null;
  readonly token: string;
  readonly decision: ApprovalDecisionKind | null;
};

/** Scripted answers. A handler throws a ConnectError (use `agentsError`) for an error answer. */
export type FakeAgentsHandlers = {
  getApproval?: (req: GetApprovalRequest) => MessageInitShape<typeof GetApprovalResponseSchema>;
  decideApproval?: (req: DecideApprovalRequest) => MessageInitShape<typeof DecideApprovalResponseSchema>;
};

export type FakeAgents = {
  readonly grpcUrl: string;
  readonly calls: FakeAgentsCall[];
  /** Replaces the whole map, as `FakeIam.setHandlers` does. */
  setHandlers(handlers: FakeAgentsHandlers): void;
  close(): Promise<void>;
};

/** A ConnectError shaped as the agent host shapes one: ErrorInfo with the domain `agents.paigasus.io`. */
export function agentsError(code: Code, reason: string, message = 'the fake agent host refused the call'): ConnectError {
  return new ConnectError(message, code, undefined, [{ desc: ErrorInfoSchema, value: { reason, domain: AGENTS_ERROR_DOMAIN, metadata: { retryable: 'false' } } }]);
}

export async function startFakeAgents(opts: { handlers?: FakeAgentsHandlers } = {}): Promise<FakeAgents> {
  let handlers: FakeAgentsHandlers = opts.handlers ?? {};
  const calls: FakeAgentsCall[] = [];
  const notFound = (): ConnectError => agentsError(Code.NotFound, 'approval-not-found');

  const server = createServer(
    connectNodeAdapter({
      routes(router) {
        router.service(ApprovalService, {
          getApproval(req: GetApprovalRequest, ctx: HandlerContext) {
            calls.push({ method: 'GetApproval', authorization: ctx.requestHeader.get('authorization'), token: req.token, decision: null });
            if (handlers.getApproval === undefined) throw notFound();
            return handlers.getApproval(req);
          },
          decideApproval(req: DecideApprovalRequest, ctx: HandlerContext) {
            calls.push({ method: 'DecideApproval', authorization: ctx.requestHeader.get('authorization'), token: req.token, decision: req.decision });
            if (handlers.decideApproval === undefined) throw notFound();
            return handlers.decideApproval(req);
          },
        });
      },
    }),
  );
  const sessions = new Set<ServerHttp2Session>();
  server.on('session', (session) => {
    sessions.add(session);
    session.once('close', () => sessions.delete(session));
  });

  const grpcUrl = await new Promise<string>((resolve, reject) => {
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (address === null || typeof address === 'string') {
        reject(new Error('fake agents: could not read the listening port'));
        return;
      }
      resolve(`http://127.0.0.1:${String(address.port)}`);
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
