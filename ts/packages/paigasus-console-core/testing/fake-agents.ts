// SPDX-License-Identifier: Apache-2.0
//
// A fake agent host: ApprovalService (SMA-795), AgentService reads and setup calls (SMA-799, SMA-1001),
// OperatorService reads (SMA-799) and ExternalAgentService (SMA-1041). HTTP/2 cleartext with connectNodeAdapter, like the
// gRPC half of fake-iam.ts, or HTTP/2 over TLS with `tls` (SMA-1064). A test scripts an answer per method; a handler throws a ConnectError
// (see `agentsError`) for an error answer. A method with no handler answers `approval-not-found`
// (`forbidden` for the AgentService and ExternalAgentService calls).
//
// It imports NO `server-only` module, for the reason fake-iam.ts gives. The service descriptor
// comes from @paigasus/proto.
import { createSecureServer, createServer, type ServerHttp2Session } from 'node:http2';
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code, ConnectError, type HandlerContext } from '@connectrpc/connect';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { ErrorInfoSchema } from '@paigasus/proto';
import {
  AgentService,
  type ApprovalDecisionKind,
  ApprovalService,
  type CreateAgentRequest,
  type CreateAgentResponseSchema,
  type CreateInboxRequest,
  type CreateInboxResponseSchema,
  type GetAgentOptionsRequest,
  type GetAgentOptionsResponseSchema,
  type GetAgentRequest,
  type GetAgentResponseSchema,
  type ListAgentsRequest,
  type ListAgentsResponseSchema,
  type CancelTimerRequest,
  type CancelTimerResponseSchema,
  type ListTimersRequest,
  type ListTimersResponseSchema,
  type PauseTimerRequest,
  type PauseTimerResponseSchema,
  type ResumeTimerRequest,
  type ResumeTimerResponseSchema,
  type DeleteMemoryFileRequest,
  type DeleteMemoryFileResponseSchema,
  type GetMemoryFileRequest,
  type GetMemoryFileResponseSchema,
  type ListMemoryFilesRequest,
  type ListMemoryFilesResponseSchema,
  type PutMemoryFileRequest,
  type PutMemoryFileResponseSchema,
  type ListInboxesRequest,
  type ListInboxesResponseSchema,
  type DecideApprovalRequest,
  type DecideApprovalResponseSchema,
  type GetApprovalRequest,
  type GetApprovalResponseSchema,
  type GetInboxEventRequest,
  type GetInboxEventResponseSchema,
  type GetOperatedInboxRequest,
  type GetOperatedInboxResponseSchema,
  type ListInboxEventsRequest,
  type ListInboxEventsResponseSchema,
  type ListOperatedInboxesRequest,
  type ListOperatedInboxesResponseSchema,
  type ListPendingApprovalsRequest,
  type ListPendingApprovalsResponseSchema,
  type ListRunsRequest,
  type ListRunsResponseSchema,
  type DecidePendingApprovalRequest,
  type DecidePendingApprovalResponseSchema,
  type ReplayInboxEventRequest,
  type ReplayInboxEventResponseSchema,
  OperatorService,
  ExternalAgentService,
  type RegisterExternalAgentRequest,
  type RegisterExternalAgentResponseSchema,
  type GetExternalAgentRequest,
  type GetExternalAgentResponseSchema,
  type ListExternalAgentsRequest,
  type ListExternalAgentsResponseSchema,
  type UpdateExternalAgentRequest,
  type UpdateExternalAgentResponseSchema,
  type SetExternalAgentEnabledRequest,
  type SetExternalAgentEnabledResponseSchema,
  type ArchiveExternalAgentRequest,
  type ArchiveExternalAgentResponseSchema,
  type SetExternalAgentCredentialRequest,
  type SetExternalAgentCredentialResponseSchema,
  type ClearExternalAgentCredentialRequest,
  type ClearExternalAgentCredentialResponseSchema,
  type SetDeclaredFrameworkRequest,
  type SetDeclaredFrameworkResponseSchema,
} from '@paigasus/proto/agents';
import type { TlsMaterial } from './tls';

const AGENTS_ERROR_DOMAIN = 'agents.paigasus.io';

export type FakeAgentsCall = {
  readonly method: 'GetApproval' | 'DecideApproval';
  readonly authorization: string | null;
  readonly token: string;
  readonly decision: ApprovalDecisionKind | null;
};

export type FakeAgentsRegistryCall = {
  readonly method: 'ListAgents' | 'GetAgent' | 'ListInboxes' | 'GetAgentOptions' | 'CreateAgent' | 'CreateInbox';
  readonly authorization: string | null;
  /** The decoded request message. A test asserts on its fields. */
  readonly request: unknown;
};

/** One call of ExternalAgentService (SMA-1041). */
export type FakeAgentsExternalCall = {
  readonly method:
    | 'RegisterExternalAgent'
    | 'GetExternalAgent'
    | 'ListExternalAgents'
    | 'UpdateExternalAgent'
    | 'SetExternalAgentEnabled'
    | 'ArchiveExternalAgent'
    | 'SetExternalAgentCredential'
    | 'ClearExternalAgentCredential'
    | 'SetDeclaredFramework';
  readonly authorization: string | null;
  /** The decoded request message. A test asserts on its fields. */
  readonly request: unknown;
};

/** One call of OperatorService, or of the two list RPCs of ApprovalService that the console reads (SMA-799). */
export type FakeAgentsOperatorCall = {
  readonly method:
    | 'ListOperatedInboxes'
    | 'GetOperatedInbox'
    | 'ListInboxEvents'
    | 'GetInboxEvent'
    | 'ListRuns'
    | 'ReplayInboxEvent'
    | 'ListPendingApprovals'
    | 'DecidePendingApproval'
    | 'ListMemoryFiles'
    | 'GetMemoryFile'
    | 'PutMemoryFile'
    | 'DeleteMemoryFile'
    | 'ListTimers'
    | 'PauseTimer'
    | 'ResumeTimer'
    | 'CancelTimer';
  readonly authorization: string | null;
  /** The decoded request message. A test asserts on its fields. */
  readonly request: unknown;
};

/** An answer is a message, or a promise of one: a test holds a call open with a promise (SMA-799 Task 12). */
export type Answer<T> = T | Promise<T>;

/** Scripted answers. A handler throws a ConnectError (use `agentsError`) for an error answer. */
export type FakeAgentsHandlers = {
  getApproval?: (req: GetApprovalRequest) => Answer<MessageInitShape<typeof GetApprovalResponseSchema>>;
  decideApproval?: (req: DecideApprovalRequest) => Answer<MessageInitShape<typeof DecideApprovalResponseSchema>>;
  listAgents?: (req: ListAgentsRequest) => Answer<MessageInitShape<typeof ListAgentsResponseSchema>>;
  getAgent?: (req: GetAgentRequest) => Answer<MessageInitShape<typeof GetAgentResponseSchema>>;
  listInboxes?: (req: ListInboxesRequest) => Answer<MessageInitShape<typeof ListInboxesResponseSchema>>;
  // The setup of an agent (SMA-1001). No handler: the host answers `forbidden`.
  getAgentOptions?: (req: GetAgentOptionsRequest) => Answer<MessageInitShape<typeof GetAgentOptionsResponseSchema>>;
  createAgent?: (req: CreateAgentRequest) => Answer<MessageInitShape<typeof CreateAgentResponseSchema>>;
  createInbox?: (req: CreateInboxRequest) => Answer<MessageInitShape<typeof CreateInboxResponseSchema>>;
  // OperatorService and the pending-approval list (SMA-799). No handler: the host answers `forbidden`.
  listOperatedInboxes?: (req: ListOperatedInboxesRequest) => Answer<MessageInitShape<typeof ListOperatedInboxesResponseSchema>>;
  getOperatedInbox?: (req: GetOperatedInboxRequest) => Answer<MessageInitShape<typeof GetOperatedInboxResponseSchema>>;
  listInboxEvents?: (req: ListInboxEventsRequest) => Answer<MessageInitShape<typeof ListInboxEventsResponseSchema>>;
  getInboxEvent?: (req: GetInboxEventRequest) => Answer<MessageInitShape<typeof GetInboxEventResponseSchema>>;
  listRuns?: (req: ListRunsRequest) => Answer<MessageInitShape<typeof ListRunsResponseSchema>>;
  listPendingApprovals?: (req: ListPendingApprovalsRequest) => Answer<MessageInitShape<typeof ListPendingApprovalsResponseSchema>>;
  // The two writes of the console (SMA-799). No handler: the host answers `forbidden`.
  replayInboxEvent?: (req: ReplayInboxEventRequest) => Answer<MessageInitShape<typeof ReplayInboxEventResponseSchema>>;
  decidePendingApproval?: (req: DecidePendingApprovalRequest) => Answer<MessageInitShape<typeof DecidePendingApprovalResponseSchema>>;
  // The memory files of an inbox (SMA-799 PR 3). No handler: the host answers `forbidden`.
  listMemoryFiles?: (req: ListMemoryFilesRequest) => Answer<MessageInitShape<typeof ListMemoryFilesResponseSchema>>;
  getMemoryFile?: (req: GetMemoryFileRequest) => Answer<MessageInitShape<typeof GetMemoryFileResponseSchema>>;
  putMemoryFile?: (req: PutMemoryFileRequest) => Answer<MessageInitShape<typeof PutMemoryFileResponseSchema>>;
  deleteMemoryFile?: (req: DeleteMemoryFileRequest) => Answer<MessageInitShape<typeof DeleteMemoryFileResponseSchema>>;
  // The timers of an inbox (SMA-963). No handler: the host answers `forbidden`.
  listTimers?: (req: ListTimersRequest) => Answer<MessageInitShape<typeof ListTimersResponseSchema>>;
  pauseTimer?: (req: PauseTimerRequest) => Answer<MessageInitShape<typeof PauseTimerResponseSchema>>;
  resumeTimer?: (req: ResumeTimerRequest) => Answer<MessageInitShape<typeof ResumeTimerResponseSchema>>;
  cancelTimer?: (req: CancelTimerRequest) => Answer<MessageInitShape<typeof CancelTimerResponseSchema>>;
  // The registry of external agents (SMA-1041). No handler: the host answers `forbidden`.
  registerExternalAgent?: (req: RegisterExternalAgentRequest) => Answer<MessageInitShape<typeof RegisterExternalAgentResponseSchema>>;
  getExternalAgent?: (req: GetExternalAgentRequest) => Answer<MessageInitShape<typeof GetExternalAgentResponseSchema>>;
  listExternalAgents?: (req: ListExternalAgentsRequest) => Answer<MessageInitShape<typeof ListExternalAgentsResponseSchema>>;
  updateExternalAgent?: (req: UpdateExternalAgentRequest) => Answer<MessageInitShape<typeof UpdateExternalAgentResponseSchema>>;
  setExternalAgentEnabled?: (req: SetExternalAgentEnabledRequest) => Answer<MessageInitShape<typeof SetExternalAgentEnabledResponseSchema>>;
  archiveExternalAgent?: (req: ArchiveExternalAgentRequest) => Answer<MessageInitShape<typeof ArchiveExternalAgentResponseSchema>>;
  setExternalAgentCredential?: (req: SetExternalAgentCredentialRequest) => Answer<MessageInitShape<typeof SetExternalAgentCredentialResponseSchema>>;
  clearExternalAgentCredential?: (req: ClearExternalAgentCredentialRequest) => Answer<MessageInitShape<typeof ClearExternalAgentCredentialResponseSchema>>;
  setDeclaredFramework?: (req: SetDeclaredFrameworkRequest) => Answer<MessageInitShape<typeof SetDeclaredFrameworkResponseSchema>>;
};

export type FakeAgents = {
  readonly grpcUrl: string;
  readonly calls: FakeAgentsCall[];
  /** The AgentService calls. Kept apart from `calls`, so the approval tests keep their type. */
  readonly registryCalls: FakeAgentsRegistryCall[];
  /** The OperatorService reads and ListPendingApprovals (SMA-799), kept apart for the same reason. */
  readonly operatorCalls: FakeAgentsOperatorCall[];
  /** The ExternalAgentService calls (SMA-1041), kept apart for the same reason. */
  readonly externalCalls: FakeAgentsExternalCall[];
  /** Replaces the whole map, as `FakeIam.setHandlers` does. */
  setHandlers(handlers: FakeAgentsHandlers): void;
  close(): Promise<void>;
};

/**
 * A ConnectError shaped as the agent host shapes one: ErrorInfo with the domain `agents.paigasus.io`.
 * `metadata` is added to the ErrorInfo: the host sends `rule` or `limit` for a memory refusal.
 */
export function agentsError(code: Code, reason: string, message = 'the fake agent host refused the call', metadata: Readonly<Record<string, string>> = {}): ConnectError {
  return new ConnectError(message, code, undefined, [{ desc: ErrorInfoSchema, value: { reason, domain: AGENTS_ERROR_DOMAIN, metadata: { retryable: 'false', ...metadata } } }]);
}

export async function startFakeAgents(opts: { handlers?: FakeAgentsHandlers; tls?: Pick<TlsMaterial, 'cert' | 'key'> } = {}): Promise<FakeAgents> {
  let handlers: FakeAgentsHandlers = opts.handlers ?? {};
  const calls: FakeAgentsCall[] = [];
  const registryCalls: FakeAgentsRegistryCall[] = [];
  const operatorCalls: FakeAgentsOperatorCall[] = [];
  const externalCalls: FakeAgentsExternalCall[] = [];
  const notFound = (): ConnectError => agentsError(Code.NotFound, 'approval-not-found');

  // The real agent host answers an unknown id with PermissionDenied and the reason `forbidden`, so a
  // caller cannot probe for ids (`deny_unknown`). The fake gives the same answer.
  const registryForbidden = (): ConnectError => agentsError(Code.PermissionDenied, 'forbidden');

  const { tls } = opts;
  const handler = connectNodeAdapter({
    routes(router) {
      // Only the RPCs below have a handler. Any other AgentService RPC answers Unimplemented.
      router.service(AgentService, {
        listAgents(req: ListAgentsRequest, ctx: HandlerContext) {
          registryCalls.push({ method: 'ListAgents', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listAgents === undefined) throw registryForbidden();
          return handlers.listAgents(req);
        },
        getAgent(req: GetAgentRequest, ctx: HandlerContext) {
          registryCalls.push({ method: 'GetAgent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.getAgent === undefined) throw registryForbidden();
          return handlers.getAgent(req);
        },
        listInboxes(req: ListInboxesRequest, ctx: HandlerContext) {
          registryCalls.push({ method: 'ListInboxes', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listInboxes === undefined) throw registryForbidden();
          return handlers.listInboxes(req);
        },
        getAgentOptions(req: GetAgentOptionsRequest, ctx: HandlerContext) {
          registryCalls.push({ method: 'GetAgentOptions', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.getAgentOptions === undefined) throw registryForbidden();
          return handlers.getAgentOptions(req);
        },
        createAgent(req: CreateAgentRequest, ctx: HandlerContext) {
          registryCalls.push({ method: 'CreateAgent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.createAgent === undefined) throw registryForbidden();
          return handlers.createAgent(req);
        },
        createInbox(req: CreateInboxRequest, ctx: HandlerContext) {
          registryCalls.push({ method: 'CreateInbox', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.createInbox === undefined) throw registryForbidden();
          return handlers.createInbox(req);
        },
      });
      router.service(OperatorService, {
        listOperatedInboxes(req: ListOperatedInboxesRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ListOperatedInboxes', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listOperatedInboxes === undefined) throw registryForbidden();
          return handlers.listOperatedInboxes(req);
        },
        getOperatedInbox(req: GetOperatedInboxRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'GetOperatedInbox', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.getOperatedInbox === undefined) throw registryForbidden();
          return handlers.getOperatedInbox(req);
        },
        listInboxEvents(req: ListInboxEventsRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ListInboxEvents', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listInboxEvents === undefined) throw registryForbidden();
          return handlers.listInboxEvents(req);
        },
        getInboxEvent(req: GetInboxEventRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'GetInboxEvent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.getInboxEvent === undefined) throw registryForbidden();
          return handlers.getInboxEvent(req);
        },
        listRuns(req: ListRunsRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ListRuns', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listRuns === undefined) throw registryForbidden();
          return handlers.listRuns(req);
        },
        replayInboxEvent(req: ReplayInboxEventRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ReplayInboxEvent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.replayInboxEvent === undefined) throw registryForbidden();
          return handlers.replayInboxEvent(req);
        },
        listMemoryFiles(req: ListMemoryFilesRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ListMemoryFiles', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listMemoryFiles === undefined) throw registryForbidden();
          return handlers.listMemoryFiles(req);
        },
        getMemoryFile(req: GetMemoryFileRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'GetMemoryFile', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.getMemoryFile === undefined) throw registryForbidden();
          return handlers.getMemoryFile(req);
        },
        putMemoryFile(req: PutMemoryFileRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'PutMemoryFile', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.putMemoryFile === undefined) throw registryForbidden();
          return handlers.putMemoryFile(req);
        },
        deleteMemoryFile(req: DeleteMemoryFileRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'DeleteMemoryFile', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.deleteMemoryFile === undefined) throw registryForbidden();
          return handlers.deleteMemoryFile(req);
        },
        listTimers(req: ListTimersRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ListTimers', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listTimers === undefined) throw registryForbidden();
          return handlers.listTimers(req);
        },
        pauseTimer(req: PauseTimerRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'PauseTimer', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.pauseTimer === undefined) throw registryForbidden();
          return handlers.pauseTimer(req);
        },
        resumeTimer(req: ResumeTimerRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ResumeTimer', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.resumeTimer === undefined) throw registryForbidden();
          return handlers.resumeTimer(req);
        },
        cancelTimer(req: CancelTimerRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'CancelTimer', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.cancelTimer === undefined) throw registryForbidden();
          return handlers.cancelTimer(req);
        },
      });
      router.service(ExternalAgentService, {
        registerExternalAgent(req: RegisterExternalAgentRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'RegisterExternalAgent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.registerExternalAgent === undefined) throw registryForbidden();
          return handlers.registerExternalAgent(req);
        },
        getExternalAgent(req: GetExternalAgentRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'GetExternalAgent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.getExternalAgent === undefined) throw registryForbidden();
          return handlers.getExternalAgent(req);
        },
        listExternalAgents(req: ListExternalAgentsRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'ListExternalAgents', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listExternalAgents === undefined) throw registryForbidden();
          return handlers.listExternalAgents(req);
        },
        updateExternalAgent(req: UpdateExternalAgentRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'UpdateExternalAgent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.updateExternalAgent === undefined) throw registryForbidden();
          return handlers.updateExternalAgent(req);
        },
        setExternalAgentEnabled(req: SetExternalAgentEnabledRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'SetExternalAgentEnabled', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.setExternalAgentEnabled === undefined) throw registryForbidden();
          return handlers.setExternalAgentEnabled(req);
        },
        archiveExternalAgent(req: ArchiveExternalAgentRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'ArchiveExternalAgent', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.archiveExternalAgent === undefined) throw registryForbidden();
          return handlers.archiveExternalAgent(req);
        },
        setExternalAgentCredential(req: SetExternalAgentCredentialRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'SetExternalAgentCredential', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.setExternalAgentCredential === undefined) throw registryForbidden();
          return handlers.setExternalAgentCredential(req);
        },
        clearExternalAgentCredential(req: ClearExternalAgentCredentialRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'ClearExternalAgentCredential', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.clearExternalAgentCredential === undefined) throw registryForbidden();
          return handlers.clearExternalAgentCredential(req);
        },
        setDeclaredFramework(req: SetDeclaredFrameworkRequest, ctx: HandlerContext) {
          externalCalls.push({ method: 'SetDeclaredFramework', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.setDeclaredFramework === undefined) throw registryForbidden();
          return handlers.setDeclaredFramework(req);
        },
      });
      router.service(ApprovalService, {
        listPendingApprovals(req: ListPendingApprovalsRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'ListPendingApprovals', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.listPendingApprovals === undefined) throw registryForbidden();
          return handlers.listPendingApprovals(req);
        },
        decidePendingApproval(req: DecidePendingApprovalRequest, ctx: HandlerContext) {
          operatorCalls.push({ method: 'DecidePendingApproval', authorization: ctx.requestHeader.get('authorization'), request: req });
          if (handlers.decidePendingApproval === undefined) throw registryForbidden();
          return handlers.decidePendingApproval(req);
        },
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
  });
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
        reject(new Error('fake agents: could not read the listening port'));
        return;
      }
      resolve(`${tls === undefined ? 'http' : 'https'}://127.0.0.1:${String(address.port)}`);
    });
  });

  return {
    grpcUrl,
    calls,
    registryCalls,
    operatorCalls,
    externalCalls,
    setHandlers(next) {
      handlers = next;
    },
    async close() {
      for (const session of sessions) session.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}
